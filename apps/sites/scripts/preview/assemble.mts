// Writes a website preview in Vercel's prebuilt layout: the client files, one function and the routes.
// Usage: node scripts/preview/assemble.mts <output dir>, after `pnpm run build` and the preview function build.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { NODE_PREFIXES, PLAY_WEB_ENTRIES, sitesApiRoutes } from "../node-routes.ts";

// The node a preview talks to: every path this site does not serve goes there.
export const DEFAULT_BACKEND = "https://dcl.dev";

export type Route = {
  src?: string;
  dest?: string;
  headers?: Record<string, string>;
  continue?: boolean;
  handle?: "filesystem";
};

const FUNCTION = "/index";

function escape(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function toBackend(lookahead: string, backend: string): Route {
  return { src: `^(?=${lookahead})(/.*)$`, dest: `${backend}$1` };
}

export function previewRoutes(backend = DEFAULT_BACKEND, apiRoutes = sitesApiRoutes()): Route[] {
  const playWeb = PLAY_WEB_ENTRIES.map(escape).join("|");
  return [
    { src: "^/assets/(?!avatar-preview/).+$", headers: { "cache-control": "public, max-age=31536000, immutable" }, continue: true },
    { handle: "filesystem" },
    // The web Explorer build and the docs media, which a preview does not carry.
    toBackend(`/play/(?:${playWeb})(?:/|$)`, backend),
    toBackend("/(?:avatar-preview|ui-gallery)(?:/|$)", backend),
    toBackend("/assets/avatar-preview/", backend),
    toBackend("/docs/.+\\.(?!md$|json$|data$)[A-Za-z0-9]+$", backend),
    ...apiRoutes.map((route): Route => ({ src: `^${escape(route)}.*$`, dest: FUNCTION })),
    ...NODE_PREFIXES.map((key) => toBackend(key.startsWith("^") ? key.slice(1) : escape(key), backend)),
    { src: "^/.*$", dest: FUNCTION },
  ];
}

function copyDocsText(from: string, to: string): void {
  for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
    const source = path.join(from, entry.name);
    if (entry.isDirectory()) copyDocsText(source, path.join(to, entry.name));
    else if (/\.(md|json)$/.test(entry.name)) {
      fs.mkdirSync(to, { recursive: true });
      fs.copyFileSync(source, path.join(to, entry.name));
    }
  }
}

export function assemble(app: string, out: string, backend = DEFAULT_BACKEND): void {
  fs.rmSync(out, { recursive: true, force: true });
  const fn = path.join(out, "functions", `${FUNCTION.slice(1)}.func`);
  fs.cpSync(path.join(app, "build/client"), path.join(out, "static"), { recursive: true });
  fs.mkdirSync(fn, { recursive: true });
  fs.copyFileSync(path.join(app, "build/preview-function/index.mjs"), path.join(fn, "index.mjs"));
  copyDocsText(path.join(app, "content/docs"), path.join(fn, "content/docs"));
  const config = {
    runtime: "nodejs24.x",
    handler: "index.mjs",
    launcherType: "Nodejs",
    shouldAddHelpers: false,
    supportsResponseStreaming: true,
    maxDuration: 60,
    environment: { CATALYST_URL: backend, NODE_ENV: "production" },
  };
  fs.writeFileSync(path.join(fn, ".vc-config.json"), `${JSON.stringify(config, null, 2)}\n`);
  const routes = previewRoutes(backend, sitesApiRoutes(path.join(app, "src/routes/routes")));
  fs.writeFileSync(path.join(out, "config.json"), `${JSON.stringify({ version: 3, routes }, null, 2)}\n`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const out = process.argv[2];
  if (!out) {
    console.error("Usage: node scripts/preview/assemble.mts <output dir>");
    process.exit(1);
  }
  const backend = (process.env.SITES_PREVIEW_BACKEND || DEFAULT_BACKEND).replace(/\/$/, "");
  assemble(fileURLToPath(new URL("../..", import.meta.url)), path.resolve(out), backend);
  console.log(`[preview] ${out}: talks to ${backend}`);
}
