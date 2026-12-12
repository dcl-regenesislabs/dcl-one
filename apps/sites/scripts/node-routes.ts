// The paths the browser calls on the node from this site's origin; the rest are this app's.
// A key that starts with "^" is a regular expression; any other key is a path prefix.
import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";

export const NODE_PREFIXES: readonly string[] = [
  "/about",
  "/content/",
  // A world's /about names its scene files at the node's root /contents/ (as the
  // single-domain gateway serves them), so a world /play loads reads them there.
  "/contents/",
  "/lambdas",
  "/api/",
  "/places/api/",
  "/events/api/",
  // The Events page reads the event list here from the browser too (`fetchEvents`).
  "/events/v1/",
  "/shop-api",
  "/marketplace-api",
  "/social-api",
  "/notifications/",
  "/v1/",
  "/presence",
  "/world-storage",
  "/worlds-content-server",
  "/builder-api",
  "/camera-reel-service",
  "/report-user",
  "/transactions-api",
  // The tip forward (/play's Donate), signed by the login: the node tells the creator `tip_received`.
  "/events-notifier/",
  "/price/",
  "/_play",
  "/auth-api",
  // The NAME banned list (library/shop/names/api.ts) and the image derivatives
  // (`/media/convert`) the cards request.
  "/dcl-lists",
  "/media/",
  // The operator plane (src/main.rs): credits, the relay and the imposter store.
  "^/credits(?:[/?]|$)",
  "/rpc",
  "/bvimposters",
  // The scene workers' routing map and third-party proxy (scene_proxy.rs).
  "/_scene",
  // The web Explorer (/play) reaches the rest of the gateway's prefix table
  // (services/catalyst/tests/conformance/routes.tsv) from this origin: the realm
  // provider, comms, asset bundles, feature flags, badges and the social relay.
  "/realm-provider-ea",
  "/archipelago-ea-stats",
  "/asset-bundle-registry",
  "/ab-cdn",
  // The satellite map photos the Shop's LAND map and cards show (satelliteImagery.ts), and their manifest.
  "/satellite-maps/",
  "/assets-cdn",
  "/config",
  "/feature-flags",
  "/events-assets-099ac00",
  "/opensea",
  "/comms-gatekeeper",
  // The Admin Toolkit posts a Cast presentation here, and the slide pictures come back on the same prefix.
  "/cast-presenter-service",
  // A world's /about names its room sign-in at this origin's root, which the gateway's `location /` sends to the node.
  "^/worlds/[^/]+/(?:scenes/[^/]+/)?comms(?:[/?]|$)",
  // Cast 2.0: the gateway's `^~ /cast/` alias to the gatekeeper, except the stream and watch
  // pages (/cast/s/, /cast/w/), which are this app's (infra/gateway/gateway.py).
  "^/cast/(?!s/|w/)",
  "/badges",
  "/profile-images",
  "/signatures-api",
  "/social-rpc",
  "/metamorph-api",
  "/autotranslate-server",
  "/world-manifest.json",
  "/WorldManifest.json",
];

// The files of the web Explorer build served under /play/, beside the client's own /play files.
export const PLAY_WEB_ENTRIES: readonly string[] = [
  "engine",
  "bridge-scene",
  "movement-scene",
  "service_worker.js",
  "preview_realm.js",
  "sites-play.json",
];

// Sites resource routes that share the /api prefix with the node's explore API,
// read from the route files (`api.<segment>.*` -> /api/<segment>) the way
// deploy/nix/sites.nix derives the nginx table, so dev and the host agree.
export function sitesApiRoutes(routesDir = fileURLToPath(new URL("../src/routes/routes", import.meta.url))): string[] {
  const segments = new Set<string>();
  for (const name of readdirSync(routesDir)) {
    const m = /^api\.([^.$_]+)/.exec(name);
    if (m && /\.(tsx?|ts)$/.test(name) && !/\.(test|spec)\.tsx?$/.test(name)) segments.add(m[1]);
  }
  return [...segments].sort().map((s) => `/api/${s}`);
}
