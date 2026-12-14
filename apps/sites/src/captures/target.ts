// The Sites target of library/ui's capture runner: this folder's page (index.html, entry.tsx) built for production with
// Sites' own aliases and defines, and served with the build's chunks, Sites' public files and the shared fonts.
import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build, loadConfigFromFile, type Plugin, type PluginOption } from "vite";
import type { CaptureTarget } from "../../../../library/ui/captures/runner.ts";

const SITES = fileURLToPath(new URL("../..", import.meta.url));
const REPO = path.resolve(SITES, "../..");
const PAGE = path.join(SITES, "src", "captures");
const PUBLIC = path.join(SITES, "public");
/** The fonts Sites' public/fonts is filled from (scripts/prepare-public.mts), served as it serves them. */
const FONTS = path.join(REPO, "library", "ui", "apps", "sites", "assets");

/** The plugins the page needs: Sites' app plugins (React Router, prerendering, dev servers) are left out. */
const KEPT = new Set(["library-noble"]);

async function buildPage(outDir: string): Promise<void> {
  const environment = process.env.NODE_ENV;
  process.env.NODE_ENV = "production";
  try {
    const loaded = await loadConfigFromFile({ command: "build", mode: "production" }, path.join(SITES, "vite.config.ts"));
    if (!loaded) throw new Error("Sites has no vite.config.ts");
    const { config } = loaded;
    // The config's plugins nest in arrays and promises: flattened and awaited to the plugins themselves, only the kept ones.
    const flat = async (option: PluginOption): Promise<Plugin[]> => {
      const resolved = await option;
      if (Array.isArray(resolved)) return (await Promise.all(resolved.map(flat))).flat();
      return resolved ? [resolved] : [];
    };
    const plugins = (await flat(config.plugins ?? [])).filter((plugin) => KEPT.has(plugin.name));
    await build({
      configFile: false,
      root: PAGE,
      base: "/",
      mode: "production",
      logLevel: "silent",
      define: config.define,
      resolve: config.resolve,
      worker: config.worker,
      plugins,
      build: { outDir, emptyOutDir: true },
    });
  } finally {
    if (environment === undefined) delete process.env.NODE_ENV;
    else process.env.NODE_ENV = environment;
  }
}

export const sitesTarget: CaptureTarget = {
  name: "sites",
  build: buildPage,
  serve: (pathname, scratch) => {
    if (pathname === "/") return { file: path.join(scratch, "index.html") };
    const relative = path.normalize(decodeURIComponent(pathname)).replace(/^[/\\]+/, "");
    if (relative.startsWith("..")) return undefined;
    // Sites' public/fonts is generated from the shared fonts, so they are served from where it copies them.
    const folders = relative.startsWith("fonts/") ? [FONTS] : [scratch, PUBLIC];
    for (const folder of folders) {
      const file = path.join(folder, relative);
      if (file.startsWith(folder + path.sep) && existsSync(file)) return { file };
    }
    return undefined;
  },
  stamp: { cwd: REPO, paths: ["library/ui", "apps/sites"] },
  reducedMotion: true,
};
