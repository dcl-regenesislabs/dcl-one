#!/usr/bin/env python3
"""Test the built gateway on an isolated Docker network, without application data."""
import argparse
import base64
import contextlib
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import http.client
import json
import os
import re
import select
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import uuid
from urllib.parse import parse_qs, urlsplit


class Upstream(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        # Model replica-local Engine.IO sessions across separate HTTP connections.
        target = urlsplit(self.path)
        if target.path in ("/missing-document", "/v1/missing-document", "/content/missing-document",
                           "/missing-resource", "/errors/404.html"):
            product = self.server.product
            status, mime, body = 404, "text/plain", b"Not found"
            if product == "sites" and target.path == "/errors/404.html":
                status, mime, body = 200, "text/html", b"<h1>Page not found</h1>"
            elif product == "apis" and target.path == "/missing-resource":
                mime, body = "application/json", b'{"error":"resource missing"}'
            elif product == "apis" and self.headers.get("X-Dcl-Site-Error-Document") == "1":
                mime, body = "text/html", b"<h1>Page not found</h1>"
            self.send_response(status)
            if product == "apis" and target.path != "/missing-resource":
                self.send_header("Vary", "X-Dcl-Site-Error-Document, Sec-Fetch-Mode, Sec-Fetch-Dest")
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)
            return
        if target.path == "/auth-api/socket.io/":
            query = parse_qs(target.query)
            sid = socket.gethostname()
            if query.get("sid", [sid]) != [sid]:
                self.send_error(400, "Unknown session")
                return
            if query.get("transport") == ["polling"]:
                body = b"6" if "sid" in query else b"0" + json.dumps({"sid": sid}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
        if self.headers.get("Upgrade", "").lower() == "websocket":
            key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            self.send_response(101)
            # Which replica took the socket.
            self.send_header("X-Fixture-Replica", socket.gethostname())
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
            self.end_headers()
            head = self.rfile.read(2)
            length = head[1] & 127
            mask = self.rfile.read(4)
            payload = self.rfile.read(length)
            payload = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
            self.wfile.write(bytes([0x81, len(payload)]) + payload)
            self.wfile.flush()
            self.close_connection = True
            return
        self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path in ("/content/contents/test", "/worlds-content-server/contents/test",
                         "/ipfs/test", "/ab-cdn/content/contents/test"):
            # The headers content_file_headers() sends beside X-Accel-Redirect.
            self.send_response(200)
            self.send_header("X-Accel-Redirect", "/__protected_storage/0a/blob")
            self.send_header("Content-Type", "image/png")
            self.send_header("ETag", '"gateway-fixture"')
            self.send_header("Access-Control-Expose-Headers", "ETag, Content-Range, Accept-Ranges, Content-Length")
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Cache-Control", "public,max-age=31536000,s-maxage=31536000,immutable")
            self.send_header("Content-Security-Policy", "sandbox")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = json.dumps({"upstream": self.server.product, "path": self.path,
                           "headers": {key.lower(): value for key, value in self.headers.items()}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_HEAD = do_POST = do_PUT = do_GET


def serve():
    for port, product in [(8081, "apis"), (8082, "sites")]:
        server = ThreadingHTTPServer(("0.0.0.0", port), Upstream)
        server.product = product
        threading.Thread(target=server.serve_forever, daemon=True).start()
    threading.Event().wait()


def request(host, path, *, vhost="example.test", headers=None, method="GET", body=None,
            include_headers=False, port=8080):
    # Stay below the real production rate budget, even when testing all aliases.
    time.sleep(0.04)
    conn = http.client.HTTPConnection(host, port, timeout=10)
    conn.request(method, path, body=body, headers={"Host": vhost, **(headers or {})})
    response = conn.getresponse()
    result = response.status, response.read()
    if include_headers:
        # Every value of a header, so a duplicate shows.
        collected = {}
        for key, value in response.getheaders():
            collected.setdefault(key.lower(), []).append(value)
        result += (collected,)
    conn.close()
    return result


def websocket(host, path, vhost="example.test"):
    """Opens a socket, checks its echo and answers the fixture replica that took it."""
    with socket.create_connection((host, 8080), timeout=10) as conn:
        conn.sendall((f"GET {path} HTTP/1.1\r\nHost: {vhost}\r\nUpgrade: websocket\r\n"
                      "Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                      "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").encode())
        received = b""
        while b"\r\n\r\n" not in received:
            received += conn.recv(4096)
        assert b" 101 " in received and b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo=" in received, received
        message, mask = b"gateway-echo", b"test"
        conn.sendall(bytes([0x81, 0x80 | len(message)]) + mask
                     + bytes(byte ^ mask[i % 4] for i, byte in enumerate(message)))
        stream = conn.makefile("rb")
        assert stream.read(2) == bytes([0x81, len(message)])
        assert stream.read(len(message)) == message
    replica = re.search(rb"(?im)^x-fixture-replica:\s*(\S+)", received)
    return replica.group(1).decode() if replica else None


def check_socket_affinity(host):
    path = "/auth-api/socket.io/?EIO=4&transport="
    status, packet = request(host, path + "polling")
    assert status == 200 and packet.startswith(b"0"), (status, packet)
    session = "&sid=" + json.loads(packet[1:])["sid"]
    for _ in range(3):
        assert request(host, path + "polling" + session) == (200, b"6")
    websocket(host, path + "websocket" + session)
    # The Social sockets of one client address reach one replica, on both hosts. Round
    # robin over the two fixture replicas would alternate.
    replicas = {websocket(host, path, vhost)
                for path, vhost in [("/social-rpc", "example.test"),
                                    ("/social-rpc/v1/stream", "example.test"),
                                    ("/", "rpc-social-service-ea.example.test"),
                                    ("/v1/stream", "rpc-social-service-ea.example.test")]
                for _ in range(4)}
    assert len(replicas) == 1 and None not in replicas, replicas
    # The primary's routes reach the one process GATEWAY_PRIMARY_UPSTREAMS names, while
    # another path's sockets alternate between the two replicas.
    pinned = {websocket(host, path, vhost)
              for path, vhost in [("/ws", "example.test"),
                                  ("/archipelago-ea-ws-connector/ws", "example.test"),
                                  ("/archipelago-ea-stats/ws", "example.test"),
                                  ("/ws", "archipelago-ea-ws-connector.example.test"),
                                  ("/cast-presenter-service/rooms", "example.test")]
              for _ in range(4)}
    assert len(pinned) == 1 and None not in pinned, pinned
    spread = {websocket(host, "/comms-gatekeeper/ws") for _ in range(8)}
    assert len(spread) == 2, spread


def wait_ready(host, path="/_gateway/healthz"):
    deadline = time.monotonic() + 20
    delay = .1
    while True:
        try:
            if request(host, path)[0] == 200:
                return
        except OSError:
            pass
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        time.sleep(min(delay, remaining))
        delay = min(delay * 2, 2)
    raise AssertionError(f"{host} did not become ready")


def check_scene_storage(host):
    """GATEWAY_MODE=scene-storage: the storage paths on 8081 as sent, the health check on 8080."""
    import gateway
    spoofed = {"X-Forwarded-For": "198.51.100.7", "X-Real-IP": "198.51.100.7", "True-Client-IP": "198.51.100.7",
               "CF-Connecting-IP": "198.51.100.7", "Forwarded": "for=198.51.100.7",
               "X-Forwarded-Host": "attacker.invalid", "X-Forwarded-Proto": "https"}
    # An absolute-form target is routed on its path; `..%2f` and `%252e` are key text.
    for target in ["/values/a%2Fb%3Fc?x=1", "/players/0xa/values/k", "/env/KEY", "/values", "/players", "/env",
                   "/values?prefix=a&limit=100", "/values/..%2fenv", "/values/%252e%252e/k",
                   "http://attacker.invalid/values/k?x=1"]:
        path = re.sub(r"^http://[^/]+", "", target)
        status, body = request(host, target, vhost="attacker.invalid", headers=spoofed, port=8081)
        assert status == 200, ("scene storage", target, status, body)
        data = json.loads(body)
        assert (data["upstream"], data["path"]) == ("apis", "/world-storage" + path), (target, data)
        sent = data["headers"]
        assert sent["x-original-path"] == path, (target, sent)
        assert sent["x-real-ip"] == sent["x-forwarded-for"] == sent["cf-connecting-ip"] != "198.51.100.7", sent
        assert (sent["host"], sent["x-forwarded-proto"]) == ("apis", "http"), sent
        for name in ("true-client-ip", "forwarded", "x-forwarded-host", "x-catalyst-admin-gate"):
            assert name not in sent, (name, sent)
    for path in ["/", "/about", "/_gateway/healthz", "/world-storage/values/k", "/usage/world",
                 "/values/../env", "/values/%2e%2E/env", "//values", "/values//k", "/valuesx", "/Values/k",
                 "/values%2fk", "/usage", "/exports/w", "/collaborator/w", "/values/.%2E/env", "/values/%2e./env",
                 "/values/.%2e", "/values/k/%2E%2e?x=1", "http://attacker.invalid/usage/w",
                 "http://attacker.invalid/values/.%2E/env", "http://attacker.invalid//values"]:
        result = request(host, path, port=8081)
        assert result[0] == 404, ("scene storage", path, result)
    assert request(host, "/values/k")[0] == 404
    too_large = gateway.STORAGE_BODY_CAP_BYTES + 1
    for body in [b"x" * too_large, iter([b"x" * too_large])]:
        status, answer = request(host, "/values/k", method="PUT", body=body, port=8081)
        assert (status, json.loads(answer)) == (413, gateway.STORAGE_TOO_LARGE), (status, answer)
    # Production limits: 4 writes in flight, then 16 requests in progress, per address.
    with held(host, "PUT", gateway.SCENE_STORAGE_UPLOADS_PER_ADDRESS):
        assert request(host, "/values/k", method="PUT", body=b"{}", port=8081)[0] == 429
        assert request(host, "/values/k", port=8081)[0] == 200
    admitted(host, "PUT")
    with held(host, "GET", gateway.SCENE_STORAGE_CONNECTIONS_PER_ADDRESS):
        assert request(host, "/values/k", port=8081)[0] == 429
    admitted(host, "GET")
    print("Scene storage mode forwards only the storage paths, as sent, with the peer as the client, "
          "and caps writes in flight and requests in progress per address.", flush=True)


@contextlib.contextmanager
def held(host, method, count):
    """Requests whose body never arrives: each keeps its connection slot until closed."""
    connections = []
    try:
        for _ in range(count):
            conn = socket.create_connection((host, 8081), timeout=10)
            connections.append(conn)
            conn.sendall(f"{method} /values/held HTTP/1.1\r\nHost: example.test\r\nContent-Length: 2\r\n\r\n".encode())
        time.sleep(0.5)
        assert not select.select(connections, [], [], 0)[0], ("held requests were answered", method, count)
        yield
    finally:
        for conn in connections:
            conn.close()


def admitted(host, method):
    # A closed held request frees its slot once nginx sees the close.
    for _ in range(20):
        status = request(host, "/values/k", method=method, body=b"{}" if method == "PUT" else None, port=8081)[0]
        if status == 200:
            return
        time.sleep(0.1)
    raise AssertionError(("slots not released", host, method, status))


def check_scene_storage_limits(rate, total):
    """Scene storage rates and the server-wide cap, on fixtures with shrunk budgets."""
    # Writes: burst 1. They also spend the shared budget (burst 5); a refused write does not.
    writes = [request(rate, "/values/k", method="PUT", body=b"{}", port=8081)[0] for _ in range(4)]
    assert_budget(writes, 2)
    statuses = [request(rate, "/values/k", port=8081)[0] for _ in range(8)]
    assert_budget(statuses, 6 - writes.count(200))
    # Two requests in progress on the server, from an address far below its own cap.
    with held(total, "GET", 2):
        assert request(total, "/values/k", port=8081)[0] == 429
    admitted(total, "GET")
    print("Scene storage request rate, write rate and server-wide cap passed.", flush=True)


def assert_budget(statuses, capacity):
    # The exact last admitted slot can vary at a worker/timer boundary.
    # Still require a useful initial allowance, its ceiling, and sustained 429s.
    admitted = statuses.count(200)
    assert capacity - 1 <= admitted <= capacity, statuses
    assert statuses == [200] * admitted + [429] * (len(statuses) - admitted), statuses


def client(args):
    table = json.loads(Path(args.table).read_text())
    (public, admitted, untrusted, trusted, accel, storage_trusted, late, rate_public, rate_trusted,
     rate_untrusted, rate_admitted, scene_storage, rate_scene_storage, rate_scene_storage_total,
     accel_direct) = args.targets
    for host in args.targets:
        wait_ready(host)

    navigation = {"Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document"}
    status, body, headers = request(public, "/missing-document?from=sites", headers=navigation, include_headers=True)
    assert (status, body) == (404, b"<h1>Page not found</h1>"), (status, body)
    assert "Sec-Fetch-Dest" in headers["vary"][0], headers
    assert request(public, "/missing-document", headers=navigation, method="HEAD") == (404, b"")
    assert request(public, "/missing-resource", headers=navigation) == (404, b'{"error":"resource missing"}')
    for path, host, method, headers in [
        ("/missing-document", "example.test", "GET", {}),
        ("/missing-document", "example.test", "GET", {"X-Dcl-Site-Error-Document": "1"}),
        ("/missing-document", "example.test", "POST", navigation),
        ("/v1/missing-document", "example.test", "GET", navigation),
        ("/content/missing-document", "example.test", "GET", navigation),
        ("/missing-document", "peer.example.test", "GET", navigation),
    ]:
        assert request(public, path, vhost=host, method=method, headers=headers) == (404, b"Not found"), path

    for protected_gateway in (accel, accel_direct):
        # nginx's internal flag alone is insufficient after a host-alias rewrite.
        forged_accel = {"X-Accel-Redirect": "/__protected_storage/0a/blob"}
        for path in ["/peer/__protected_storage/0a/blob", "/worlds/__protected_storage/0a/blob",
                     "/peer/%5f%5fprotected_storage/0a/blob", "/worlds/x/../__protected_storage/0a/blob",
                     "//peer//__protected_storage/0a/blob"]:
            result = request(protected_gateway, path, vhost="gateway.example.test", headers=forged_accel)
            assert result[0] == 404, ("external storage alias", path, result)
        for vhost in ["example.test", "peer.example.test", "worlds.example.test", "gateway.example.test",
                      "worlds-content-server.example.test", "abcdn.example.test", "ipfs.example.test"]:
            result = request(protected_gateway, "/__protected_storage/0a/blob", vhost=vhost, headers=forged_accel)
            assert result[0] == 404, ("external storage path", vhost, result)
    print("Protected storage rejects direct and rewritten external requests, including forged X-Accel headers.", flush=True)

    def hit(path, product, *, host=public, vhost="example.test", target=None, headers=None, method="GET"):
        status, body = request(host, path, vhost=vhost, headers=headers, method=method)
        assert status == 200, (host, path, status, body)
        data = json.loads(body)
        assert data["upstream"] == product, (path, data)
        assert data["path"] == (target or path), (path, data)
        return data

    for path in ["/", "/play", "/play/engine/pkg/webgpu_build_bg.wasm", "/shop",
                 "/places", "/places.data", "/places/place/1,2", "/places/place/1,2.data",
                 "/places/world/sample.dcl.eth", "/places/world/sample.dcl.eth.data", "/_root.data", "/internal/auth-config",
                 "/internal/thirdweb-sign", "/api/screens/v1/play",
                 "/profile/alice", "/cast", "/press", "/press/", "/assets/example.js", "/avatar-preview/", "/assets/avatar-preview/pkg.0123456789abcdef/dcl_avatar_preview_bg.wasm", "/docs/index.md", "/download", "/download_success"]:
        hit(path, "sites")
    for path in ["/about", "/press-release", "/content/contents/blob", "/lambdas/profiles", "/api/status",
                 "/places/api/status", "/places/api/status.data", "/places/place?position=1,2",
                 "/places/place/?position=1,2", "/places/world/?name=sample.dcl.eth",
                 "/places/world?name=sample.dcl.eth", "/events/api/status",
                 "/events/assets/event-default.webp",
                 "/notifications/assets/credits/notification-icon.png",
                 "/notifications/assets/referral/referral-invited-user-accepted-icon.png",
                 "/notifications/assets/streaming/streaming-notification.png",
                 "/notifications/assets/email/hero-credits.png",
                 "/profile-images/alice", "/worlds-content-server/status", "/shop-api/v1/catalog"]:
        hit(path, "apis")
    for alias in table["aliases"]:
        method, path, target = alias["probe"]
        hit(path, "apis", method=method, target=target)
    hit("/events-notifier/forward", "apis", method="POST")
    hit("/place/1,2", "sites", vhost="places.example.test", target="/places/place/1,2")
    hit("/world/sample.dcl.eth", "sites", vhost="places.example.test", target="/places/world/sample.dcl.eth")
    hit("/place?position=1,2", "apis", vhost="places.example.test", target="/places/place?position=1,2")
    hit("/place/?position=1,2", "apis", vhost="places.example.test", target="/places/place/?position=1,2")
    hit("/world/?name=sample.dcl.eth", "apis", vhost="places.example.test", target="/places/world/?name=sample.dcl.eth")
    print("All root aliases and Sites/API route boundaries passed.", flush=True)

    for path in ["/metrics", "/metrics/", "/metrics/x.data", "/metrics.data",
                 "/METRICS/x.data", "/%6detrics", "/x/../metrics",
                 "/internal/pulse", "/internal/pulse/room-authority/v1", "/internal/pulse/x.data",
                 "/INTERNAL/PULSE/X.data", "//internal//pulse/x.data", "/internal%2fpulse/x.data",
                 "/internal/message-router", "/internal/message-router/token/v1",
                 "/INTERNAL/MESSAGE-ROUTER/token/v1", "//internal//message-router/token/v1",
                 "/__protected_storage/0a/blob"]:
        for host in (public, admitted):
            status, body = request(host, path)
            assert status == 404, (path, status, body)
    operator_paths = ["/admin", "/admin/", "/admin.data", "/Admin.data", "/ADMIN/jobs.data",
                      "/admin/api/jobs", "/%61dmin/api/jobs", "/x/../admin/api/jobs",
                      "/server", "/server.data", "/metabase/", "/metabase.data",
                      "/telemetry/dash/sql", "/telemetry/dash/sql.data",
                      "/telemetry/dash/flag.data", "/telemetry/dash/group/target.data",
                      "/telemetry/dash/admin.data", "/telemetry/dash/admin/users",
                      "/rpc/admin/rpc/config", "/v1/admin/names/approve-mana", "/credits/admin/flags",
                      "/market/v1/admin/audit", "/camera-reel/admin/images/1", "/scene-state/admin/scene/x/reset",
                      "/worlds-content-server/gc", "/worlds-content-server/reprocess-ab"]
    forged = {"X-Forwarded-For": "198.51.100.7", "X-Real-IP": "198.51.100.7",
              "CF-Connecting-IP": "203.0.113.88", "True-Client-IP": "203.0.113.88",
              "X-Catalyst-Admin-Gate": "admitted", "X-Forwarded-Proto": "https",
              "X-Forwarded-Host": "attacker.invalid", "x-original-path": "/admin/api/jobs"}
    for path in operator_paths:
        for host in (public, untrusted):
            assert request(host, path, headers=forged)[0] == 403, path
    hit("/admin/api/jobs", "apis", host=admitted)
    data = hit("/about?x=1%202", "apis", headers=forged)
    assert data["headers"]["x-original-path"] == "/about?x=1%202"
    assert data["headers"]["x-forwarded-host"] == "example.test"
    assert data["headers"]["x-forwarded-proto"] == "http"
    assert data["headers"]["x-forwarded-for"] != "198.51.100.7"
    assert data["headers"]["cf-connecting-ip"] == data["headers"]["x-forwarded-for"]
    assert "true-client-ip" not in data["headers"]
    assert "x-catalyst-admin-gate" not in data["headers"]
    data = hit("/admin/api/jobs", "apis", host=trusted, headers=forged)
    assert data["headers"]["x-forwarded-proto"] == "https"
    assert data["headers"]["x-forwarded-for"] == "198.51.100.7"
    assert data["headers"]["cf-connecting-ip"] == "198.51.100.7"
    assert "true-client-ip" not in data["headers"]
    assert data["headers"]["x-catalyst-admin-gate"] == "admitted"
    assert request(trusted, "/admin/api/jobs", headers={"X-Forwarded-For": "198.51.100.7, 203.0.113.8"})[0] == 403
    print("Internal paths, admin CIDRs, normalized paths and forwarded-header trust passed.", flush=True)

    hit("/about", "apis", vhost="peer.example.test")
    hit("/comms-gatekeeper/scene-admin", "apis", vhost="worlds-content-server.example.test")
    hit("/cast-presenter-service/presentations/p/slides/s.png", "apis", vhost="realm-provider-ea.example.test")
    hit("/peer/about?x=1", "apis", vhost="gateway.example.test", target="/about?x=1")
    data = hit("/comms-gatekeeper/get-scene-adapter", "apis", vhost="gateway.example.test")
    assert data["headers"]["x-original-path"] == "/get-scene-adapter"
    hit("/v1/catalog", "apis", vhost="marketplace-api.example.test", target="/marketplace-api/v1/catalog")
    hit("/", "sites", vhost="market.example.test", target="/shop/")
    for path, vhost in [("/values/k", "storage.example.test"), ("/storage/values/k", "gateway.example.test")]:
        data = hit(path, "apis", vhost=vhost, target="/world-storage/values/k")
        assert data["headers"]["x-original-path"] == "/values/k", (vhost, data)
    hit("/world-storage/values/k", "apis", vhost="storage.example.test")
    hit("/world-storage/values/key.data", "apis")
    hit("/values/key.data", "apis", vhost="storage.example.test", target="/world-storage/values/key.data")
    hit("/world-storage/values/k", "apis", host=storage_trusted)
    data = hit("/get-scene-adapter", "apis", vhost="comms-gatekeeper-local.example.test",
        target="/comms-gatekeeper/get-scene-adapter")
    assert data["headers"]["x-original-path"] == "/get-scene-adapter"
    for vhost in ["example.test", "foo.example.test", "gateway.example.test"]:
        for path in ["/a%3Fb", "/peer/a%3fb?x=1"]:
            result = request(public, path, vhost=vhost)
            assert result[0] == 400, ("ambiguous path", vhost, path, result)
    hit("/about?x=a%3Fb", "apis")
    # Encoded `/` and `?` in a storage key reach the service as sent.
    for path, vhost, target, original in [
        ("/values/a%2Fb%3Fc?x=1", "storage.example.test", "/world-storage/values/a%2Fb%3Fc?x=1",
         "/values/a%2Fb%3Fc?x=1"),
        ("/players/0xa/values/k%2F1%3F2", "world-storage.example.test",
         "/world-storage/players/0xa/values/k%2F1%3F2", "/players/0xa/values/k%2F1%3F2"),
        ("/storage/values/a%2Fb", "gateway.example.test", "/world-storage/values/a%2Fb", "/values/a%2Fb"),
        ("/world-storage/values/a%2Fb%3Fc", "example.test", None, "/world-storage/values/a%2Fb%3Fc"),
    ]:
        data = hit(path, "apis", vhost=vhost, target=target)
        assert data["headers"]["x-original-path"] == original, (vhost, path, data)
    assert request(public, "/__gateway_storage_raw", vhost="example.test")[0] == 404
    import gateway
    too_large = gateway.STORAGE_BODY_CAP_BYTES + 1
    for path, vhost, body in [
        ("/world-storage/values/k", "example.test", b"x" * too_large),
        ("/values/a%2Fb", "storage.example.test", b"x" * too_large),
        # No Content-Length: http.client sends an iterable body chunked.
        ("/world-storage/values/k", "example.test", iter([b"x" * too_large])),
    ]:
        status, answer = request(public, path, vhost=vhost, method="PUT", body=body)
        assert (status, json.loads(answer)) == (413, gateway.STORAGE_TOO_LARGE), (path, vhost, status, answer)
    check_scene_storage(scene_storage)
    check_scene_storage_limits(rate_scene_storage, rate_scene_storage_total)
    for path, host in [("/", "admin.example.test"), ("/admin/api/jobs", "gateway.example.test")]:
        assert request(public, path, vhost=host, headers=forged)[0] == 403
    for path, host in [("/pulse/x.data", "internal.example.test"),
                       ("/internal/pulse/x.data", "gateway.example.test"),
                       ("/", "metrics.example.test")]:
        assert request(public, path, vhost=host)[0] == 404
    assert request(public, "/", vhost="attacker.invalid")[0] == 404
    assert request(public, "/", vhost="admin.extra.example.test")[0] == 404
    check_socket_affinity(public)
    for path in ["/ws", "/social-rpc", "/rpc/mainnet"]:
        websocket(public, path)
    for protected_gateway in (accel, accel_direct):
        for path, vhost in [
            ("/content/contents/test", "example.test"),
            ("/content/contents/test", "peer.example.test"),
            ("/content/contents/test", "worlds.example.test"),
            ("/peer/content/contents/test", "gateway.example.test"),
            ("/worlds/content/contents/test", "gateway.example.test"),
            ("/contents/test", "worlds-content-server.example.test"),
            ("/test", "ipfs.example.test"),
            ("/content/contents/test", "abcdn.example.test"),
            ("/abcdn/content/contents/test", "gateway.example.test"),
        ]:
            status, body, headers = request(protected_gateway, path, vhost=vhost, include_headers=True)
            assert (status, body) == (200, b"authorized-blob"), (vhost, path, status, body)
            # One value each: the app's Cache-Control, Content-Type and expose list reach
            # the client as upstream sends them, and nginx adds no second copy.
            for key, value in {"x-content-type-options": "nosniff",
                               "referrer-policy": "strict-origin-when-cross-origin",
                               "cross-origin-opener-policy": "same-origin",
                               "access-control-allow-origin": "*", "etag": '"gateway-fixture"',
                               "content-security-policy": "sandbox",
                               "content-type": "image/png", "accept-ranges": "bytes",
                               "cache-control": "public,max-age=31536000,s-maxage=31536000,immutable",
                               "access-control-expose-headers":
                                   "ETag, Content-Range, Accept-Ranges, Content-Length"}.items():
                assert headers.get(key) == [value], (vhost, path, key, headers)
            # A Range the app does not support reaches nginx as a whole-file GET; upstream
            # answers it with the whole file, not nginx's multipart 206 or HTML 416.
            for byte_range in ["bytes=0-1,3-4", "bytes=-"]:
                ranged = request(protected_gateway, path, vhost=vhost, headers={"Range": byte_range})
                assert ranged == (200, b"authorized-blob"), (vhost, path, byte_range, ranged)
    assert request(public, "/about", method="POST", body=b"x" * (1024 * 1024 + 1))[0] == 413
    deployed = request(public, "/entities", vhost="worlds-content-server.example.test", method="POST",
                       body=b"x" * (1024 * 1024 + 1))
    assert deployed[0] == 200, ("worlds deploy body cap", deployed)
    assert json.loads(deployed[1])["path"] == "/worlds-content-server/entities", deployed
    for path in ["/world/w.dcl.eth/settings", "/worlds-content-server/world/w.dcl.eth/settings"]:
        updated = request(public, path, vhost="worlds-content-server.example.test" if path.startswith("/world/")
                          else "example.test", method="PUT", body=b"x" * (1024 * 1024 + 1))
        assert updated[0] == 200, ("worlds settings body cap", path, updated)
    wait_ready(late, "/about")
    hit("/about", "apis", host=late)
    print("Host aliases, signed paths, WebSocket echo, authorized file delivery and body caps passed.", flush=True)
    print("Gateway starts without upstreams and resolves them when they become available.", flush=True)

    # These two fixtures use the production maps/geo/locations, with a
    # one-minute refill and small bursts. No CI throughput assumption.
    for target, expected in [(rate_public, 3), (rate_trusted, 6)]:
        statuses = [request(target, "/world-storage/values/k")[0] for _ in range(8)]
        assert_budget(statuses, expected)
    # Fresh forwarded client address isolates the write bucket. The real geo
    # sees the sanitized client IP, not the immediate trusted proxy address.
    statuses = [request(rate_public, "/world-storage/values/k", method="PUT", body=b"{}",
                        headers={"X-Forwarded-For": "198.51.100.77"})[0] for _ in range(4)]
    assert_budget(statuses, 2)
    statuses = [request(rate_untrusted, "/world-storage/values/key.data",
                        headers={"X-Forwarded-For": f"198.51.100.{i + 1}"})[0] for i in range(8)]
    assert_budget(statuses, 3)
    print("Real-nginx storage read, write and trusted ceilings passed.", flush=True)
    # Worlds reads are not limited on either mount; writes keep a budget,
    # and a non-worlds read still has the server-wide one.
    for i, (path, vhost) in enumerate([("/worlds-content-server/status", "example.test"),
                                       ("/world/w.dcl.eth/about", "worlds.example.test"),
                                       ("/status", "worlds-content-server.example.test")]):
        statuses = [request(rate_public, path, vhost=vhost,
                            headers={"X-Forwarded-For": f"198.51.100.{81 + i}"})[0] for _ in range(8)]
        assert statuses == [200] * 8, ("worlds read", path, vhost, statuses)
    for i, (method, path) in enumerate([("PUT", "/worlds-content-server/world/w.dcl.eth/permissions/deployment/0xa"),
                                        ("GET", "/about")]):
        statuses = [request(rate_public, path, method=method, body=b"{}" if method == "PUT" else None,
                            headers={"X-Forwarded-For": f"198.51.100.{91 + i}"})[0] for _ in range(6)]
        assert_budget(statuses, 3)
    # Worlds admin calls are operator paths: a public client is refused before any budget.
    statuses = [request(rate_public, "/worlds-content-server/admin/worlds",
                        headers={"X-Forwarded-For": "198.51.100.99"})[0] for _ in range(6)]
    assert statuses == [403] * 6, ("worlds admin", statuses)
    # From an admin network they keep the read budget.
    for i, (method, path) in enumerate([("GET", "/worlds-content-server/admin/worlds"),
                                        ("POST", "/worlds-content-server/gc")]):
        statuses = [request(rate_admitted, path, method=method, body=b"{}" if method == "POST" else None,
                            headers={"X-Forwarded-For": f"198.51.100.{101 + i}"})[0] for _ in range(6)]
        assert_budget(statuses, 3)
    print("Real-nginx worlds reads are unlimited; worlds writes, other reads and admitted admin calls keep budgets; "
          "public admin calls are gated.", flush=True)


def rate_fixture(args):
    """Keep production routing and identity logic; shrink only test budgets."""
    import gateway
    wrapper = Path(args.rate_fixture).read_text()
    nginx = re.search(r"--nginx ([^ \"']+)", wrapper)[1]
    mime = re.search(r"--mime ([^ \"']+)", wrapper)[1]
    cfg = gateway.settings(os.environ)
    text = gateway.render(json.loads(Path(args.table).read_text()), cfg, mime)
    if cfg["mode"] == gateway.SCENE_STORAGE_MODE and args.shrink == "total":
        zones = []
        text, n = re.subn(r"limit_conn scene_storage_total [0-9]+;", "limit_conn scene_storage_total 2;", text)
        assert n == 1, n
    elif cfg["mode"] == gateway.SCENE_STORAGE_MODE:
        zones = [("scene_storage", 5), ("scene_storage_write", 1)]
    else:
        zones = [("storage", 2), ("storage_write", 1), ("storage_trusted", 5), ("read", 2), ("worlds", 2)]
    for zone, burst in zones:
        text, n = re.subn(rf"(zone={zone}:10m rate=)[0-9]+r/s", r"\g<1>1r/m", text)
        assert n == 1, (zone, n)
        text, n = re.subn(rf"(limit_req zone={zone} burst=)[0-9]+", rf"\g<1>{burst}", text)
        assert n, zone
    folder = Path("/tmp/gateway")
    folder.mkdir(mode=0o700, exist_ok=True)
    conf = folder / "nginx.conf"
    conf.write_text(text)
    subprocess.run([nginx, "-p", str(folder), "-c", str(conf), "-t"], check=True)
    os.execv(nginx, [nginx, "-p", str(folder), "-c", str(conf), "-g", "daemon off;"])


def docker(*args, check=True):
    return subprocess.run(["docker", *args], check=check, text=True, capture_output=True, timeout=120)


def smoke(args):
    image = args.image
    info = json.loads(docker("image", "inspect", image).stdout)[0]
    assert info["Os"] == "linux" and info["Architecture"] == args.arch, info
    assert info["Config"]["User"] == "1000:1000"
    assert info["Config"]["Labels"]["org.opencontainers.image.revision"] == args.revision
    table = str(Path(info["Config"]["Entrypoint"][0]).parents[1] / "share/gateway/routes.json")
    token = "gateway-smoke-" + uuid.uuid4().hex[:10]
    network, fixture = token, token + "-upstreams"
    containers = []
    logs = Path(".cache/gateway-smoke")
    logs.mkdir(parents=True, exist_ok=True)
    source = Path(__file__).resolve().parent
    common = ["--network", network, "--read-only", "--cap-drop", "ALL",
              "--security-opt", "no-new-privileges", "--tmpfs", "/tmp:rw,nosuid,size=128m"]
    docker("network", "create", "--internal", network)
    try:
        with tempfile.TemporaryDirectory(prefix="gateway-fixture-") as temporary:
            storage = Path(temporary)
            storage.chmod(0o755)
            (storage / "contents/0a").mkdir(parents=True)
            (storage / "contents/0a/blob").write_bytes(b"authorized-blob")
            replica_dns = token + "-api-pool"
            for replica in (fixture, token + "-second-api"):
                containers.append(replica)
                docker("run", "-d", "--name", replica, *common, "--network-alias", replica_dns,
                       "-v", f"{source}:/test:ro", "--entrypoint", "python3", image, "/test/smoke.py", "--serve")
            fixture_ip = json.loads(docker("inspect", fixture).stdout)[0]["NetworkSettings"]["Networks"][network]["IPAddress"]
            cases = [
                ("public", {"GATEWAY_APIS_UPSTREAMS": replica_dns + ":8081",
                            "GATEWAY_PRIMARY_UPSTREAMS": token + "-second-api:8081"}),
                ("admitted", {"GATEWAY_ADMIN_CIDRS": fixture_ip + "/32"}),
                ("untrusted", {"GATEWAY_ADMIN_CIDRS": "198.51.100.7/32"}),
                ("trusted", {"GATEWAY_ADMIN_CIDRS": "198.51.100.7/32",
                             "GATEWAY_TRUSTED_PROXY_CIDRS": fixture_ip + "/32"}),
                ("accel", {"GATEWAY_STORAGE_ROOT": "/content"}),
                ("storage", {"GATEWAY_STORAGE_TRUSTED_CIDRS": fixture_ip + "/32"}),
                ("late", {"GATEWAY_APIS_UPSTREAMS": token + "-late-upstreams:8081",
                          "GATEWAY_SITES_UPSTREAMS": token + "-late-upstreams:8082"}),
                ("rate-public", {"GATEWAY_TRUSTED_PROXY_CIDRS": fixture_ip + "/32"}),
                ("rate-trusted", {"GATEWAY_STORAGE_TRUSTED_CIDRS": fixture_ip + "/32"}),
                ("rate-untrusted", {"GATEWAY_STORAGE_TRUSTED_CIDRS": "198.51.100.0/24"}),
                ("rate-admitted", {"GATEWAY_TRUSTED_PROXY_CIDRS": fixture_ip + "/32",
                                   "GATEWAY_ADMIN_CIDRS": "198.51.100.0/24"}),
                ("scene-storage", {"GATEWAY_MODE": "scene-storage",
                                   "GATEWAY_TRUSTED_PROXY_CIDRS": fixture_ip + "/32"}),
                ("rate-scene-storage", {"GATEWAY_MODE": "scene-storage"}),
                ("rate-scene-storage-total", {"GATEWAY_MODE": "scene-storage"}),
                ("accel-direct", {"GATEWAY_CONTENT_DIR": "/shared/content"}),
            ]
            targets = []
            for name, extra in cases:
                container = token + "-" + name
                targets.append(container)
                containers.append(container)
                env = {"GATEWAY_DOMAIN": "example.test", "GATEWAY_APIS_UPSTREAMS": fixture + ":8081",
                       "GATEWAY_SITES_UPSTREAMS": fixture + ":8082", **extra}
                env_args = [item for key, value in env.items() for item in ("-e", f"{key}={value}")]
                if name.startswith("rate-"):
                    docker("run", "-d", "--name", container, *common, *env_args,
                           "-v", f"{source}:/test:ro", "--entrypoint", "python3", image,
                           "/test/smoke.py", "--rate-fixture", info["Config"]["Entrypoint"][0], "--table", table,
                           "--shrink", "total" if name.endswith("-total") else "rates")
                else:
                    docker("run", "-d", "--name", container, *common, *env_args, "-v", f"{storage}:/content:ro",
                           "-v", f"{storage / 'contents'}:/shared/content:ro", image)
            docker("exec", fixture, "python3", "/test/smoke.py", "--unresolved", targets[6])
            late_fixture = token + "-late-upstreams"
            containers.append(late_fixture)
            docker("run", "-d", "--name", late_fixture, *common, "-v", f"{source}:/test:ro",
                   "--entrypoint", "python3", image, "/test/smoke.py", "--serve")
            result = docker("exec", fixture, "python3", "/test/smoke.py", "--client",
                            "--table", table, "--targets", *targets, check=False)
            (logs / f"{token}-probes.log").write_text(result.stdout + result.stderr)
            print(result.stdout, end="")
            if result.returncode:
                raise AssertionError(result.stderr)
            print(f"Gateway image smoke passed: linux/{args.arch}, revision {args.revision}")
    finally:
        for container in reversed(containers):
            result = docker("logs", container, check=False)
            (logs / f"{container}.log").write_text(result.stdout + result.stderr)
            docker("rm", "-f", container, check=False)
        docker("network", "rm", network, check=False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serve", action="store_true")
    parser.add_argument("--client", action="store_true")
    parser.add_argument("--unresolved")
    parser.add_argument("--table")
    parser.add_argument("--targets", nargs=15)
    parser.add_argument("--rate-fixture")
    parser.add_argument("--shrink", choices=("rates", "total"), default="rates")
    parser.add_argument("--image", default="foundation-gateway:nix")
    parser.add_argument("--revision")
    parser.add_argument("--arch", choices=("amd64", "arm64"))
    args = parser.parse_args()
    if args.rate_fixture:
        rate_fixture(args)
    elif args.serve:
        serve()
    elif args.client:
        client(args)
    elif args.unresolved:
        wait_ready(args.unresolved)
        assert request(args.unresolved, "/about")[0] == 502
    else:
        if not args.revision or not args.arch:
            parser.error("--revision and --arch are required")
        smoke(args)
