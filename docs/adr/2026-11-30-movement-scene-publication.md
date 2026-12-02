# ADR: The movement scene ships with the engine, like the bridge scene

- Status: Accepted
- Date: 2026-11-30
- Amends: [Keep the Explorer's movement scene in the Explorer tree](2026-11-16-explorer-movement-scene-in-tree.md), its World item

## Context

A portable scene, `rendering/bevy-explorer/source/movement-scene`, computes the local player's
movement, and the engine runs it at startup unless `--portables` / `?portables=` names other
scenes ([in-tree decision](2026-11-16-explorer-movement-scene-in-tree.md)). The engine loaded it
from the world `movecontroller.dcl.eth`, which it resolves on the worlds content server of its base
domain: decentraland.zone and decentraland.org each had their own copy, deployed by hand. Every
client ran whatever its environment's world held, whatever its own engine version, and a pull
request that changed the scene could be tried only by serving the scene locally and passing
`?portables=`.

The engine and the scene change together: a scene that uses an engine feature breaks an engine
that lacks it, and the scene carries no code for older engines. The HUD's bridge scene has the
same relation to the engine and already ships inside the web and desktop builds: a static export
(`sdk-commands export-static`) in the web package and in the desktop bundle's `assets/`.

## Decision

**The scene ships in the web and desktop builds, as the bridge scene does.** The build exports it
with `rendering/bevy-explorer/source/scripts/scene-export.mjs` (the scene's `export-web` and
`export-native` scripts), the script that exports the bridge scene, so the two scenes' exports
are made the same way: a production build, then a static realm `MovementScene` whose scene
content url is relative (`../`), so it resolves beside the realm wherever the realm is served or
read from. The export fails on a Git LFS pointer anywhere in the scene outside `node_modules` and
`bin`, as the shared UI's checks do, and a refused or failed export removes the previous one.

- **Web.** `apps/bevy-explorer/build-web.py` exports it into the web app's
  `movement-scene/static/`. The tested web app carries it to Sites (`tooling/play-artifact.py`
  requires `movement-scene/static/MovementScene/about`, Sites serves it at `/play/movement-scene/`,
  and `tooling/image-smoke.py` checks the served realm and entity against the build), and the CDN
  package job copies it into the package directory beside the bridge scene. The npm package leaves
  the scene out (`deploy/web/.npmignore`), and its consumers load the world. The HUD's dev
  server runs the scene's live preview instead, as it runs the bridge scene's
  (`react-web/vite.config.ts`): dev runs both scenes' live previews and builds ship their exports,
  with no switch between them.
- **Desktop.** Bevy Explorer / Desktop exports it into `assets/movement-scene`, which every
  package copies beside the executable.

**Each host supplies the bundled scene as a default, never as a link's portables.** The web pages
pass it as `bundledPortables`, a host option no entry url sets: /play
(`apps/bevy-explorer/src/play/lib/engineLaunch.ts`) the realm under its own directory, the
standalone web app (`react-web/src/lib/engineLaunch.ts`) the realm under its versioned base, or on
its dev server the live preview's. The native binary looks
for `assets/movement-scene/MovementScene` in the roots and order in which it finds the bridge scene
(`src/main.rs`). The engine runs that scene only when `portables` is absent, and never writes it
back into the url, so a reload takes the host's default again. Because `portables` stays absent,
the worlds the `alfa-global-portable-experiences` feature flag lists still join the session. With
no bundled scene the engine's own default stands, the world (`DEFAULT_PORTABLES`).

The bundled scene is a startup portable, as the world it replaces is: the engine starts it at
launch from `LaunchOptions::portable_sources` and treats it as it treats that world.

## Alternatives

- **Deploy the world from CI with each environment's engine.** Zone would follow `main` and org
  would need a manual deploy after each org rollout. It needs a deployment wallet and its secret
  in the repository, leaves a window in which an environment runs a new engine with the old scene,
  and still serves one scene to every client version of an environment, including installed
  desktop clients.
- **Pass the bundled scene as the page's `portables`.** The flag's global portables join only a
  session whose `portables` is absent, so the page's default would keep them out.

## Consequences

- Every web and desktop build, previews included, runs the movement scene of its own commit. A
  change to the scene reaches players with the engine release that carries it, with no separate
  step.
- A scene change rebuilds the web app and the desktop bundle, but not the WASM engine: the scene
  is no engine input (`tooling/play-artifact.py`).
- The web package and the desktop bundle are about 20 MB larger, mostly the scene's animations.
- The world `movecontroller.dcl.eth` remains the fallback for clients that find no export: the
  Creator Hub scene editor's own engine page, which takes the engine from npm, the Nix
  `bevy-explorer` package, which installs the binaries alone, the headless binaries, and a desktop
  binary run without an export, such as a checkout that has not run `export-native`. It is
  deployed by hand, separately from releases.
