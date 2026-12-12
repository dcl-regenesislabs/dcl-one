import { defineConfig } from "vite";

// Bundles the preview function and every package it imports into one file, so it ships without node_modules.
export default defineConfig({
  publicDir: false,
  ssr: { noExternal: true, target: "node" },
  build: {
    ssr: "scripts/preview/handler.mts",
    outDir: "build/preview-function",
    emptyOutDir: true,
    target: "node24",
    rollupOptions: {
      external: ["pg-native"],
      output: { format: "esm", entryFileNames: "index.mjs", inlineDynamicImports: true },
    },
  },
});
