// Answers a preview's request: client files from the host, the node's paths from the node, the rest from the site.
import { router, type RouteTable } from "./routes.ts";

export type Assets = { fetch(request: Request): Promise<Response> };
export type Site = (request: Request) => Promise<Response>;

const IMMUTABLE = "public, max-age=31536000, immutable";

export function previewHandler(table: RouteTable, site: Site, upstream: typeof fetch = fetch) {
  const target = router(table);
  const copied = new Set(table.copied);
  return async (request: Request, assets: Assets): Promise<Response> => {
    const url = new URL(request.url);
    switch (target(url.pathname)) {
      case "file": {
        // Cloudflare serves a page file at its path without ".html" and redirects the full name there.
        const stored = new URL(url.pathname.replace(/\.html$/, ""), url);
        const found = await assets.fetch(new Request(stored, request));
        // Only a name the build hashed changes when its bytes do.
        if (!url.pathname.startsWith("/assets/") || copied.has(url.pathname)) return found;
        const response = new Response(found.body, found);
        response.headers.set("cache-control", IMMUTABLE);
        return response;
      }
      case "node":
        // The node's redirects and WebSocket upgrades reach the browser as the node answered them.
        return upstream(new Request(`${table.backend}${url.pathname}${url.search}`, request), { redirect: "manual" });
      default:
        return site(request);
    }
  };
}
