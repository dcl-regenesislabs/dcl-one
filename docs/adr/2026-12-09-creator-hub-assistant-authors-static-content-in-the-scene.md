# ADR: The Creator Hub assistant authors static content in the scene

- Status: Accepted
- Date: 2026-12-09

## Context

A Creator Hub scene has two places for content: the scene graph the editor owns
(`assets/scene/main.composite`, edited live in the inspector) and the TypeScript under `src/`.
Content in the scene graph shows in the editor, where the creator can see, move and tweak it;
content created in code appears only when the scene runs.

The in-app assistant reaches the scene graph through the scene MCP server
(`apps/creator-hub/packages/creator-hub/main/src/modules/scene-mcp.ts`). Each tool call is one
scene op: main serialises the ops, waits for the autosave after each mutation, and every
mutation is one undo step, one composite save and one reload of a running preview. With only
single-entity tools, a level of a hundred props costs a `create_entity` call plus
`set_component` calls per prop, while a loop in `src/` costs one file edit, so assistants put
static content in code.

Code reaches authored entities through `assets/scene/entity-names.ts`, an enum the data-layer
host generates from the entities' names on every save. A name the assistant chooses therefore
ends up in TypeScript that the scene build compiles. Two data-layer hosts write that file: the
inspector in this tree, which Creator Hub runs with the Babylon renderer, and the published
`@dcl/inspector` that `@dcl/sdk-commands` bundles, which serves the Bevy editor. The published
host is pinned per `sdk-commands` release, so a fix in this tree reaches it only after an
inspector release and a bump of that pin.

## Decision

- **Static, authored content goes in the scene graph.** Level and prop models, walls and
  floors, placed lights and sounds and spawn points go in through the scene tools. `src/` holds
  behaviour: systems, handlers, UI and the entities the scene spawns at runtime. Code reaches an
  authored entity by its name, through the generated `EntityNames` enum, and never recreates
  it. The assistant's system prompt (`main/src/modules/ai-prompt.ts`) states these rules.
- **`create_entities` adds a batch as one editor operation.** It takes up to 200 entries, each
  with an optional name, an optional parent (an existing entity id, or `{ entry }` for an earlier
  entry of the batch) and components by name, as `set_component` takes them. It is one scene op
  across the main → renderer → inspector bridge. The inspector checks every entry against the
  live engine first and creates nothing when one fails, naming it: parents, component names,
  no `Name` component and no `parent` inside `Transform` (both come from the entry's own fields),
  no editor component (`inspector::…`, such as `Selection`), and a dry-run serialisation of each
  value, since the engine serialises values only on the tick after the batch, when a failure
  would leave it half applied. It then adds the whole batch without ticking the engine and
  dispatches once, so the data layer receives one CRDT update: one transaction, one undo step,
  one composite save and one preview reload. Names are made unique the way `create_entity`
  makes them, compared as plain text so names such as `C++` are numbered like any other. The
  result lists the new ids and final names in input order.
- **The cap is stated twice.** Main's tool schema carries it (`MAX_CREATE_ENTITIES` in
  `shared/types/scene-entities.ts`, shared with the renderer) so a client sees the limit before
  it sends a batch; the inspector, a separate published package, enforces its own
  `MAX_CREATE_ENTITIES` for any host that reaches it.
- **Entity names from scene tools are restricted, and the generated file escapes them.**
  `create_entity`, every `create_entities` entry, `place_smart_item` and a `set_component` on
  `Name` refuse a name longer than 100 characters or holding `"`, `\`, a control character
  (U+0000 to U+001F, U+007F), U+2028 or U+2029. Main's tool schemas and the inspector apply the
  same rule; a refused batch entry is named in the error. The in-tree host also writes each
  name in `entity-names.ts` as a JSON string literal with U+2028 and U+2029 escaped, as does
  `library/dcl-scene-authoring` for `dcl-scene-cli` builds.
- **A rolled-back batch is marked, and only it may leave no undo step.** Should an entry still
  fail while the batch is applied, the inspector removes the entities it already added,
  restores the root `Counter` if it moved (the asset-packs component that hands out component
  ids through `getNextId`, which an entry's `Actions` advances), and flags the dispatch that
  carries the rollback: the inspector's CRDT transport sets `rollback` on that
  `CrdtStreamMessage`. The flag is withdrawn when that dispatch ends, so a batch that failed
  before changing anything sends nothing and leaves no flag on the next edit. The data
  layer marks the transaction that message forms, and the undo provider drops a marked
  transaction when none of its operations changes a value from the saved composite. Ordinary
  transactions are recorded as before, including an edit taken back within the composite's
  100 ms save window.

## Consequences

- An assistant places a level in one call, and the creator undoes it in one step.
- Escaping in the generated file protects scenes whose data layer is the in-tree inspector
  (the Babylon renderer). Scenes edited under the Bevy editor get it once the published
  inspector carries it and `sdk-commands` pins that release; until then the input rule above
  keeps names from scene tools out of reach of that host's unescaped writer. Names typed in the
  editor's own UI are not restricted by this rule.
- The published host ignores the `rollback` field, so under the Bevy editor a rolled-back batch
  can still leave an undo step that changes nothing, until the pin is bumped.
- The all-or-nothing promise rests on the inspector's checks matching what applying an entry
  needs; the rollback covers what they miss.
- The 200-entry cap bounds one call well inside the renderer's 5 s scene RPC timeout and
  main's 15 s scene op timeout; larger levels take several calls, each its own undo step.
- A component value that the schema serialises without error but the creator did not mean (a
  wrong field name, a string where a number goes) is accepted, as it is by `set_component`.
- `set_component` can still set editor components on existing entities, as before.
