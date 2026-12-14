"""Loopback content server for the satellite capture smoke test."""
import base64
import hashlib
import json
import struct
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def varint(value):
    encoded = bytearray()
    while value >= 128:
        encoded.append((value & 127) | 128)
        value >>= 7
    encoded.append(value)
    return bytes(encoded)


def bytes_field(number, data):
    return varint(number * 8 + 2) + varint(len(data)) + data


def put(entity, component, data):
    return struct.pack("<6I", 24 + len(data), 1, entity, component, 1, len(data)) + data


def main_crdt(version, origin):
    crdt = bytearray()
    # The west cuboid straddles the boundary between the two tile rows.
    red = (1, 1, 0, 1) if version == "changed" else (1, 0, 0, 1)
    for entity, x, z, rgba in [(513, 2, 12, red), (514, 12, 4, (0, 0, 1, 1))]:
        transform = struct.pack("<10fI", x, 1.5, z, 0, 0, 0, 1, 4, 3, 6, 0)
        color = b"".join(bytes([i * 8 + 5]) + struct.pack("<f", v) for i, v in enumerate(rgba, 1))
        crdt += put(entity, 1, transform)
        crdt += put(entity, 1018, bytes.fromhex("0a00"))
        crdt += put(entity, 1017, bytes_field(1, bytes_field(4, color)))
    if version == "missing":
        crdt += put(515, 1041, bytes_field(1, b"missing.glb"))
        # This reachable URL is deliberately absent from the deployed content map.
        crdt += put(516, 1041, bytes_field(1, (origin + "/unlisted-probe.glb").encode()))
    if version == "attached":
        # Large boxes parented to the player and camera must never obscure the map.
        for parent in (1, 2):
            entity = 515 + parent
            crdt += put(entity, 1, struct.pack("<10fI", 0, 0, 3, 0, 0, 0, 1, 30, 30, 1, parent))
            crdt += put(entity, 1018, bytes.fromhex("0a00"))
    return bytes(crdt)


SCENE_JS = b"""
const { crdtSendToRenderer } = require('~system/EngineApi');
module.exports.onStart = async () => {};
module.exports.onUpdate = async () => {
    await crdtSendToRenderer({ data: new Uint8Array(0) });
};
"""


def cid(data):
    digest = b"\x01\x55\x12\x20" + hashlib.sha256(data).digest()
    return "b" + base64.b32encode(digest).decode().lower().rstrip("=")


def fixture(port=0, host="127.0.0.1", origin=None):
    files = {}

    def add(data):
        key = cid(data)
        files[key] = data
        return key

    def scene(version):
        metadata = {
            "ecs7": True, "runtimeVersion": "7", "main": "bin/index.js",
            "scene": {"base": "8,1", "parcels": ["8,1"]},
            "display": {"title": "satellite smoke " + version},
        }
        content = [
            {"file": "bin/index.js", "hash": add(SCENE_JS)},
            {"file": "main.crdt", "hash": add(main_crdt(version, origin))},
            {"file": "scene.json", "hash": add(json.dumps(metadata).encode())},
        ]
        if version == "missing":
            content.append({"file": "missing.glb", "hash": cid(b"withheld required model")})
        entity = {"version": "v3", "type": "scene", "pointers": ["8,1"],
                  "content": content, "metadata": metadata}
        return add(json.dumps(entity).encode())

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path == "/unlisted-probe.glb":
                server.probe_seen = True
                print("unexpected unlisted URL request", flush=True)
                self.send_error(403)
                return
            if path == "/about":
                data = json.dumps(about).encode()
            elif path.startswith("/peer/content/contents/"):
                data = files.get(path.rsplit("/", 1)[1])
            else:
                data = None
            if data is None:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    server = ThreadingHTTPServer((host, port), Handler)
    server.probe_seen = False
    origin = origin or f"http://{host}:{server.server_port}"
    entities = {version: scene(version) for version in ("original", "changed", "missing", "attached")}
    content = origin + "/peer/content/"
    about = {
        "healthy": True, "content": {"healthy": True, "publicUrl": content},
        "configurations": {"networkId": 1, "realmName": "satellite-smoke",
                           "globalScenesUrn": [], "scenesUrn": [],
                           "map": {"sizes": [{"left": -150, "right": 163, "bottom": -150, "top": 158}]}},
        "comms": {"healthy": True, "protocol": "v3", "adapter": "offline:offline"},
    }

    def job(version):
        empty = version == "empty"
        return {"realm": origin, "contentServer": content, "occupiedParcels": [] if empty else [[8, 1]],
                "scenes": [] if empty else [{"entityId": entities[version], "parcels": [[8, 1]]}],
                "tiles": [{"level": 8, "x": 128, "y": y} for y in (120, 121)]}

    return server, job


if __name__ == "__main__":
    # The smoke container has no route to the host. Serve the same fixture on its private network.
    server, _ = fixture(8080, "0.0.0.0", "http://satellite-fixture:8080")
    server.serve_forever()
