import type { Config } from "@react-router/dev/config";

export default {
  ssr: true,
  appDirectory: "src/routes",
  // A test that builds Sites for production (src/routes/root.layers.browser.test.ts) names a directory of its own
  // here, since a build first empties its directory: build/ holds what `pnpm start` serves and the saved captures.
  buildDirectory: process.env.SITES_TEST_BUILD_DIRECTORY || "build",
  routeDiscovery: { mode: "initial" },
} satisfies Config;
