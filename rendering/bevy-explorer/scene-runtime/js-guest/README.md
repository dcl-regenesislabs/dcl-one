# js-guest

The guest the engine runs JavaScript scenes in: QuickJS (the `rquickjs` crate), with
`require`, `console`, timers and `localStorage` defined in `src/prelude.js`. It imports `dcl`
like any guest, plus `dcl_engine`, through which the host hands it the scene's bundle and is
handed where the scene's time went. How the hosts run it and what it can call is in
[the scene container guideline](../../docs/guidelines/scene-container.md).

- `src/api.rs`: every function of every `~system` module, from the services' descriptors. It
  turns the object a scene passes into the request message and the reply into an object, so a
  new method on the host needs nothing here but a rebuild.
  The host's own services (`Http`, `WebSocket`, `Intl`, `LocalStorage`) are called the same
  way by this runtime, and a scene is given no module for them. `Host`, which has no messages,
  is called from `src/prelude.js` for `setImmediate`.
- `src/ecs.rs`, `src/component_bytes.rs`: the native core an SDK built from
  `library/js-sdk-toolchain` hands its components to (`ecs` on `~system/EngineApi`; `NativeCore`
  in `@dcl/ecs`). An SDK that does not look for it runs as before. `pending` answers with
  the components the core writes that have anything to tell, so an SDK's send loop asks once
  and passes over the rest where it would have asked each: both of the SDK's CRDT systems do
  (`systems/crdt/listed.ts` in `@dcl/ecs`, for `index.ts` and `authoritative.ts`).
- `src/store.rs`: the components' own collections, kept by that core (`store` on it;
  `NativeStore` in `@dcl/ecs`). Every last-write-wins component's values and its set of changed
  entities are tables here, a scene's own components included, and the accessors a scene calls
  most (`has`, `get`, `getOrNull`, `getMutableOrNull`, `iterator`, `dirtyIterator`,
  `engine.getEntitiesWith` when every component it is given is one of these, and
  `engine.getEntityOrNullByName`) are functions over them. Everything else the SDK does with a component (`create`, `deleteFrom`, writing a
  component the core cannot write, receiving) is the SDK's own code, run over the tables in
  place of its `Map` and `Set`. A table is in a `Map`'s order and is changed while it is gone
  through as a `Map` is; a key that is no entity number is kept apart as a `Map` keeps it; and
  `get` answers with what the SDK's own copy would be, made here for a plain object and by the
  SDK's function for anything else. An SDK that offers its own collections for the core to
  write a component from is answered no (`component`) and writes it itself: the core reads
  none of an SDK's own collections.
- `src/copies.rs`: `get` answers with the copy it made last time when the value's own fields
  are, one for one and in order, what they were then. That is found out first by comparing
  the object as the interpreter keeps it, bit for bit, with how it was (three functions added
  to QuickJS by `quickjs-plain-fields.patch`), and by reading the fields when that does not
  settle it. A scene can tell by one thing: two `get`s of an unchanged value are the same
  object, where the SDK's are two that are equal.
- `src/receive.rs`: what the engine sends back, kept and gone through by that core
  (`receiving` on it; `NativeReceiving` in `@dcl/ecs`). A put or a delete of a component the
  core writes, for an entity the SDK has said is in use, is dealt with there, its value made
  by the core where it is sure (`src/decode.rs`) and by the SDK's decoder otherwise; any other
  message is handed back as bytes for the SDK's own code, in the order everything arrived.
  `counts()` says, for tests, how many messages it dealt with, how many times it handed
  messages back, how many values the core and the SDK's decoder each made, and how many
  messages it handed back for failing to apply them.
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
  Transform, TweenState, Material and EngineInfo, where it is sure to make the object the SDK's decoder
  makes: the generated type's base object, every key in declared order at its default, a
  `oneof` as `{ $case, member }`, the last value read winning. Anything else is "not mine" and
  the SDK's decoder is called as before: a component that is not listed; a message with a
  list, a map, a 64-bit integer, bytes or a fixed or zigzag integer in it; a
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
  keys that are there) into the node layer's types. Under both is the node layer, `../ui-nodes`.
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
  the `tween-stale-reference` case of `ui-compare`.
- `src/cannon.rs`: parts of cannon-es, the physics library scenes carry, done in place of the
  scene's own copy of them (`cannon` on that core; `../rewrite-library/lib/cannon.ts` calls
  it, from a method the rewrite replaced). The library's objects stay the scene's. Each
  function reads what it needs of them, does what the method it stands for does and writes
  the result where the method writes it: the pairs of a sweep along an axis, a sphere against
  a mesh, two hulls against each other, and a solve, which is done whole where every equation
  is a contact's or a friction's and a pass at a time otherwise. It is the same numbers by the
  same arithmetic in the same order; where a function is not sure of what it was handed it
  changes nothing and says so, and the scene's own method runs.
- `src/places.rs`: a scene's objects read by where the interpreter keeps their fields, for
  that code. Objects made alike keep a field at the same place
  (`quickjs-plain-places.patch`), so the place one object had a field at is tried on the
  next, and the name is looked up only where that was not it. A field an object does not have
  for itself, a getter and a proxy are asked for by name, as before.
- `src/jit.rs`, `src/jit_ops.rs`: a scene's hot functions compiled from QuickJS's bytecode to
  wasm while the scene runs (`quickjs-wasm-jit.patch` is the interpreter's side: the counts,
  the call into compiled code, and the helpers it calls). How a host takes part, and when a
  batch is compiled, is in
  [the guideline](../../docs/guidelines/scene-container.md#hot-functions-are-compiled).
  - What is hot: an ordinary function (no generator, no async function) counts its calls,
    eight for each turn of a loop and seven for a call from compiled code, and the count
    halves each update (`dcl_on_update` tells QuickJS an update has begun). At the threshold
    in two updates it is queued, unless it has no loop and is not worth it: it cannot have a
    fast entry, it is under five operations (two when compiled code calls it), or more than
    a third of it is operations left to the runtime.
  - What the code is: wasm 1.0 with the bytecode's own control flow, keeping the
    interpreter's values as they are, so either can go on from the other's state. Numbers
    are added, compared and passed to `Math` in line; a field or a method is read from where
    the last object of that shape kept it, checked against the object's shape and a count of
    changes to prototypes; an object literal is made with a shape kept for that literal;
    `for…of` over an array reads the array. Anything else is a call to a helper in
    QuickJS, or the function hands back: it stores what it has and returns, and the
    interpreter goes on at that instruction. A function that hands back four times, and in a
    quarter of its recent calls, is not entered again.
  - A function with at most four arguments, 48 variables and a stack of 64, which takes no
    variable from an enclosing function and uses only operations allowed there, also has a
    *fast entry*: arguments and variables in wasm locals and no interpreter frame. Compiled
    code calls it straight from the table, and the interpreter enters it before it would
    make a frame.
  - A batch is compiled as the guest is about to answer the host that it waits, having put
    the CRDT exchange to the engine in that entry point (`leave` in `lib.rs`,
    `on_engine_wait`): the script's stack is unwound and the scene has nothing to run until
    the engine answers. The count of updates that decides when a batch is due goes by there
    too, once an update, and at the start of the next update where one never waited.
  - Every compiled function is in one module, made again with each batch
    (`assemble_combined_wasm`): its element segments write each function's table entries
    again, so the earlier module's code is no longer reached, and a call between two of its
    functions whose target has been the same is a direct call behind a check. A function
    still queued has its entries held by a stub module. Past 512 functions or 2 MiB a
    function is a module of its own.
  - The module's imports are the guest's memory and table and the helpers this crate
    exports as `jit_*`. Addresses in the guest's memory are written into the code, so a
    module is good only for the guest instance that made it.
  - Frames of compiled code are on the host's stack, which the interpreter's own limit does
    not see. Each call, compiled or not, is charged what its frame takes against
    one budget (768 KiB; `dcl_set_stack_budget`), and a call that would pass it throws the
    `RangeError` a deep recursion gets.
- `src/profile.rs`: where a scene's script time goes, for `/scene_profile`. Between
  `dcl_profile_start(interval_ms)` and `dcl_profile_stop()`, which a host calls between entry
  points, the running script's stack is noted each `interval_ms` of the time the guest spends
  inside an entry point, and the stop hands the host the time under each stack
  (`profile_put`, of `dcl_engine`). QuickJS calls a handler every so many calls and jumps of
  the script it runs, which is where the clock is read and a stack may be taken. Between those
  two calls that is every hundred of them, and as each call of a function that is not a
  script's returns (`quickjs-interrupt-period.patch`): a built-in, the native core, a call the
  host answers. That is often enough for the clock to say where a stack is taken, and what
  such a call took is its caller's own time, at the line of the call. The stack is the one a
  new `Error` would be given, written without the scene's own `Error.prepareStackTrace` or
  `stackTraceLimit`, both of which are left as the scene has them. A stack is taken at the
  first look after each mark, the marks are from half the interval to half as much again
  apart, so that updates which are all alike are not always looked at in the same place, and
  a note carries the time between two marks, so the notes add up to the time the scene's
  updates took. What a look itself takes is timed as the profile starts and left out. A
  frame's line and column are where that function last made a call. Stacks are kept up to a
  mebibyte of text. Outside those two calls QuickJS does as it does unpatched, but for one
  comparison as such a call returns.
- `src/web.js`: what a scene expects of a browser. Over the `Http` and `WebSocket` services:
  `fetch`, `Headers`, `Request`, `Response` and `WebSocket`; a socket is a call that answers
  with a stream of events. In JavaScript alone: `Event`, `EventTarget`, `AbortController`,
  `AbortSignal`, `Blob`, `FormData`, `ReadableStream`, `structuredClone`, `Atomics`,
  `DOMException`, `URL`, `URLSearchParams`, `atob` and `btoa`. With the `TextEncoder`,
  `TextDecoder`, `performance` and timers of `src/prelude.js`, these are the names the web host
  leaves a scene (`../../source/deploy/web/engine/scene_global.js`) but for three: `WebAssembly`,
  `Temporal`, and `MessageChannel`, in place of which a scene that schedules its work has
  `setImmediate`. They are kept small. A body is held whole and its stream hands it over in one
  piece. A stream has no byte source, no reader that fills a caller's buffer, and nothing to
  pipe to. `Atomics.wait` is refused, as on a thread that may not block. A `TextDecoder`
  decodes UTF-8 alone. A socket's binary message is an `ArrayBuffer` whatever its `binaryType`.
- `src/intl.js`, `src/intl.rs`: `Intl`, which QuickJS does not have, and the locale-sensitive
  methods of `Number`, `BigInt`, `Date` and `String`. The guest carries no locale data: each
  answer is asked of the host through one method that answers before it returns (`Intl/Ask`:
  a request as JSON text, written down at the top of `intl.js`, and the result as JSON text or
  the error to throw). The native host answers from ICU4X (`../../source/crates/intl_host`), with
  the user's locale and time zone where a scene names none; the web host answers from the
  browser's own `Intl` (`../../source/crates/dcl_wasm/src/intl_host.js`). With a host that has no
  such method a scene has no `Intl`, as before. `Intl.Segmenter`, `DisplayNames`,
  `DurationFormat`, `Locale`, `supportedValuesOf` and the range methods are left undefined.

## Building

```bash
sh ../build_js_guest.sh
```

builds it, and `ui-nodes` with it, to `../built/js_guest.wasm`, over a copy of `rquickjs-sys` with
the patches in this folder applied: `quickjs-map-hash.patch` (QuickJS's `Map` puts
small-integer keys in one or two buckets, and scenes key their maps by entity number),
`quickjs-for-continue.patch` (`continue` in a `for (let ...; ...; ...)` loop left closures
sharing the loop's variable), `quickjs-time-zone.patch` (`Date` read local time as UTC; it now
reads it in the user's time zone, which the guest asks of the host as it asks for `Intl`),
`quickjs-plain-fields.patch` (three functions that tell whether an object's own fields are
what they were, for `src/copies.rs`), `quickjs-plain-places.patch` (functions that read and
write an object's fields and a list's entries by where the interpreter keeps them, and one
that tells whether two objects were made alike, for `src/places.rs`),
`quickjs-json-plain.patch` (`JSON.stringify` with no
replacer and no gap writes ordinary objects and arrays from how the interpreter keeps them, and
uses `src/number.rs`'s exact Ryu formatter for finite numbers in `JSON.stringify` and base-10
`Number::toString`), `quickjs-float-cmp.patch` (inline float and mixed int/float fast paths in
comparison opcodes and `OP_add_loc`), `quickjs-atom-fast.patch` (short-circuits already-interned
string atoms and adds read-only atom lookups with cached non-atom string hashes and small-rope
stack lookups for string-key property reads, writes, `in`, and `hasOwnProperty`),
`quickjs-arena-fast-free.patch` (per-size-class LIFO free cache on QuickJS's small-block arena
allocator, flushed automatically on allocation pressure),
`quickjs-fill-in-place.patch` (`Array.prototype.fill` sets the entries an array holds in
place, whether it keeps them in a row or as properties), `quickjs-trim-last.patch` (an
array whose last entry is deleted, as `splice` deletes, goes on keeping its entries in a
row), `quickjs-regexp-plain.patch` (`split` and `replace` with a RegExp that is as it was
made use its own program and flags, with no copy compiled and no `flags` getter called),
`quickjs-interrupt-period.patch` (how many calls and jumps of a script go by between
two calls of the interrupt handler, for `src/profile.rs`) and `quickjs-wasm-jit.patch` (the
counts that find a hot function, the call into its compiled code, and the helpers that code
calls, for `src/jit.rs`).
The copy is made again whenever a patch changes. `rquickjs` builds QuickJS for
`wasm32-unknown-unknown` against a libc it carries, so the build needs only a C compiler that
targets wasm32, `llvm-ar` and `protoc`. Apple's clang does not target wasm32. The script takes
the compiler and archiver from `CC_wasm32_unknown_unknown` and `AR_wasm32_unknown_unknown`, which
the flake's `explorer` and `wasm` shells set; unset, it uses Homebrew's `llvm` where it is
installed, else `clang` and `llvm-ar` on `PATH`.
