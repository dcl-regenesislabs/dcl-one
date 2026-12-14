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
scene format yet: the imports and the method ids may change without notice. Its module has to
declare one memory with a maximum of at most 512 MiB (8,192 pages), or it never starts.

A JavaScript scene runs in the interpreter guest (`../scene-runtime/js-guest`: QuickJS built
to wasm), which also imports `dcl_engine`, through which the host hands it the scene's
bundle and takes the wasm the guest makes of a scene's
[hot functions](#hot-functions-are-compiled). A scene's own module that imports
`dcl_engine` never starts. Every JavaScript scene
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
- `Host` is the host's own too, and has no messages. Its `NextTurn` is answered with nothing
  once the host has had a turn, after the answers that were there before it: a scene's
  `setImmediate` is that call. The native host answers it as it collects the calls that have
  finished; the web host answers it itself, from a task of the scene's worker.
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
Each scene logs which it was. The rewrite parses what a scene ships, so both hosts run it as a
wasm module of its own (`scene_rewrite.wasm`), a fresh instance per scene held to 512 MiB and
5 s natively: a bundle that makes it fail runs as it is.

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

## Hot functions are compiled

The interpreter guest compiles the functions a scene spends its time in to wasm while the
scene runs (`../scene-runtime/js-guest/src/jit.rs`;
[its README](../../scene-runtime/js-guest/README.md) has what the compiled code does in
line). Nothing is asked of a scene or of how it was built, and a scene sends and logs what it
would interpreted: where compiled code meets something it does not handle, it hands the
function back to the interpreter at the instruction it had reached.

- **Which functions.** A function's calls are counted, and each turn of a loop in it as eight.
  The count halves with every update. A function that reaches the threshold (200) in two
  updates is compiled; one without a loop only if it is plain enough to be called without the
  interpreter's frame and little of it is calls into the runtime. So nothing is compiled
  while a scene starts, and a scene in which nothing is hot compiles nothing. A compiled
  function that keeps handing back is interpreted again for good.
- **The host's part** is one import, `dcl_engine.jit_compile(ptr, len)`. The guest hands
  over a wasm module; the host compiles and instantiates it and answers with where its
  function is in the guest's function table, or with a negative number, after which those
  functions stay interpreted. The module is given the guest's memory, the guest's function
  table and the guest's own exports named `jit_*`, and nothing else: compiled code reaches
  what the guest reaches. A host answers with a negative number for a module over 4 MiB, for
  one that brings a memory of its own, once it has taken 1,024 from the guest, and once the
  guest has handed it 256 MiB in all, compiled or not. Native:
  `jit_compile` in `crates/dcl_wasmtime/src/wasm_guest.rs`.
  Web: `jit_compile` in `deploy/web/engine/scene_guest.js`.
- **When.** Functions that become hot wait to be compiled together: one, four or fifteen
  updates after the first of them (the more are compiled already, the longer), or at once
  when 64 are waiting. They are compiled where an update has put its messages to the engine
  and the guest is left waiting for the answer, so the scene's messages are not held back by
  it; an update that never waits for the engine has them compiled as the next one starts.
  Each time, the host is handed one module holding every function compiled so far, whose
  table entries take the place of the earlier ones, so that compiled functions call each
  other directly. Past 512 functions or 2 MiB of them, further ones go as modules of their
  own. The host compiles the module there and then, on the scene's thread. V8 leaves the
  code of each function of a module until the function is first called, so on web part of
  the cost is still paid in the update that follows, before its messages leave.
- **The stack.** A compiled function's frame is on the host's stack, of which a browser
  gives a worker about a megabyte. The guest counts what each frame takes, compiled or
  interpreted, against 768 KiB, and throws the `RangeError` a scene can catch when that is
  spent. Compiled code may recurse deeper before it than the interpreter does.
- **Settings.** The guest exports `dcl_set_jit_threshold(n)` (0: compile nothing; 1 to 23:
  at a function's nth call, for tests; 24 and over: the count above) and
  `dcl_set_stack_budget(bytes)`. The web host hands the first on as `setJitThreshold`.
  Nothing calls either, so every scene runs with the defaults. At a threshold of 1, a scene
  hands over hundreds of megabytes while it starts, so it reaches the 256 MiB a host compiles
  and runs mostly interpreted from then on.
- **Tests.** The container's tests play their scenes with the default threshold, so they
  compile only what a few updates make hot. No test yet plays a scene with every function
  compiled.

## What a client needs built

`just scene-runtime` builds the interpreter guest, the rewrite as a module of its own, and its
packed tables and library into `assets/scene-runtime` (`js_guest.wasm`, `scene_rewrite.wasm`,
`tables.txt`, `library.js`); `just native-debug` does that where it has not been done, and
`just wasm` copies them to `deploy/web/engine/pkg-guest` and `pkg-rewrite`, where the page
fetches them. Without the guest no JavaScript scene starts; without the rest scenes run as
they are built.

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
under the working directory and beside the executable.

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
- The times add up to what the script took whether its functions were
  [compiled](#hot-functions-are-compiled) or not. How the time divides between compiled
  functions has not been held to the interpreter's division: read the split of a scene with
  much compiled code as approximate.
- A scene whose `main` is a wasm module, and a scene run in V8 or in the worker's own
  JavaScript engine, answers that no profile is kept.

The debug panel's "Scene Script Profile" section runs it and shows what the last one found.

To see what a scene's bundle logs and sends over a few ticks without a client, and to profile
a tick, see
[the tests](../../source/crates/dcl_wasmtime/src/wasm_guest/tests/README.md).
