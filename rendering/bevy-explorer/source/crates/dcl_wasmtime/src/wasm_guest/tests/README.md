# Tests of the scene container

A file here is named by itself (`ui.rs`). `scene-runtime/` is
`rendering/bevy-explorer/scene-runtime`, where the guest, the test scenes and the tools are
(its README has how each is built), and `source/` is the engine workspace.

From `source/`, with the guest, the Rust scene and the test scenes built:

```bash
cargo test -p dcl_wasmtime wasm_guest -- --include-ignored --skip timing_of
```

The tests of the rewrite (`retrofit.rs`) play builds of `ui-compare` made with other
builds of the SDK, each as that SDK's `sdk-commands build --production` makes it and as
`scene_rewrite rewrite` rewrites it. `sh scene-runtime/tools/build_rewrite_inputs.sh` builds them into
`scene-runtime/built/rewrite/` (Node 24, after `node scene-runtime/rewrite-library/build.js`).
`scene-runtime/rewrite-inputs/` says what is built: the builds (`builds.tsv`), what of
`scene-runtime/scenes/ui-compare/src` each generation of the SDK can bundle (`flavours.tsv`),
the SDKs installed whole from a lock (`installs/`), and the files two builds lay over the
scene. Any other SDK is its four packages from the registry,
unpacked over an install; `DCL_SDK_TARBALLS` names a folder that has them already, as
`<version>/dcl-<package>-<version>.tgz`. `--releases scene-runtime/rewrite-inputs/releases.tsv`
builds every release from 7.7.2 to 7.35.2, which `DCL_RETROFIT_RELEASES` then has the tests
play. Two of those tests play scenes that are not in this repository and play nothing
without them: Genesis Plaza's central scene, original and rewritten, in the folder
`DCL_RETROFIT_PLAZA` names, and the list of deployed scenes `DCL_RETROFIT_CENSUS` names.

Most of these run a script in the guest and in V8 against the same fake engine and fail unless
both send the engine the same things and log the same lines (`compare_with_v8`): the two scene
bundles, and one script per service in this folder. Which tick an
answer lands in depends on scheduling, so a pair of runs that differs is tried again, three
times in all.

`language.rs` is for the interpreter itself, where it has run a scene's JavaScript
wrongly, and where it is patched to run one faster: `JSON.stringify` with no replacer and no
gap writes ordinary objects and arrays from how the interpreter keeps them
(`scene-runtime/js-guest/quickjs-json-plain.patch`), and is held to V8's over the cases where that could
show (`json_stringify_writes_what_v8_writes`) and over a third of a million numbers
(`a_number_in_json_is_written_as_a_number_is`).

`cannon.rs` holds the guest's native code for a physics library a scene carries
(`scene-runtime/js-guest/src/cannon.rs`) to the method it stands for: a solve done whole
leaves every body and every equation as the method leaves them, to the last bit, and where
the guest is not sure it says so and has changed nothing. The method is written out in the
test's script, not taken from the library.

`bevy_explorer_api.rs` holds the system scene's API in the guest to V8's. To play the bridge
scene in both and compare what each sends:

```bash
DCL_BRIDGE_SCENE=<the script under source/assets/bridge-scene> \
  cargo test -p dcl_wasmtime -- bevy_explorer_api --include-ignored --nocapture
```

`intl.rs` holds the guest's `Intl` to V8's: one script of the calls scenes make, each
answer logged. V8 reads its default locale and time zone from the environment, so each of
those tests runs in a process of its own with `TZ` and `LC_ALL` set, and the container's host
is given the same two. `what_differs_from_v8` is not a comparison: it holds each engine to
its answer where the two are known to differ (what is left undefined, a few of ICU4X's
patterns, and the zone's name, which the interpreter's `Date` leaves out of `toString`). The
interpreter's own `Date` reads local time in the host's time zone: the comparison has it, and
`the_days_the_clocks_change_are_read_as_v8_reads_them` holds the guest alone, in zones far from
UTC, to what V8 answers there.

`ui.rs` holds the core's rendering of a user interface to React's: each case of
`ui-compare` ([below](#the-cases-of-ui-compare)), from the guest with the core and from V8 with React.

`input.rs` holds the core's count of pointer results to the SDK's own input system: the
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

`tween.rs` holds the core's account of which tweens have changed to the SDK's own two
tween systems: the `tween-*` cases of `ui-compare`, with the engine saying each tween's state
(`TweenState`) as the case runs, and putting and deleting a `Tween` of its own (`remove` is
`put`'s opposite). `look_at_a_tween_case` is `look_at_an_input_case` for these. An engine
that `expects_an_end` is for a scene that ends itself: the run stops when the scene does,
where otherwise that fails the test, and the two runs have to end after the same tick.
`a_tween_changed_through_a_kept_reference` is not a comparison: it holds each engine to what
the one known difference is (`tween-stale-reference`, below), and fails with a guest whose core has no `tween`, where
there is none.

`stores.rs` holds the core's stores to the SDK's own `Map` and `Set`: the `store-*`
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

Two more are for the copies `get` hands back again (`scene-runtime/js-guest/src/copies.rs`).
`copies_handed_back_again_say_what_the_sdk_says` compares `store-reuse` with V8: the case
says what every `get` answers with and never which object that is.
`which_object_a_get_answers_with` (`differs: reuse`) holds each engine to which object it is.

Two more are about text that is not text: half of a surrogate pair on its own, which a scene
gets by cutting a string in the middle of an emoji. The SDK's writer sends it as three bytes
no engine can read, and the engine leaves the component as it was; the core sends nothing
for such a value, moves no timestamp, and takes the entity's bytes to be what it was last
sent. `text_that_is_not_text_is_not_sent` (`differs: not text`) holds each engine to what it
sends, the guest's log to V8's and a bystander to going out every tick, which is what tells a
dropped value from a tick that threw. `text_that_is_not_text_meets_a_message_of_its_age`
(`not-text-tie`, the guest alone) is the rule between messages of the same age for such a
value. The user interface is under the same rule (`ui_props.rs` and `ui.rs` of the guest): a component whose
props have such a text in them is not written that render and stays as the node has it, the
element's other components are written, and a key that is not text is a key like any other.
`text_that_is_not_text_in_a_user_interface` in `ui.rs` (`differs: not text in the ui`)
has every text a UI's props take, a component given whole, and two such keys changing
places: tick for tick the guest sends what V8 sends but for the values no engine can read,
with the timestamps left out, since a value that is not sent does not move one.

`receive.rs` holds the core's dealing with what the engine sends (`scene-runtime/js-guest/src/receive.rs`) to
the SDK's: `receive-common` speaks of each entity more than once, since the first message for
an entity is always the SDK's, and has one removed by the scene, one by the engine, one
replaced by a later version of its number, and a callback registered part of the way through.
`the_messages_the_core_deals_with` is the same scene in the guest alone, which says how many
messages the core dealt with itself: the comparison cannot tell that it deals with any.

`decode.rs` holds the objects the core makes of a value's bytes (`scene-runtime/js-guest/src/decode.rs`) to the
SDK's decoder's. Its tables are byte strings written by hand for Transform, TweenState, Material
and EngineInfo, each marked with who is to make its object; the `decode-*` cases of `ui-compare`
log each object as the scene's `src/describe.ts` writes one (every key in order, `undefined` fields, -0,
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
older build of the guest in `scene-runtime/built/js_guest.wasm` (one whose core has no `input`, or no `tween`)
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
the build of the guest (a file in `scene-runtime/built/`, or a whole path).
`python3 ../scene-runtime/tools/time_systems.py <bundle.js> <out.js>` rewrites a bundle so that it logs its
tick a system at a time, in the guest or in V8, and its UI as the component functions by
name, the react-ecs adapter and React (`ui profile:`). A system with no name is listed by the
start of its source. It does not match a `--production` bundle, which is minified. Where the native core renders, the SDK's own components are
not called and so are not among the functions timed: what is left of the `@dcl/react-ecs`
system's time once the scene's own functions are taken off is the core's, and a stack sample
(`DCL_GUEST_PROFILE`, next) says where in it.

`DCL_GUEST_PROFILE=<file>` has these tests' host sample a guest's stack every millisecond it
runs and write the samples to that file, in the Firefox profiler's format, when its scene
ends: with `look_at_a_scene` in `--release`, a profile of a real scene's tick. A guest built
with its names kept gives readable frames
(`JS_GUEST_OUT=js_guest_names.wasm sh ../scene-runtime/build_js_guest.sh --config
'profile.release.strip=false'`,
then `DCL_TIMING_GUEST=js_guest_names.wasm`). `python3 ../scene-runtime/tools/profile_top.py <file> 40
dcl_on_update` lists the functions the time is in and leaves the loading out;
profiler.firefox.com opens the file.


## The cases of `ui-compare`

Paths under `src/` in this section are in `scene-runtime/scenes/ui-compare`.

`ui-compare` is the user interfaces the tests in `ui.rs` compare, and the input cases
`input.rs` compares. It is built like `js-scene-local-sdk`, but with
`node node_modules/@dcl/sdk-commands/dist/index.js build --skip-install`: `npx sdk-commands`
fetches an unrelated package of that name from the registry when the folder has no
`node_modules/.bin`.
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
by what its bytes mean (`ui.rs` decodes them): the SDK's encoder writes out a 0 the core
leaves to be understood.

The input cases (`src/cases/pointer-*.ts`, `src/cases/input-*.ts`, with `src/input.ts`) have
no interface but `input-ui`'s. Each registers callbacks or polls the input system and logs what
it hears with the tick it heard it in; what there is to hear is the engine's to send, a result
at a time, and is written beside each test in `input.rs`:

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
completes is the engine's to say, and is written beside each test in `tween.rs`.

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
- `store-by-name`: `getEntityOrNullByName` with a name two entities have, the empty name and
  what is no name; a name changed where it is, replaced, removed and put back; and look-ups
  made in a loop that changes names as it goes.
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
- `store-which`, `store-churn` and `differs: stores`: not compared (see `stores.rs` above). `src/late.ts` is a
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
of `ui-compare`, such as one `scene-runtime/tools/time_systems.py` has rewritten, whose
`systems profile:` lines are printed too.

```bash
python3 ../scene-runtime/tools/look_both.py "differs: unknown choice" 20 canvas
```

runs a case in both engines and prints, for every tick in which they sent different things,
the lines only one of them sent (`canvas` is `DCL_LOOK_CANVAS`). A case that is in the tests
prints nothing.

`timing_of_the_interpreter_guest_against_v8` is a measurement, not a test: it prints the time per
tick of `js-scene` in the guest and in V8, with 0 to 2000 moving entities, against an engine
that answers at once. `DCL_TIMING_GUEST` picks the guest build and `DCL_TIMING_BUNDLE` (a
whole path) another bundle of the scene, such as one built with `--production`.

```bash
cargo test --release -p dcl_wasmtime timing_of -- --ignored --nocapture
```
