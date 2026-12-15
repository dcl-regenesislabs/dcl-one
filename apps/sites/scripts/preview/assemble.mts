// Writes a website preview as a Cloudflare Worker: the client files, the worker and its Wrangler configuration.
// Usage: node scripts/preview/assemble.mts <output dir>, after `pnpm run build` and the preview worker build.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const DEFAULT_WORKER = "dcl-one-sites-preview";
// Node's modules in the worker need a date from 2026-08-04, the first with nodejs_compat on by default.
export const COMPATIBILITY_DATE = "2026-09-01";

// Cloudflare's limits on the Workers Paid plan, checked here so a build over one fails before the upload.
const MAX_WORKER_BYTES = 64 * 1024 * 1024;
const MAX_FILE_BYTES = 25 * 1024 * 1024;
const MAX_FILES = 100_000;

function files(dir: string): string[] {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const file = path.join(dir, entry.name);
    return entry.isDirectory() ? files(file) : [file];
  });
}

// The worker is bundled already, and answers every request itself before it asks for a client file.
export function wranglerConfig(worker: string): string {
  return [
    `name = ${JSON.stringify(worker)}`,
    'main = "worker.js"',
    "no_bundle = true",
    `compatibility_date = "${COMPATIBILITY_DATE}"`,
    'compatibility_flags = ["nodejs_compat"]',
    "workers_dev = true",
    "preview_urls = true",
    "",
    "[assets]",
    'directory = "client"',
    'binding = "ASSETS"',
    "run_worker_first = true",
    "",
    "[previews]",
    "",
  ].join("\n");
}

export function assemble(app: string, out: string, worker = DEFAULT_WORKER): void {
  fs.rmSync(out, { recursive: true, force: true });
  const client = path.join(out, "client");
  fs.cpSync(path.join(app, "build/client"), client, { recursive: true });
  const all = files(client);
  const large = all.find((file) => fs.statSync(file).size > MAX_FILE_BYTES);
  if (large) throw new Error(`${path.relative(client, large)} is over Cloudflare's 25 MiB file limit`);
  if (all.length > MAX_FILES) throw new Error(`${all.length} client files are over Cloudflare's ${MAX_FILES} file limit`);
  const bundle = path.join(app, "build/preview-worker/_worker.js");
  if (fs.statSync(bundle).size > MAX_WORKER_BYTES) throw new Error("The preview worker is over Cloudflare's 64 MiB limit");
  fs.copyFileSync(bundle, path.join(out, "worker.js"));
  fs.writeFileSync(path.join(out, "wrangler.toml"), wranglerConfig(worker));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const out = process.argv[2];
  if (!out) {
    console.error("Usage: node scripts/preview/assemble.mts <output dir>");
    process.exit(1);
  }
  assemble(fileURLToPath(new URL("../..", import.meta.url)), path.resolve(out), process.env.SITES_PREVIEW_WORKER || DEFAULT_WORKER);
  console.log(`[preview] ${out}`);
}
