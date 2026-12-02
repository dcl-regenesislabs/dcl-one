# ADR: The /play web host lives in `apps/bevy-explorer`

- Status: Accepted
- Date: 2026-11-30
- Amends: [Shared Explorer HUD UI](2026-11-10-shared-explorer-hud-ui.md), [library/ui is the single source of UI components](2026-11-24-library-ui-single-source.md) (replaces its consequence that moves the `/play` host to the app that owns the route)

## Context

The Explorer's HUD has two hosts ([ADR](2026-11-10-shared-explorer-hud-ui.md)). `rendering/bevy-explorer/source/react-web` builds it for the desktop app and the CDN web Explorer. `apps/ui3/src/play` builds it for Sites under `/play`: the entry points (`App.tsx`, `mount.tsx`), the host modules behind `@hud-host` and `@shop-host` (`host.ts`, `shopHost.ts`), the engine launch and other libraries (`lib/`), the shell (`shell/`) and the global styles (`styles/`). Sites' route modules (`apps/sites/src/routes/routes/play.tsx` and `play_.app[.]html.tsx`) import the shell and the app document from it through `@ui/play/*`, and so does Sites' Shop wallet (`apps/sites/src/data/lib/auth/shop-wallet.ts`, for a type). The host reaches the rest of `apps/ui3/src` through relative imports: the Shop (`shop/`), its data and auth modules (`data/`) and one module of `explorer/` (`components/manaTip`). The host keeps the compiler profile and test harness of `react-web` (`apps/ui3/tsconfig.play.json` and the `play` and `play-shared` Vitest projects of `apps/ui3/vitest.config.ts`), and `play-shared` runs the shared HUD's tests against this host.

`apps/ui3` is not a destination for code and is being emptied ([ADR](2026-11-24-library-ui-single-source.md), [web application standards](../web-app-standards.md#scope-and-relation-to-the-contributor-guides)), so the host has to move. The host is Explorer integration: it launches the engine and implements the HUD's host contract. The repository already places Explorer integration in `apps/bevy-explorer`.

## Decision

- The Sites Explorer host (`App.tsx`, `mount.tsx`, `host.ts`, `shopHost.ts`, `lib/`, `shell/`, `styles/` and its tests) moves as one folder to `apps/bevy-explorer/src/play`.
- The `/play` route modules stay in Sites. Sites compiles the host through aliases.
- The folder is a standalone pnpm package: its own `package.json` and lockfile, pinned to the versions Sites uses, with its own `tsconfig.json` and `vitest.config.ts`. It is not a member of the end-to-end suite's workspace. Sites compiles it with Sites' packages.
- While it imports `apps/ui3` sources, those modules resolve their bare imports from `apps/ui3/node_modules`. So CI and local runs install `apps/ui3` before testing the package, and the package's and Sites' `resolve.dedupe` lists name every package both trees load (for example React, viem and React Query), so one copy of each reaches the bundle and the tests.
- `@hud-host` and `@shop-host` point to this folder. The package's `play` and `play-shared` Vitest projects replace those of `apps/ui3`, with the same compiler profile and harness.
- Every import that leaves the folder goes through `@ui/*`, mapped to `apps/ui3/src` in the package's `tsconfig.json` and `vitest.config.ts`: the Shop code it shares with the web Shop until that code moves to `library/`, and the `data/` modules until they move too. `explorer/components/manaTip`, which only the host uses, moves into the host.
- It is not an input of the Explorer's end-to-end suite, which drives the web build of `react-web`. The end-to-end and scenes workflows exclude `apps/bevy-explorer/src/play/**` from their `apps/bevy-explorer/**` triggers.
- Ownership stays with `@decentraland/web-applications`, through an `ownership.json` area for this path. CODEOWNERS uses the last matching line and `tooling/owners.py` writes areas in file order, so the area comes after `explorer-client`, which covers `apps/bevy-explorer`.

## Consequences

- The [web application standards](../web-app-standards.md#scope-and-relation-to-the-contributor-guides) gain a named exception: this host's wiring lives outside the app that owns the route, while the route modules stay in Sites.
- `apps/` holds code that another app compiles: Sites builds `apps/bevy-explorer/src/play`, and `apps/bevy-explorer` does not build it.
- A change to the host alone still starts the Explorer CI workflow, which runs on every pull request and on `main` pushes under `apps/bevy-explorer/**`. Its selector picks no Explorer lane for the host path, and on `main` it selects the Sites image build. The end-to-end and scenes workflows do not start.
- When the move lands, it applies this text to the repository's agent instructions (`AGENTS.md`), so that they describe the tree as it is:
  - Scope, item 3: "`/play`: Explorer (`rendering/bevy-explorer`), HUD (`library/ui/apps/hud`, `library/explorer-core`), its Sites web host (`apps/bevy-explorer/src/play`), desktop packaging (`apps/bevy-explorer`);"
  - Self-contained, public tree: "`rendering/bevy-explorer/source` is its own workspace; integration lives in `apps/bevy-explorer`, including the Sites `/play` web host (`src/play`), which Sites compiles."
  - UI standards: "(including the Play HUD in `apps/bevy-explorer/src/play/`)".
  - Explorer automation: a move of a path under `apps/bevy-explorer` updates the end-to-end suite, "except under `apps/bevy-explorer/src/play`", which the suite does not read.

### Design feasibility

Verdict: **READY**, on two conditions ([design feasibility gate](../design-feasibility.md)). The outcome is that `/play` serves, builds and tests the same host from its new path, with the same CI coverage.

| Scope | Platforms |
| --- | --- |
| Covered | Sites `/play` (dev server and the Nix image), the host's unit tests and the shared HUD tests against it, the CI selection of the Explorer, Sites, gateway and frontend jobs |
| Not affected | the `react-web` host, the desktop app, the CDN web Explorer |

Counterexamples if the folder moves before CI knows the path, each with CI green:

- `IMAGES_INPUTS` in `tooling/bevy-ci.py` lacks the path, so a change to the host alone on `main` does not rebuild the Sites image, and the deployed `/play` keeps the old host.
- The push paths and the install and test steps of `.github/workflows/development.yml` lack it, so the host's tests stop running.
- The selector in `tooling/bevy-ci.py` sends an unknown `apps/bevy-explorer/*` path to its fallback branch, so every host change runs every lane, the native matrix (the macOS Test Suite included) and the scenes.
- `GATEWAY_HUD_INPUTS` in `tooling/bevy-ci.py` and `infra/gateway/tests/explorer_routes.py` name `apps/ui3/src/play/lib/baseDomain.ts`, so a change to the host's base domain no longer selects the gateway Test Suite. The same happens if the host's no-lane branch comes before the `GATEWAY_HUD_INPUTS` branch.

Counterexamples if the move leaves the old path behind: the Sites image's file set (`infra/packages/sites.nix`) holds `apps/ui3/src` and not the new folder, so the image lacks the host; the Sites aliases, `server.fs.allow`, the `watchUi3` dev watcher and `tsconfig.json` paths fail to resolve or watch it. And if the package's install, test and typecheck steps are missing, its tests and its compiler profile (`tsc -p tsconfig.play.json`, run today only by ui3's `typecheck`) stop being checked, with CI green.

Conditions to proceed:

1. A CI wiring change lands before the move. It adds the host path to `tooling/bevy-ci.py` (a branch that selects no lane, after the `GATEWAY_HUD_INPUTS` branch; `IMAGES_INPUTS`; and the new `lib/baseDomain.ts` path beside the old one in `GATEWAY_HUD_INPUTS`), to `LINUX_ONLY` in `tooling/dev-ci.py`, to the push paths of `.github/workflows/development.yml`, and to the exclusions of the end-to-end and scenes workflows, plus the ownership area. Acceptance check: selector tests with a host path select no Explorer lane and no scenes, select the Sites image on `main`, and with the new `baseDomain.ts` path select the gateway Test Suite; `tooling/owners.py --check` passes.
2. The move carries the package's own CI and leaves nothing on the old path. It adds the package to the `development.yml` install, test and typecheck steps and pnpm cache keys, to `web_steps` in `tooling/ci-local.py`, to the Makefile's `sites-install` target and to `FRONTEND_ROOTS` in `tooling/dev-ci.py`, and drops the old `baseDomain.ts` path. Acceptance checks:
   - `rg 'ui3/src/play|@ui/play'` over `apps/sites`, `infra`, `tooling`, `.github` and `Makefile` finds nothing; `server.fs.allow` and `watchUi3` in `apps/sites/vite.config.ts` and `ui + /src` in `infra/packages/sites.nix` are checked by hand.
   - The Sites build and `nix build .#sites` pass, with the same `/play` chunks.
   - `vitest list --filesOnly` for the `play` and `play-shared` projects on the base and the head, with the path prefix rewritten, gives an empty diff, and the CI logs of the move show both projects and the package's `tsc` running from the new folder.
