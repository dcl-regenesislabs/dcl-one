#!/usr/bin/env python3
"""Render the container gateway from validated runtime settings and the route contract."""
import argparse
import ipaddress
import json
import os
from pathlib import Path
import re
import subprocess
import sys

# The worlds service's wire caps (worlds `MAX_UPLOAD_WIRE_SIZE_BYTES`,
# `MAX_SETTINGS_UPLOAD_WIRE_BYTES`); a worlds test pins them.
WORLDS_DEPLOY_CAP = "360m"
WORLDS_SETTINGS_CAP = "12m"
# The badges backfill body (social badges `MAX_BACKFILL_BODY_BYTES`); a
# gateway test pins it.
BADGES_BACKFILL_CAP = "64m"
# One uploaded badge art file (social badges `MAX_ASSET_BODY_BYTES`); a
# gateway test pins it.
BADGES_ASSET_CAP = "16m"
# One report evidence file (the gatekeeper reports `MAX_FILE_BYTES`); a
# gateway test pins it.
REPORT_EVIDENCE_CAP = "5m"
# A Cast presentation upload: the presenter's `MAX_FILE_SIZE` (100 MiB, the whole
# multipart body) plus 1 MiB, so its own JSON 413 is the one a client meets; a
# gateway test pins it.
CAST_PRESENTATION_CAP = "101m"
# A camera reel multipart upload: the app's field budget (`MAX_MULTIPART_MEMORY_BYTES`,
# 6 MiB) plus 1 MiB of framing, so its own error is the one a client meets; a gateway
# test pins it. The 15 MiB JSON upload keeps the 1m cap.
CAMERA_REEL_UPLOAD_CAP = "7m"
# The root alias whose upload path takes CAMERA_REEL_UPLOAD_CAP.
CAMERA_REEL_ALIAS = "^~ /camera-reel/"
BUILDER_VIDEO_CAP = "251048576"
BUILDER_VIDEO_IDLE = "30s"
BUILDER_LARGE_BODY_CAP = "2m"
BUILDER_VERDICT_CAP = "5m"
# The content server's `POST /entities` route limit at the default
# `MAX_UPLOAD_*` values (`max_deployment_body_bytes`: 2 GiB of files and
# fields plus multipart framing), rounded up, so its own 413 is the one a
# client meets. A node that changes those values changes this too.
CONTENT_DEPLOY_CAP = "2096m"
# World storage bodies: the largest storage route maximum at the deployed
# defaults (config/src/worlds.rs: WORLD_STORAGE_MAX_VALUE_SIZE_BYTES, 512 KiB,
# plus the 1 KiB envelope slack; the export body's 256 KiB + 1 KiB is below
# it) and a little headroom, so the service's own 413 is the one a client
# meets and nginx buffers no more than that. Raising a value cap means raising
# this; a gateway test pins it against the defaults. The gateway's own 413 has
# the service's shape without a byte count, which differs per route.
STORAGE_BODY_HEADROOM_BYTES = 4 * 1024
STORAGE_BODY_CAP_BYTES = 512 * 1024 + 1024 + STORAGE_BODY_HEADROOM_BYTES
STORAGE_TOO_LARGE = {"error": "Payload Too Large",
                     "message": "Request body exceeds the maximum allowed size"}
# Storage writes one untrusted address may have in flight, keyed like the write
# budget (reads and trusted callers are not counted): each body is buffered in
# the gateway's temp space before the service answers.
STORAGE_UPLOADS_PER_ADDRESS = 10
# Uploads one address may have in flight on a deploy route: each holds a
# connection to the app (content deploys stream through) or a body in the
# gateway's temp space (worlds deploys are buffered). Above upstream
# catalyst's 4 per source, so it stays a coarse guard.
DEPLOY_CONNECTIONS_PER_ADDRESS = 10
# The gateway's own answers on a worlds deploy: named location, status,
# Retry-After seconds (0 for none) and the worlds service's {error, message} body.
WORLDS_DEPLOY_ERRORS = [
    ("@worlds_deploy_too_large", 413, 0,
     {"error": "Payload Too Large", "message": "The multipart request is too large."}),
    ("@worlds_deploy_rate", 429, 1,
     {"error": "Too Many Requests",
      "message": "Too many deploy requests from this client, please retry shortly."}),
    ("@worlds_deploy_busy", 429, 5,
     {"error": "Too Many Requests",
      "message": "Too many uploads in progress from this client, please retry shortly."}),
]
# Segment delivers each webhook event as its own POST from a few egress
# addresses, and the HMAC in the app is the gate: this guard sits above the
# sink's sizing (DATABASE.md, about 280 inserts/s) so a delivery is never
# answered 429 and retried.
WEBHOOK_RATE = 300
WEBHOOK_BURST = 600
# Raw request paths the storage maps refuse: dot segments (also percent-encoded)
# and empty segments, which a decoding upstream could resolve to another route.
DOT_SEGMENT = r"[^?]*/(\.|%2e){1,2}([/?]|$)"
EMPTY_SEGMENT = r"[^?]*//"
# GATEWAY_MODE values; unset or empty renders the full gateway.
SCENE_STORAGE_MODE = "scene-storage"
# The scene storage server: what one scene pod may hold open and in flight.
SCENE_STORAGE_PORT = 8081
SCENE_STORAGE_CONNECTIONS_PER_ADDRESS = 16
SCENE_STORAGE_UPLOADS_PER_ADDRESS = 4
SCENE_STORAGE_CONNECTIONS = 256


def words(value):
    return [word for word in re.split(r"[\s,]+", value.strip()) if word]


def count(value, name):
    if not re.fullmatch(r"[1-9][0-9]{0,5}", value.strip()):
        raise ValueError(f"{name} must be a positive integer")
    return int(value)


def networks(value):
    result = []
    for word in words(value):
        if not re.fullmatch(r"[0-9a-fA-F:.]+(?:/[0-9]+)?", word):
            raise ValueError("Expected IP addresses or CIDRs without zone IDs")
        result.append(str(ipaddress.ip_network(word, strict=False)))
    return result


def hostname(value):
    if len(value) > 253 or not all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", part)
                                  for part in value.split(".")):
        raise ValueError("Expected a lowercase DNS hostname without a scheme, port or path")
    return value


def upstream(value):
    match = re.fullmatch(r"(\[[0-9a-fA-F:]+\]|[a-z0-9.-]+):([0-9]+)", value)
    if not match or not 1 <= int(match[2]) <= 65535:
        raise ValueError("Upstreams must be host:port or [IPv6]:port")
    host, port = match.groups()
    if host.startswith("["):
        ipaddress.IPv6Address(host[1:-1])
    else:
        hostname(host)
    return f"{host}:{int(port)}"


ESCAPE_LITERAL = str.maketrans({".": "\0", "_": "\1", "$": "\2"})
RESTORE_LITERAL = str.maketrans({"\0": ".", "\1": "_", "\2": "$"})


def site_prefixes(files):
    prefixes = set()
    for name in files:
        # A bracketed segment is literal (robots[.]txt.ts serves /robots.txt): its ".", "_" and "$"
        # neither split segments nor end the prefix.
        stem = re.sub(r"\[([^\]]*)\]", lambda m: m.group(1).translate(ESCAPE_LITERAL),
                      re.sub(r"\.tsx?$", "", name))
        parts = stem.split(".")
        if parts[0].startswith(("$", "_")):
            continue
        parts = parts[:2] if parts[0] == "api" else parts[:1]
        # A "$" starts a parameter; a "_" at the end of a segment is a layout marker, inside it is part of the path.
        parts = [part.split("$")[0].removesuffix("_").translate(RESTORE_LITERAL) for part in parts]
        if all(parts):
            prefixes.add("/" + "/".join(parts))
    return sorted(prefixes)


def settings(env, resolv_conf="/etc/resolv.conf"):
    domain = hostname(env.get("GATEWAY_DOMAIN", "localhost"))
    aliases = [hostname(host) for host in words(env.get("GATEWAY_HOST_ALIASES", ""))]
    dns = words(env.get("GATEWAY_RESOLVERS", ""))
    if not dns:
        dns = [parts[1] for line in Path(resolv_conf).read_text().splitlines()
               if len(parts := line.split()) >= 2 and parts[0] == "nameserver"]
    if not dns:
        raise ValueError("No DNS resolver; configure GATEWAY_RESOLVERS")
    resolvers = []
    for value in dns:
        if not re.fullmatch(r"[0-9a-fA-F:.]+", value):
            raise ValueError("Resolvers must be IP addresses without zone IDs")
        address = ipaddress.ip_address(value)
        resolvers.append(f"[{address}]" if address.version == 6 else str(address))
    storage = env.get("GATEWAY_STORAGE_ROOT", "")
    if storage and not re.fullmatch(r"/[a-zA-Z0-9_./-]+", storage):
        raise ValueError("GATEWAY_STORAGE_ROOT must be an absolute path without whitespace")
    content_dir = env.get("GATEWAY_CONTENT_DIR", "")
    if content_dir and not re.fullmatch(r"/[a-zA-Z0-9_./-]+", content_dir):
        raise ValueError("GATEWAY_CONTENT_DIR must be an absolute path without whitespace")
    trusted = networks(env.get("GATEWAY_TRUSTED_PROXY_CIDRS", ""))
    storage_trusted = networks(env.get("GATEWAY_STORAGE_TRUSTED_CIDRS", ""))
    if any(ipaddress.ip_network(proxy).overlaps(ipaddress.ip_network(caller))
           for proxy in trusted for caller in storage_trusted
           if ipaddress.ip_network(proxy).version == ipaddress.ip_network(caller).version):
        raise ValueError("GATEWAY_STORAGE_TRUSTED_CIDRS must not overlap GATEWAY_TRUSTED_PROXY_CIDRS")
    # Per-client budget for everything outside the content, storage, worlds and deploy zones. A web
    # explorer boot is about 150 same-origin requests in its first second (shell, engine
    # modules for every worker, profile, realm), so the defaults let one boot through and
    # still bound a single address.
    read_rate = count(env.get("GATEWAY_READ_RATE", "100"), "GATEWAY_READ_RATE")
    read_burst = count(env.get("GATEWAY_READ_BURST", "300"), "GATEWAY_READ_BURST")
    apis = [upstream(value) for value in words(env.get("GATEWAY_APIS_UPSTREAMS", "apis:5210"))]
    # One process holds the state of the primary's routes; a second server would spread them.
    primary = [upstream(value) for value in words(env.get("GATEWAY_PRIMARY_UPSTREAMS", ""))]
    if len(primary) > 1:
        raise ValueError("GATEWAY_PRIMARY_UPSTREAMS names one upstream")
    mode = env.get("GATEWAY_MODE", "").strip()
    if mode not in ("", SCENE_STORAGE_MODE):
        raise ValueError(f"GATEWAY_MODE must be unset or {SCENE_STORAGE_MODE}")
    return {
        "mode": mode,
        "domain": domain, "hosts": aliases, "resolvers": " ".join(resolvers),
        "read_rate": read_rate, "read_burst": read_burst,
        "apis": apis,
        "sites": [upstream(value) for value in words(env.get("GATEWAY_SITES_UPSTREAMS", "sites:5212"))],
        # The scene insights API, its own deployment; unset, its prefix is not routed.
        "scene_insights": [upstream(value) for value in words(env.get("GATEWAY_SCENE_INSIGHTS_UPSTREAMS", ""))],
        "primary": primary,
        "admins": networks(env.get("GATEWAY_ADMIN_CIDRS", "")),
        "trusted": trusted,
        "storage_trusted": storage_trusted,
        "sync_peers": networks(env.get("GATEWAY_TRUSTED_SYNC_PEER_IPS", "")),
        "storage": storage.rstrip("/"),
        "content_dir": content_dir.rstrip("/") if content_dir else (storage.rstrip("/") + "/contents" if storage else ""),
    }


# Worlds routes: reads (GET, HEAD, OPTIONS) are not rate-limited, as upstream; writes and
# the admin routes (reachable from admin networks only) keep the server-wide read budget.
WORLDS_LIMIT = "limit_req zone=worlds burst=60 nodelay;"

# First path segments of social's badges router (services/catalyst/social/src/badges/mod.rs).
BADGES_MOUNTS = ("assets", "badges", "categories", "status", "users")
# credits-server's own paths under /credits: on the credits host they are
# prefixed like the rest of credits-server's paths, since the node serves them
# at the same subpaths of its /credits mount. CREDITS_SERVER_PATHS match only
# the bare path (the pack list, the pack purchase): the node's own /packs/...
# keep their already-prefixed form. CREDITS_SERVER_MOUNTS
# take any tail (the orders, the credit authorizations, the publication fee).
# The app-store purchases are prefixed for parity; the node does not serve
# them yet. Any other /credits/... path is taken as already prefixed: Stripe
# posts credits-server's webhook to /credits/webhook, which the node serves as
# its mount's /webhook.
CREDITS_SERVER_PATHS = ("checkout", "packs")
CREDITS_SERVER_MOUNTS = ("authorize", "authorize-publication", "iap", "orders")


# The scene insights API's prefix, and its host (`<prefix>.<domain>`, rewritten under it): the
# name the `sdk-commands scene-insights --target` default uses.
SCENE_INSIGHTS_PREFIX = "/multiplayer-scenes-insights-service"


# Sites pages under a prefix that an API alias serves (root-aliases.nix): Sites has the
# exact page and the alias keeps the one prefix location. /cast is the Cast not-found
# page; /cast/... is the gatekeeper's, except the stream and watch links below.
SITES_EXACT_PAGES = ("/cast",)

# Bare Catalyst API mounts which also accept browser navigation on the apex.
# Service suffixes, versioned routes and file requests are matched separately.
APEX_API_ROOTS = """
    _gateway _scene about accounts address admin api archipelago-ea-stats
    archipelago-ea-ws-connector asset-bundle-registry assets-cdn audit available-content badges
    banned-names bans bvimposters camera-reel captcha cast challenge comms comms-gatekeeper
    community-voice-chat config confirm-email content contents contracts core-status credits
    dcl-lists denylist deployments entities events events-assets-099ac00 events-notifier explorer failed-deployments
    feature-flags federation flags forwarding get-comms-adapter get-scene-adapter
    get-server-scene-adapter health hot-scenes identities images internal ipfs islands lamb2 lambdas
    livekit-webhook market media metrics mirrors notifications onboarding opensea outfits parcels
    peers ping places pointer-changes pois poster poster-vertical presence price profile-images
    profiles queries realm-provider-ea realms rental-listings rentals-index rentals-listings
    report-user rpc satellite satellite-maps scene-admin scene-bans scene-participants scene-state scenes set-email
    snapshot snapshots social-rpc stats status subscription translate twirp unsubscribe usage-index
    voice-calls wallet wallets world world-storage worlds writes ws
""".split()


# nginx's `combined` format plus how long the request took and how long the upstream took to answer
# (`-` when none was asked, a comma-separated list after a retry). `combined` has no timing, so a
# slow path could only be found by timing requests by hand. The scene storage server keeps the
# same columns without the request headers and with the connection's own address, the only client
# variables its configuration may name.
def access_log(client, referer, agent):
    return f"""    log_format timed '{client} - $remote_user [$time_local] "$request" $status $body_bytes_sent '
                     '"{referer}" "{agent}" $request_time $upstream_response_time';
    access_log /dev/stdout timed;
"""


ACCESS_LOG = access_log("$remote_addr", "$http_referer", "$http_user_agent")
STORAGE_ACCESS_LOG = access_log("$realip_remote_addr", "-", "-")


def render(table, cfg, mime):
    if cfg.get("mode") == SCENE_STORAGE_MODE:
        return render_scene_storage(cfg, mime)
    if not cfg["apis"] or not cfg["sites"]:
        raise ValueError("Both API and Sites upstreams are required")
    prefixes = site_prefixes(table["sites"])
    for prefix in prefixes:
        # Only the exact /content page is Sites', on the apex host (the content_root map).
        if prefix in ("/ws", "/hot-scenes", "/content") or any(
                prefix == path or prefix.startswith(path + "/") for path in table["internal"]):
            raise ValueError(f"Sites claims a reserved API path: {prefix}")
    domain = re.escape(cfg["domain"])
    host_aliases = {"peer": "", "worlds": "", "abcdn": "/ab-cdn", "abgen-cdn": "/ab-cdn",
                    "asset-bundle-registry-abgen": "/asset-bundle-registry",
                    "rpc-social-service-ea": "/social-rpc", "market": "/shop",
                    "storage": "/world-storage", "comms-gatekeeper-local": "/comms-gatekeeper"}
    # A host whose path already carries its prefix is not prefixed again, except
    # badges.: upstream's own paths start with /badges (/badges/<id>/tiers), so
    # only a second segment the badges router mounts counts as prefixed. No
    # catalog badge id equals one (/badges/status is the mount, not a badge).
    badges_mounts = "|".join(BADGES_MOUNTS)
    credits_paths = "|".join(CREDITS_SERVER_PATHS)
    credits_mounts = "|".join(CREDITS_SERVER_MOUNTS)
    alias_moves, settled = [], []
    for name, target in host_aliases.items():
        alias_moves.extend([f'"~^gateway:/{name}/?$" "{target}/";',
                            f'"~^gateway:/{name}(?<gateway_rest>/.*)$" "{target}$gateway_rest";'])
        settled.append(f'"~^{name}:{re.escape(target)}(/|$)" "";'
                       if target else f'"~^{name}:" "";')
    apex_hosts = " ".join(f'{host} "";' for host in [cfg["domain"], *cfg["hosts"]])
    domain_names = " ".join(dict.fromkeys([cfg["domain"], "~^[a-z0-9-]+\\." + domain + "$", *cfg["hosts"]]))
    read_rate, read_burst = cfg["read_rate"], cfg["read_burst"]
    admin_geo = " ".join(f'{net} "admitted";' for net in cfg["admins"])
    trusted_geo = " ".join(f"{net} 1;" for net in cfg["trusted"])
    sync_peer_geo = " ".join(f"{net} 1;" for net in cfg["sync_peers"])
    storage_geo = " ".join(f"{net} 1;" for net in cfg["storage_trusted"])
    real_ip = "\n".join(f"set_real_ip_from {net};" for net in cfg["trusted"])
    blocked = "|".join(re.escape(path.lstrip("/")) for path in table["internal"])
    upstreams = ""
    for name in ("apis", "sites", "scene_insights", "primary"):
        if not cfg.get(name):
            continue
        servers = "\n".join(f"server {host} resolve max_fails=2 fail_timeout=10s;" for host in cfg[name])
        upstreams += f"upstream {name} {{ zone {name} 64k; {servers} keepalive 32; }}\n"

    # The API replicas by client address, for routes whose state lives in one process: an
    # Engine.IO session, and the Social sockets' cap and subscription budget per account.
    # Hash across resolved peers. Consistent hashing groups replicas sharing a DNS name.
    # Changing the replica set can remap an active polling session during scaling or rollout.
    socket_servers = "\n".join(
        f"server {host} resolve max_fails=2 fail_timeout=10s;" for host in cfg["apis"])
    upstreams += ("upstream apis_by_client { zone apis_by_client 64k; hash $binary_remote_addr; "
                  + socket_servers + " }\n")

    # The routes whose state one `serve` process holds for the node (the primary, the one
    # with FLEET_JOBS_ENABLED): the connector sockets and the Cast presenter's sessions.
    # Without GATEWAY_PRIMARY_UPSTREAMS they take the API upstream, which is right while
    # the node runs one API process.
    primary = "primary" if cfg.get("primary") else "apis"

    names = set()

    def location(key, body):
        # nginx refuses a configuration that names one location twice; `^~` is a
        # modifier of a prefix location, not a part of its name.
        name = key.removeprefix("^~ ")
        if name in names:
            raise ValueError(f"Two locations have the name {name}")
        names.add(name)
        return f"location {key} {{\n{body}\n}}\n"

    def proxy(target, extra=""):
        # Headers are inherited from http; never add a partial proxy_set_header
        # list in a location, which would discard that trusted set.
        return f"proxy_pass http://{target};\n{extra}"

    def pair(path, target, final=False, extra=""):
        return (location("= " + path, proxy(target, extra))
                + location(("^~ " if final else "") + path + "/", proxy(target, extra)))

    security_headers = ('add_header X-Content-Type-Options nosniff always;\n'
                        'add_header Referrer-Policy strict-origin-when-cross-origin always;\n'
                        'add_header Cross-Origin-Opener-Policy $coop_fallback always;')
    locations = location("= /_gateway/healthz", 'access_log off; return 200 "ok\\n";')
    # The operator gate is applied in the server rewrite phase, before any
    # location or .data regex; a root alias rewrites with `break`, so the gate
    # lists alias prefixes (market, camera-reel) beside their targets.
    for path in ("/admin", "/server"):
        locations += pair(path, "sites" if path in prefixes else "apis", True)
    for row in table["node"]:
        # The query-based places social cards own only their exact endpoints;
        # /places/place/<position> and /places/world/<name> are Sites pages.
        # A webhook route (Segment's deliveries) takes its own rate zone.
        extra = f"limit_req zone=webhook burst={WEBHOOK_BURST} nodelay;" if row.get("webhook") else ""
        locations += (location("= " + row["path"], proxy("apis", extra))
                      + location("= " + row["path"] + "/", proxy("apis", extra))
                      if row.get("exact") else pair(row["path"], "apis", True, extra))
    def alias_rewrite(row):
        return row.get("rewrite") or "^(.*)$ " + row["to"].replace("$uri", "$1")

    for row in table["aliases"]:
        rewrite = alias_rewrite(row)
        # These aliases belong to APIs. Re-selecting a location after the
        # rewrite could send /social/... to the Sites /social page instead.
        locations += location(row["key"], f"rewrite {rewrite} break;\n" + proxy("apis"))
    # Worlds deploys reach these matches already rewritten under their host prefix.
    # The content deploy zone is only a coarse abuse guard: 200 at once, then
    # 5 r/s per address, above the content server's own per-client burst limit
    # (upstream's 200 per 60 s, answered as JSON with Retry-After), so a
    # client within that limit never meets nginx's HTML 429. Content deploys
    # are not buffered: the body streams to the app, which spools it to disk
    # under its own budgets (holding only the bytes received), upload
    # timeout and unread-body drain (with its own deadline), so a body
    # of up to CONTENT_DEPLOY_CAP never lands in the gateway's temp space (a
    # tmpfs in the documented run). Concurrent uploads per address are
    # capped on both deploy routes.
    deploy = "|".join(re.escape(path) for path in table["deploy"])
    uploads = f"limit_conn deploy_uploads {DEPLOY_CONNECTIONS_PER_ADDRESS};"
    # Case-insensitive, as nginx would otherwise pass /content/Entities to the
    # /content/ location and its looser limits.
    locations += location(f'~* "^({deploy})/*$"', proxy("apis",
        f"client_max_body_size {CONTENT_DEPLOY_CAP}; client_body_timeout 300s; "
        f"proxy_request_buffering off; limit_req zone=deploy burst=200 nodelay; {uploads}"))
    # Upstream caps the POST /entities/active body at 10 MiB and answers its
    # own 413 (MAX_ACTIVE_ENTITIES_BODY_SIZE); the server-wide 1m would answer
    # nginx's HTML 413 first. The content server's case rewrite routes any
    # spelling, so the match ignores case too.
    locations += location('~* "^(/content)?/entities/active/*$"', proxy("apis",
        "client_max_body_size 10m; limit_req zone=content burst=1000 nodelay;"))
    # The gateway's own refusals on a worlds deploy answer the worlds service's JSON
    # envelope instead of nginx's HTML pages; the app's own errors pass through, as the
    # proxy does not intercept them. Both request limits answer 429, but error_page
    # keys on the status alone, so limit_conn is raised here as an internal 503 that
    # only its named location catches and turns back into 429 with its own text (the
    # app's own 503 shed answer is not intercepted). A body that stalls for
    # client_body_timeout gets no answer: nginx logs 408 and closes the connection
    # without a response, which error_page cannot replace.
    locations += location('~ "^/worlds-content-server/entities/*$"', proxy("apis",
        f"client_max_body_size {WORLDS_DEPLOY_CAP}; client_body_timeout 300s; "
        f"limit_req zone=deploy burst=4 nodelay; {uploads} limit_conn_status 503;\n"
        "error_page 413 = @worlds_deploy_too_large; error_page 429 = @worlds_deploy_rate;\n"
        "error_page 503 = @worlds_deploy_busy;"))
    # axum's Json, which the app's deploy answers use, sends application/json without
    # a charset, and nginx adds none to it.
    json_error = ("default_type application/json;\n" + security_headers + "\n"
                  "add_header Access-Control-Allow-Origin $cors_fallback always;\n")
    for name, status, retry, body in WORLDS_DEPLOY_ERRORS:
        retry_after = f"add_header Retry-After {retry} always;\n" if retry else ""
        text = json.dumps(body, separators=(",", ":"))
        locations += location(name, json_error + retry_after + f"return {status} '{text}';")
    # Upstream worlds-content-server limits no route by rate. Every worlds location but the
    # deploy names the worlds zone, which replaces the server-wide read zone and counts only
    # writes and admin calls. Settings uploads are buffered here like deploys, so they also
    # take a per-address connection cap.
    locations += location('~ "^(/worlds-content-server)?/world/[^/]+/settings/*$"', proxy("apis",
        f"client_max_body_size {WORLDS_SETTINGS_CAP}; {WORLDS_LIMIT} "
        f"limit_conn worlds_uploads {DEPLOY_CONNECTIONS_PER_ADDRESS};"))
    locations += location("~ ^/worlds-content-server/(contents|ipfs)/", proxy("apis", WORLDS_LIMIT))
    locations += pair("/worlds-content-server", "apis", extra=WORLDS_LIMIT)
    # The same routes on the root mount (worlds. and peer. hosts). Root /wallet/ is the
    # credits alias and root /admin is the operator's, so neither is listed.
    locations += location('~ "^/world/"', proxy("apis", WORLDS_LIMIT))
    for path in ("/index", "/worlds", "/worlds/status"):
        locations += location("= " + path, proxy("apis", WORLDS_LIMIT))
    # The player report intake: one evidence file for each PUT, and no deeper path. The
    # match also covers the moderator's evidence read, so a key that ends in `.data` stays
    # ahead of the Sites regex below. The app reads the credentials after nginx buffers the
    # body, so concurrent uploads are capped as on the deploy routes. Every other
    # /report-user request takes `location /` and the server-wide cap.
    locations += location('~ "^/report-user/api/reports/(players/)?[^/]+/evidence/[^/]+$"', proxy("apis",
        f"client_max_body_size {REPORT_EVIDENCE_CAP}; {uploads}"))
    # A Cast presentation (`cast-presenter-service.<domain>/presentations` arrives
    # rewritten under its prefix): one PDF in the body, which the app reads only after
    # nginx buffers it, so concurrent uploads are capped as on the deploy routes.
    locations += location('~ "^/cast-presenter-service/presentations/*$"', proxy(primary,
        f"client_max_body_size {CAST_PRESENTATION_CAP}; client_body_timeout 300s; {uploads}"))
    # The rest of the Cast presenter (a session's state, its slide pictures) and the
    # connector sockets, on the same process.
    locations += pair("/cast-presenter-service", primary)
    # The connector socket also answers under the two connector hosts' prefixes; their
    # other routes read no socket and stay on every process.
    locations += pair("/ws", primary)
    for socket_path in ("/archipelago-ea-ws-connector/ws", "/archipelago-ea-stats/ws"):
        locations += pair(socket_path, primary, True)
    # The scene insights API, with its prefix stripped: it serves /v1/... and checks each
    # request's signature over that path, which is the path the CLI signs on either form.
    if cfg.get("scene_insights"):
        locations += location("^~ " + SCENE_INSIGHTS_PREFIX + "/", proxy("scene_insights/"))
    # A camera reel photo upload, on its prefix and its host (rewritten under it). The app
    # reads the signature after nginx buffers the body, so concurrent uploads are capped as
    # on the deploy routes.
    camera_upload = f"client_max_body_size {CAMERA_REEL_UPLOAD_CAP}; {uploads}"
    locations += location('~ "^/camera-reel-service/api/images/*$"', proxy("apis", camera_upload))
    # The root alias is a `^~` prefix, which skips regex locations; exact matches win.
    for row in table["aliases"]:
        if row["key"] == CAMERA_REEL_ALIAS:
            for path in ("/camera-reel/api/images", "/camera-reel/api/images/"):
                locations += location("= " + path, f"rewrite {alias_rewrite(row)} break;\n"
                                      + proxy("apis", camera_upload))
    # Both badges host forms reach this already rewritten under /badges. The admin
    # check is a bearer token the app reads after nginx buffers the body, so
    # concurrent uploads are capped as on the deploy routes.
    locations += location('~ "^/badges/badges/[^/]+/backfill$"', proxy("apis",
        f"client_max_body_size {BADGES_BACKFILL_CAP}; {uploads}"))
    # The admin art upload (PUT) shares its path with the public read: only a PUT
    # counts toward its own connection cap ($badge_asset_upload_key).
    locations += location('~ "^/badges/assets/.+$"', proxy("apis",
        f"client_max_body_size {BADGES_ASSET_CAP}; "
        f"limit_conn badge_asset_uploads {DEPLOY_CONNECTIONS_PER_ADDRESS};"))
    locations += location("~ ^(/builder-api)?/v1/collections/[^/]+(/(tos|publish))?/*$",
                          proxy("apis", f"client_max_body_size {BUILDER_LARGE_BODY_CAP};"))
    locations += location("~ ^(/builder-api)?/v1/collections/[^/]+/validation-result/*$",
                          proxy("apis", f"client_max_body_size {BUILDER_VERDICT_CAP};"))
    locations += location("~ ^(/builder-api)?/v1/items/[^/]+/files/*$",
                          proxy("apis", f"client_max_body_size 21m; {uploads}"))
    locations += location("~ ^(/builder-api)?/v1/items/[^/]+/videos/*$", proxy("apis",
        f"client_max_body_size {BUILDER_VIDEO_CAP}; proxy_request_buffering off; "
        f"client_body_timeout {BUILDER_VIDEO_IDLE}; proxy_send_timeout {BUILDER_VIDEO_IDLE}; {uploads}"))
    locations += location('~ "^/explorer/0x[0-9a-fA-F]{40}/(wearables|emotes)$"', proxy("apis"))
    locations += pair("/auth-api/socket.io", "apis_by_client", True)
    # One client address reaches one API process for the Social sockets (the RPC socket and
    # /social-rpc/v1/stream), so that process's cap of sockets per account, its displacement
    # of the oldest and its subscription budget are that client's, as with one process.
    locations += pair("/social-rpc", "apis_by_client")
    # Keep the Sites .data regex after every API regex.
    locations += location(r"~ \.data$", proxy("sites"))
    for prefix in prefixes:
        if prefix in ("/admin", "/server"):
            continue
        if prefix in SITES_EXACT_PAGES:
            locations += location("= " + prefix, proxy("sites"))
        else:
            locations += pair(prefix, "sites")
        # The Cast stream and watch links (/cast/s/, /cast/w/) are longer than the gatekeeper's
        # ^~ /cast/, so Sites serves them; the rest of /cast/ stays the gatekeeper's (root-aliases.nix).
        if prefix == "/cast":
            for page in ("/cast/s/", "/cast/w/"):
                locations += location("^~ " + page, proxy("sites"))
    for path in ("/", "/favicon.ico", "/docs/index.md", "/_root.data",
                 "/terms", "/privacy", "/content-policy", "/ethics", "/rewards", "/rewards-terms",
                 "/creator-fund-terms", "/referral", "/referral-terms", "/credits-terms", "/security",
                 "/brand"):
        locations += location("= " + path, proxy("sites"))
    # The Content Policy page on the apex host; on every other host (peer., worlds., content.)
    # /content stays the content server's.
    locations += location("= /content", proxy("$content_root"))
    for path in ("/assets/", "/fonts/", "/errors/"):
        locations += location("^~ " + path, proxy("sites"))
    # The hosted component gallery: static files the Sites image carries (infra/packages/sites.nix),
    # with no route file to claim the prefix.
    locations += pair("/ui-gallery", "sites", True)
    # The avatar preview page from the Explorer build (infra/packages/sites.nix); its
    # content-hashed files are under /assets/ above.
    locations += pair("/avatar-preview", "sites", True)
    locations += location("/content/", proxy("apis", "limit_req zone=content burst=1000 nodelay;"))
    # Matched after host rewrites, so every storage host form shares this budget.
    storage_limits = ("limit_req zone=storage burst=400 nodelay; "
                      "limit_req zone=storage_write burst=60 nodelay; "
                      "limit_req zone=storage_trusted burst=1000 nodelay; "
                      f"limit_conn storage_uploads {STORAGE_UPLOADS_PER_ADDRESS};\n"
                      f"client_max_body_size {STORAGE_BODY_CAP_BYTES}; "
                      "error_page 413 = @storage_too_large;")
    locations += location("= /world-storage", proxy("apis", storage_limits))
    locations += location("^~ /world-storage/", proxy("apis", storage_limits))
    # A storage host request, forwarded as the client spelled it under the
    # /world-storage prefix ($storage_raw_uri), so an encoded `/` or `?` in a
    # key reaches the service; only the server rewrite reaches it.
    locations += location("= /__gateway_storage_raw",
                          "internal;\n" + proxy("apis$storage_raw_uri", storage_limits))
    locations += location("@storage_too_large", json_error + f"return 413 '{json.dumps(STORAGE_TOO_LARGE, separators=(',', ':'))}';")
    storage = 'return 404;'
    if cfg["content_dir"]:
        # A host rewrite also marks a request internal in nginx. Require an
        # upstream response header as well; client headers cannot supply it.
        # nginx keeps the app's Content-Type, Accept-Ranges and Cache-Control on
        # the redirect and drops its other headers, so ETag, the expose list and
        # the Content-Security-Policy are copied back. The app answers every
        # Range it supports itself; one it does not (multi-range, `bytes=-`)
        # gets the whole file, as upstream.
        storage = (f'internal; alias {cfg["content_dir"]}/; sendfile on; etag off;\n'
                   'max_ranges 0;\n'
                   'if ($upstream_http_x_accel_redirect = "") { return 404; }\n'
                   'add_header ETag $upstream_http_etag always;\n'
                   'add_header Access-Control-Expose-Headers $upstream_http_access_control_expose_headers always;\n'
                   'add_header Access-Control-Allow-Origin "*" always;\n'
                   'add_header Content-Security-Policy $upstream_http_content_security_policy always;\n'
                   + security_headers)
    locations += location("= /__protected_storage", "return 404;")
    locations += location("^~ /__protected_storage/", storage)
    # Request the ordinary HTML representation only on the apex document catch-all.
    locations += location("/", proxy("apis", "set $site_error_document $apex_document;"))
    reserved = set(APEX_API_ROOTS)
    for route in table["node"]:
        reserved.add(route["path"].split("/")[1])
    for alias in table["aliases"]:
        literal = re.match(r"^(?:= |\^~ )?/([\w-]+)(?:/|$)", alias["key"])
        if literal:
            reserved.add(literal[1])
    api_roots = "|".join(re.escape(root) for root in sorted(reserved))
    # $uri is normalized by nginx (percent decoding, dot segments and repeated
    # slashes). Case-insensitive gates also cover React Router's matching rules.
    return f"""
worker_processes auto;
pid /tmp/gateway/nginx.pid;
error_log /dev/stderr warn;
events {{ worker_connections 1024; }}
http {{
    include {mime};
    server_tokens off;
{ACCESS_LOG}    client_body_temp_path /tmp/gateway/client;
    proxy_temp_path /tmp/gateway/proxy;
    fastcgi_temp_path /tmp/gateway/fastcgi;
    uwsgi_temp_path /tmp/gateway/uwsgi;
    scgi_temp_path /tmp/gateway/scgi;
    resolver {cfg["resolvers"]} valid=10s;
    resolver_timeout 5s;
    {upstreams}
    {real_ip}
    real_ip_header X-Forwarded-For;
    real_ip_recursive on;
    geo $realip_remote_addr $trusted_peer {{ default 0; {trusted_geo} }}
    map "$trusted_peer:$http_x_forwarded_proto" $forwarded_scheme {{
        default $scheme;
        "1:https" https;
        "1:http" http;
    }}
    geo $admin_gate {{ default ""; {admin_geo} }}
    map $http_upgrade $connection_keepalive {{ default upgrade; "" ""; }}
    # The sign-in relay controls CORS on both the auth-api host and path.
    map "$uri|$upstream_status|$upstream_http_access_control_allow_origin" $cors_fallback {{
        "~^/auth-api(/|[|])" "";
        "~[|][|]$" "*";
        "~^/builder-api/" "";
        "~^/v1/(addresses|collections|committee|curations|drafts|info|items|newsletter|published-collections|rarities|storage|thirdParties|validator)(/|[|])" "";
        "~^/v1/0x[0-9a-fA-F]{{40}}/(collections|items)[|]" "";
        "~[|]$" "*";
        default "";
    }}
    map $upstream_http_cross_origin_opener_policy $coop_fallback {{
        "" "same-origin";
        default "";
    }}
    map $host $gateway_subdomain {{
        default "";
        {apex_hosts}
        "~^(?<gateway_sub>[a-z0-9-]+)\\.{domain}$" $gateway_sub;
    }}
    map $uri $document_path {{
        default 1;
        "~*^/({api_roots}|v[0-9]+|[^/]+-(api|server|service|service-ea|cdn))(/|$)" 0;
        "~*[.]html?$" 1;
        "~[.][^/]+$" 0;
    }}
    map "$gateway_subdomain:$request_method:$http_sec_fetch_mode:$http_sec_fetch_dest:$document_path" $apex_document {{
        default "";
        ":GET:navigate:document:1" 1;
        ":HEAD:navigate:document:1" 1;
    }}
    map $gateway_subdomain $content_root {{
        default apis;
        "" sites;
    }}
    map $gateway_subdomain $gateway_prefix {{
        default /$gateway_subdomain;
        "" "";
        {" ".join(f'{key} "{value}";' for key, value in host_aliases.items())}
    }}
    map "$gateway_subdomain:$uri" $gateway_uri {{
        volatile;
        default "";
        "~^[^:]*:/__protected_storage(/|$)" "";
        {" ".join(alias_moves)}
        "~^gateway:" "";
        {" ".join(settled)}
        "~^badges:/badges/({badges_mounts})(/|$)" "";
        "~^badges:(?<badges_own>/badges(/.*)?)$" /badges$badges_own;
        "~^credits:(?<credits_own>/credits(/({credits_paths}|({credits_mounts})(/.*)?))?)$" /credits$credits_own;
        "~^([^:]+):/\\1(/|$)" "";
        "~^(worlds-content-server|realm-provider(-ea)?):/(comms-gatekeeper|cast-presenter-service)/" "";
        "~^[^:]+:/$" $gateway_prefix/;
        "~^[^:]+:(?<gateway_path>/.*)$" $gateway_prefix$gateway_path;
    }}
    # The storage hosts' rewrite, from the unnormalized $request_uri: the
    # decoded $uri would turn an encoded `/` or `?` in a key into a separator.
    # Dot segments and empty segments keep the normalized rewrite.
    map "$gateway_subdomain:$request_uri" $storage_raw_uri {{
        default "";
        "~*^[^:]*:{DOT_SEGMENT}" "";
        "~^[^:]*:{EMPTY_SEGMENT}" "";
        "~^(storage|world-storage):/world-storage([/?]|$)" "";
        "~^(storage|world-storage):(?<storage_raw>/.*)$" /world-storage$storage_raw;
        "~^gateway:/storage(?<storage_rest>/.*)$" /world-storage$storage_rest;
    }}
    # A decoded `?` would split a rewritten path; a /world-storage request
    # that is not rewritten is forwarded as sent.
    map "$gateway_uri:$uri" $ambiguous_path {{
        volatile;
        default 0;
        "~^:/world-storage(/|$)" 0;
        "~[?]" 1;
    }}
    map "$gateway_subdomain:$request_uri" $original_path {{
        default $request_uri;
        "~^gateway:/[^/?]+(?<gateway_signed>/.*)$" $gateway_signed;
    }}
    map $uri $internal_path {{
        volatile;
        default 0;
        "~*^/({blocked})(/|\\\\.|$)" 1;
    }}
    # The telemetry dash entries guard the old serve's routes: they leave with the
    # gateway redeploy once no old serve runs (DATABASE.md, the sink's rollout).
    # An admin segment under an API mount is a bearer-only route, as are the worlds collector and
    # reprocess aliases; /events/admin pages stay public.
    map $uri $operator_path {{
        volatile;
        default 0;
        "~*^/(admin|server)(\\\\W|$)" 1;
        "~*^/((shop-api|marketplace-api|market|transactions-api|signatures-api|credits|rpc|price|badges|builder-api|camera-reel-service|camera-reel|worlds-content-server|world-storage|scene-state|presence|social-api|social-rpc|comms-gatekeeper)/)?((v1|api)/)?admin(\\\\W|$)" 1;
        "~*^/(places|events)/(v1|api)/admin(\\\\W|$)" 1;
        "~*^/worlds-content-server/(gc|reprocess-ab)(\\\\W|$)" 1;
        "~*^/metabase(/|\\\\.|$)" 1;
        "~*^/telemetry/dash/(sql|flag|group/target)(\\\\.data)?/?$" 1;
        "~*^/telemetry/dash/admin(/|\\\\.|$)" 1;
    }}
    map "$operator_path:$admin_gate" $operator_denied {{ volatile; default 0; "1:" 1; }}
    # Listed sync peers (the API's TRUSTED_SYNC_PEER_IPS) get an empty key on
    # GET and HEAD /contents/{{hash}}, which nginx does not count: upstream exempts
    # a peer that syncs from it on that route only.
    geo $sync_peer {{ default 0; {sync_peer_geo} }}
    map "$sync_peer:$request_method:$uri" $content_limit_key {{
        default $binary_remote_addr;
        "~^1:(GET|HEAD):(/content)?/contents/[^/]+/*$" "";
    }}
    geo $storage_trusted {{ default 0; {storage_geo} }}
    map $storage_trusted $storage_limit_key {{ 1 ""; default $binary_remote_addr; }}
    map "$storage_trusted:$request_method" $storage_write_key {{
        default $binary_remote_addr;
        "~^1:" "";
        "0:GET" "";
        "0:HEAD" "";
        "0:OPTIONS" "";
    }}
    map $storage_trusted $storage_trusted_key {{ 1 $binary_remote_addr; default ""; }}
    limit_req_zone $storage_write_key zone=storage_write:10m rate=30r/s;
    limit_req_zone $storage_trusted_key zone=storage_trusted:10m rate=1000r/s;
    # Requests with an empty key are not counted: worlds reads are not limited, while
    # writes and the admin routes (admin networks only) get 30 r/s per address.
    map "$request_method:$uri" $worlds_limit_key {{
        default $binary_remote_addr;
        "~^[^:]+:/worlds-content-server/(admin|gc|reprocess-ab)(/|$)" $binary_remote_addr;
        "~^(GET|HEAD|OPTIONS):" "";
    }}
    limit_req_zone $worlds_limit_key zone=worlds:10m rate=30r/s;
    limit_conn_zone $worlds_limit_key zone=worlds_uploads:10m;
    limit_req_zone $binary_remote_addr zone=read:10m rate={read_rate}r/s;
    limit_req_zone $binary_remote_addr zone=webhook:10m rate={WEBHOOK_RATE}r/s;
    limit_req_zone $content_limit_key zone=content:10m rate=100r/s;
    limit_req_zone $storage_limit_key zone=storage:10m rate=100r/s;
    limit_req_zone $binary_remote_addr zone=deploy:10m rate=5r/s;
    limit_req_status 429;
    limit_conn_zone $binary_remote_addr zone=deploy_uploads:10m;
    # An empty key is not counted: badge art reads share no upload cap.
    map $request_method $badge_asset_upload_key {{ PUT $binary_remote_addr; default ""; }}
    limit_conn_zone $badge_asset_upload_key zone=badge_asset_uploads:10m;
    limit_conn_zone $storage_write_key zone=storage_uploads:10m;
    limit_conn_status 429;
    proxy_http_version 1.1;
    proxy_read_timeout 600s;
    proxy_buffering off;
    proxy_set_header Host $http_host;
    proxy_set_header X-Forwarded-Host $http_host;
    proxy_set_header X-Forwarded-Proto $forwarded_scheme;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header CF-Connecting-IP $remote_addr;
    proxy_set_header True-Client-IP "";
    proxy_set_header Forwarded "";
    proxy_set_header X-Catalyst-Admin-Gate $admin_gate;
    proxy_set_header X-Dcl-Site-Error-Document $site_error_document;
    proxy_set_header x-original-path $original_path;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $connection_keepalive;
    {security_headers}
    add_header Access-Control-Allow-Origin $cors_fallback always;
    server {{
        listen 8080 default_server;
        server_name _;
        location = /_gateway/healthz {{ access_log off; return 200 "ok\\n"; }}
        location / {{ return 404; }}
    }}
    server {{
        listen 8080;
        server_name {domain_names};
        set $site_error_document "";
        if ($storage_raw_uri) {{ rewrite ^ /__gateway_storage_raw last; }}
        if ($ambiguous_path) {{ return 400; }}
        if ($gateway_uri) {{ rewrite ^ $gateway_uri; }}
        if ($internal_path) {{ return 404; }}
        if ($operator_denied) {{ return 403; }}
        client_max_body_size 1m;
        limit_req zone=read burst={read_burst} nodelay;
        {locations}
    }}
}}
"""


def render_scene_storage(cfg, mime):
    """Only scene storage on SCENE_STORAGE_PORT, and the health check on 8080.

    Independent of Host and of forwarded headers: every key and forwarded
    address is the TCP peer.
    """
    if not cfg["apis"]:
        raise ValueError("An API upstream is required")
    servers = "\n".join(f"server {host} resolve max_fails=2 fail_timeout=10s;" for host in cfg["apis"])
    too_large = json.dumps(STORAGE_TOO_LARGE, separators=(",", ":"))
    return f"""
worker_processes auto;
pid /tmp/gateway/nginx.pid;
error_log /dev/stderr warn;
events {{ worker_connections 1024; }}
http {{
    include {mime};
    server_tokens off;
{STORAGE_ACCESS_LOG}    client_body_temp_path /tmp/gateway/client;
    proxy_temp_path /tmp/gateway/proxy;
    fastcgi_temp_path /tmp/gateway/fastcgi;
    uwsgi_temp_path /tmp/gateway/uwsgi;
    scgi_temp_path /tmp/gateway/scgi;
    resolver {cfg["resolvers"]} valid=10s;
    resolver_timeout 5s;
    upstream apis {{ zone apis 64k; {servers} keepalive 32; }}
    # The scene SDK's storage paths, as sent: an encoded `/` or `?` in a key
    # reaches the service. Anything else is empty and answered 404.
    map $request_uri $scene_storage_path {{
        default "";
        "~*^{DOT_SEGMENT}" "";
        "~^{EMPTY_SEGMENT}" "";
        "~^/(values|players|env)([/?]|$)" $request_uri;
    }}
    map $request_method $scene_storage_write_key {{
        default $realip_remote_addr;
        GET "";
        HEAD "";
        OPTIONS "";
    }}
    limit_req_zone $realip_remote_addr zone=scene_storage:10m rate=100r/s;
    limit_req_zone $scene_storage_write_key zone=scene_storage_write:10m rate=30r/s;
    limit_conn_zone $realip_remote_addr zone=scene_storage_connections:10m;
    limit_conn_zone $scene_storage_write_key zone=scene_storage_uploads:10m;
    limit_conn_zone $server_name zone=scene_storage_total:1m;
    limit_req_status 429;
    limit_conn_status 429;
    proxy_http_version 1.1;
    # Answers stream to the client; only request bodies use /tmp.
    proxy_buffering off;
    proxy_max_temp_file_size 0;
    server {{
        listen 8080 default_server;
        server_name _;
        location = /_gateway/healthz {{ access_log off; return 200 "ok\\n"; }}
        location / {{ return 404; }}
    }}
    server {{
        listen {SCENE_STORAGE_PORT} default_server;
        server_name _;
        client_header_timeout 10s;
        client_body_timeout 10s;
        keepalive_timeout 15s;
        send_timeout 10s;
        if ($scene_storage_path = "") {{ return 404; }}
        location / {{
            limit_req zone=scene_storage burst=400 nodelay;
            limit_req zone=scene_storage_write burst=60 nodelay;
            limit_conn scene_storage_connections {SCENE_STORAGE_CONNECTIONS_PER_ADDRESS};
            limit_conn scene_storage_uploads {SCENE_STORAGE_UPLOADS_PER_ADDRESS};
            limit_conn scene_storage_total {SCENE_STORAGE_CONNECTIONS};
            client_max_body_size {STORAGE_BODY_CAP_BYTES};
            error_page 413 = @scene_storage_too_large;
            proxy_connect_timeout 5s;
            proxy_read_timeout 30s;
            proxy_set_header Host $proxy_host;
            proxy_set_header X-Forwarded-Host "";
            proxy_set_header X-Forwarded-Proto http;
            proxy_set_header X-Forwarded-For $realip_remote_addr;
            proxy_set_header X-Real-IP $realip_remote_addr;
            proxy_set_header CF-Connecting-IP $realip_remote_addr;
            proxy_set_header True-Client-IP "";
            proxy_set_header Forwarded "";
            proxy_set_header X-Catalyst-Admin-Gate "";
            proxy_set_header X-Dcl-Site-Error-Document "";
            proxy_set_header x-original-path $request_uri;
            proxy_set_header Upgrade "";
            proxy_set_header Connection "";
            proxy_pass http://apis/world-storage$scene_storage_path;
        }}
        location @scene_storage_too_large {{
            default_type application/json;
            add_header X-Content-Type-Options nosniff always;
            return 413 '{too_large}';
        }}
    }}
}}
"""


def check_table(table):
    # Without this alias row, render() would emit no camera reel upload locations.
    if not any(row["key"] == CAMERA_REEL_ALIAS for row in table["aliases"]):
        raise ValueError(f"root-aliases.nix has no {CAMERA_REEL_ALIAS} alias")


def primary_warning(cfg):
    """What to tell the operator when several API servers are named and no primary is.

    One name that resolves to several processes looks like one server here, so the
    absence of a warning does not prove the node runs one API process.
    """
    if len(cfg["apis"]) > 1 and not cfg["primary"] and cfg.get("mode") != SCENE_STORAGE_MODE:
        return ("warning: GATEWAY_APIS_UPSTREAMS names several servers and GATEWAY_PRIMARY_UPSTREAMS "
                "is unset: /ws, the connector sockets and /cast-presenter-service are spread over "
                "them, and only the primary serve process answers those routes")
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--table", required=True, type=Path)
    parser.add_argument("--nginx", required=True)
    parser.add_argument("--mime", required=True)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    try:
        table = json.loads(args.table.read_text())
        check_table(table)
        cfg = settings(os.environ)
        text = render(table, cfg, args.mime)
    except ValueError as error:
        parser.error(str(error))
    warning = primary_warning(cfg)
    if warning:
        print(warning, file=sys.stderr, flush=True)
    folder = Path("/tmp/gateway")
    folder.mkdir(mode=0o700, exist_ok=True)
    conf = folder / "nginx.conf"
    conf.write_text(text)
    command = [args.nginx, "-p", str(folder), "-c", str(conf)]
    subprocess.run([*command, "-t"], check=True)
    if not args.check:
        os.execv(args.nginx, [*command, "-g", "daemon off;"])


if __name__ == "__main__":
    main()
