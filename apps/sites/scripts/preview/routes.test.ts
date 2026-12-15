import { describe, expect, it } from "vitest";
import { NODE_PREFIXES, PLAY_WEB_ENTRIES } from "../node-routes.ts";
import { router, type RouteTable } from "./routes.ts";

const TABLE: RouteTable = {
  backend: "https://backend.example",
  files: ["/assets/app.js", "/favicon.ico", "/play/assets/logo.png", "/errors/404.html", "/assets/with space.png"],
  copied: [],
  apiRoutes: ["/api/site-thing"],
  nodePrefixes: [...NODE_PREFIXES],
  playWebEntries: [...PLAY_WEB_ENTRIES],
};

describe("router", () => {
  const target = router(TABLE);
  const all = (expected: string, paths: string[]) => {
    for (const p of paths) expect(target(p), p).toBe(expected);
  };

  it("serves the client files, before any other rule", () => {
    all("file", ["/assets/app.js", "/favicon.ico", "/play/assets/logo.png", "/errors/404.html", "/assets/with%20space.png"]);
  });

  it("serves the site's pages, data requests and docs text", () => {
    all("site", ["/", "/shop", "/shop/item.data", "/events", "/create", "/docs/", "/docs/index.md", "/docs/creator/page.data", "/docs/manifest.json", "/credits-terms", "/assets/missing.js"]);
  });

  it("serves the site's own /api routes and sends the rest of /api to the node", () => {
    all("site", ["/api/site-thing", "/api/site-thing/1"]);
    all("node", ["/api/places"]);
  });

  it("sends every node prefix to the node", () => {
    all("node", NODE_PREFIXES.filter((key) => !key.startsWith("^")).map((key) => `${key}${key.endsWith("/") ? "" : "/"}x`));
    all("node", ["/credits", "/credits/balance", "/worlds/a.dcl.eth/comms", "/cast/watcher-token", "/rpc", "/social-rpc"]);
  });

  it("keeps the Cast stream and watch pages on the site", () => {
    all("site", ["/cast/s/abc", "/cast/w/abc"]);
  });

  it("takes the Explorer build, the avatar preview, the UI gallery and docs media from the node", () => {
    all("node", ["/play/engine/engine.wasm", "/play/service_worker.js", "/avatar-preview/", "/avatar-preview", "/assets/avatar-preview/a.js", "/ui-gallery/", "/docs/creator/images/a.png"]);
    all("site", ["/play", "/play/", "/play/other", "/avatar-previews"]);
  });
});
