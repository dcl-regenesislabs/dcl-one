# ADR: Remove `apps/ui3`

- Status: Accepted
- Date: 2026-12-02
- Amends: [The /play web host lives in `apps/bevy-explorer`](2026-11-30-play-web-host-in-bevy-explorer.md) (its `@ui/*` imports and the `apps/ui3` install before testing the host), [library/ui is the single source of UI components](2026-11-24-library-ui-single-source.md) (its `apps/ui3/src/components` kit)

## Context

`apps/ui3` was not a destination for code and was being emptied ([ADR](2026-11-24-library-ui-single-source.md)). Its Shop, data, atoms and public files have moved to the app that owns each route or to `library/`. What stayed was its package, its Vitest and TypeScript configuration, a few tests and the CI leg that ran them, plus the `library/shop` and `library/web-core` suites, which ran as ui3 Vitest projects and resolved their packages from `apps/ui3/node_modules`.

## Decision

`apps/ui3` is deleted. Each part lives here:

| Part | Where it lives |
| --- | --- |
| Web Shop pages, routes and data wiring | `apps/sites/src/features/shop` and `apps/sites/src/routes/shop` |
| Shop UI and in-world Shop | `library/ui/apps/shop` |
| Shop portable core | `library/shop` |
| Shop API host wiring, its client test and the credits wire fixtures | `apps/bevy-explorer/src/play/shop/api` |
| Data modules, generated contracts and the `/play` HUD host | `apps/bevy-explorer/src/play` (`data/`, `generated/`) |
| Atoms the Creator Hub renderer and inspector build from | `apps/creator-hub/packages/creator-hub/renderer/src/atoms` |
| Legacy primitives embedded in Scene CLI previews | `library/ui/apps/sites/primitives.css`. The Sites Shop test and UI token guard read its declarations as their legacy token inventory. |
| Surface tokens | `library/ui/apps/sites/surface-tokens.css` |
| Public assets for Sites and Play, including the fallback event poster embedded by Catalyst | `apps/sites/public` |
| Browser test harness | `apps/sites/src/features/test-utils/browser/harness.ts`, used by Sites' and `/play`'s `*.browser.test.ts` |

- The `/play` web host runs the `library/shop` and `library/web-core` tests as its `shop-core` and `web-core` Vitest projects. The `shop-core` project also runs the purchase engine tests in `library/ui/apps/shop/checkout`. The host’s `typecheck` script checks both libraries' own compile profiles. Their `tsconfig.json` files resolve packages from `apps/bevy-explorer/src/play/node_modules`.
- The web CI job has two legs, `sites` and `play`. The Sites leg also runs Sites' browser tests, and saves the pnpm store.
- The web host imports Sites' Shop reads and market transaction helpers. Sites uses the host's Shop API across checkout, market and discovery. Testing the host requires the Sites dependencies to be installed too.
- The `@ui` alias is gone from Sites and from the `/play` web host.

## Consequences

- No package installs `apps/ui3` any more: `make sites-install`, `tooling/dev.py`, `tooling/ci-local.py` and CI install the `/play` web host and Sites only.
- `tooling/ui_standards.py` keeps one shrinking kit, `library/ui/apps/sites/shared`.
- Code comments that name an `apps/ui3` file as its origin are provenance and stay as written.
