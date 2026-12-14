# Scene runtime

What a scene runs in: the wasm guest that interprets JavaScript scenes, the rewrite of a
deployed scene onto that guest's native core, and the scenes and tools they are tested with.
How the container works, and how to run and debug a scene in it, is in
[the scene container guideline](../docs/guidelines/scene-container.md).

These crates sit outside `source/`, the engine workspace, so that the engine's cargo config
(shared memory, atomics, `build-std`) does not apply to them. `source/` below is that
workspace, beside this folder.

- [`js-guest`](js-guest/README.md): the guest JavaScript scenes run in (QuickJS, with a native
  core for the SDK's components, stores and user interface).
- [`ui-nodes`](ui-nodes/README.md): the user interface's node layer, which the guest renders
  through.
- `scene_rewrite`: the rewrite of a deployed bundle onto the guest's native core, as a library
  for the native host, a module of its own for the web, and a tool. `scene_rewrite/tables` is
  what it has learnt of each SDK build, a folder to a build, and of a library scenes carry
  whose methods it replaces (`cannon-es@0.20.0`).
- `rewrite-library`: what a rewritten bundle is given in place of its SDK's engine: this
  repository's cooperative `@dcl/ecs` engine and a little around it (`lib/library.ts`), and
  what the replaced methods of a library it carries call (`lib/cannon.ts`).
- `scenes`: the scenes the tests and a client play (below).
- `rewrite-inputs`: what `tools/build_rewrite_inputs.sh` builds the rewrite's test bundles from.
- `tools`: scripts for building, serving and looking at scenes.
- `built` (not tracked): what the scripts here build.

## Building

`just scene-runtime`, in `source/`, builds everything a client needs into
`source/assets/scene-runtime` (`js_guest.wasm`, `scene_rewrite.wasm`, `tables.txt`, `library.js`), and
`just native-debug` and `just wasm` do that where it has not been done. The steps by hand:

```bash
sh build_js_guest.sh                 # built/js_guest.wasm
node rewrite-library/build.js        # rewrite-library/out/library.js
cargo run --release --manifest-path scene_rewrite/Cargo.toml -- pack scene_rewrite/tables <out>
```

The guest needs the `wasm32-unknown-unknown` target, a C compiler that targets wasm32 and
`protoc` ([`js-guest`](js-guest/README.md#building)). The library needs Node 24 and the SDK's
packages installed in `library/js-sdk-toolchain` (`make install`, then
`SDK_PROTOC=protoc make build`), since its build uses their esbuild.

## Scenes

- `scenes/rust-scene`: a scene written in Rust with no dependencies: a spinning cube, a label,
  one synchronous call and one asynchronous call. On parcel `0,0`.

  ```bash
  cd scenes/rust-scene
  cargo build --release --target wasm32-unknown-unknown
  mkdir -p bin && cp target/wasm32-unknown-unknown/release/rust_scene.wasm bin/scene.wasm
  ```

- `scenes/js-scene`: an ordinary SDK7 project, the same scene written against the published
  `@dcl/sdk`, on parcel `1,0`. It also logs how deep it can recurse, and adds a load of moving
  entities when its `scene.json` has `"bench": { "entities": N }`. With Node 20:
  `npm install`, then `npm run build`.
- `scenes/js-scene-local-sdk`: the same source built against the SDK in this repository, which
  is the SDK that uses the guest's native core. With Node 24, after the SDK is built:
  `npm install`, then `node node_modules/@dcl/sdk-commands/dist/index.js build --skip-install`.
- `scenes/ui-compare`: the cases the host tests compare between the guest and V8, built as
  `js-scene-local-sdk` is. The cases are described
  [with the tests](../source/crates/dcl_wasmtime/src/wasm_guest/tests/README.md#the-cases-of-ui-compare).
- `scenes/web-check`: a scene with no SDK that tries, in a browser, what a scene in the
  container may and may not do there: it keeps a count in its `localStorage`, fetches a public
  address and several that are not (loopback, a link-local one, a private one, a file), and
  opens sockets to `tools/ws_echo.mjs` (`node tools/ws_echo.mjs`, loopback port 8771) and to a
  public echo server. Each line it logs starts `web-check`. In the guest the requests and
  sockets to addresses that are not public are refused; with `sceneJs` they go through.

After a change to the SDK, every scene built against it has to be built again before the host
tests or a timing mean anything: `ui-compare` and `js-scene-local-sdk`.

## Tests

The host tests, the measurements and the tools for looking at one scene in both engines are
described in
[`source/crates/dcl_wasmtime/src/wasm_guest/tests`](../source/crates/dcl_wasmtime/src/wasm_guest/tests/README.md).

## Teaching the rewrite an SDK build

The rewrite knows a function of a deployed bundle's SDK by how it prints, and has those prints
from tables, one to a build of the SDK (`scene_rewrite/tables`). A bundle is rewritten where
its engine is a known build's; its tween system, its input system with its pointer-event
system, and its adapter of React are each replaced only where that function is in some table
too. So a scene built with an SDK that changed one of them since the tables were learnt keeps
its own, as script, and nothing reports it: the scene runs, and costs more. Nothing learns a
table when an SDK is published.

To see what a bundle got, rewrite it and look for the calls of the library it was given:

```bash
scene_rewrite/target/release/scene_rewrite rewrite <bundle> scene_rewrite/tables rewrite-library/out/library.js <out>
grep -o '__dclCoreRetrofit\.create[A-Za-z]*(' <out> | sort -u
```

A bundle the rewrite knows whole has `createTweenSystem`, `createInputSystem`,
`createPointerEventsSystem` and, where it has a user interface, `createReconciler`.

To learn a build:

1. Add it to `rewrite-inputs/builds.tsv`, which says which SDK it is and what a scene of it is
   bundled with (and a release to `rewrite-inputs/releases.tsv`).
2. `sh tools/learn_sdk.sh <build> <table>` builds that SDK whole with its names kept
   (`tools/build_sdk_reference.js`) and writes `scene_rewrite/tables/<table>` and
   `<table>.dev` from it. It says where a table it wrote is another's file for file; such a
   table says nothing new and is deleted.
3. `sh tools/build_rewrite_inputs.sh <build>` builds the test scene with that SDK and rewrites
   it. Add the build to the tests that play it
   (`source/crates/dcl_wasmtime/src/wasm_guest/tests/retrofit.rs`).
4. `just scene-runtime`, in `source/`, packs the tables for a client.

## Running a scene in a client

`tools/serve_realm.py` serves scene folders as a realm:

```bash
python3 tools/serve_realm.py 8765 scenes/rust-scene scenes/js-scene
```

Then point a client at `http://127.0.0.1:8765`. The Rust scene's cube is at `8, 1.5, 8`;
`/walk_player_to 11 0 4` in the chat leaves the camera facing it. The JavaScript scene's cube
is at `24, 1.5, 8`; `/walk_player_to 27 0 4` faces that one, and `/walk_player_to 16 0 -3` has
both in view. `/scene_logs` in the chat shows what a scene logged.

Native, from `source/`:

```bash
just native-debug --guest --realm http://127.0.0.1:8765 --position 0,0 --scene_log_to_console
```

Web: `sh tools/build_web.sh` builds the engine, the scene runtime and the worker bundle
(`sh tools/build_web.sh scene` rebuilds only the last two), then `npm run dev` in
`source/react-web` and open
`http://localhost:5173/?guest=1&realm=http://127.0.0.1:8765&position=0,0` (`position=1,0` starts in
the JavaScript scene).

`tools/look_web.mjs <url> <seconds> <screenshot>` opens the web client on a realm, prints what
the scene logs and saves a screenshot; it is how a real scene's folder (one with a built
`bin/index.js`) is looked at in the guest.
