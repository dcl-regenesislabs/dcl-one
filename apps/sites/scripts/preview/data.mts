// What a preview's worker knows from its build: its node, the client files, the routes and the docs text.
import fs from "node:fs";
import path from "node:path";
import { NODE_PREFIXES, PLAY_WEB_ENTRIES, sitesApiRoutes } from "../node-routes.ts";
import type { RouteTable } from "./routes.ts";

// The node a preview talks to: every path this site does not serve goes there.
export const DEFAULT_BACKEND = "https://dcl.dev";

export type PreviewData = RouteTable & { docs: Record<string, string> };

function walk(dir: string, keep: (name: string) => boolean, prefix = ""): string[] {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const name = `${prefix}${entry.name}`;
    if (entry.isDirectory()) return walk(path.join(dir, entry.name), keep, `${name}/`);
    return keep(entry.name) ? [name] : [];
  });
}

export function previewData(app: string, backend = DEFAULT_BACKEND): PreviewData {
  const docs = path.join(app, "content/docs");
  return {
    backend,
    files: walk(path.join(app, "build/client"), () => true).map((name) => `/${name}`).sort(),
    copied: walk(path.join(app, "public"), () => true).map((name) => `/${name}`).sort(),
    apiRoutes: sitesApiRoutes(path.join(app, "src/routes/routes")),
    nodePrefixes: [...NODE_PREFIXES],
    playWebEntries: [...PLAY_WEB_ENTRIES],
    docs: Object.fromEntries(
      walk(docs, (name) => /\.(md|json)$/.test(name)).sort().map((name) => [name, fs.readFileSync(path.join(docs, name), "utf8")]),
    ),
  };
}
