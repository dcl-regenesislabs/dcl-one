import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import { validateImplAlias } from "../../../../library/web-core/validate/vite.mjs";

const at = (path: string) => fileURLToPath(new URL(path, import.meta.url));
const library = (path: string) => at("../../../../library/" + path);

export default defineConfig({
  resolve: {
    alias: [
      validateImplAlias(),
      { find: /^@play\/shop\/api$/, replacement: at("./shop/api/index.ts") },
      { find: "@catalyst-api", replacement: library("catalyst-api") },
      { find: "@shop", replacement: library("shop") },
      { find: "@web-core", replacement: library("web-core") },
      // The Explorer HUD UI (library/ui/apps/hud) and the behaviours this host supplies to it.
      { find: "@hud-host", replacement: at("./host.ts") },
      // What this host supplies to the in-world Shop UI (library/ui/apps/shop).
      { find: "@shop-host", replacement: at("./shopHost.ts") },
      { find: "@hud", replacement: library("ui/apps/hud") },
      { find: "@explorer-core", replacement: library("explorer-core") },
      { find: /^@dcl\/one-ui$/, replacement: library("ui/index.ts") },
      { find: /^@dcl\/one-ui\/text-styles\.module\.css$/, replacement: library("ui/foundations/typography/text-styles.module.css") },
      { find: /^@dcl\/one-ui\//, replacement: library("ui/") },
    ],
    // library/ has no node_modules of its own: every package it loads resolves to this package's copy, so one React,
    // viem and React Query run.
    dedupe: ["viem", "zod", "@walletconnect/sign-client", "qrcode-generator", "react", "react-dom", "@tanstack/react-query", "@noble/curves", "@noble/hashes", "@testing-library/react", "@testing-library/user-event", "@testing-library/dom", "@testing-library/jest-dom"],
  },
  // The HUD UI, the Sites assets (the bar's wordmark) and the shared images (AnimatedBackground's) live outside this
  // package; their assets load through the dev server.
  server: { fs: { allow: [".", library("ui/apps/hud"), library("explorer-core"), library("web-core"), library("ui/apps/sites/assets"), library("ui/apps/shop"), library("ui/assets")] } },
  plugins: [react()],
  test: {
    environment: "jsdom",
    globals: true,
    // HUD tests render the whole shell with lazy chunks; the default 5 s fails under shared-machine load.
    testTimeout: 15000,
    execArgv: ["--no-experimental-webstorage"],
    projects: [
      {
        // This host under the harness the Explorer HUD was written for upstream
        // (react-web/vitest.config.ts): its own setup file, no CSS processing.
        extends: true,
        test: {
          name: "play",
          include: ["**/*.test.{ts,tsx}"],
          exclude: ["**/node_modules/**", "**/*.browser.test.ts"],
          setupFiles: ["test/setup.ts"],
          css: false,
        },
      },
      {
        // The shared HUD UI's and the Explorer page core's tests against this host (host.ts);
        // react-web runs the same tests against its own.
        extends: true,
        test: {
          name: "play-shared",
          include: ["../../../../library/ui/apps/hud/**/*.test.{ts,tsx}", "../../../../library/explorer-core/**/*.test.{ts,tsx}"],
          setupFiles: ["test/setup.ts"],
          css: false,
          sequence: { hooks: "list" },
        },
      },
      {
        // Tests that drive Chrome or Chromium over the DevTools protocol (Sites' harness, serving this package).
        // `pnpm test` leaves them out; `pnpm test:browser` runs them, with BROWSER_PATH or CHROME_PATH naming the
        // browser when it is not in a usual place.
        extends: true,
        test: {
          name: "play-browser",
          include: ["test/**/*.browser.test.ts"],
          environment: "node",
        },
      },
      {
        // The portable Shop core and the checkout suites shared by its browser hosts.
        extends: true,
        test: {
          name: "shop-core",
          dir: library("."),
          include: ["shop/**/*.test.ts", "ui/apps/shop/checkout/**/*.test.ts"],
          environment: "node",
        },
      },
      {
        // The browser logic this host shares with Sites (library/web-core).
        extends: true,
        test: {
          name: "web-core",
          dir: library("web-core"),
          include: ["**/*.test.ts"],
        },
      },
    ],
  },
});
