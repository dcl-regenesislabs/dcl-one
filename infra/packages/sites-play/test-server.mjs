import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, writeFileSync, utimesSync } from "node:fs";
import { request } from "node:http";
import path from "node:path";
import { createInterface } from "node:readline";
import { gunzipSync } from "node:zlib";

const glue = "engine/pkg/bundle.js";
const snippet = "engine/pkg/snippets/worker.js";
const wasm = "engine/pkg/bundle.wasm";
const manifest = "engine/pkg/manifest.json";
const bytes = (version) => Buffer.alloc(4096, version);
const digest = (body) => createHash("sha256").update(body).digest("hex");

function write(root, file, body) {
  const name = path.join(root, file);
  mkdirSync(path.dirname(name), { recursive: true });
  writeFileSync(name, body);
  utimesSync(name, 1, 1);
}

function seed(artifact, client, version) {
  const files = {};
  for (const file of [glue, snippet, wasm, manifest]) {
    const body = file === manifest ? Buffer.from("{}") : bytes(version);
    write(artifact, file, body);
    files[file] = digest(body);
  }
  write(artifact, "sites-play.json", JSON.stringify({ files }));
  write(artifact, "engine/unlisted.js", bytes(version));
  write(client, "neighbor.js", bytes(version));
}

function get(port, url, headers = {}, method = "GET") {
  return new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, path: url, headers, method }, (res) => {
      const chunks = [];
      res.on("data", (chunk) => chunks.push(chunk));
      res.on("error", reject);
      res.on("end", () => resolve({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks) }));
    });
    req.on("error", reject);
    req.end();
  });
}

async function serve(root, check) {
  const env = { ...process.env, HOST: "127.0.0.1", SITES_STATE_DIR: root };
  delete env.PORT; // Let the packaged CLI select and announce an available port.
  const child = spawn(path.join(root, "bin/sites-server"), [], {
    env, stdio: ["ignore", "pipe", "inherit"],
  });
  const exited = once(child, "exit");
  const watchdog = setTimeout(() => child.kill("SIGKILL"), 120_000).unref();
  const lines = createInterface({ input: child.stdout });
  try {
    for await (const line of lines) {
      if (line.startsWith("[react-router-serve] ")) {
        const { port } = new URL(line.split(" ")[1]);
        return await check((...args) => get(port, ...args));
      }
    }
    throw new Error("sites-server exited before listening");
  } finally {
    child.kill();
    await exited;
    clearTimeout(watchdog);
  }
}

async function check(a, b) {
  const url = "/play/" + glue;
  const old = await serve(a, async (read) => {
    const asset = await read(url);
    const neighbor = await read("/play/neighbor.js");
    assert.deepEqual(asset.body, bytes("A"));
    assert.deepEqual(neighbor.body, bytes("A"));
    return { digest: asset.headers.etag, stat: neighbor.headers.etag, date: neighbor.headers["last-modified"] };
  });
  assert.equal(old.stat, 'W/"1000-3e8"');
  await serve(b, async (read) => {
    const stale = { "If-None-Match": old.stat, "If-Modified-Since": old.date };
    const tag = `W/"sha256-${digest(bytes("B"))}"`;
    for (const file of [glue, snippet]) {
      for (const headers of [stale, { "If-None-Match": old.digest }, { "If-Modified-Since": old.date }, { "If-Unmodified-Since": old.date }]) {
        const res = await read("/play/" + file, headers);
        assert.equal(res.status, 200);
        assert.deepEqual(res.body, bytes("B"));
        assert.equal(res.headers.etag, tag);
        assert.equal(res.headers["last-modified"], undefined);
      }
    }
    for (const alias of ["/play/%65ngine/pkg/bundle.js", "/play//engine/pkg/bundle.js"]) {
      const query = "?x=a%2Fb&x=2";
      const redirect = await read(alias + query, stale);
      assert.equal(redirect.status, 307);
      assert.equal(redirect.headers.location, url + query);
      assert.equal(redirect.headers["cache-control"], "no-store");
      assert.deepEqual((await read(redirect.headers.location, stale)).body, bytes("B"));
    }
    for (const encoding of ["identity", "gzip"]) {
      for (const method of ["GET", "HEAD"]) {
        for (const current of [false, true]) {
          const headers = { "Accept-Encoding": encoding, "If-None-Match": current ? tag : old.stat };
          const res = await read(url, headers, method);
          assert.equal(res.status, current ? 304 : 200);
          assert.equal(res.headers.etag, tag);
          assert.match(res.headers.vary, /\bAccept-Encoding\b/i);
          if (method === "HEAD" || current) assert.equal(res.body.length, 0);
          else if (encoding === "gzip") {
            assert.equal(res.headers["content-encoding"], "gzip");
            assert.deepEqual(gunzipSync(res.body), bytes("B"));
          } else assert.deepEqual(res.body, bytes("B"));
        }
      }
    }
    for (const condition of [tag, old.stat, old.date]) {
      const res = await read("/play/" + wasm, { Range: "bytes=0-15", "If-Range": condition });
      assert.equal(res.status, 200);
      assert.equal(res.headers["content-range"], undefined);
      assert.deepEqual(res.body, bytes("B"));
    }
    const partial = await read("/play/" + wasm, { Range: "bytes=0-15" });
    assert.equal(partial.status, 206);
    assert.equal(partial.headers["content-range"], "bytes 0-15/4096");
    assert.equal(partial.headers["content-type"], "application/wasm");
    assert.deepEqual(partial.body, bytes("B").subarray(0, 16));
    assert.equal((await read("/play/" + wasm, { Range: "bytes=8192-" })).status, 416);
    const unknown = await read("/play/engine/unlisted.js", stale);
    assert.equal(unknown.status, 404);
    assert.equal(unknown.headers["cache-control"], "no-store");
    assert.equal((await read("/play/neighbor.js")).headers.etag, old.stat);
    const inventory = JSON.parse((await read("/play/sites-play.json")).body);
    assert.equal(inventory.files[glue], digest(bytes("B")));
    assert.equal((await read("/play/" + manifest)).headers.etag, `W/"sha256-${digest("{}")}"`);
    assert.equal((await read("/play/app.html")).status, 200);
  });
}

const [action, ...args] = process.argv.slice(2);
if (action === "seed") seed(...args);
else if (action === "check") await check(...args);
else throw new Error("expected seed or check");
