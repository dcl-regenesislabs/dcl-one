#!/usr/bin/env python3
"""Serve scene folders as a static realm on loopback, for running a scene in a client.

    serve_realm.py <port> <scene-dir>...

The shape is the one apps/bevy-explorer/e2e/driver/realm.ts serves: `/about` with `scenesUrn`,
and each entity and its files under `/content/contents/<hash>`. A scene folder holds a
`scene.json` and the file its `main` names; an SDK project folder does, once built. Hashes are
taken at start-up, so restart after a rebuild.
"""
import hashlib
import json
import os
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def content_hash(data: bytes) -> str:
    return "local" + hashlib.sha256(data).hexdigest()


SKIPPED = {
    "node_modules", "src", "dclcontext", "target", "types",
    "package.json", "package-lock.json", "tsconfig.json", "README.md",
}


def build_scene(scene_dir: str):
    scene_dir = scene_dir.rstrip("/")
    with open(os.path.join(scene_dir, "scene.json"), "rb") as file:
        metadata = json.load(file)
    files = {}
    content = []
    if not os.path.exists(os.path.join(scene_dir, metadata["main"])):
        sys.exit(f"{scene_dir}: {metadata['main']} is missing; build the scene first")
    # everything in the folder that is not the project around the scene
    for folder, folders, names in os.walk(scene_dir):
        folders[:] = sorted(name for name in folders if name not in SKIPPED and name[0] != ".")
        for name in sorted(names):
            if name[0] == "." or (folder == scene_dir and name in SKIPPED):
                continue
            path = os.path.join(folder, name)
            relative = os.path.relpath(path, scene_dir).replace(os.sep, "/")
            with open(path, "rb") as file:
                digest = content_hash(file.read())
            content.append({"file": relative, "hash": digest})
            files[digest] = path
    body = {
        "type": "scene",
        "pointers": metadata["scene"]["parcels"],
        "content": content,
        "metadata": metadata,
    }
    entity = {"id": content_hash(json.dumps(body, sort_keys=True).encode()), **body}
    return entity, files


def main():
    port = int(sys.argv[1])
    origin = f"http://127.0.0.1:{port}"
    entities = {}
    files = {}
    for scene_dir in sys.argv[2:]:
        entity, scene_files = build_scene(scene_dir)
        entities[entity["id"]] = entity
        files.update(scene_files)
        print(f"{scene_dir}: parcels {entity['pointers']}, entity {entity['id']}")

    about = {
        "healthy": True,
        "acceptingUsers": True,
        "configurations": {
            "networkId": 0,
            "globalScenesUrn": [],
            "scenesUrn": [
                f"urn:decentraland:entity:{id}?=&baseUrl={origin}/content/contents/"
                for id in entities
            ],
            "realmName": "local-scenes",
        },
        "content": {"healthy": True, "publicUrl": f"{origin}/content"},
        "lambdas": {"healthy": True, "publicUrl": f"{origin}/lambdas"},
        "comms": {"healthy": True, "protocol": "v3", "fixedAdapter": "offline:offline"},
    }

    class Handler(BaseHTTPRequestHandler):
        def reply(self, status, body=b"", content_type="application/json; charset=utf-8"):
            self.send_response(status)
            self.send_header("access-control-allow-origin", "*")
            self.send_header("access-control-allow-methods", "GET, HEAD, POST, OPTIONS")
            self.send_header("access-control-allow-headers", "*")
            self.send_header("cross-origin-resource-policy", "cross-origin")
            self.send_header("cache-control", "no-store")
            self.send_header("content-type", content_type)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)

        def json(self, body):
            self.reply(200, json.dumps(body).encode())

        def do_OPTIONS(self):
            self.reply(204)

        def do_POST(self):
            length = int(self.headers.get("content-length") or 0)
            body = json.loads(self.rfile.read(length) or b"{}")
            if self.path.split("?")[0] != "/content/entities/active":
                return self.reply(404)
            wanted = set(body.get("pointers") or [])
            self.json([e for e in entities.values() if wanted & set(e["pointers"])])

        def do_GET(self):
            path = self.path.split("?")[0]
            if path == "/about":
                return self.json(about)
            if path == "/scenes":
                return self.json({"scenes": [], "total": 0})
            match = re.fullmatch(r"/content/contents/([A-Za-z0-9]+)", path)
            if match and match[1] in entities:
                return self.json(entities[match[1]])
            if match and match[1] in files:
                with open(files[match[1]], "rb") as file:
                    return self.reply(200, file.read(), "application/octet-stream")
            self.reply(404)

        do_HEAD = do_GET

        def log_message(self, format, *args):
            print(f"{self.command} {self.path} -> {args[1] if len(args) > 1 else ''}")

    print(f"realm: {origin}")
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
