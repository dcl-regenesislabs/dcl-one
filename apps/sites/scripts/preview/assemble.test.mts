import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { NODE_PREFIXES } from "../node-routes.ts";
import { assemble, previewRoutes, type Route } from "./assemble.mts";

const BACKEND = "https://backend.example";
const API_ROUTES = ["/api/site-thing"];

// Where Vercel sends a path that matched no static file: the first route after the filesystem check.
function target(routes: Route[], pathname: string): string {
  const after = routes.slice(routes.findIndex((r) => r.handle === "filesystem") + 1);
  for (const route of after) {
    const match = new RegExp(route.src ?? "").exec(pathname);
    if (match && route.dest) return route.dest.replace("$1", match[1] ?? "");
  }
  throw new Error(`no route for ${pathname}`);
}

describe("previewRoutes", () => {
  const routes = previewRoutes(BACKEND, API_ROUTES);
  const site = (p: string) => expect(target(routes, p), p).toBe("/index");
  const node = (p: string) => expect(target(routes, p), p).toBe(`${BACKEND}${p}`);

  it("serves the site's pages, data requests and docs text", () => {
    for (const p of ["/", "/shop", "/shop/item.data", "/events", "/create", "/docs/", "/docs/index.md", "/docs/creator/page.data", "/credits-terms"]) site(p);
  });

  it("serves the site's own /api routes and sends the rest of /api to the node", () => {
    site("/api/site-thing");
    node("/api/places");
  });

  it("sends every node prefix to the node", () => {
    for (const key of NODE_PREFIXES) {
      if (!key.startsWith("^")) node(`${key}${key.endsWith("/") ? "" : "/"}x`);
    }
    for (const p of ["/credits", "/credits/balance", "/worlds/a.dcl.eth/comms", "/cast/watcher-token"]) node(p);
  });

  it("keeps the Cast stream and watch pages on the site", () => {
    site("/cast/s/abc");
    site("/cast/w/abc");
  });

  it("takes the Explorer build and docs media from the node", () => {
    for (const p of ["/play/engine/engine.wasm", "/play/service_worker.js", "/avatar-preview/", "/assets/avatar-preview/a.js", "/ui-gallery/", "/docs/creator/images/a.png"]) node(p);
    site("/play");
    site("/play/");
  });
});

describe("assemble", () => {
  it("writes the client, the function with the docs text and the routes", () => {
    const app = fs.mkdtempSync(path.join(os.tmpdir(), "sites-preview-app-"));
    const out = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "sites-preview-out-")), "output");
    const write = (rel: string, body = "x") => {
      fs.mkdirSync(path.dirname(path.join(app, rel)), { recursive: true });
      fs.writeFileSync(path.join(app, rel), body);
    };
    write("build/client/assets/a.js");
    write("build/preview-function/index.mjs");
    write("content/docs/manifest.json", "{}");
    write("content/docs/creator/page.md");
    write("content/docs/creator/image.png");
    write("src/routes/routes/api.site-thing.ts");
    assemble(app, out, BACKEND);

    expect(fs.existsSync(path.join(out, "static/assets/a.js"))).toBe(true);
    const fn = path.join(out, "functions/index.func");
    expect(fs.existsSync(path.join(fn, "index.mjs"))).toBe(true);
    expect(fs.existsSync(path.join(fn, "content/docs/manifest.json"))).toBe(true);
    expect(fs.existsSync(path.join(fn, "content/docs/creator/page.md"))).toBe(true);
    expect(fs.existsSync(path.join(fn, "content/docs/creator/image.png"))).toBe(false);
    const vc = JSON.parse(fs.readFileSync(path.join(fn, ".vc-config.json"), "utf8"));
    expect(vc.environment.CATALYST_URL).toBe(BACKEND);
    const config = JSON.parse(fs.readFileSync(path.join(out, "config.json"), "utf8"));
    expect(target(config.routes, "/api/site-thing")).toBe("/index");
  });
});
