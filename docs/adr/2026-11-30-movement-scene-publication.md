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
same relation to the engine and already ships inside every build: a static export
(`sdk-commands export-static`) in the web package and in the desktop bundle's `assets/`.

## Decision

**The scene ships in every build, as the bridge scene does.** The build exports it with
`rendering/bevy-explorer/source/scripts/movement-scene-export.mjs` (the scene's `export-web` and
`export-native` scripts): a production build, then a static realm `MovementScene` whose scene
content url is relative (`../`), so it resolves beside the realm wherever the realm is served or
read from. The export refuses Git LFS pointers in the scene's assets.

- **Web.** `apps/bevy-explorer/build-web.py` exports it into the web app's
  `movement-scene/static/`. The tested web app carries it to Sites (`tooling/play-artifact.py`
  requires `movement-scene/static/MovementScene/about`, Sites serves it at `/play/movement-scene/`,
  and `tooling/image-smoke.py` checks the served realm and entity against the build), and the CDN
  package job copies it into the package directory beside the bridge scene. The CDN upload
  (`decentraland/actions/cdn-deploy`) takes that directory as it is; the npm package leaves the
  scene out (`deploy/web/.npmignore`), and its consumers load the world.
- **Desktop.** Bevy Explorer / Desktop exports it into `assets/movement-scene`, which every
  package copies beside the executable.
- **Headless.** `apps/bevy-explorer/build-headless.py` exports it the same way and copies it
  beside the engine into `dist/headless/<target>/assets/movement-scene`, which the headless
  archives, the tested CI distribution and the container image carry. The npm package of the scene
  server leaves it out: a scene server runs no startup scenes.

**Each host names the bundled scene as the default portable.** The engine's own default stays the
world (`DEFAULT_PORTABLES`), for hosts that ship no export.

- The web pages pass it as `bundledPortables`, a host option no entry url sets: /play
  (`apps/ui3/src/play/lib/engineLaunch.ts`) the realm under its own directory, beside the bridge
  scene Sites serves; the standalone web app (`react-web/src/lib/engineLaunch.ts`) the realm under
  its versioned base, beside its bridge scene. Its dev server names the export only under
  `?bundled`; without that the engine keeps the world, and with it but before the scene's
  `export-web` has written the export, the engine gives the scene up and the player stands still.
  The engine echoes no set of its own to the page's url sync (`deploy/web/engine/boot.js`), so the
  address bar keeps only a link's own `?portables=`.
- The native binary, and the headless binary in a client run (without `--server-mode`), take
  `assets/movement-scene/MovementScene` as `bundled_portables` when one of their roots holds it,
  as the native binary finds the bridge scene (`src/bundled.rs`), and run it when `--portables` is
  absent. No command-line flag sets `bundled_portables`. A release build looks only in the
  executable's directory, so it runs the scene it ships or none, never an export in its working
  directory or at the checkout path it was built from; a debug build (`cargo run`, whose executable
  sits in `target/`) looks there after. Without an export they load the world.

An explicit `--portables` / `?portables=` still replaces the default, so a scene under development
is tried with its preview server as before; an empty one runs no portable, on web as natively.
Only the engine's own scenes are pinned: the bundled scene's source or the world
`movecontroller.dcl.eth`, whichever list names them, and the worlds the
`alfa-global-portable-experiences` feature flag adds. They stay out of the player's portables
list and `getPortableExperiencesLoaded`, are never stopped by a scene or `/stop_portable`, and are
never paused by a scene's `portableExperiences` toggle. A link that adds a portable to the
movement scene keeps the movement scene pinned. Any other scene a given set names runs as the
player's portable, listed,
stoppable and paused like a scene's, whatever its realm is called, so a link cannot start a scene
the player neither sees nor stops. Every startup portable, given or not, keeps the startup retries
and lookup deadline, which a preview server started beside the client needs; the ui scene (the
HUD's bridge scene) has one lookup with no deadline, so a slow server delays the HUD rather than
losing it until a reload. A refused export removes the previous one, so no older scene runs as
the build's. When a given set has no
movement scene, neither a world of `DEFAULT_PORTABLES`, by name or by its url on a worlds server,
nor a realm named `MovementScene`, the engine warns at start that the player walks only if one of
the given scenes drives the movement. A preview server's address carries no such name, so the
warning also comes when it serves the movement scene.

## Alternatives

- **Deploy the world from CI with each environment's engine.** Zone would follow `main` and org
  would need a manual deploy after each org rollout. It needs a deployment wallet and its secret
  in the repository, leaves a window in which an environment runs a new engine with the old scene,
  and still serves one scene to every client version of an environment, including installed
  desktop clients.
- **Publish pull request previews of the scene and add `?portables=` to the preview link.** It
  covers previews only; with the scene in the build, every preview runs its own scene with no link
  change.

## Consequences

- Every web, desktop and headless build, previews included, runs the movement scene of its own
  commit. A change to the scene reaches users with the engine rollout that carries it, with no
  separate step.
- A scene change rebuilds the web app, the desktop bundle and the headless distribution, but not
  the WASM engine: the scene is no engine input (`tooling/play-artifact.py`).
- The web package, the desktop bundle and the headless distribution are about 20 MB larger,
  mostly the scene's animations.
- The world `movecontroller.dcl.eth` remains the fallback for clients that name it or find no
  export: the Creator Hub scene editor's own engine page, which takes the engine from npm, the Nix
  `bevy-explorer` package, which installs the binaries alone, and a desktop or headless binary run
  without an export beside it, such as a checkout that has not run `export-native` or whose
  scene's Git LFS files are not pulled. It is deployed by hand, separately from releases.
- The `dcl` CLI's web join link names no portables, so the player page runs the scene it ships,
  or its engine's default world. The worlds server serves that world to a page on any origin: its
  `/world/<name>/about` and `/contents/<entity>` answer `Access-Control-Allow-Origin: *`, preflight
  included (worlds-content-server.decentraland.org, 2026-12-01).
