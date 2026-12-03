# `library/shop`

The Shop's portable core ([ADR](../../docs/adr/2026-11-09-shop-portable-core.md)): the model (addresses, assets, chains, money, purchases, settlement and
its wire shapes), card prices, sale and rarity rules, the price slider, currency formatting,
payment rules and copy, cart partitioning and the Credits + MANA split of a cart (`cart/splitPlan.ts`), the in-world cart model and purchase line rules (`cart/inWorld.ts`, `cart/lines.ts`: storage, locks and ids come from the host), the try-on URN (`detail/lib/tryOn.ts`), the avatar preview's renderer selectors (`detail/lib/pickRenderer.ts` chooses the full or lite renderer from device readings the host passes in; `detail/lib/frameRenderer.ts` chooses Bevy, Unity or Babylon from that choice and the feature flags), the spend guard, contract ABIs and the `/shop-api`
endpoint map. Every Shop host imports it as `@shop/*`: the web Shop in `apps/sites`, the in-world Shop in
`library/ui/apps/shop` and the `/play` web host in `apps/bevy-explorer/src/play`. The Explorer React HUD is to follow.

## Rules

- TypeScript modules only: no components, scripts or styles, no React or TanStack.
- Its modules import only the core itself, `@catalyst-api/*` and `viem`. Hosts resolve `viem`
  to their own copy (`resolve.dedupe` in Vite, `paths` in `tsconfig.json`), since this folder
  has no `node_modules`.
- It reaches for no host. `tsconfig.json` compiles the modules against ES alone, plus the
  globals every host has (`globals.d.ts`: `console`, `TextEncoder`, `URL`, `URLSearchParams`,
  `AbortSignal` as a type only, and the `DOMException` constructor). So `window`, `document`,
  `fetch`, storage, `location`, `WebSocket`, `process` or `import.meta.env` do not compile.
  Configuration, identity, signers and wallets stay in the hosts and are passed in.
- `boundary.test.ts` checks the imports (static, side-effect, dynamic and `require`), that the
  compile profile stays ES only, and that every module loads in node with no DOM. Tests may also
  import `vitest` and `node:` builtins, and are not held to the ES-only profile.

## Tests

The `/play` web host runs them as its `shop-core` Vitest project (`pnpm --dir apps/bevy-explorer/src/play test`). Its
`typecheck` script checks them under its own `tsconfig.json` and the modules under this folder's.
