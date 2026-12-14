# `library/`

Shared code ([rules](../docs/adr/2026-10-19-organizing-library-services-folders.md)).
The one exception is `ui/apps/<app>/`, which holds UI used by a single app
([shared UI library ADR](../docs/adr/2026-10-30-shared-ui-library.md)).

| Path | What | Used by |
| --- | --- | --- |
| `dcl-auth/` | Hashes, signatures, auth chains, signed fetch, wallets | catalyst, scene CLI |
| `dcl-http/` | API errors, capped bodies, JSON-RPC, outbound client | catalyst, dcl-auth |
| `dcl-metrics/` | HTTP, WebSocket and service instrumentation, Prometheus exposition | Catalyst services, Pulse, message router |
| `dcl-livekit-token/` | Offline LiveKit tokens | comms, SDK preview |
| `dcl-satellite-tiles/` | Satellite map tile paths and their Basis KTX2 to JPEG conversion; inherits nothing from the catalyst workspace, so the Explorer builds it from `library/` alone ([ADR](../docs/adr/2026-12-08-shared-satellite-tiles.md)) | Explorer (`image_processing`), catalyst (`explore`, `/satellite-maps`) |
| `dcl-scene-authoring/` | Composites, CRDT encoding | scene CLI, scene build |
| `dcl-scene-build/` | SDK7 scene build, native and WASI | sites, scene CLI tests |
| `dcl-preview-tunnel{,-protocol}/` | Preview relay and wire types | scene CLI |
| `async/` | Capped exponential backoff, bounded condition waits and HTTP probes | Shop parity/trade tooling, Redis conformance tooling |
| `catalyst-api/` | TypeScript DTOs, OpenAPI documents | sites, the `/play` web host, catalyst |
| `shop/` | The Shop's portable core: model, money, prices, sale and payment rules, cart partitioning, contract ABIs and endpoint map; plain TypeScript with no host access ([ADR](../docs/adr/2026-11-09-shop-portable-core.md)) | sites (web Shop), the `/play` web host and the in-world Shop (`ui/apps/shop`); planned: the Explorer React HUD |
| `protocol/` | The `.proto` contract, the npm package `@dcl/protocol` | Explorer (`dcl_component`), comms, social, scene CLI, scene authoring, the SDK |
| `hashing/` | The npm package `@dcl/hashing`: `hashV0`, `hashV1`, the ADR-32 and ADR-62 hashes; `@noble/hashes` is its only dependency ([ADR](../docs/adr/2026-11-13-hashing-in-dcl-one.md)) | the SDK (`sdk-commands`) |
| `js-sdk-toolchain/` | The creator SDK: `@dcl/sdk`, `ecs`, `react-ecs`, `js-runtime`, `sdk-commands`, `playground-assets` (npm, own lockfiles) | scenes; reads `protocol/` and `hashing/` |
| `web-core/` | Browser logic the web apps share, no UI: the validation seam, auth identity and request signing, WalletConnect sign-in, profile display helpers, the notification view model ([ADR](../docs/adr/2026-11-18-shared-web-logic-library.md)) | sites, the `/play` web host, `ui/` (app-specific UI under `ui/apps/`) |
| `explorer-core/` | The Explorer page's core both HUD hosts share: page-engine protocol and generated bindings, drivers, sign-in, shell messaging, analytics, server reads and the host contract; no React ([ADR](../docs/adr/2026-11-10-shared-explorer-hud-ui.md)) | react-web (the Explorer HUD and its bridge scene), the `/play` web host, sites |
| `ui/` | Shared UI foundations, components, app-specific UI (`apps/<app>/`) and Figma tooling ([standard](../docs/ui-standards.md#shared-ui-libraryui)); the Explorer HUD UI its two hosts share is `apps/hud/`, built on `explorer-core/` ([ADR](../docs/adr/2026-11-10-shared-explorer-hud-ui.md)) | Explorer React HUD (foundations, HUD UI), the `/play` web host and sites (HUD UI); planned: web apps under `apps/` |
| `vendor/rusty_enet/` | Pinned ENet-CSharp transport source, MIT license and reviewed local patches | Catalyst Pulse, native Bevy Pulse client |
| `vendor/basisu/` | Pinned Basis Universal transcoder (pure Rust), Apache-2.0 license and reviewed local patches ([ADR](../docs/adr/2026-11-04-vendored-basisu.md)) | Explorer textures (`image_processing`), `dcl-satellite-tiles` |
| `uuav/` | Native video player: the client crate the Explorer links, the sandboxed `uuav-helper` (FFmpeg 9.1, hardware decode with software fallback) and the Nix-built runtime set (`nix build .#uuav-dist`) ([ADR](../docs/adr/2026-11-03-uuav-native-video.md)) | Explorer (integration to follow) |
