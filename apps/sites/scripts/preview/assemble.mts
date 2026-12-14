// Writes a website preview as a Cloudflare Pages project: the client files, the worker and its Wrangler configuration.
// Usage: node scripts/preview/assemble.mts <output dir>, after `pnpm run build` and the preview worker build.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const DEFAULT_PROJECT = "dcl-one-sites-preview";
// Node's modules in the worker need a date from 2026-08-04, the first with nodejs_compat on by default.
export const COMPATIBILITY_DATE = "2026-09-01";

// Cloudflare's limits, checked here so a build over one fails before the upload.
const MAX_WORKER_BYTES = 64 * 1024 * 1024;
const MAX_FILE_BYTES = 25 * 1024 * 1024;
const MAX_FILES = 20_000;

function files(dir: string): string[] {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const file = path.join(dir, entry.name);
    return entry.isDirectory() ? files(file) : [file];
  });
}

export function wranglerConfig(project: string): string {
  return [
    `name = ${JSON.stringify(project)}`,
    'pages_build_output_dir = "dist"',
    `compatibility_date = "${COMPATIBILITY_DATE}"`,
    'compatibility_flags = ["nodejs_compat"]',
    "",
  ].join("\n");
}

export function assemble(app: string, out: string, project = DEFAULT_PROJECT): void {
  fs.rmSync(out, { recursive: true, force: true });
  const dist = path.join(out, "dist");
  fs.cpSync(path.join(app, "build/client"), dist, { recursive: true });
  const client = files(dist);
  const large = client.find((file) => fs.statSync(file).size > MAX_FILE_BYTES);
  if (large) throw new Error(`${path.relative(dist, large)} is over Cloudflare Pages' 25 MiB file limit`);
  if (client.length > MAX_FILES) throw new Error(`${client.length} client files are over Cloudflare Pages' ${MAX_FILES} file limit`);
  const worker = path.join(app, "build/preview-worker/_worker.js");
  if (fs.statSync(worker).size > MAX_WORKER_BYTES) throw new Error("The preview worker is over Cloudflare's 64 MiB limit");
  fs.copyFileSync(worker, path.join(dist, "_worker.js"));
  fs.writeFileSync(path.join(out, "wrangler.toml"), wranglerConfig(project));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const out = process.argv[2];
  if (!out) {
    console.error("Usage: node scripts/preview/assemble.mts <output dir>");
    process.exit(1);
  }
  assemble(fileURLToPath(new URL("../..", import.meta.url)), path.resolve(out), process.env.SITES_PREVIEW_PAGES_PROJECT || DEFAULT_PROJECT);
  console.log(`[preview] ${out}`);
}
