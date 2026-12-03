import { readFileSync } from "node:fs";
import path from "node:path";

export function engineStatic(express, artifact) {
  const { files } = JSON.parse(readFileSync(path.join(artifact, "sites-play.json"), "utf8"));
  const tags = new Map();
  for (const [file, digest] of Object.entries(files)) {
    if (!file.startsWith("engine/")) continue;
    if (typeof digest !== "string" || !/^[0-9a-f]{64}$/.test(digest)) {
      throw new Error(`Invalid engine digest for ${file}`);
    }
    tags.set(file, `W/"sha256-${digest}"`);
  }
  if (!tags.size) throw new Error("Missing engine inventory");

  const send = express.static(artifact, {
    etag: false, lastModified: false, fallthrough: false, index: false, redirect: false,
  });
  return (req, res, next) => {
    if (req.method !== "GET" && req.method !== "HEAD") return next();
    const rawPath = req.path;
    let segments;
    try {
      segments = decodeURIComponent(rawPath).split("/").filter(Boolean);
    } catch {
      return next();
    }
    if (segments[0] !== "play" || segments[1] !== "engine") return next();
    const file = segments.slice(1).join("/");
    const tag = tags.get(file);
    if (!tag) return res.set("Cache-Control", "no-store").sendStatus(404);

    const encoded = segments.map(encodeURIComponent).join("/");
    if (rawPath !== "/" + encoded) {
      const location = "/" + encoded + req.url.slice(rawPath.length);
      return res.set("Cache-Control", "no-store").redirect(307, location);
    }

    res.set("ETag", tag);
    res.vary("Accept-Encoding");
    // The engine has no date validator.
    delete req.headers["if-unmodified-since"];
    // A weak digest cannot validate a partial representation with If-Range.
    if (req.headers["if-range"] !== undefined) delete req.headers.range;
    req.url = rawPath.slice("/play".length);
    return send(req, res, next);
  };
}
