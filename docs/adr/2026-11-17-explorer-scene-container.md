# ADR: Explorer scenes run in a wasm container

- Status: Accepted
- Date: 2026-11-17

## Context

A scene is code the Explorer did not write, and the Explorer ran it in a JavaScript engine of
its own on each platform: V8 in the scene sidecar on native and on a scene server, and the
sandbox worker's own engine on web. That had four costs:

- **One scene could end every scene beside it.** Natively and on a scene server all scenes
  share one sidecar process, and some faults a scene can cause in V8 abort that process: an
  allocation V8 cannot make, a panic in a callback scene code reaches.
- **The same scene could run differently from host to host.** Each host ran it in a different
  engine, at whatever version the build or the user's browser carried, with that engine's own
  set of globals.
- **A scene's confinement rested on the JavaScript engine.** An engine that runs hostile
  JavaScript directly is open to every fault of its own that JavaScript can trigger, a class
  of vulnerability that V8 and the browsers' engines patch regularly. Natively one such fault
  in V8 lets a scene leave its isolate, in a process the engine trusts. On web the confinement
  was an allow-list written in JavaScript, in the realm the scene's own code runs in.
- **Web could not hold a scene to the network rules.** Scene code could reach the worker's raw
  `fetch` and `WebSocket`, so the network permission, a scene's allowance of requests and
  sockets and the address rules could not be enforced there, and the two platforms had two
  security models to keep true.

## Decision

A scene runs as a wasm guest on both platforms. The host keeps the loop; the guest exports
`dcl_abi_version`, `dcl_on_start`, `dcl_on_update` and `dcl_resume`, and reaches the engine
only through the `dcl` imports. The native host is `rendering/bevy-explorer/source/crates/dcl_wasmtime`
(wasmtime, in the scene sidecar); the web host is `deploy/web/engine/scene_guest.js`, in the
scene's sandbox worker.

- **JavaScript scenes** run in an interpreter guest (QuickJS built to wasm). It carries a
  native core that an SDK built from `library/js-sdk-toolchain` hands its components, stores
  and user interface to. A deployed scene is rewritten as it starts onto that core where the
  rewrite knows its SDK build, and runs as it is, interpreted, where it does not. The
  rewrite also replaces methods of a library a scene carries (the physics library cannon-es)
  with native code in the guest, which has to give the result the method gives and leaves the
  method to the scene's own code wherever it is not sure that it does.
- **The guest compiles a scene's hot functions** to wasm as the scene runs and hands each
  module to the host to instantiate (`dcl_engine.jit_compile`). The module is given the
  guest's own memory, function table and exports and nothing else, so compiled code is still
  guest code: it reaches the engine only as the guest does, through the `dcl` imports. What it
  cannot do it hands back to the interpreter, and a host that declines a module leaves those
  functions interpreted.
- **V8 stays**, for debugging a scene's JavaScript: behind the sidecar's `v8` feature on
  native (`--v8`), which the default build leaves out, and as the `sceneJs` page parameter on
  web, which is put to the user before the page boots because a scene is less tightly confined
  there.
- **One implementation of what a scene can call**, `dcl_js::guest_api`, for both hosts. A
  method takes and answers with protobuf messages. A service a scene calls is one of
  `library/protocol/proto/decentraland/kernel/apis`. The services only a guest's runtime
  calls, to give a scene `fetch`, `WebSocket`, `Intl` and `localStorage`, are the host's own:
  their messages are `rendering/bevy-explorer/source/crates/dcl_js/proto`, package
  `explorer.scene_host`. They are kept out of the protocol so that the SDK generates no
  `~system` module for them and `@dcl/protocol` does not publish them. `library/protocol/proto`
  remains the only source of the `decentraland.*` contract
  ([protocol ADR](2026-10-25-protocol-in-dcl-one.md)), which is what
  `tooling/proto-source-check.py` checks. The system scene's API is the exception to typed
  messages: the guest runs the module V8 runs, and its ops go by name as JSON.
- **One network path.** A scene's requests and sockets go through `dcl_js::request_policy`
  and `dcl_js::socket_policy` on both platforms, and on native through one transport
  (`dcl_js::fetch_transport`, `dcl_js::socket_transport`) whichever engine runs the scene.
- **A scene whose `main` is a wasm module** is its own guest. That is not a supported scene
  format yet: the imports and the method ids may change without notice, and nothing documents
  them for creators.

### Layout

`rendering/bevy-explorer/scene-runtime` holds what a scene runs in, beside `source/` and
outside the engine's workspace, because the engine's cargo config (shared memory, atomics,
`build-std`) must not apply to a guest:

- `js-guest`, `ui-nodes`: the interpreter guest and the user interface's node layer.
- `scene_rewrite`: the rewrite, a path dependency of `dcl_wasmtime`, a module of its own for
  the web and a tool; `scene_rewrite/tables` is what it has learnt of each SDK build.
- `rewrite-library`: what a rewritten bundle is given in place of its SDK's engine.
- `scenes`, `rewrite-inputs`, `tools`: the test scenes, what the rewrite's test bundles are
  built from, and scripts.

In the engine workspace, `dcl_wasmtime` is the native host and `intl_host` answers a guest's
`Intl` from ICU4X. `dcl_js` holds what both hosts and V8 share: the scene API, the policies
and the native transport. The sidecar keeps its name, `dcl_deno_ipc`.

Nothing built is tracked. `just scene-runtime` builds the guest, the rewrite's packed tables
and its library into `source/assets/scene-runtime`, and the web build copies them to where the
page fetches them. A packaged native client's scene sidecar is compiled with them inside
(`embed-scene-runtime`), so no package layout has files to keep beside it; CI builds them once
for a set of inputs (`apps/bevy-explorer/build-scene-runtime.py`).

## Consequences

- The default native build links no V8.
- A scene has no JavaScript engine to attack. Its JavaScript is data to an interpreter inside
  the guest's own memory, so a fault in that interpreter corrupts that scene's guest and
  nothing else. To leave, a scene needs a fault in the wasm engine that wasm can trigger, or
  in a function its guest imports from the host: a much smaller surface than V8's or a
  browser's JavaScript engine. On web the guest's compiled modules are the part of that
  surface a scene has a hand in, and the host bounds them.
- A web scene is held to the same network permission, allowance and address rules as a native
  one, except on a page opened with `sceneJs`.
- A scene's JavaScript is interpreted until a function is hot, and compiled by the guest
  from then on. What the native core does for it is native code; the rest runs slower than
  under an optimising engine.
- A host compiles wasm while a scene runs, on the scene's thread. Where a platform does not
  allow that, every function stays interpreted.
- A client needs the scene runtime built before any JavaScript scene starts.
- The guest is held to V8 by tests that play the same scene in both and compare what each
  sends and logs; where the two are known to differ, a test holds each to its answer
  (`rendering/bevy-explorer/source/crates/dcl_wasmtime/src/wasm_guest/tests`).

## Follow-ups

1. Build the scene runtime in the Nix package, whose sidecar is built without it and starts
   no JavaScript scene unless the files are beside it.
2. Run the comparison tests in CI: they need the guest and the test scenes built, so no job
   runs them today.
3. A creator's own wasm module as a supported scene format: a stable interface and its
   documentation.
4. Play the comparison tests with every function compiled: they run with the default
   threshold, under which a short test scene compiles little.
