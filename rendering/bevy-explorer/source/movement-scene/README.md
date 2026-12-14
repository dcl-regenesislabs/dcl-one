# movement portable scene

Scene to implement standard movement for decentraland clients.

## Origin

From https://github.com/robtfm/movement-scene at `72751a896fa7a624eef14720085894f570561078`
([decision](../../../../docs/adr/2026-11-16-explorer-movement-scene-in-tree.md)).

## Build

The scene installs with pnpm, like the Explorer's other JavaScript projects
([decision](../../../../docs/adr/2026-11-13-pnpm-default-package-manager.md)):

```sh
corepack pnpm@12.21.0 install --frozen-lockfile
corepack pnpm@12.21.0 run build
```

`build` bundles `src/index.ts` into `bin/game.js` and type-checks it.

The scene builds with the SDK published from the `experimental-bevy`
branch of `decentraland/js-sdk-toolchain`, its final build (the version is in `package.json`).
The SDK in `library/js-sdk-toolchain` does not export `AvatarMovement` or
`AvatarMovementInfo`, and its `raycastSystem` has no `shape` or `includeWorld` option
([decision](../../../../docs/adr/2026-10-26-sdk-in-dcl-one.md)); the scene uses all of them.

## Tests

```sh
corepack pnpm@12.21.0 run typecheck
corepack pnpm@12.21.0 test
```

`test` runs the unit tests in `test/` with Node.js's test runner, and fails when it finds no test
file or a file runs no test. `test/run.mjs` bundles each `*.test.ts` file with the scene modules it
imports, by esbuild, a development dependency pinned to the version the SDK's `sdk-commands`
builds the scene with. The SDK's runtime entry (`@dcl/sdk`) and the engine's `~system/*` modules
exist only inside the engine, so the bundle replaces them with empty modules. A test reaches the
scene's logic through its exported functions: the vertical model's state and step
(`src/vertical.ts`), the steep face the ground casts find and the slope state (`src/ground.ts`,
`src/slope.ts`), the gait each key moves at under an input modifier (`src/parameters.ts`), the
reply's horizontal velocity and the move speed the animation reads (`src/horizontal.ts`), the
animator and its state machine (`src/animator.ts`, `src/character-animator.ts`), the animator's
parameters as the scene derives them from the movement model, with the jump, glide, slope slide and
emote rules and the gait of a move the engine makes itself (`src/animation-parameters.ts`), that
move's emote rule (`src/emote.ts`), the 0.25 s blend out of standing when the animation turns
non-idle, a playing emote included (`src/start-blend.ts`), the movement sounds each tick lists, with the glider's opening
and closing timed with the clips that open and close it (`src/sounds.ts`), the glider's loops, their
volumes and where they play (`src/glider-sound.ts`), and the files the scene preloads, which must
hold every audio file under `assets/` (`src/index.ts`).

`typecheck` checks the scene (`tsconfig.json`, which covers `src/`) and then the tests with the
modules they import (`test/tsconfig.json`), with Node.js's types in place of the scene runtime's.
The tests and `test/run.mjs` are not part of the deployed scene (`.dclignore`). The Explorer CI job
*Movement scene* runs both commands when the scene's directory or that workflow changes.

## Updating the glider

The seven `Gliding_*.glb` clips in `assets/animations` reference the same four `glider-*.png`
files by relative URI. Keep the images beside the clips when exporting new animations.
Embedding them in each clip makes the renderer upload a separate copy for every clip.
Run `pnpm test` with Git LFS assets checked out to verify the references.

## Ground handling

The engine moves the avatar by collide-and-slide alone (step 6 of the algorithm described in
`library/protocol/proto/decentraland/sdk/components/avatar_movement.proto`), so the scene keeps it
on the ground in its reply (`src/vertical.ts`, `src/horizontal.ts`):

- slope limit: on the ground, the move into a slope steeper than 46.5 degrees is cut to reach it
  no sooner than the next reply lands, where collide-and-slide would slide the avatar up it;
- ground following: on the ground, the reply adds the vertical speed that moves it along the
  walkable ground under its centre, so a move up a slope keeps its horizontal speed and a move
  down one keeps to it;
- ground snap: off ground it stood on, the avatar follows walkable ground down by up to 0.15m
  beyond the ground's slope, measured from the ground or the edge it stood on; a larger drop is an
  edge it walks off;
- step up: the avatar climbs a riser from 0.05m to 0.45m high. A move at 5.5m/s or faster climbs
  ahead of the riser and reaches the tread with the face; a slower one climbs once it touches the
  face, over 0.1s;
- steep face: off walkable ground, on a face steeper than 46.5 degrees, the avatar slides down
  at g along the face, less a scene's steady force up (`src/slope.ts`); faces that hold it still
  leave it stuck, which counts as ground for the jump, the fall and the pose, not for the
  horizontal move. The rules and their numbers are in the
  [decisions guide](../../docs/guidelines/decisions.md#deliberate-divergences-from-unity), under
  "The local player slides down a face too steep to stand on".

It reads the ground with four casts a tick: the avatar's capsule and a ray down from the feet,
the capsule along the facing (1.3m) and a ray down onto the tread past the face that cast finds.

## Publication

The scene ships with the engine, like the HUD's bridge scene
([decision](../../../../docs/adr/2026-11-30-movement-scene-publication.md)): each web and desktop
build exports it as a static realm, `MovementScene`, and runs it as the default portable, so those
builds run the scene of their own commit.

- **Web.** `apps/bevy-explorer/build-web.py` runs `export-web` into the web app's
  `movement-scene/static/`. Sites serves it at `/play/movement-scene/`, the CDN package carries it
  beside the bridge scene (the npm package does not), and the web pages pass it as
  `bundledPortables`, which the engine runs when the url has no `?portables=`. A pull request's
  web preview therefore runs that pull request's scene. The HUD's dev server (`pnpm run dev` in
  `react-web`, which `just wasm` runs) runs the scene's live preview on :8101 instead, beside the
  bridge scene's on :8100, and the page passes that; there is no switch to the export.
- **Desktop.** Bevy Explorer / Desktop runs `export-native` into `assets/movement-scene`, which
  the engine reads beside the executable, as it reads the bridge scene, when `--portables` is
  absent.

Both scripts run `../scripts/scene-export.mjs`, which exports the bridge scene too: they build the
scene with `--production`, export it with its content url relative to the realm, and fail if a
file of the scene is still a Git LFS pointer, as `just native-*` then does:

```sh
git lfs pull --include "rendering/bevy-explorer/source/movement-scene/**"
corepack pnpm@12.21.0 run export-native   # assets/movement-scene, for a native run of this checkout
```

A run without that export, the headless binaries and a host that ships none load the world
`movecontroller.dcl.eth` (`DEFAULT_PORTABLES` in `crates/system_api_types/src/web_params.rs`).
That world is deployed by hand, separately from releases, once for each environment
(`decentraland.zone` here, `decentraland.org` for the other):

```sh
corepack pnpm@12.21.0 exec sdk-commands deploy --target-content https://worlds-content-server.decentraland.zone
```

To try a change without exporting, serve the scene (`corepack pnpm@12.21.0 run start`) and pass
its address with `--portables` or `?portables=`.
