import fs from "node:fs";
import { builtinModules } from "node:module";
import { fileURLToPath } from "node:url";
import { defineConfig, esmExternalRequirePlugin, type Plugin } from "vite";
import { DEFAULT_BACKEND, previewData } from "./data.mts";

const APP = fileURLToPath(new URL("../..", import.meta.url));
const DOCS_FS = fileURLToPath(new URL("./docs-fs.mts", import.meta.url));

// Writes what the worker imports as its data before the bundle reads it.
function previewDataFile(): Plugin {
  return {
    name: "preview-data",
    buildStart() {
      const backend = (process.env.SITES_PREVIEW_BACKEND || DEFAULT_BACKEND).replace(/\/$/, "");
      fs.writeFileSync(`${APP}build/preview-data.json`, JSON.stringify(previewData(APP, backend)));
    },
  };
}

// A worker has no node_modules and no disk: the optional native Postgres client is absent, and the docs reader gets docs-fs.mts.
function workerModules(): Plugin {
  const diskImport = 'import fs from "node:fs";';
  return {
    name: "worker-modules",
    enforce: "pre",
    resolveId(source) {
      return source === "pg-native" ? "\0absent" : null;
    },
    load(id) {
      return id === "\0absent" ? "export default undefined;" : null;
    },
    transform(code, id) {
      if (!id.endsWith("/build/server/index.js")) return null;
      if (code.split(diskImport).length !== 2) throw new Error("The Sites server no longer imports node:fs once: update docs-fs.mts");
      return code.replace(diskImport, `import fs from ${JSON.stringify(DOCS_FS)};`);
    },
  };
}

// Cloudflare gives a worker no file address, which the bundle's own loader and its asset links read at start.
function workerAddress(): Plugin {
  return {
    name: "worker-address",
    renderChunk: (code) => code.replaceAll("import.meta.url", '"file:///preview/_worker.js"'),
  };
}

// Bundles the preview worker and every package it imports into one file, so it ships without node_modules.
export default defineConfig({
  publicDir: false,
  plugins: [previewDataFile(), workerModules(), workerAddress(), esmExternalRequirePlugin({ external: [/^node:/, ...builtinModules] })],
  ssr: { noExternal: true, target: "node" },
  build: {
    ssr: "scripts/preview/worker.mts",
    outDir: "build/preview-worker",
    emptyOutDir: true,
    target: "esnext",
    rollupOptions: {
      output: { format: "esm", entryFileNames: "_worker.js", inlineDynamicImports: true },
    },
  },
});
