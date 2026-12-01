# ADR: The shared Explorer HUD: `library/explorer-core` and `library/ui/apps/hud`

- Status: Accepted
- Date: 2026-11-10
- Amended by: [The /play web host lives in `apps/bevy-explorer`](2026-11-30-play-web-host-in-bevy-explorer.md) (where the Sites host lives and which Vitest projects run the shared tests against it)

## Context

The Explorer's React DOM HUD has two hosts. `rendering/bevy-explorer/source/react-web` builds it
for the desktop app and the CDN web Explorer. `apps/ui3/src/play` builds it for Sites under
`/play`. Each host held its own copy of the HUD, nearly identical: the hosts differ in their entry
points, how they reach services, sign-in and a few presentation details, such as the native HUD
routing profile images through its own proxy.

Part of that code is not UI. The page-engine protocol and the bindings generated from the
Explorer's Rust structs are a contract between the engine, the bridge scene and both hosts. The
drivers, sign-in, shell messaging, analytics and server reads are plain TypeScript.

## Decision

Share the HUD in two layers. Dependencies point one way: each host depends on both layers, the UI
on the core, and the core on neither.

- **`library/explorer-core`, imported as `@explorer-core/*`: the Explorer page's core.** The
  page-engine protocol and generated bindings (`engine/`), the driver contract and drivers, sign-in,
  shell messaging, analytics, the server reads written without React, and the host contract. It
  imports no React and nothing of the HUD UI; `boundary.test.ts` enforces it. The bridge scene and
  the bindings generator use it directly.
- **`library/ui/apps/hud`, imported as `@hud/*`: the HUD UI.** Components, styles, assets and the
  React state around the core: the session (`features/session/useEngineSession.ts`), its stores,
  and the hooks over the core's server reads. It is the app-specific UI the
  [shared UI library ADR](2026-10-30-shared-ui-library.md) places in `library/ui/apps/<app>/`.

The rules both layers follow:

- **One way down to the hosts.** Shared code imports only the two layers and the packages the hosts
  already pin. A behavior the hosts implement differently comes from the module `@hud-host`, which
  each host maps to its own `host.ts` implementing `library/explorer-core/hostContract.ts`. The
  mapping is a build-time alias (`paths` in each host's `tsconfig.json`, `resolve.alias` in its
  Vite and Vitest configurations), so code one host leaves out never reaches its bundle. A flow only
  one host has comes in the same way: react-web's benchmark autopilot is its `unattendedRun`.
- **The host module stays below the HUD.** A host's `host.ts` and what it imports never import
  shared code that reads `@hud-host`, so loading the host module does not load the HUD.
- **No packages of their own.** Neither layer adds to a `package.json`. Each host resolves React
  and the other packages to its own copy (`paths`, `resolve.dedupe`), at the versions it pins.
- **The HUD's conventions.** Both layers keep the compiler profile and style of `react-web`, which
  type-checks them and runs their tests; `apps/ui3`'s `play-shared` Vitest project runs the same
  tests against `/play`'s host, so each host's own behaviors are covered. `library/ui`'s lint and formatting skip `apps/hud`; its
  `hud` Vitest project also runs the UI tests that need only `library/ui`'s packages (all but
  `apps/hud/test/hosted/`). Tests of a host's own files stay in that host.
- **One copy of the bindings.** The TypeScript generated from the Explorer's Rust structs is tracked
  once, in `library/explorer-core/engine/generated`.
  `rendering/bevy-explorer/source/scripts/gen-ts-bindings.sh` writes it, and the Sites import checks
  the tracked copy against the build.
- **Hosts keep only their own code.** Each host keeps its entry points, shell, host module and the
  libraries behind it (the engine's launch included), an `App.tsx` that renders the shared `HudApp`
  with its drivers and Shop page, its global stylesheet and what only it has. Where the two copies had drifted, the shared one kept the fix or feature either host
  had.

### Layout

`library/explorer-core` is used by the Explorer's own build (react-web and its bridge scene) and
by Sites' `/play` host, as the [layout ADR](2026-10-19-organizing-library-services-folders.md)
requires of `library/`. It is a TypeScript source library, like `library/shop`, so that ADR's crate
rules do not apply.

## Consequences

Changing shared code changes both hosts. `react-web` type-checks both layers, and both hosts run their tests;
the HUD artifact's inputs and CI selection include both (the computed
`rendering/bevy-explorer/source/react-web/shared-inputs.json` contract). Sites runs this same HUD, so
the separate review of a Sites copy against the Explorer's, and its lock hash, are retired.
The Explorer client team owns both folders. Server reads live in the core and their React hooks in the
UI (for example `features/events/eventsApi.ts` and `useLiveEventCount.ts`); one component still
fetches directly (`components/WorldVisitModal.tsx`); the in-world Shop's UI imports `apps/ui3/src/shop`, so it
stays in `/play` until those imports are in `library/`.
