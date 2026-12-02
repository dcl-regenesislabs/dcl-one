import { execSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  EXPLORER_MACHINE_PATHS,
  EXPLORER_SECTIONS,
  type FlowSection,
  type Track,
} from "@web-core/flow-map";

const MANIFEST_FILE = ".react-router/types/+routes.ts";
const REPO = fileURLToPath(new URL("../../../", import.meta.url));


function routeManifest(): Set<string> {
  if (!existsSync(MANIFEST_FILE)) execSync("npx react-router typegen", { stdio: "inherit" });
  const src = readFileSync(MANIFEST_FILE, "utf8");
  const block = src.match(/type Pages = \{([\s\S]*?)\n\};/);
  if (!block) throw new Error(`Pages block not found in ${MANIFEST_FILE}`);
  return new Set([...block[1].matchAll(/^ {2}"([^"]+)": \{/gm)].map((m) => m[1]));
}

function collectRoutes(datasets: [string, FlowSection[]][]): Map<string, string[]> {
  const found = new Map<string, string[]>();
  for (const [name, sections] of datasets) {
    const walk = (track: Track, section: string) => {
      for (const item of track.items) {
        if (item.t === "node" && item.kind === "route") {
          const at = `${name}#${section}`;
          const prev = found.get(item.label) ?? [];
          found.set(item.label, [...prev, at]);
        }
      }
      track.branches?.forEach((b) => walk(b, section));
    };
    for (const s of sections) s.tracks.forEach((t) => walk(t, s.id));
  }
  return found;
}

const manifest = routeManifest();
const routes = collectRoutes([
  ["exflowmapdata", EXPLORER_SECTIONS],
]);

const dead: string[] = [];
for (const [label, where] of routes) {
  const path = label.replace(/[?#].*$/, "");
  if (manifest.has(path)) continue;
  dead.push(`${label} (${[...new Set(where)].join(", ")})`);
}

// Every source chip a section names must point at a file that exists in this repository.
const staleSources: string[] = [];
for (const section of EXPLORER_SECTIONS) {
  for (const key of section.machines ?? []) {
    const path = EXPLORER_MACHINE_PATHS[key];
    if (!path) staleSources.push(`${key} (${section.id}: no MACHINE_PATHS entry)`);
    else if (!existsSync(join(REPO, path))) staleSources.push(`${key} -> ${path} (${section.id})`);
  }
}
for (const [key, path] of Object.entries(EXPLORER_MACHINE_PATHS)) {
  if (!EXPLORER_SECTIONS.some((s) => s.machines?.includes(key))) {
    staleSources.push(`${key} -> ${path} (named by no section)`);
  }
}

if (dead.length) {
  console.error(`flowmap route gate: ${dead.length} route node(s) not in the route manifest:`);
  for (const d of dead) console.error(`  ${d}`);
}
if (staleSources.length) {
  console.error(`flowmap source gate: ${staleSources.length} source path(s) missing or unused:`);
  for (const d of staleSources) console.error(`  ${d}`);
}
if (dead.length || staleSources.length) process.exit(1);
console.log(`flowmap route gate: ${routes.size} route nodes all present in the route manifest`);
console.log(
  `flowmap source gate: ${Object.keys(EXPLORER_MACHINE_PATHS).length} source paths all present in the repository`,
);
