# explorer-core

The Explorer page's core, shared by both HUD hosts (`rendering/bevy-explorer/source/react-web` and
Sites' `apps/bevy-explorer/src/play`) and by the Explorer's bridge scene: the page-engine protocol and the
bindings generated from the Explorer's Rust structs (`engine/`), the drivers' contract, sign-in,
shell messaging, analytics, the server reads written without React, and the host contract
(`hostContract.ts`, which each host's `@hud-host` module implements). The HUD UI,
`library/ui/apps/hud`, is built on it.

Explorer core owns the commerce receipt contract shared by the Play shell and the Rust analytics
crate. The shell checks receipt fields before posting them with the payer's address to the HUD.
The engine reads the same contract when it accepts page receipts and prepares the anonymous
analytics payload. Both builds consume the JSON directly. [Commerce receipt contract](features/shop/commerceWire.json)

It imports no React and nothing of the HUD UI (`boundary.test.ts`). It has no `package.json`:
each host resolves its packages to its own copy. `react-web` type-checks it and runs its tests
(`pnpm test` there); the `/play` host's `play-shared` Vitest project (`apps/bevy-explorer/src/play`) runs them again against that host. Decision: [ADR](../../docs/adr/2026-11-10-shared-explorer-hud-ui.md).
