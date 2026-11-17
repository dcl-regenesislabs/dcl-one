# Wasm scene guests (proof of concept)

A scene whose `main` is a wasm module runs in the scene container instead of a JavaScript
engine. The host keeps the loop; the guest exports `dcl_abi_version`, `dcl_on_start`,
`dcl_on_update(dt)` and `dcl_resume`, and reaches the engine only through the `dcl` imports.

- Native host: `source/crates/dcl_wasmtime/src/wasm_guest.rs` (wasmtime, in the scene sidecar).
- Web host: `source/deploy/web/engine/scene_guest.js` (in the sandbox worker).
- Methods behind `dcl.call`: `source/crates/dcl_js/src/guest_api/`, shared by both hosts. One
  file per service of `library/protocol/proto/decentraland/kernel/apis`; a method is
  `<service>/<rpc>` (`Runtime/ReadFile`) and its messages are the ones generated from those
  files.

These crates sit outside `source/` so the engine's cargo config (shared memory, atomics,
`build-std`) does not apply to them.

## rust-scene

A scene written in Rust with no dependencies: a spinning cube, a label, one synchronous call
and one asynchronous call.

```bash
cargo build --release --target wasm32-unknown-unknown --manifest-path rust-scene/Cargo.toml
cp rust-scene/target/wasm32-unknown-unknown/release/rust_scene.wasm poc/rust-scene/bin/scene.wasm
```

## js-guest and js-scene

`js-guest` is the guest the engine runs JavaScript scenes in when asked to: QuickJS (the
`rquickjs` crate), with `require`, `console` and timers defined in `js-guest/src/prelude.js`.
It imports `dcl` like any guest, plus `dcl_engine`, through which the host hands it the scene's
bundle. A scene's own module that imports `dcl_engine` never starts.

- `src/api.rs`: every function of every `~system` module, from the services' descriptors. It
  turns the object a scene passes into the request message and the reply into an object, so a
  new method on the host needs nothing here but a rebuild.
- `src/ecs.rs`, `src/component_bytes.rs`: the native core an SDK built from
  `library/js-sdk-toolchain` hands its components to (`ecs` on `~system/EngineApi`; `NativeCore`
  in `@dcl/ecs`). An SDK that does not look for it runs as before.
- `src/store.rs`: the components' own collections, kept by that core (`store` on it;
  `NativeStore` in `@dcl/ecs`). Every last-write-wins component's values and its set of changed
  entities are tables here, a scene's own components included, and the accessors a scene calls
  most (`has`, `get`, `getOrNull`, `getMutableOrNull`, `iterator`, `dirtyIterator`, and
  `engine.getEntitiesWith` when every component it is given is one of these) are functions over
  them. Everything else the SDK does with a component (`create`, `deleteFrom`, writing a
  component the core cannot write, receiving) is the SDK's own code, run over the tables in
  place of its `Map` and `Set`. A table is in a `Map`'s order and is changed while it is gone
  through as a `Map` is; a key that is no entity number is kept apart as a `Map` keeps it; and
  `get` answers with what the SDK's own copy would be, made here for a plain object and by the
  SDK's function for anything else. An SDK from before this hands the core nothing: the core
  no longer reads an SDK's own collections (`component` answers no).
- `src/copies.rs`: a trial, built only with the `reuse-copies` feature
  (`JS_GUEST_OUT=js_guest_reuse.wasm sh build_js_guest.sh --features reuse-copies` makes
  `poc/js_guest_reuse.wasm`). `get` answers with the copy it made last time when the value's
  own fields are, one for one and in order, what they were then. That is found out first by
  comparing the object as the interpreter keeps it, bit for bit, with how it was (three
  functions added to QuickJS by `quickjs-plain-fields.patch`), and by reading the fields when
  that does not settle it. A scene can tell by one thing: two `get`s of an unchanged value
  are the same object. The guest built without the feature is the one the tests hold to the
  SDK in everything.
- `src/receive.rs`: what the engine sends back, kept and gone through by that core
  (`receiving` on it; `NativeReceiving` in `@dcl/ecs`). A put or a delete of a component the
  core writes, for an entity the SDK has said is in use, is dealt with there, its value made
  by the core where it is sure (`src/decode.rs`) and by the SDK's decoder otherwise; any other
  message is handed back as bytes for the SDK's own code, in the order everything arrived.
  `counts()` says, for tests, how many messages it dealt with, how many times it handed
  messages back, how many values the core and the SDK's decoder each made, and how many
  messages it handed back for failing to apply them. With the
  `count-received` feature it logs, every three hundred ticks, a tick's worth of what arrived
  by kind and by component (`received: ...`).
- An engine may be one for a bundle of another SDK, which is to do as that SDK did (`BuiltWith`
  in `@dcl/ecs`), and three functions of the core in `src/ecs.rs` are for that. `builtWith`
  says what that SDK does; with `authoritativePuts` (the SDK for scenes with an authoritative
  server) a value that arrives is no longer kept as what was last sent, and a message the core
  fails to apply is handed back, as it arrived and with nothing changed, for the SDK to fail on
  and log. `force` sets an entity's timestamp to an authoritative put's, whatever it was.
  `hold` writes every component's changes at once and keeps them for the next `flush`: an SDK
  that waits for another transport before the engine's writes them when it works out its own
  messages, so that what a scene changes during the wait is the next tick's.
- `src/decode.rs`: a value's object made by the core from the bytes the engine sent, for
  Transform, TweenState and Material, where it is sure to make the object the SDK's decoder
  makes: the generated type's base object, every key in declared order at its default, a
  `oneof` as `{ $case, member }`, the last value read winning. Anything else is "not mine" and
  the SDK's decoder is called as before: a component that is not listed; a message with a
  list, a map, a 64-bit number, bytes, a double or a fixed or zigzag integer in it; a
  Transform of fewer than forty-four bytes; a key of 0, a group, a field cut short or running
  past the message it is in; a 32-bit number in more than five bytes (which is how an encoder
  writes one below zero); a known field written as another kind; text that is not UTF-8. The
  messages' descriptors are the guest's own, as the writer's are: an SDK whose generated types
  have a field the guest does not know would read a value without it, and nothing checks.
- `src/ui.rs`, `src/ui_props.rs`: the user interface rendered by that core (`ui` on it;
  `NativeUi` in `@dcl/ecs`), which `@dcl/react-ecs` uses in place of React's reconciler when it
  is there. `ui.rs` is what a scene's JavaScript needs: it matches React's elements against
  the last tree, calls the components, and keeps callbacks. The SDK's own components
  (`UiEntity`, `Label`, `Button`, `Input`, `Dropdown`, `ScreenInsetArea`, `InteractableArea`,
  which the SDK hands over when it starts a renderer) are not called: `ui_props.rs` reads an
  element's props as the creator wrote them (`'10px'`, `'4px 8px'`, `'flex-start'`, only the
  keys that are there) into the node layer's types. Under both is the node layer, `ui-nodes`
  (below).
- `src/input.rs`: the pointer results a scene is sent, counted by that core as they arrive
  (`input` on it; `NativeInput` in `@dcl/ecs`). The SDK keeps the results and still works out
  every answer that is not "nothing". What is here is enough to say "nothing that could match
  has arrived" without looking, which is what nearly every question a scene polls with, and
  every one the SDK's pointer events ask each tick, comes to: for each entity, the button and
  state of each result in an input system's current frame, and the entities deleted since a
  pointer-event system last looked. A scene may have several of each (the Creator Hub's asset
  packs make their own beside the SDK's), and each asks under a number of its own. Where the
  core cannot be sure (a result that is not made of numbers, more than 1024 results kept, an
  input system made late, whose first frame is everything there has been) it says "it may",
  and the SDK's own code runs as it does without a core.
- `src/tween.rs`: which tweens a tween system has anything to look at (`tween` on that core;
  `NativeTween` in `@dcl/ecs`). The SDK keeps a record of every tween for
  `tweenSystem.tweenCompleted` and steps a `TweenSequence` itself, and for both goes through
  every entity with a `Tween` every tick. The record, the steps and every decision stay with the
  SDK. The core writes and receives `Tween`, `TweenState` and `TweenSequence`, so it knows
  which entities' values were marked as changed or arrived (`watch` and `touched` in
  `ecs.rs`), and names those: the SDK's loops run for them alone, unchanged. A state the
  engine sends is news only if it may be a completed one, which the core reads from its bytes;
  a moving tween is sent a state every frame. An entity named for nothing costs a look that
  changes nothing; where the core cannot name what changed (an entity that is not a whole
  number, more changes than it keeps, a tween system's first look) it says "all of them". Each
  tween system asks under a number of its own. What the core cannot know is a value changed
  through a reference a scene kept, with nothing said to the component: see
  `tween-stale-reference` below.
- `src/web.js`: what a scene expects of a browser, over the `Http` and `WebSocket` services:
  `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `URL`, `URLSearchParams`, `atob`,
  `btoa` and `WebSocket`. A socket is a call that answers with a stream of events.
- `src/intl.js`, `src/intl.rs`: `Intl`, which QuickJS does not have, and the locale-sensitive
  methods of `Number`, `BigInt`, `Date` and `String`. The guest carries no locale data: each
  answer is asked of the host through one method that answers before it returns (`Intl/Ask`:
  a request as JSON text, written down at the top of `intl.js`, and the result as JSON text or
  the error to throw). The native host answers from ICU4X (`source/crates/intl_host`), with
  the user's locale and time zone where a scene names none; the web host answers from the
  browser's own `Intl` (`source/crates/dcl_wasm/src/intl_host.js`). With a host that has no
  such method a scene has no `Intl`, as before. `Intl.Segmenter`, `DisplayNames`,
  `DurationFormat`, `Locale`, `supportedValuesOf` and the range methods are left undefined.

```bash
sh build_js_guest.sh
```

builds it, and `ui-nodes` with it, to `poc/js_guest.wasm`, over a copy of `rquickjs-sys` with the patches in `js-guest/`
applied: `quickjs-map-hash.patch` (QuickJS's `Map` puts small-integer keys in one or two
buckets; the design document, 7.7, has why), `quickjs-for-continue.patch` (`continue` in a
`for (let ...; ...; ...)` loop left closures sharing the loop's variable; 7.17) and
`quickjs-time-zone.patch` (`Date` read local time as UTC; it now reads it in the user's time
zone, which the guest asks of the host as it asks for `Intl`; 8.12). The copy is
made again whenever a patch changes. `rquickjs` builds QuickJS for
`wasm32-unknown-unknown` against a libc it carries, so the build needs only a C compiler that
targets wasm32 and `protoc`. Apple's clang does not target wasm32; the script uses Homebrew's
`llvm` unless `CC_wasm32_unknown_unknown` says otherwise.

## ui-nodes

The user interface's node layer, a crate with no dependencies and nothing of JavaScript or
React in it: the interpreter guest renders a JavaScript scene's interface through it, and a
Rust scene's would be rendered through it too.

- `src/lib.rs`: the UI entities as a tree of nodes. It is told what a renderer is told (make a
  node, here are its props, put it under that node before this sibling, remove it), writes
  `parent` and `rightOf` from where a node is, and passes on only the components whose bytes
  changed.
- `src/props.rs`: what the SDK's UI components take, as types: lengths with their units, sides
  and corners, the choices, colours, textures, a text's, an input's and a dropdown's settings,
  a button's variant, and what is known of the screen (`Env`: the scale factor, the canvas,
  the two areas).
- `src/write.rs`, `src/wire.rs`: those props as the six UI components' bytes, written directly
  and as the SDK's generated encoders write them, with the SDK's defaults, the scale factor on
  pixels and font sizes, `vw` and `vh` from the canvas, a button's colours and an area's
  position.

```bash
cargo test --manifest-path ui-nodes/Cargo.toml
cargo build --release --target wasm32-unknown-unknown --manifest-path ui-nodes/Cargo.toml
```

The tests run natively. Each expected value in them is what the SDK's TypeScript sent for the
same props, taken from a run of `ui-compare` in V8.

`js-scene` is an ordinary SDK7 project, the same scene as `rust-scene` written against
`@dcl/sdk`, on parcel `1,0`. It also logs how deep it can recurse, and adds a load of moving
entities when its `scene.json` has `"bench": { "entities": N }`. From `js-scene/`, with node 20:

```bash
npm install
npm run build
```

Without the switch below it runs in V8 like any scene.

`js-scene-local-sdk` is the same source built against the SDK in this repository instead of
the published one, which is the SDK that uses the guest's native core. With node 24, after
`make install` and `SDK_PROTOC=protoc make build` in `library/js-sdk-toolchain`:

```bash
npm install
npx sdk-commands build --skip-install
```

### Running JavaScript scenes in the guest

- Native: nothing to set. `just scene-runtime` (in `source`) builds the guest into
  `source/assets/scene-runtime/js_guest.wasm`, and `just native-debug` does that where it has
  not been done. `DCL_SCENE_INTERPRETER` names another build of the guest to run in its place.
- Web: nothing to set. `just wasm` copies the guest to
  `source/deploy/web/engine/pkg-guest/js_guest.wasm`, where the page fetches it.

Every JavaScript scene runs in the guest, the movement scene and the system scene included.

To debug a scene's JavaScript, run scenes outside the guest:

- Native: V8 is behind a feature of the scene host (`source/crates/dcl_deno_ipc`, `v8`), which
  the default build leaves out. `just v8=true native-debug --v8` builds it in and runs every
  JavaScript scene in V8; add `--inspect <scene hash>` to hold that scene until a debugger
  attaches. Without `--v8` the same build runs scenes in the guest. `source/crates/dcl_deno` is
  also what the guest's tests (`source/crates/dcl_wasmtime`) compare with.
- Web: add `sceneJs` to the page's parameters. Scenes then run in the sandbox worker's own
  JavaScript engine, where the browser's debugger can step through them. A scene is less
  tightly confined there, so the page asks before it starts, as it does for the other
  parameters a link must not set unseen.

The system scene's API (`~system/BevyExplorerApi`) is the module V8 runs
(`source/crates/dcl_js/src/modules/SystemApi.js`), run by the guest as it is: the guest gives it
the ops it calls, each sent to the host by name with its arguments as JSON
(`source/crates/dcl_js/src/guest_api/bevy_explorer_api.rs`) and answered with its result as
JSON. The host refuses any scene but the system scene. Its channel to the page is a
`BroadcastChannel` over the same three ops V8 has it over on native. To play the bridge scene
in the guest and in V8 and compare what each sends:

```sh
DCL_BRIDGE_SCENE=<the script under source/assets/bridge-scene> \
  cargo test -p dcl_wasmtime -- bevy_explorer_api --include-ignored --nocapture
```

A scene's `localStorage` is the host's to keep (`source/crates/dcl_js/src/local_storage.rs`),
out of the scene's reach: the guest's object (`js-guest/src/prelude.js`) asks for each
operation by name (`LocalStorage/Op`, `source/crates/dcl_js/src/guest_api/local_storage.rs`).
An entry is kept by the player it was stored for, the store holds 10 MiB at the most, and the
whole of it is one JSON object, saved at each change: on native to `local_storage.json` in the
folder the scene's storage has always had (`LocalStorage/<digest of its storage root>` in the
app's local data, which the engine's command to clear a scene's storage removes), and on web
to the scene's file in the page's private file system, the one a scene run with `sceneJs`
keeps its own in. What a scene stored on native while it ran in V8 is in that engine's own
database in the same folder, and is not read. Keys are listed in sorted order.

### Rewriting a scene onto the guest's native core

A deployed scene carries its own copy of the SDK's engine, which the guest interprets. A
scene of an SDK the rewrite has a table for has that engine replaced, as it starts, by a
library that works with the guest's native core (`scene-preprocess`); any other scene runs as
it is. Each scene logs which it was.

- Native: nothing to set. `just scene-runtime` packs the tables and builds the library into
  `source/assets/scene-runtime` (`tables.txt`, `library.js`). `DCL_SCENE_TABLES` (a folder of
  tables, as `scene-preprocess learn` writes one) and `DCL_SCENE_LIBRARY` (the library's file),
  set together, are used in their place.
  The tables learnt so far are in `scene-preprocess/tables`, a folder for each SDK build. The
  library is what a rewritten scene is given in place of its SDK's engine: this repository's
  cooperative `@dcl/ecs` engine and a little around it (`coop-engine/lib`), built into
  `coop-engine/out/coop-engine.lib.js` by `node coop-engine/build.js` (Node 24, with the
  SDK's packages installed, since the build uses their esbuild).
- Web: nothing to set. `just wasm` builds the rewrite as a module of its own and puts it, the
  packed tables and the library in `source/deploy/web/engine/pkg-rewrite`, where the page
  fetches them.

## Host tests

From `source/`, with both guests and both scenes built:

```bash
cargo test -p dcl_wasmtime wasm_guest -- --include-ignored \
    --skip timing_of --skip where_the --skip stack_samples --skip floor_for
```

Most of these run a script in the guest and in V8 against the same fake engine and fail unless
both send the engine the same things and log the same lines (`compare_with_v8`): the two scene
bundles, and one script per service in `crates/dcl_wasmtime/src/wasm_guest/tests/`. Which tick an
answer lands in depends on scheduling, so a pair of runs that differs is tried again, three
times in all.

`tests/language.rs` is for the interpreter itself, where it has run a scene's JavaScript
wrongly, and where it is patched to run one faster: `JSON.stringify` with no replacer and no
gap writes ordinary objects and arrays from how the interpreter keeps them
(`js-guest/quickjs-json-plain.patch`), and is held to V8's over the cases where that could
show (`json_stringify_writes_what_v8_writes`) and over a third of a million numbers
(`a_number_in_json_is_written_as_a_number_is`).

`tests/intl.rs` holds the guest's `Intl` to V8's: one script of the calls scenes make, each
answer logged. V8 reads its default locale and time zone from the environment, so each of
those tests runs in a process of its own with `TZ` and `LC_ALL` set, and the container's host
is given the same two. `what_differs_from_v8` is not a comparison: it holds each engine to
its answer where the two are known to differ (what is left undefined, a few of ICU4X's
patterns, and the zone's name, which the interpreter's `Date` leaves out of `toString`). The
interpreter's own `Date` reads local time in the host's time zone: the comparison has it, and
`the_days_the_clocks_change_are_read_as_v8_reads_them` holds the guest alone, in zones far from
UTC, to what V8 answers there.

`tests/ui.rs` holds the core's rendering of a user interface to React's: each case of
`ui-compare` (below), from the guest with the core and from V8 with React.

`tests/input.rs` holds the core's count of pointer results to the SDK's own input system: the
`pointer-*` and `input-*` cases of `ui-compare`, with the engine sending results as the case
runs. The test engine can say things at a tick of its choosing, the same for both runs:
`engine.says(n)` is the store that goes with its answer number `n` (`append` adds a value to
a grow-only component, `put` a last-write-wins value with its timestamp), and
`engine.kills(n, entity)` has it remove an entity. A scene hears of it in its tick `n`, and
makes its entities in its first tick, so `n` is 2 or more: an entity number the engine names
before the scene has made it is one the scene then skips.

`DCL_LOOK_CASE=<case> cargo test -p dcl_wasmtime look_at_an_input_case -- --ignored --nocapture`
prints what one of those cases logs against its engine (`DCL_LOOK_IN=v8` for V8,
`DCL_LOOK_SENT=1` for what each tick sent).

`tests/tween.rs` holds the core's account of which tweens have changed to the SDK's own two
tween systems: the `tween-*` cases of `ui-compare`, with the engine saying each tween's state
(`TweenState`) as the case runs, and putting and deleting a `Tween` of its own (`remove` is
`put`'s opposite). `look_at_a_tween_case` is `look_at_an_input_case` for these. An engine
that `expects_an_end` is for a scene that ends itself: the run stops when the scene does,
where otherwise that fails the test, and the two runs have to end after the same tick.
`a_tween_changed_through_a_kept_reference` is not a comparison: it holds each engine to what
the one known difference is (below), and fails with a guest whose core has no `tween`, where
there is none.

`tests/stores.rs` holds the core's stores to the SDK's own `Map` and `Set`: the `store-*`
cases of `ui-compare`, which log what every accessor answers and are compared with what they
send. `values_the_engine_sends` has an engine that puts, takes away and kills as the case
runs. Three are not comparisons: `the_queries_the_core_answers` (`store-which`) holds the core
to answering the queries it is meant to, which a comparison cannot tell, a query left to the
SDK answering the same; `nothing_is_kept_of_what_is_gone` (`store-churn`) holds the number of
objects the interpreter has to staying where it is while values, keys that are not entities
and iterators come and go; and `what_differs_from_the_sdk` (`differs: stores`) holds each
engine to what the known differences are. The first and the last fail with a guest whose core
has no stores. So do three of the comparisons with the guest from just before the stores, for
two things that core did otherwise than the SDK and this one does not: an entity a value's
getter marked as changed while the changed ones were being written was left for the next tick
(`store-getter`), and a component's dump was in no particular order (`store-order`,
`store-received`). `look_at_a_scene` with `DCL_LOOK_CASE` shows any of the cases in either
engine.

Three more need `poc/js_guest_reuse.wasm` as well (`src/copies.rs`).
`copies_handed_back_again_say_what_the_sdk_says` compares `store-reuse` with V8 in both
guests: the case says what every `get` answers with and never which object that is.
`which_object_a_get_answers_with` (`differs: reuse`) holds each engine to which object it is,
and `no_copy_is_kept_of_what_is_gone` is `store-churn` again in that guest.

Two more are about text that is not text: half of a surrogate pair on its own, which a scene
gets by cutting a string in the middle of an emoji. The SDK's writer sends it as three bytes
no engine can read, and the engine leaves the component as it was; the core sends nothing
for such a value, moves no timestamp, and takes the entity's bytes to be what it was last
sent. `text_that_is_not_text_is_not_sent` (`differs: not text`) holds each engine to what it
sends, the guest's log to V8's and a bystander to going out every tick, which is what tells a
dropped value from a tick that threw. `text_that_is_not_text_meets_a_message_of_its_age`
(`not-text-tie`, the guest alone) is the rule between messages of the same age for such a
value. The user interface is under the same rule (`ui_props.rs`, `ui.rs`): a component whose
props have such a text in them is not written that render and stays as the node has it, the
element's other components are written, and a key that is not text is a key like any other.
`text_that_is_not_text_in_a_user_interface` in `tests/ui.rs` (`differs: not text in the ui`)
has every text a UI's props take, a component given whole, and two such keys changing
places: tick for tick the guest sends what V8 sends but for the values no engine can read,
with the timestamps left out, since a value that is not sent does not move one.

`tests/receive.rs` holds the core's dealing with what the engine sends (`src/receive.rs`) to
the SDK's: `receive-common` speaks of each entity more than once, since the first message for
an entity is always the SDK's, and has one removed by the scene, one by the engine, one
replaced by a later version of its number, and a callback registered part of the way through.
`the_messages_the_core_deals_with` is the same scene in the guest alone, which says how many
messages the core dealt with itself: the comparison cannot tell that it deals with any.

`tests/decode.rs` holds the objects the core makes of a value's bytes (`src/decode.rs`) to the
SDK's decoder's. Its tables are byte strings written by hand for Transform, TweenState and
Material, each marked with who is to make its object; the `decode-*` cases of `ui-compare`
log each object as `src/describe.ts` writes one (every key in order, `undefined` fields, -0,
frozen or not, which objects two reads share). Every value goes to thirteen groups of
entities, one for each way a scene reaches a stored value (`iterator()`, `getEntitiesWith`
with one component and with two in either order, `get`, `getOrNull`, `getMutable`,
`getMutableOrNull`, `has`, read late, never read and then replaced, `createOrReplace` and
`deleteFrom` before any read), at tick 3 after a first value at 2, since the first message for
an entity is the SDK's. Values the two engines read alike and do not write alike are in
tables of their own that are only read (`readOnly` in `scene.json`): a NaN with a sign or a
payload, which QuickJS does not keep, and text with half a surrogate pair, which the core's
writer does not send. `bytes_a_decoder_throws_on` is compared by the scene's own lines and by
what is sent, the two engines logging the error differently, and
`values_made_under_a_changed_prototype` has a scene with accessors on `Object.prototype`
under the values' own keys. Four are not comparisons: `the_core_deals_with_every_value_swept`
and `the_core_makes_the_values_it_is_sure_of` hold the core's own counts to the tables' marks
(the second fails with a guest that has the SDK's decoder make every value),
`the_core_makes_no_value_of_a_component_that_is_not_listed` is a Billboard, and
`what_differs_when_a_decoder_throws` holds each engine to the two known differences there:
the messages after the bad one in the same answer are lost by the SDK and dealt with by the
core when the tick is run again, and the core has taken the bad bytes for what the entity was
last sent. `look_at_a_decode_case` (`DCL_LOOK_CASE`, `DCL_LOOK_ODD`) prints a case.

A case added to those tests should pass before the core is taught anything about it. With an
older build of the guest in `poc/js_guest.wasm` (one whose core has no `input`, or no `tween`)
both runs are the SDK's own code, and the tests still have to pass.

`look_at_a_scene` prints what a scene's bundle logs over a few ticks in the guest, and its
errors, against a test engine with a player and a camera: the quick way to an error a real
scene otherwise shows only in a client.

```bash
DCL_LOOK_AT=<scene folder> cargo test -p dcl_wasmtime look_at_a_scene -- --ignored --nocapture
```

`DCL_LOOK_TICKS` sets how long it runs, `DCL_LOOK_IN=v8` runs it in V8 instead,
`DCL_LOOK_SENT=1` also prints what each tick sent the engine, as the comparisons see it,
`DCL_LOOK_CANVAS=1` has the engine say how big the canvas is, as the UI tests' does (a scale
factor, a size for `vw` and `vh`, and areas that are not zero), `DCL_LOOK_CASE` names the case
of `ui-compare` to run in place of the one in its `scene.json`, and `DCL_TIMING_GUEST` picks
the build of the guest (a file in `poc/`, or a whole path); in
`--release` with `DCL_GUEST_PROFILE=<file>` and `js_guest_names.wasm` it is a stack profile of
a real scene's tick (`python3 poc/profile_top.py <file> 40 dcl_on_update` leaves the loading
out). `python3 poc/time_systems.py <bundle.js> <out.js>` rewrites a bundle so that it logs its
tick a system at a time, in the guest or in V8, and its UI as the component functions by
name, the react-ecs adapter and React (`ui profile:`). A system with no name is listed by the
start of its source, worked out once (worked out every tick, as it first was, it cost a long
anonymous system some 0.06 ms a tick in the guest, on that system's own row: figures from
before 2026-11-13 have that in them). It does not match a `--production` bundle, which is
minified. Where the native core renders, the SDK's own components are
not called and so are not among the functions timed: what is left of the `@dcl/react-ecs`
system's time once the scene's own functions are taken off is the core's, and a stack sample
(`DCL_GUEST_PROFILE`) says where in it.

`ui-bench` is a react-ecs UI of a chosen size for those timings (`ui` in its `scene.json`:
`rows` of four UI entities, the first `changing` of them showing a new number every tick).
Built like `js-scene-local-sdk`, but with `node node_modules/@dcl/sdk-commands/dist/index.js
build --skip-install`: `npx sdk-commands` fetches an unrelated package of that name from the
registry when the folder has no `node_modules/.bin`.

`ui-compare` is the user interfaces the tests in `tests/ui.rs` compare, and the input cases
`tests/input.rs` compares, built the same way.
Each case (`src/cases/`) is a react-ecs interface that follows from the tick count alone;
`case` in its `scene.json` picks the one a client or `look_at_a_scene` runs, and the tests name
theirs. It imports `react` as well as the SDK, through links in its `node_modules` to the copy
`@dcl/react-ecs` has. The cases in `differences.tsx` and `unsupported.tsx` are not compared:
they are the places where the core is known not to do as React does, each as small as it
goes, for looking at in both engines.

The `sweep-*` cases hold the core's reading of the SDK's own components' props to the SDK's
TypeScript: a row for each prop of each component, every row walking through the values its
prop accepts and some it does not, a new one every second tick (`src/sweep.tsx` has how, and
why a plain value is shown in between). The tests run each with and without a canvas. A value
the two engines write differently is not in a sweep but in `differences.tsx`, as a small sweep
of its own.

`sweep-left-to-the-sdk` is the props the core does not read itself, because the SDK's
component does not take them for what they plainly say: one of the `UiTransform` component's
own field names, a string that is none of a prop's choices, a border given whole as a string.
For those the core calls the SDK's component and writes the `entity` it returns, and the case
holds that to React byte for byte. `unknown-texture-mode` is in the same file and is compared
by what its bytes mean (`tests/ui.rs` decodes them): the SDK's encoder writes out a 0 the core
leaves to be understood.

The input cases (`src/cases/pointer-*.ts`, `src/cases/input-*.ts`, with `src/input.ts`) have
no interface but `input-ui`'s. Each registers callbacks or polls the input system and logs what
it hears with the tick it heard it in; what there is to hear is the engine's to send, a result
at a time, and is written beside each test in `tests/input.rs`:

- `pointer-callbacks`: every callback `pointerEventsSystem` takes, with a button named and with
  the default.
- `pointer-registrations`: registrations added, replaced and removed between results and by a
  callback as it is called, and lost with an entity that is removed, by the scene, by a
  callback, by the engine or by a later version of its number taking its place.
- `input-polling`: every function of `inputSystem` asked about forty entities twice a tick, as
  Genesis Plaza polls its objects, with results of the scene's own among the engine's.
- `input-ui`: react-ecs buttons, an `Input` and a `Dropdown` hearing what the engine reports.
- `input-odd-values`, `input-flood`: results and questions that are not numbers, and twelve
  hundred results in a tick: the two ways the core is made to stand aside.
- `input-two-systems`: a second pointer-event system, and a second and a third input system,
  the third made late, as the asset packs of a Creator Hub scene make theirs.

The tween cases (`src/cases/tween-*.ts`, with `src/tween.ts`) have no interface. Each makes
and changes tweens and sequences, asks `tweenSystem.tweenCompleted` about every one of its
entities twice from an ordinary system and once from a system that runs after the SDK's, and
logs each "yes" with its tick; most also log each `Tween` and `TweenSequence` as it is sent
(`onChange`), which is the only place the order of a tick's messages shows. When each tween
completes is the engine's to say, and is written beside each test in `tests/tween.rs`.

To ask is not only to hear: the SDK says yes of a tween that has changed since it last
looked, and with the core what it says yes of is looked at again. An entity that is asked
about every tick can so hide a change the core failed to name, and the cases leave some of
their entities unasked, to step their sequences on the engine's word alone:

- `tween-one`: when a tween is told as completed, and when it is not (a state left from the
  tween before, a tween of the same bytes, a state that came first, a state of the scene's
  own); completed states in encodings an engine does not use.
- `tween-changed`: a tween replaced, mutated, deleted and made again, in a system, between
  ticks and by the engine, before, in and after the tick it completes.
- `tween-sequences`: steps, both loops and none, each kind of tween turned round, a sequence
  given late, replaced and deleted, and an engine that does not say "active" in between.
- `tween-order`: several completing in one tick, in an order that is neither the entities' nor
  the core's, with two entities sharing one sequence.
- `tween-removed`: entities removed by the scene, by the engine and by a later version.
- `tween-many`: three hundred, a few completing every tick while the rest are said to be
  active.
- `tween-odd-values`, `tween-odd-entities`, `tween-odd-fraction`: states and tweens that are
  not what the typings allow, and entities that are not numbers (a string and a fraction, and
  the fraction by itself: with the string there the core says "all of them" for both).
- `tween-two-systems`: a second and a third tween system on the one engine, and a second
  engine with its own.
- `tween-yoyo-throws`: a tween the SDK cannot turn round, which ends the scene in both.
- `tween-stale-reference`: the known difference, held to and not compared. A tween or a state
  changed through a reference the scene kept (the object it made it from, what `getMutable`
  handed it in an earlier tick, the parts of what `get` returns) is seen by the SDK's own
  system in that tick, by its bytes, and with the core not until the scene asks
  `tweenCompleted` about the entity.

The store cases (`src/cases/store-*.ts`, with `src/stores.ts`) have no interface either. Each
makes, changes and reads components through every accessor and logs what it is answered; most
do everything twice, to a component of the scene's own, which the SDK writes, and to one the
engine reads, which the core writes. A scene's own components are defined in `src/stores.ts`
as the bundle loads (a scene cannot define one later), under names whose numbers the tests'
engine has as components, so that it can send a scene values of them. Nothing a scene writes
of its own components reaches the engine (the SDK's transport leaves them out): the order
they are written in shows in the order `onChange` callbacks are called in.

- `store-order`: the order a component has its entities in and has them as changed in, after
  every way a value comes and goes, `removeEntity` and `removeEntityWithChildren` among them;
  and the component's whole state as `dumpCrdtStateToBuffer` writes it.
- `store-loops`: a component changed while `iterator`, `dirtyIterator` and `getEntitiesWith`
  go through it; loops inside loops, loops left early, iterators stepped by hand (`next`,
  `return`, `throw`), kept across a tick, and asked again once over; and a hundred entities
  taken away under an iterator that is part of the way through.
- `store-queries`: `getEntitiesWith` of several components, a grow-only one and values that are
  a list and a number among them; what a row is made of; components changed as the query goes;
  components with a `get`, `has` or `iterator` of the scene's own; and what is no query.
- `store-odd-keys`: entities that are not entity numbers (a string, a fraction, `undefined`,
  `null`, NaN, -0, an object and more) through every accessor.
- `store-values`: which object each accessor hands back (`create` the one it stored, `get` a
  new frozen copy), values that are 0, '', false, `null` and `undefined`, lists, a value with
  more to it than plain fields, a proxy, a value written through a kept reference, and a copy
  made while the scene has its own function in the place of `Object.freeze`.
- `store-errors`: every error a component throws, word for word.
- `store-getter`: values whose getter calls back into the components, as they are copied and
  as they are written out.
- `store-before-core`: values a component has before the core arrives. The lines that make
  them are outside any function, and so run as the bundle loads, for every case: each case
  sends these few values before its first tick, on entities (60001 to 60005) and components no
  other case uses.
- `store-received`: values the engine sends, newer, older and of the same age, a component
  taken away and an entity removed.
- `store-which`, `store-churn` and `differs: stores`: not compared (above). `src/late.ts` is a
  component defined after the core has arrived, for the first: it imports `@dcl/sdk`, which is
  what gives the engine its transport, so `main.ts` imports that case last.

`differs: odd values sent` (`src/cases/odd-values-sent.ts`) is not a tween case and not
compared: values the tween cases found the core to write as other bytes than the SDK does (a
number field left `undefined`, an entity that is not a whole number of thirty-two bits).

`bench-tweens` and `bench-input` (`src/cases/bench.ts`) are loads for timing a tick in which
things happen: three hundred tweens of which five complete a tick while the engine says how
far the rest have got, and three hundred entities with a pointer callback of which a few get
a result a tick. Their engines are in the measurements that time them:

```bash
cargo test --release -p dcl_wasmtime timing_of_tweens -- --ignored --nocapture
cargo test --release -p dcl_wasmtime timing_of_input -- --ignored --nocapture
```

each of which prints the time of a tick in the guest, or with `DCL_LOOK_IN=v8` in V8;
`DCL_TIMING_GUEST` picks the guest build and `DCL_TIMING_BUNDLE` (a whole path) another build
of `ui-compare`, such as one `poc/time_systems.py` has rewritten, whose `systems profile:`
lines are printed too.

```bash
python3 poc/look_both.py "differs: unknown choice" 20 canvas
```

runs a case in both engines and prints, for every tick in which they sent different things,
the lines only one of them sent (`canvas` is `DCL_LOOK_CANVAS`). A case that is in the tests
prints nothing.

`timing_of_the_interpreter_guest_against_v8` is a measurement, not a test: it prints the time per
tick of `js-scene` in the guest and in V8, with 0 to 2000 moving entities, against an engine
that answers at once.

```bash
cargo test --release -p dcl_wasmtime timing_of -- --ignored --nocapture
```

## Missed frames

`/scene_frames` (added for this) answers `{tick, frames, missed}` for the scene the player
stands in: engine frames since the scene started, and how many began while the scene was still
running its previous tick. `poc/js-bench` is the `js-scene` bundle with a `scene.json` that
steps through load sizes; copy a rebuilt `js-scene/bin/index.js` into it.

```bash
python3 poc/serve_realm.py 8765 poc/js-bench
```

Web, with `npm run dev` running in `source/react-web` and node 24. It opens a Chrome window,
which has to stay on screen. Add `&sceneJs` to the URL for the browser's own engine, and
accept the page's warning:

```bash
node poc/bench_web.mjs "http://localhost:5173/?guest=1&realm=http://127.0.0.1:8765&position=1,0" 170 /tmp/web.json
python3 poc/bench_frames.py table /tmp/web.json
```

With `&sceneProfile` in the URL each worker also logs `worker profile:` every hundred ticks: the
scene's own time per tick, before it hands over its CRDT and after the engine's reply. The
table prints the last such line of each step.

Native, against a running client started with `--automation-token wasmpoc` (a release build,
or the frame times mean nothing):

```bash
python3 poc/bench_frames.py native 150
```

## Where the guest's time goes

From `source/`. Both print; neither tests anything.

```bash
cargo test --release -p dcl_wasmtime where_the -- --ignored --nocapture
cargo test --release -p dcl_wasmtime stack_samples -- --ignored --nocapture
```

The first splits a tick into time inside the guest and inside the byte-copying imports, for a
load that changes every entity and one that only reads, and prints the guest's own split. It
also runs `poc/js_guest_nogc.wasm` (the guest built with `--features no-cycle-gc`) and
`poc/js_guest_maphash.wasm` when they exist. The second samples the guest's stack
(`DCL_GUEST_PROFILE=<file>` does the same for any guest) from `poc/js_guest_names.wasm`, the
guest built with `--config 'profile.release.strip=false'`; summarise the file with
`python3 poc/profile_top.py <file>`, or open it at profiler.firefox.com.

`js_guest_maphash.wasm` is the guest over a copy of `rquickjs-sys` whose `map_hash_key` in
`quickjs/quickjs.c` folds the hash's high bits down after `hash_float64:` (the design
document, 7.7, has why), built with
`--config 'patch.crates-io.rquickjs-sys.path="<the copy>"'`. Restore `js-guest/Cargo.lock`
afterwards. `DCL_TIMING_GUEST=<file in poc/>` makes `timing_of` and `stack_samples` use
another build of the guest.

## The floor

```bash
cargo test --release -p dcl_wasmtime floor_for -- --ignored --nocapture
```

prints the mover load's tick with no SDK in the scene: a hand-written scene that hands its
transforms to native code in the guest (`~system/PocNativeSink`, there for this measurement
only). `DCL_TIMING_GUEST` picks the guest build; its "accessors" mode keys a `Map` by entity,
so it wants the hash-fixed one. `DCL_TIMING_BUNDLE=<file in poc/>` makes `timing_of` use another
bundle of `js-scene`, such as one built with `npx sdk-commands build --production`
(`poc/js-bench-production` is that bundle as a bench scene for the browser runs).

## Running it

`poc/serve_realm.py` serves scene folders as a realm:

```bash
python3 poc/serve_realm.py 8765 poc/rust-scene js-scene
```

`poc/look_web.mjs <url> <seconds> <screenshot>` opens the web client on a realm, prints what
the scene logs and saves a screenshot; it is how a real scene's folder (one with a built
`bin/index.js`) is looked at in the guest.

`poc/ws-scene` is a scene with no SDK that opens sockets to `poc/ws_echo.mjs` (`node
poc/ws_echo.mjs`, loopback port 8771) and logs what happens on each, for checking a scene's
`WebSocket` in a browser: the same lines should come from the guest and from V8.

`central-plaza-local-sdk` is Genesis Plaza's central scene with its `@dcl` packages linked to
`library/js-sdk-toolchain`, for running a real scene on the SDK that uses the native core
(`bin/index.published-sdk.js` is the bundle as published). Its build ends with "Typechecker
exited with code 2", for type errors of the scene's own; the bundle is written before that.

After a change to the SDK (`SDK_PROTOC=protoc make build` in `library/js-sdk-toolchain`, node
24), every scene built against it has to be built again before the host tests or a timing mean
anything: `ui-compare`, `ui-bench`, `central-plaza-local-sdk`, and `js-scene-local-sdk`, whose
bundle is also copied to `poc/js-scene-local-sdk.js` and `poc/js-bench-local-sdk/bin/index.js`.

Then point a client at `http://127.0.0.1:8765`. The Rust scene is parcel `0,0`, its cube at
`8, 1.5, 8`; `/walk_player_to 11 0 4` in the chat leaves the camera facing it. The JavaScript
scene is parcel `1,0`, its cube at `24, 1.5, 8`; `/walk_player_to 27 0 4` faces that one, and
`/walk_player_to 16 0 -3` has both in view.

Native, from `source/` (the first run needs `just native-debug` for the HUD bundle and the CEF
binary):

```bash
cargo run --bin decentra-bevy -- --guest --realm http://127.0.0.1:8765 --position 0,0 --scene_log_to_console
```

Web: `sh poc/build_web.sh` builds the engine, the scene runtime and the worker bundle
(`sh poc/build_web.sh scene` rebuilds only the last two), then `npm run dev` in
`source/react-web` and open
`http://localhost:5173/?guest=1&realm=http://127.0.0.1:8765&position=0,0`
(`position=1,0` starts in the JavaScript scene).

`/scene_logs` in the chat shows what the scene logged.
