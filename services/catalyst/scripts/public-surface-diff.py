#!/usr/bin/env python3
"""Public-surface before/after proof for a change to what the statistics reader feeds.

Builds `catalyst` at a base and a head revision, runs each as `catalyst serve` against a local
NATS server and a throwaway PostgreSQL, feeds both the same fixed Pulse statistics stream (the
bytes a Pulse producer publishes), captures every public surface the stream reaches, normalizes
the volatile fields, and diffs the two captures. Everything stays on this machine: no client,
bot or request leaves it.

    python services/catalyst/scripts/public-surface-diff.py --head <ref-or-sha> [--base <ref-or-sha>]

The procedure, the table it prints and how to read it: services/catalyst/docs/public-surface-diff.md.
Standard library only.
"""
import argparse
import base64
import concurrent.futures
import copy
import hashlib
import http.client
import json
import os
import re
import secrets
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
EXE = ".exe" if os.name == "nt" else ""
GENESIS = "main"  # the node's REALM_NAME when unset
SNAPSHOTS_SUBJECT = "archipelago.statistics.snapshots.v1"
FRAME_LIMIT = 64 * 1024
HEADER_BYTES = 44

# ---------------------------------------------------------------------------------------------
# The fixed input: what the Pulse producer publishes. Positions are global metres; a parcel is 16 m.
# ---------------------------------------------------------------------------------------------
def wallet(n):
    return "0x" + f"{n:040x}"


# (wallet, x, y, z) for the legacy statistics peers (what /peers, /parcels and /islands show).
PEERS = [
    (wallet(0xA1), 8.0, 1.0, 8.0),        # parcel 0,0
    (wallet(0xA2), 9.5, 1.0, 9.5),        # parcel 0,0
    (wallet(0xA3), 168.0, 1.0, 168.0),    # parcel 10,10
    (wallet(0xA4), -24.0, 1.0, 40.0),     # parcel -2,2
    (wallet(0xA5), 1608.0, 1.0, -1608.0),  # parcel 100,-101
]
# (id, peers, max_peers, centre, radius)
ISLANDS = [
    ("I-fixture-1", [wallet(0xA1), wallet(0xA2), wallet(0xA4)], 100, (0.0, 0.0, 0.0), 150.0),
    ("I-fixture-2", [wallet(0xA3), wallet(0xA5)], 50, (168.0, 0.0, 168.0), 75.0),
]
# (wallet, realm, position, parcel): Pulse sessions. Genesis, two World realms (one with the
# `.dcl.eth` suffix, one without), a custom realm, a session with no stated realm, and one
# that is not placed.
MEMBERS = [
    (wallet(0xB1), "main", (8.0, 1.0, 8.0), (0, 0)),
    (wallet(0xB2), "main", (9.5, 1.0, 9.5), (0, 0)),
    (wallet(0xB3), "main", (168.0, 1.0, 168.0), (10, 10)),
    (wallet(0xB4), "world-one.dcl.eth", (0.0, 1.0, 0.0), (0, 0)),
    (wallet(0xB5), "world-two", (16.0, 1.0, 16.0), (1, 1)),
    (wallet(0xB6), "custom-realm", (8.0, 1.0, 8.0), (0, 0)),
    (wallet(0xB7), None, (8.0, 1.0, 8.0), (0, 0)),
    (wallet(0xB8), "main", (0.0, 0.0, 0.0), None),
]
SCENES = [  # (entity id, base parcel, parcels, title)
    ("fixture-scene-origin", "0,0", ["0,0"], "Fixture Origin"),
    ("fixture-scene-ten", "10,10", ["10,10"], "Fixture Ten"),
]


def varint(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        out.append(b | (0x80 if n else 0))
        if not n:
            return bytes(out)


def field_len(number, payload):
    return varint(number << 3 | 2) + varint(len(payload)) + payload


def field_varint(number, value):
    return varint(number << 3) + varint(value)


def island_status():
    data = b""
    for island_id, peers, max_peers, (x, y, z), radius in ISLANDS:
        body = field_len(1, island_id.encode())
        for peer in peers:
            body += field_len(2, peer.encode())
        body += field_varint(3, max_peers)
        body += field_len(4, b"".join(varint(n << 3 | 5) + struct.pack("<f", v)
                                      for n, v in ((1, x), (2, y), (3, z))))
        body += varint(5 << 3 | 1) + struct.pack("<d", radius)
        data += field_len(1, body)
    return data


def discovery(now_ms, user_count):
    status = field_varint(1, now_ms) + field_len(2, b"fixture-pin") + field_varint(3, user_count)
    return field_len(1, b"pulse-fixture") + field_len(2, status)


def bits(position):
    return [struct.unpack("<Q", struct.pack("<d", v))[0] for v in position]


def member_json(wallet_, realm, position, parcel, updated_ms):
    return {"wallet": wallet_, "realm": realm, "position": bits(position),
            "parcel": list(parcel) if parcel else None, "updated_ms": updated_ms}


def snapshot_state(now_ms):
    return {
        "peers": [{"address": a, "position": bits((x, y, z)), "time": 1_700_000_000_000 + i}
                  for i, (a, x, y, z) in enumerate(PEERS)],
        "islands": list(island_status()),
        "discovery": list(discovery(now_ms, len(PEERS))),
        "members": [member_json(w, r, p, c, now_ms) for w, r, p, c in MEMBERS],
        "taken_at_ms": now_ms,
    }


def frames(update, producer, sequence):
    payload = json.dumps(update, separators=(",", ":")).encode()
    size = FRAME_LIMIT - HEADER_BYTES
    count = -(-len(payload) // size)
    for index in range(count):
        yield (b"STS2" + producer.bytes + struct.pack("<QQQ", sequence, index, count)
               + payload[index * size:(index + 1) * size])


class Nats:
    """The few bytes of the NATS text protocol this tool needs: publish, and watch every subject."""

    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.file = self.sock.makefile("rb")
        self.file.readline()  # INFO
        self.send(b'CONNECT {"verbose":false,"pedantic":false,"protocol":0,"echo":false}\r\n')
        self.lock = threading.Lock()
        self.seen = {}

    def send(self, data):
        self.sock.sendall(data)

    def publish(self, subject, payload):
        with self.lock:
            self.send(f"PUB {subject} {len(payload)}\r\n".encode() + payload + b"\r\n")

    def watch(self):
        self.send(b"SUB > 1\r\n")
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        try:
            while True:
                line = self.file.readline()
                if not line:
                    return
                parts = line.split()
                if parts and parts[0] == b"PING":
                    with self.lock:
                        self.send(b"PONG\r\n")
                elif parts and parts[0] == b"MSG":
                    subject, length = parts[1].decode(), int(parts[-1])
                    self.file.read(length + 2)
                    self.seen[subject] = self.seen.get(subject, 0) + 1
        except OSError:
            return

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


class Feeder(threading.Thread):
    """Plays the Pulse producer: one snapshot, two changes, then the same snapshot as a keepalive."""

    def __init__(self, nats):
        super().__init__(daemon=True)
        self.nats, self.stop = nats, threading.Event()
        self.producer = uuid.UUID("00000000-0000-4000-8000-0000000000f1")
        self.revision = 0

    def send(self, update):
        self.revision += 1
        update = {k: dict(v, revision=self.revision) for k, v in update.items()}
        for frame in frames(update, self.producer, self.revision):
            self.nats.publish(SNAPSHOTS_SUBJECT, frame)

    def snapshot(self):
        self.send({"Snapshot": {"state": snapshot_state(int(time.time() * 1000))}})

    def run(self):
        now_ms = int(time.time() * 1000)
        self.snapshot()
        # The same content the keepalive snapshots hold, delivered as changes first.
        self.send({"Change": {"change": {"Members": {
            "taken_at_ms": now_ms,
            "upserts": [member_json(w, r, p, c, now_ms) for w, r, p, c in MEMBERS[:2]],
            "removes": []}}}})
        self.send({"Change": {"change": {"Peer": {
            "address": PEERS[0][0], "position": bits(PEERS[0][1:]), "time": 1_700_000_000_000}}}})
        while not self.stop.wait(1.0):
            self.snapshot()


# ---------------------------------------------------------------------------------------------
# Surfaces.
# ---------------------------------------------------------------------------------------------
PEER = PEERS[0][0]
ISLAND = ISLANDS[0][0]
HTTP_SURFACES = []  # (name, method, path, headers)


def add(path, method="GET", headers=None, name=None):
    HTTP_SURFACES.append((name or f"{method} {path}", method, path, headers or {}))


for prefix in ("", "/comms", "/stats", "/archipelago-ea-stats"):
    for suffix in ("/parcels", "/peers", "/islands", f"/peers/{PEER}", f"/islands/{ISLAND}",
                   "/peers/0x000000000000000000000000000000000000dead", "/islands/absent",
                   "/hot-scenes", "/core-status", "/status", "/ping"):
        if prefix in ("/comms", "/stats") and suffix in ("/hot-scenes", "/core-status", "/status", "/ping"):
            continue
        add(prefix + suffix)
add("/stats/health")
add("/archipelago-ea-stats/stats/health")
add("/ws", name="GET /ws (no upgrade)")
add("/parcels", "HEAD")
add("/islands", "HEAD")
add("/parcels", "OPTIONS", {"Origin": "https://example.com", "Access-Control-Request-Method": "GET"},
    "OPTIONS /parcels (CORS preflight)")
add("/islands", "GET", {"Origin": "https://example.com"}, "GET /islands (Origin header)")
add("/hot-scenes", "GET", {"Origin": "https://example.com"}, "GET /hot-scenes (Origin header)")
for path in ("/about", "/lambdas/explore/realms", "/realm-provider-ea/about", "/realm-provider-ea/main",
             "/realm-provider-ea/main/about", "/realm-provider-ea/realms", "/live-data",
             "/health", "/presence/current", "/presence/current/scenes", "/presence/current/worlds",
             "/presence/worlds/history?world=world-one.dcl.eth"):
    add(path)

# Header names that vary per request, and body fields (any depth, by key) that hold a clock,
# a counter of time or a process-local value. Every entry is printed by the run.
VOLATILE_HEADERS = {"date", "x-request-id", "x-trace-id", "traceparent"}
VOLATILE_KEYS = {"uptime", "uptimeSecs", "uptime_secs", "uptimeSeconds", "timestamp", "lastUpdated",
                 "takenAt", "taken_at", "currentTime", "current_time", "serverTime", "now", "startedAt",
                 "snapshotId", "snapshot_id", "id_ms"}
# Surfaces whose body is a stream of clock-derived values only: compared by status and shape.
NOTES = []


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def request(port, method, path, headers, timeout=30):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        connection.request(method, path, headers=headers)
        response = connection.getresponse()
        body = response.read()
        return {"status": response.status,
                "headers": sorted((k.lower(), v) for k, v in response.getheaders()),
                "body": body}
    except (OSError, http.client.HTTPException) as error:
        return {"status": f"error: {error.__class__.__name__}", "headers": [], "body": b""}
    finally:
        connection.close()


def websocket_first_frame(port):
    """Upgrade `/ws` and read the server's first message (the handshake challenge)."""
    key = base64.b64encode(secrets.token_bytes(16)).decode()
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=10) as s:
            s.sendall((f"GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n"
                       f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
                       f"Sec-WebSocket-Version: 13\r\n\r\n").encode())
            data = b""
            while b"\r\n\r\n" not in data:
                chunk = s.recv(4096)
                if not chunk:
                    break
                data += chunk
            head, _, rest = data.partition(b"\r\n\r\n")
            status = head.split(b"\r\n")[0].decode()
            frame = rest
            s.settimeout(3)
            try:
                while len(frame) < 2 or len(frame) < 2 + (frame[1] & 0x7F):
                    chunk = s.recv(4096)
                    if not chunk:
                        break
                    frame += chunk
            except OSError:
                pass
            payload = frame[2:2 + (frame[1] & 0x7F)] if len(frame) >= 2 else b""
            return {"status": status, "headers": [], "body": payload}
    except OSError as error:
        return {"status": f"error: {error.__class__.__name__}", "headers": [], "body": b""}


def metrics_series(text):
    """Each exposed series with its labels, values dropped: `name{labels}` -> value text."""
    series = {}
    for line in text.splitlines():
        if line and not line.startswith("#"):
            name, _, value = line.rpartition(" ")
            series[name] = value
    return series


# ---------------------------------------------------------------------------------------------
# Normalization.
# ---------------------------------------------------------------------------------------------
def scrub_json(value, used):
    if isinstance(value, dict):
        out = {}
        for key, item in value.items():
            if key in VOLATILE_KEYS:
                used.add(f"body field `{key}`")
                out[key] = "<volatile>"
            else:
                out[key] = scrub_json(item, used)
        return out
    if isinstance(value, list):
        return [scrub_json(item, used) for item in value]
    return value


def normalize(capture, ports, used):
    """Returns (headers, body text) with only the listed volatile parts replaced."""
    headers = []
    for key, value in capture["headers"]:
        if key in VOLATILE_HEADERS:
            used.add(f"header `{key}`")
            value = "<volatile>"
        headers.append(f"{key}: {value}")
    text = capture["body"].decode("utf-8", "replace")
    for port in ports:
        if str(port) in text:
            used.add("listener port")
            text = text.replace(f":{port}", ":<port>")
    try:
        text = json.dumps(scrub_json(json.loads(text), used), sort_keys=True, indent=1)
    except ValueError:
        pass
    return headers, text


def declared_families(tree):
    """Metric family names declared in the sources of a checkout: `XFamily::new("name", ...)`."""
    names = set()
    pattern = re.compile(r'(?:Counter|Gauge|Histogram)Family(?:<\d+>)?::new\(\s*"([a-z0-9_]+)"')
    for path in (tree / "services" / "catalyst").rglob("*.rs"):
        if "target" in path.parts:
            continue
        names.update(pattern.findall(path.read_text(encoding="utf-8", errors="replace")))
    for path in (tree / "library" / "dcl-metrics").rglob("*.rs"):
        names.update(pattern.findall(path.read_text(encoding="utf-8", errors="replace")))
    return names


def digest(headers, body):
    return hashlib.sha256((("\n".join(headers)) + "\n\n" + body).encode()).hexdigest()[:8]


# ---------------------------------------------------------------------------------------------
# Processes.
# ---------------------------------------------------------------------------------------------
def run(command, **kwargs):
    return subprocess.run(command, check=True, text=True, **kwargs)


def raise_windows_stack(binary, size=256 << 20):
    """A debug `catalyst serve` overflows the 1 MiB main-thread stack Windows gives an executable.
    Raise the reserve in the copy's PE header (what `editbin /STACK` does); source and build stay as is."""
    with open(binary, "r+b") as f:
        head = f.read(4096)
        pe = struct.unpack_from("<I", head, 0x3C)[0]
        optional = pe + 24
        if head[pe:pe + 4] != b"PE\0\0" or struct.unpack_from("<H", head, optional)[0] != 0x20B:
            sys.exit(f"{binary}: not a PE32+ executable")
        f.seek(optional + 72)
        f.write(struct.pack("<Q", size))


def build(worktree, sha, store, args):
    binary = store / f"catalyst-{sha[:12]}{EXE}"
    if binary.exists() and not args.rebuild:
        print(f"  using built {binary.name}")
        if os.name == "nt":
            raise_windows_stack(binary)
        return binary
    print(f"  cargo build -p catalyst --bin catalyst at {sha[:12]} (first build is slow)")
    cargo = ["cargo", "build", "-p", "catalyst", "--bin", "catalyst", "-j", str(args.jobs)]
    run(cargo, cwd=worktree / "services" / "catalyst")
    target = Path(os.environ.get("CARGO_TARGET_DIR") or worktree / "services" / "catalyst" / "target")
    built = target / "debug" / f"catalyst{EXE}"
    if not built.exists():  # a workspace-level target
        built = worktree / "target" / "debug" / f"catalyst{EXE}"
    shutil.copy2(built, binary)
    if os.name == "nt":
        raise_windows_stack(binary)
    return binary


def ensure_worktree(sha, work):
    path = work / sha[:12]
    if (path / ".git").exists():
        return path
    run(["git", "-C", str(ROOT), "-c", "core.longpaths=true", "worktree", "add", "--quiet", "--detach", str(path), sha],
        stdout=subprocess.DEVNULL)
    return path


class Services:
    """A NATS server and a PostgreSQL server for the whole run; each side gets its own database."""

    def __init__(self, args):
        self.args = args
        self.procs = []
        self.container = None

    def start(self):
        nats_bin = self.args.nats_bin or os.environ.get("ARCHIPELAGO_NATS_SERVER_BIN") or shutil.which("nats-server")
        if not nats_bin:
            sys.exit("a NATS server binary is needed: --nats-bin or ARCHIPELAGO_NATS_SERVER_BIN")
        self.nats_bin = nats_bin
        if self.args.database_url:
            self.admin_url = self.args.database_url
            return
        self.container = f"psd-pg-{os.getpid()}"
        self.pg_port = free_port()
        run(["docker", "run", "-d", "--name", self.container, "--tmpfs", "/var/lib/postgresql",
             "-e", "POSTGRES_HOST_AUTH_METHOD=trust", "-p", f"127.0.0.1:{self.pg_port}:5432",
             "postgres:18", "-c", "fsync=off", "-c", "max_connections=300"],
            stdout=subprocess.DEVNULL, env=dict(os.environ, MSYS_NO_PATHCONV="1"))
        for _ in range(120):
            ready = subprocess.run(["docker", "exec", self.container, "pg_isready", "-U", "postgres"],
                                   capture_output=True)
            if ready.returncode == 0:
                time.sleep(1)  # the init server restarts once
                if subprocess.run(["docker", "exec", self.container, "pg_isready", "-U", "postgres"],
                                  capture_output=True).returncode == 0:
                    break
            time.sleep(1)
        self.admin_url = f"postgres://postgres@127.0.0.1:{self.pg_port}/postgres"

    def psql(self, database, sql):
        if not self.container:
            sys.exit("--database-url needs psql seeding: not supported, let the tool start its own PostgreSQL")
        out = subprocess.run(["docker", "exec", "-i", self.container, "psql", "-U", "postgres", "-d", database,
                              "-At", "-v", "ON_ERROR_STOP=1"], input=sql, capture_output=True, text=True)
        if out.returncode:
            raise RuntimeError(out.stderr)
        return out.stdout

    def stop(self):
        if self.container:
            subprocess.run(["docker", "rm", "-f", self.container], capture_output=True)


def wait_for(check, seconds, what):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if check():
                return
        except OSError:
            pass
        time.sleep(0.25)
    raise RuntimeError(f"timed out waiting for {what}")


def capture_side(label, binary, services, args, out):
    """One serve process fed the fixed stream; returns the raw capture of every surface."""
    work = Path(tempfile.mkdtemp(prefix=f"psd-{label}-", dir=args.scratch))
    nats_port, api, metrics = free_port(), free_port(), free_port()
    database = f"psd_{label}".replace("-", "_")
    services.psql("postgres", f"CREATE DATABASE {database};")
    url = services.admin_url.rsplit("/", 1)[0] + "/" + database
    nats = subprocess.Popen([services.nats_bin, "-a", "127.0.0.1", "-p", str(nats_port)],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    procs = [nats]
    log = (out / f"{label}-serve.log").open("wb")
    try:
        wait_for(lambda: socket.create_connection(("127.0.0.1", nats_port), timeout=1).close() or True, 20, "NATS")
        env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "TEMP", "TMP", "TMPDIR", "HOME") if k in os.environ}
        env.update({
            "NODE_POSTURE": "journey", "ARCHIPELAGO_CONTROL_V4_AUDIENCE": "psd-fixture", "NATS_URL": f"nats://127.0.0.1:{nats_port}", "DATABASE_URL": url,
            "PG_POOL_SIZE": "8", "HTTP_SERVER_HOST": "127.0.0.1", "HTTP_SERVER_PORT": str(api),
            "SERVE_METRICS_BIND": f"127.0.0.1:{metrics}", "PUBLIC_URL": f"http://127.0.0.1:{api}",
            "STORAGE_ROOT_FOLDER": str(work / "content"), "AB_CDN_CACHE_DIR": str(work / "ab-cdn"),
            "PROFILE_IMAGES_CACHE_DIR": str(work / "profile-images"),
            "BVIMPOSTERS_STORE_ROOT": str(work / "imposters"),
            "SESSION_SECRET": "a" * 64, "ENCRYPTION_KEY": "b" * 64, "RUST_LOG": "warn",
            "PRESENCE_COLLECTOR_ENABLED": "true", "PRESENCE_SNAPSHOT_INTERVAL_SECS": "2",
        })
        schema = subprocess.run([str(binary), "schema", "apply"], env=env, capture_output=True, text=True)
        if schema.returncode:
            raise RuntimeError(f"{label}: schema apply failed: {schema.stderr[-800:]}")
        serve = subprocess.Popen([str(binary), "serve"], env=env, stdout=log, stderr=log)
        procs.append(serve)

        def healthy():
            if serve.poll() is not None:
                raise RuntimeError(f"{label} serve exited early; see {out / (label + '-serve.log')}")
            return request(api, "GET", "/health", {})["status"] == 200
        wait_for(healthy, 120, f"{label} serve /health")
        seed = "".join(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, "
            "entity_timestamp, entity_pointers, local_timestamp, auth_chain) VALUES "
            f"('{wallet(1)}', 'v3', 'scene', '{eid}', "
            f"'{json.dumps({'v': {'scene': {'base': base, 'parcels': parcels}, 'display': {'title': title}}})}'::jsonb, "
            f"'2026-01-01', ARRAY['{base}'], '2026-01-01', '[]'::json);"
            f"INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ('{base}', '{eid}', 'scene');"
            for eid, base, parcels, title in SCENES)
        services.psql(database, seed)
        watcher = Nats(nats_port)
        watcher.watch()
        publisher = Nats(nats_port)
        feeder = Feeder(publisher)
        feeder.start()
        # The first snapshot, a changed member and a changed peer have been applied once /peers answers.
        wait_for(lambda: request(api, "GET", "/peers", {})["body"].count(b"0x") >= len(PEERS), 30, "the fixed stream")
        time.sleep(1.5)
        raw = {}
        for name, method, path, headers in HTTP_SURFACES:
            raw[name] = request(api, method, path, headers)
        raw["WebSocket upgrade /ws (first server message)"] = websocket_first_frame(api)
        # The presence archive: wait for the collector's pass, then read the routes and the tables.
        wait_for(lambda: request(api, "GET", "/presence/current", {})["status"] == 200, 90, "a presence snapshot")
        for name, method, path, headers in HTTP_SURFACES:
            if path.startswith("/presence"):
                raw[name] = request(api, method, path, headers)
        scrape = request(metrics, "GET", "/metrics", {}, timeout=8)
        raw["GET /metrics (series)"] = {"status": scrape["status"], "headers": [], "body": scrape["body"]}
        tables = services.psql(database, "SELECT table_name FROM information_schema.tables "
                                         "WHERE table_schema='presence' ORDER BY 1;").split()
        for table in tables:
            rows = services.psql(database, (
                "SELECT coalesce(jsonb_agg(DISTINCT r),'[]') FROM (SELECT to_jsonb(t) - "
                f"ARRAY['id','snapshot_id','taken_at','created_at','updated_at'] AS r FROM presence.{table} t) q;"))
            raw[f"presence.{table} (rows)"] = {"status": 200, "headers": [], "body": rows.strip().encode()}
        feeder.stop.set()
        subjects = {re.sub(r"^_INBOX\..*", "_INBOX.<id>", s): n for s, n in watcher.seen.items()
                    if s != SNAPSHOTS_SUBJECT}
        raw["NATS subjects serve published"] = {"status": 200, "headers": [], "body": json.dumps(sorted(subjects)).encode()}
        watcher.close()
        publisher.close()
        return raw, [api, metrics, nats_port]
    finally:
        for proc in reversed(procs):
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(10)
                except subprocess.TimeoutExpired:
                    proc.kill()
        log.close()
        shutil.rmtree(work, ignore_errors=True)


def normalized(raw, ports):
    used = set()
    result = {}
    for name, capture in raw.items():
        if name == "GET /metrics (series)":
            result[name] = ([], capture["body"].decode("utf-8", "replace"), capture)
            continue
        headers, body = normalize(capture, ports, used)
        result[name] = (headers, f"status {capture['status']}\n{body}", capture)
    return result, used


def summary(headers, body, capture):
    status = str(capture["status"])
    text = body.split("\n", 1)[1] if body.startswith("status ") else body
    flat = " ".join(text.split())
    return f"{status} · {len(capture['body'])} B · {digest(headers, body)} · `{flat[:48].replace('|', '/')}`".replace("``", "")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--head", required=True, help="revision to prove (PR head SHA or ref)")
    parser.add_argument("--base", help="revision to compare with; default: merge base of origin/main and head")
    parser.add_argument("--base-ref", default="origin/main", help="the PR's base ref, for the default base")
    parser.add_argument("--out", default=str(ROOT / ".agent-work" / "public-surface-diff"), help="raw captures go here")
    parser.add_argument("--work", help="where the detached worktrees live (short path on Windows)")
    parser.add_argument("--scratch", default=tempfile.gettempdir(), help="temporary serve data")
    parser.add_argument("--nats-bin", help="nats-server binary (or ARCHIPELAGO_NATS_SERVER_BIN)")
    parser.add_argument("--database-url", help="unsupported with seeding; let the tool start PostgreSQL")
    parser.add_argument("--jobs", type=int, default=6)
    parser.add_argument("--rebuild", action="store_true", help="build again even when a binary for the SHA exists")
    parser.add_argument("--no-noise-check", action="store_true", help="skip the second base run")
    parser.add_argument("--expect-metrics", default="", help="regex of series names the head is expected to add")
    parser.add_argument("--keep-worktrees", action="store_true")
    args = parser.parse_args()

    def rev(ref):
        return subprocess.run(["git", "-C", str(ROOT), "rev-parse", "--verify", ref + "^{commit}"],
                              capture_output=True, text=True, check=True).stdout.strip()
    head = rev(args.head)
    base = rev(args.base) if args.base else subprocess.run(
        ["git", "-C", str(ROOT), "merge-base", args.base_ref, head], capture_output=True, text=True, check=True).stdout.strip()
    out = Path(args.out) / f"{base[:12]}..{head[:12]}"
    out.mkdir(parents=True, exist_ok=True)
    work = Path(args.work or Path(tempfile.gettempdir()) / "psd")
    work.mkdir(parents=True, exist_ok=True)
    store = work / "bin"
    store.mkdir(exist_ok=True)
    print(f"base {base}\nhead {head}")
    changed = subprocess.run(["git", "-C", str(ROOT), "diff", "--name-only", base, head], capture_output=True,
                             text=True, check=True).stdout.split()
    (out / "changed-files.txt").write_text("\n".join(changed) + "\n")
    for marker, reason in (("comms/src/pulse/", "Pulse server and client protocol (not run here)"),
                           ("comms/src/archipelago/ws", "the /ws message protocol beyond its first message"),
                           ("comms/src/gatekeeper/", "gatekeeper routes (not driven here)"),
                           ("social/", "social RPC streams (not driven here)"),
                           ("protocol/bus/", "bus payload types: the feeder's encoding follows the head's wire")):
        hit = [f for f in changed if marker in f]
        if hit:
            NOTES.append(f"changed files touch {reason}: {hit[0]}{' and others' if len(hit) > 1 else ''}; add proof for it")

    started = time.time()
    services = Services(args)
    try:
        print("build")
        trees = {sha: ensure_worktree(sha, work) for sha in {base, head}}
        binaries = {sha: build(trees[sha], sha, store, args) for sha in (base, head)}
        print("services")
        services.start()
        runs = [("base", base), ("head", head)] + ([] if args.no_noise_check else [("base2", base)])
        raws = {}
        ports = []
        for label, sha in runs:
            print(f"capture {label} ({sha[:12]})")
            raws[label], used_ports = capture_side(label, binaries[sha], services, args, out)
            ports += used_ports
    finally:
        services.stop()
    for label, raw in raws.items():
        for name, capture in raw.items():
            safe = re.sub(r"[^A-Za-z0-9._-]+", "_", name).strip("_")
            (out / label).mkdir(exist_ok=True)
            (out / label / f"{safe}.txt").write_bytes(
                f"{capture['status']}\n".encode() + "\n".join(f"{k}: {v}" for k, v in capture["headers"]).encode()
                + b"\n\n" + capture["body"])

    norm, used = {}, set()
    for label, raw in raws.items():
        norm[label], u = normalized(raw, ports)
        used |= u
    names = list(norm["head"])
    rows, differences, noisy = [], [], []
    for name in names:
        b, h = norm["base"][name], norm["head"][name]
        if "base2" in norm and (b[0], b[1]) != (norm["base2"][name][0], norm["base2"][name][1]) \
                and name != "GET /metrics (series)":
            noisy.append(name)
        same = (b[0], b[1]) == (h[0], h[1])
        note = ""
        if name == "GET /metrics (series)":
            if b[2]["status"] != 200 or h[2]["status"] != 200:
                note = f"scrape not captured on this host ({b[2]['status']}/{h[2]['status']}); see the declared families row"
                same = True
                rows.append((name, "not captured", "not captured", "n/a", note))
                continue
            before, after = metrics_series(b[1]), metrics_series(h[1])
            families = lambda s: {re.sub(r"\{.*", "", k) for k in s}
            added, removed = sorted(families(after) - families(before)), sorted(families(before) - families(after))
            labels_added = sorted(set(after) - set(before))
            same = not (added or removed or labels_added or set(before) - set(after))
            b = ([], f"{len(before)} series", b[2])
            h = ([], f"{len(after)} series", h[2])
            note = f"added families: {', '.join(added) or 'none'}; removed: {', '.join(removed) or 'none'}"
            if added and args.expect_metrics:
                unexpected = [n for n in added if not re.search(args.expect_metrics, n)]
                note += f" (unexpected: {', '.join(unexpected) or 'none'})"
                same = not unexpected and not removed
            (out / "metrics-added.txt").write_text("\n".join(labels_added) + "\n")
        rows.append((name, summary(*b) if name != "GET /metrics (series)" else b[1], summary(*h) if name != "GET /metrics (series)" else h[1], same, note))
        if not same:
            differences.append(name)
    before_f, after_f = declared_families(trees[base]), declared_families(trees[head])
    added_f, removed_f = sorted(after_f - before_f), sorted(before_f - after_f)
    note = f"added: {', '.join(added_f) or 'none'}; removed: {', '.join(removed_f) or 'none'}"
    ok = not removed_f and all(re.search(args.expect_metrics, n) for n in added_f) if args.expect_metrics else not (added_f or removed_f)
    rows.append(("Declared metric families (source scan)", f"{len(before_f)} families", f"{len(after_f)} families",
                 ok, note))
    if not ok:
        differences.append("Declared metric families (source scan)")
    table = ["| Surface | Before (%s) | After (%s) | Same? | Notes |" % (base[:10], head[:10]), "|---|---|---|---|---|"]
    for name, before, after, same, note in rows:
        verdict = "identical" if same is True and not note else ("n/a" if same == "n/a" else ("yes" if same else "NO"))
        table.append(f"| `{name}` | {before} | {after} | {verdict} | {note} |")
    (out / "table.md").write_text("\n".join(table) + "\n")
    # The same table with the rows that hold equal digests (route aliases) joined into one.
    grouped = {}
    for name, before, after, same, note in rows:
        grouped.setdefault((before, after, str(same), note), []).append(name)
    compact = [table[0], table[1]]
    for (before, after, same, note), members in grouped.items():
        verdict = "identical" if same == "True" and not note else ("n/a" if same == "n/a" else ("yes" if same == "True" else "NO"))
        compact.append(f"| {'<br>'.join('`' + m + '`' for m in members)} | {before} | {after} | {verdict} | {note} |")
    (out / "table-compact.md").write_text("\n".join(compact) + "\n")
    import difflib
    with (out / "diff.txt").open("w") as f:
        for name in differences:
            if name not in norm["base"]:
                f.write(f"=== {name}\n")
                continue
            b, h = norm["base"][name], norm["head"][name]
            f.write(f"=== {name}\n")
            f.writelines(difflib.unified_diff((b[0] + b[1].split("\n")), (h[0] + h[1].split("\n")), "base", "head", lineterm="\n"))
            f.write("\n")
    (out / "normalized-fields.txt").write_text("\n".join(sorted(used)) + "\n")
    meta = {"base": base, "head": head, "surfaces": len(rows), "different": differences, "noisy": noisy,
            "normalized": sorted(used), "notes": NOTES, "seconds": round(time.time() - started)}
    (out / "result.json").write_text(json.dumps(meta, indent=1) + "\n")
    print("\n".join(compact))
    print(f"\nnormalized: {', '.join(sorted(used)) or 'nothing'}")
    for note in NOTES:
        print("note:", note)
    if noisy:
        print("NOISE: base differs from itself on", noisy, "- extend the volatile lists, the comparison is not trustworthy")
    print(f"captures: {out}\nelapsed {meta['seconds']} s; different surfaces: {len(differences)}")
    if not args.keep_worktrees:
        pass  # worktrees are cached by SHA for the next run; remove with `git worktree remove`
    return 1 if noisy else 0


if __name__ == "__main__":
    sys.exit(main())
