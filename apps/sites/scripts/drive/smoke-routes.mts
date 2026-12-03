export type RouteAuth = "both" | "out";

export type Route = {
  path: string;
  auth: RouteAuth;
  allowConsole?: RegExp[];
};

const AUTH_PROBE = /Failed to load resource.*40[13]/;
export const ROUTES: Route[] = [
  { path: "/create", auth: "both" },
  { path: "/create/collections", auth: "out", allowConsole: [AUTH_PROBE] },
  { path: "/create/curation", auth: "out", allowConsole: [AUTH_PROBE] },
  { path: "/creator-hub/claim-name", auth: "both", allowConsole: [AUTH_PROBE] },

  // The Shop (src/features/shop); every old /marketplace page redirects to one of these.
  { path: "/shop/overview", auth: "both", allowConsole: [AUTH_PROBE] },
  { path: "/shop/items", auth: "both", allowConsole: [AUTH_PROBE] },
  { path: "/shop/names", auth: "out", allowConsole: [AUTH_PROBE] },
  { path: "/shop/lands", auth: "out", allowConsole: [AUTH_PROBE] },
  { path: "/shop/credits", auth: "out", allowConsole: [AUTH_PROBE] },
  { path: "/shop/my-favorites", auth: "out", allowConsole: [AUTH_PROBE] },
  { path: "/shop/cart", auth: "both", allowConsole: [AUTH_PROBE] },

  { path: "/", auth: "out" },
  // The web Explorer: the shell page and the HUD on the fake bridge (no engine, no WebGPU).
  { path: "/play", auth: "out" },
  { path: "/play/app.html?mock=1", auth: "out" },
  { path: "/shop", auth: "out" },
  { path: "/marketplace", auth: "out" },
  { path: "/discover", auth: "out" },
  { path: "/events", auth: "out" },
  { path: "/places", auth: "out" },
  { path: "/shop/my-items", auth: "both", allowConsole: [AUTH_PROBE] },
  { path: "/blog", auth: "out" },
  { path: "/docs", auth: "out" },
  { path: "/seasons", auth: "out" },
  { path: "/privacy", auth: "out" },
  { path: "/terms", auth: "out" },
  { path: "/content", auth: "out" },
  { path: "/content-policy", auth: "out" },
  { path: "/credits-terms", auth: "out" },
  { path: "/creator-fund-terms", auth: "out" },
  { path: "/ethics", auth: "out" },
  { path: "/press", auth: "out" },
];
