# /play web host

The Sites `/play` web host of the Explorer: the entry points (`mount.tsx`, `shell/mount.ts`), the app (`App.tsx`), the host modules behind `@hud-host` (`host.ts`) and `@shop-host` (`shopHost.ts`), the engine launch and other libraries (`lib/`), the web shell that holds the wallet (`shell/`) and the global styles (`styles/`). The shared HUD it runs is `library/ui/apps/hud` and `library/explorer-core`; the `/play` route modules are in `apps/sites/src/routes/routes/play*.tsx` ([ADR](../../../../docs/adr/2026-11-30-play-web-host-in-bevy-explorer.md)).

Sites compiles this folder through its `@play/*`, `@hud-host` and `@shop-host` aliases, with its own packages. This package exists for the host's type check and tests, under the compiler profile and harness of `rendering/bevy-explorer/source/react-web`. `test/versions.test.ts` checks that its versions match `apps/sites/package.json`.

Imports into `apps/ui3/src` (the Shop and data modules it shares with the web Shop) go through `@ui/*`. Those modules resolve their packages from `apps/ui3`, so install it first:

```sh
pnpm --dir apps/ui3 install --frozen-lockfile
pnpm --dir apps/bevy-explorer/src/play install --frozen-lockfile
pnpm --dir apps/bevy-explorer/src/play typecheck
pnpm --dir apps/bevy-explorer/src/play test
```

`pnpm test` runs two Vitest projects: `play`, this folder's tests, and `play-shared`, the shared HUD's tests (`library/ui/apps/hud`, `library/explorer-core`) against this host. `pnpm test:browser` runs `play-browser`, the tests under `test/browser` that drive Chrome or Chromium through `apps/ui3`'s browser harness (`BROWSER_PATH` or `CHROME_PATH` names the browser when it is not in a usual place). The end-to-end suite in `apps/bevy-explorer/e2e` does not read this folder.
