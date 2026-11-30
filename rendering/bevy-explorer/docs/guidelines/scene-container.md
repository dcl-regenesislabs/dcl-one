# The scene container

A scene is code the Explorer did not write. It runs as a wasm guest: the host keeps the loop,
and the guest reaches the engine only through the imports the host gives it. The decision and
its reasons are in the
[ADR](../../../../docs/adr/2026-11-17-explorer-scene-container.md); this page is how it is
put together and how to work on it. `../scene-runtime` is the folder beside `source/` with the
guest, the rewrite, the test scenes and the tools ([its README](../../scene-runtime/README.md)
has how each is built).

## The two hosts

- Native: `crates/dcl_wasmtime` (wasmtime), in the scene sidecar (`crates/dcl_deno_ipc`).
- Web: `deploy/web/engine/scene_guest.js`, in the scene's sandbox worker.

A guest exports `dcl_abi_version`, `dcl_on_start`, `dcl_on_update(dt)` and `dcl_resume`, and
imports `dcl`. A scene whose `main` is a wasm module is its own guest. That is not a supported
scene format yet: the imports and the method ids may change without notice.

A JavaScript scene runs in the interpreter guest (`../scene-runtime/js-guest`: QuickJS built
to wasm), which also imports `dcl_engine`, through which the host hands it the scene's
bundle. A scene's own module that imports `dcl_engine` never starts. Every JavaScript scene
runs there, the movement scene and the system scene included. That guest also exports
`dcl_profile_start` and `dcl_profile_stop`, for [`/scene_profile`](#where-a-scenes-script-time-goes).

## What a scene can call

The methods behind `dcl.call` are `crates/dcl_js/src/guest_api`, shared by both hosts: one
file to a service, a method named `<service>/<rpc>` (`Runtime/ReadFile`), a request and a
reply that are protobuf messages.

- A service a scene calls through a `~system` module is one of
  `library/protocol/proto/decentraland/kernel/apis`, and its messages are the ones generated
  from those files. The interpreter guest makes every `~system` module from the same
  descriptors, so a new method needs the host's implementation and a rebuild of the guest.
- `Http`, `WebSocket`, `Intl` and `LocalStorage` are the host's own: the interpreter guest's
  runtime calls them to give a scene `fetch`, `WebSocket`, `Intl` and `localStorage`, and no
  scene calls them. Their messages are `crates/dcl_js/proto` (package `explorer.scene_host`),
  which is not part of the protocol, so the SDK has no module for them.
- `BevyExplorerApi` is the system scene's. It has no messages: the guest runs the module V8
  runs (`crates/dcl_js/src/modules/SystemApi.js`) as it is, and each op it calls goes to the
  host by name with its arguments and result as JSON
  (`crates/dcl_js/src/guest_api/bevy_explorer_api.rs`). The host refuses any scene but the
  system scene. Its channel to the page is a `BroadcastChannel` over the same three ops V8 has
  it over on native.

A method's id is its service's place in `guest_api/mod.rs` and its own place in the service's
`METHODS`: add at the end.

## The network, storage and `Intl`

- A scene's requests and sockets go through the same permission, allowance and limits on both
  platforms (`crates/dcl_js/src/request_policy.rs`, `socket_policy.rs`; see
  [security](security.md) and [running](running.md)). On native what sends and carries them
  is `crates/dcl_js/src/fetch_transport.rs` and `socket_transport.rs`, whichever engine runs
  the scene.
- A scene's `localStorage` is the host's to keep (`crates/dcl_js/src/local_storage.rs`), out
  of the scene's reach. An entry is kept by the player it was stored for, the store holds
  10 MiB at the most, and the whole of it is one JSON object, saved at each change: on native
  to `local_storage.json` in the scene's storage folder (`LocalStorage/<digest of its storage
  root>` in the app's local data, which the engine's command to clear a scene's storage
  removes), and on web to the scene's file in the page's private file system. Keys are listed
  in sorted order. What a scene stored on native while it ran in V8 is in that engine's own
  database in the same folder, and is not read.
- The interpreter guest carries no locale data: its `Intl` asks the host, which answers from
  ICU4X on native (`crates/intl_host`), with the user's locale and time zone where a scene
  names none, and from the browser's own `Intl` on web (`crates/dcl_wasm/src/intl_host.js`).

## Deployed scenes and the native core

The interpreter guest has a native core that an SDK built from `library/js-sdk-toolchain`
hands its components, stores and user interface to. A deployed scene carries its own copy of
an older SDK's engine, which the guest would interpret. Where the rewrite
(`../scene-runtime/scene_rewrite`) has a table for that SDK build, the scene's engine is
replaced as it starts by a library that works with the core; any other scene runs as it is.
Each scene logs which it was.

### A library a scene carries

A bundle carries other libraries besides the SDK, and the guest interprets them. A scene that
is rewritten also has some methods of one of them replaced: the physics library cannon-es,
which does most of the work of a tick in the scenes that use it.

- The rewrite knows a method by the print of its body
  (`../scene-runtime/scene_rewrite/src/carried.rs`, `scene_rewrite/tables/cannon-es@0.20.0`),
  and by the prints of the methods whose work goes with it. A bundle that has all of those
  has the method replaced, whichever release it was built from; one that does not keeps it.
  The methods are `SAPBroadphase.collisionPairs`, `Narrowphase.sphereTrimesh`,
  `Narrowphase.convexConvex`, `GSSolver.solve` and `ArrayCollisionMatrix.reset`.
- A replaced method calls the rewrite's library
  (`../scene-runtime/rewrite-library/lib/cannon.ts`), which calls the guest's native code
  (`cannon` on the core: `../scene-runtime/js-guest/src/cannon.rs`). The library's objects
  stay the scene's: the native code reads them, does the method's work and writes the result
  where the method writes it.
- The result has to be the method's own: the same numbers by the same arithmetic in the same
  order, and what is added to a list in the order the method adds it. Where the native code
  is not sure of what it was handed (a field that is not a number, an object whose methods
  are no longer the library's), it changes nothing and the method's own body runs, which the
  bundle keeps.
- Each scene logs which methods were replaced.

## What a client needs built

`just scene-runtime` builds the interpreter guest, the rewrite's packed tables and its library
into `assets/scene-runtime` (`js_guest.wasm`, `tables.txt`, `library.js`); `just native-debug`
does that where it has not been done, and `just wasm` copies them to
`deploy/web/engine/pkg-guest` and `pkg-rewrite`, where the page fetches them, with the rewrite
built as a module of its own. Without them no JavaScript scene starts.

A distributable build takes them from `apps/bevy-explorer/build-scene-runtime.py`, which builds
the same four files and places them for a native client, for the web, or both. `build-web.py`
runs it, and the web package is refused without them. In CI one job, `Scene runtime`, builds
them and keeps them in the cache under a key of what they are built from
(`SCENE_RUNTIME` in `tooling/play-artifact.py`); the jobs that carry or run them take them from
there (`.github/actions/bevy-explorer-scene-runtime`).

A packaged native client carries them in its scene sidecar: `dcl_deno_ipc` built with
`--features embed-scene-runtime` holds the three files that were in `assets/scene-runtime` when
it was compiled and reads none from disk, so it runs scenes in the guest it was built with
wherever it is installed and started from. `build-headless.py` and the desktop workflow build
it so. A build without the feature, a developer's and the scene tests', looks for the files
under the working directory, in the checkout and beside the executable.

## Debugging a scene's JavaScript

Run scenes outside the container:

- Native: V8 is behind a feature of the scene sidecar (`crates/dcl_deno_ipc`, `v8`), which the
  default build leaves out. `just v8=true native-debug --v8` builds it in and runs every
  JavaScript scene in V8; add `--inspect <scene hash>` to hold that scene until a debugger
  attaches. Without `--v8` the same build runs scenes in the container. `crates/dcl_deno` is
  also what the container's tests compare the guest with.
- Web: add `sceneJs` to the page's parameters. Scenes then run in the sandbox worker's own
  JavaScript engine, where the browser's debugger can step through them. A scene is less
  tightly confined there, so the page asks before it starts, as it does for the other
  parameters a link must not set unseen.

## Where a scene's script time goes

`/scene_profile [seconds]` in the chat or the console (10 seconds unless told, 60 at the most)
lists the functions the script of the scene the player stands in spent its time in: first by
the function that was running, then by every function on the stack, each in milliseconds an
update and as a share of the script's time. It works on any scene in the container, on both
hosts, deployed or in preview, and costs nothing while no one asks.

- The request goes to the scene with the engine's other messages
  (`RendererResponse::Profile`), and the reply (`SceneResponse::Profile`) comes after the first
  update past those seconds of the scene's time, so a scene that is not updating does not
  answer. `crates/dcl_js/src/profile.rs` is what both hosts ask after each update and what
  reads the guest's account, and `crates/scene_inspector/src/profile.rs` is the command and
  its table.
- The interpreter guest notes its script's stack each millisecond of script time
  (`../scene-runtime/js-guest/src/profile.rs`), so the times are the guest's, not V8's: they
  are what the scene costs where it runs.
- The build to profile is one that keeps its names, made with the SDK in this repository:
  `sdk-commands build` without `--production`, or a preview. It runs as it was built and
  carries its source map, so a place in it is named by the file it was built from
  (`src/systems/doors.ts:12:5`; `crates/dcl_js/src/source_places.rs` reads the map).
- Any other bundle's places are places in the bundle as it runs (`scene.js:13:73614`). A
  production build has the minified names and no map. A bundle that was rewritten begins with
  the rewrite's library and is not the lines it was built as, so its map is not used.
- A function is its name and file. One with no name counts as one function for each place
  it made a call from.
- A line and column are where the function last made a call, not the line that was running.
- Time in a function that is not the script's (a built-in such as `Array.prototype.sort`, the
  native core, a call the host answers at once) is its caller's own, at the line of the call.
- A scene whose `main` is a wasm module, and a scene run in V8 or in the worker's own
  JavaScript engine, answers that no profile is kept.

The debug panel's "Scene Script Profile" section runs it and shows what the last one found.

To see what a scene's bundle logs and sends over a few ticks without a client, and to profile
a tick, see
[the tests](../../source/crates/dcl_wasmtime/src/wasm_guest/tests/README.md).
