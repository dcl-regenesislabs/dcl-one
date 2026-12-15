import { describe, expect, it } from "vitest";
import { previewHandler } from "./serve.ts";
import type { RouteTable } from "./routes.ts";

const TABLE: RouteTable = {
  backend: "https://backend.example",
  files: ["/assets/app.js", "/assets/event-default.webp", "/favicon.ico", "/errors/404.html"],
  copied: ["/assets/event-default.webp", "/favicon.ico"],
  apiRoutes: [],
  nodePrefixes: ["/api/", "/rpc"],
  playWebEntries: ["engine"],
};

function preview() {
  const upstream: { request: Request; init?: RequestInit }[] = [];
  const stored: Request[] = [];
  const handle = previewHandler(
    TABLE,
    async (request) => new Response(`site ${new URL(request.url).pathname}`),
    (async (request: Request, init?: RequestInit) => {
      upstream.push({ request, init });
      return new Response("node", { status: 302, headers: { location: "/elsewhere" } });
    }) as typeof fetch,
  );
  const assets = {
    fetch: async (request: Request) => {
      stored.push(request);
      return new Response("file", { headers: { "content-type": "text/javascript", "cache-control": "public, max-age=0" } });
    },
  };
  return { upstream, stored, get: (path: string, init?: RequestInit) => handle(new Request(`https://preview.example${path}`, init), assets) };
}

describe("previewHandler", () => {
  it("renders the site's pages", async () => {
    const { get, upstream, stored } = preview();
    expect(await (await get("/events?x=1")).text()).toBe("site /events");
    expect(upstream).toHaveLength(0);
    expect(stored).toHaveLength(0);
  });

  it("serves a hashed client file as immutable and any other with the host's own caching", async () => {
    const { get, stored } = preview();
    const hashed = await get("/assets/app.js");
    expect(await hashed.text()).toBe("file");
    expect(hashed.headers.get("cache-control")).toBe("public, max-age=31536000, immutable");
    expect(hashed.headers.get("content-type")).toBe("text/javascript");
    expect((await get("/assets/event-default.webp")).headers.get("cache-control")).toBe("public, max-age=0");
    expect((await get("/favicon.ico")).headers.get("cache-control")).toBe("public, max-age=0");
    expect(stored.map((request) => new URL(request.url).pathname)).toEqual(["/assets/app.js", "/assets/event-default.webp", "/favicon.ico"]);
  });

  it("asks the host for a page file at its path without .html", async () => {
    const { get, stored } = preview();
    await get("/errors/404.html");
    expect(new URL(stored[0].url).pathname).toBe("/errors/404");
  });

  it("sends the node's paths to the node with the request as it came and hands back its redirect", async () => {
    const { get, upstream } = preview();
    const response = await get("/api/places?limit=1", { method: "POST", body: "{}", headers: { "x-test": "1" } });
    expect(response.status).toBe(302);
    expect(response.headers.get("location")).toBe("/elsewhere");
    const [{ request, init }] = upstream;
    expect(request.url).toBe("https://backend.example/api/places?limit=1");
    expect(request.method).toBe("POST");
    expect(request.headers.get("x-test")).toBe("1");
    expect(await request.text()).toBe("{}");
    expect(init?.redirect).toBe("manual");
  });

  it("forwards a WebSocket upgrade to the node", async () => {
    const { get, upstream } = preview();
    await get("/rpc", { headers: { upgrade: "websocket" } });
    expect(upstream[0].request.headers.get("upgrade")).toBe("websocket");
  });
});
