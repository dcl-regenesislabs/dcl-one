import { defineConfig, mergeConfig } from "vitest/config";
import viteConfig from "./vite.config.ts";

export default mergeConfig(
  viteConfig,
  defineConfig({
    test: {
      css: { include: [/\/shop\/.*\.css(?:\?.*)?$/, /\/ParcelAtlas\/InteractiveParcelMap\.module\.css(?:\?.*)?$/] },
      // The editor scene runs its own tests (editor-scene/test/run.mjs).
      exclude: ["**/node_modules/**", "**/dist/**", "test/e2e/**", "editor-scene/**"],
      // three loads as its ES build, so a test's vi.mock("three") can spread the real module (avatar preview tests).
      server: { deps: { inline: [/\/node_modules\/three\//] } },
      projects: [
        {
          extends: true,
          test: {
            name: "sites",
            exclude: ["**/node_modules/**", "**/dist/**", "test/e2e/**", "editor-scene/**", "src/**/*.browser.test.ts"],
          },
        },
        {
          // Tests that drive Chrome or Chromium over the DevTools protocol. `pnpm test` leaves them out;
          // `pnpm test:browser` runs them, with BROWSER_PATH or CHROME_PATH naming the browser when it is not
          // in a usual place.
          extends: true,
          test: {
            name: "sites-browser",
            include: ["src/**/*.browser.test.ts"],
            environment: "node",
          },
        },
      ],
    },
  }),
);
