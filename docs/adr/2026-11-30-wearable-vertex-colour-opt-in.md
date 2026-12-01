# ADR: A wearable asks for its glTF vertex colours in its metadata

- Status: Accepted
- Date: 2026-11-30

## Context

A glTF mesh may carry a colour for each vertex, `COLOR_0`, which multiplies the material's base
colour. Published wearables carry whatever `COLOR_0` their export left in them, because the
clients they were made and previewed with draw an avatar from its material and texture alone. One
published skin has `COLOR_0` = (0, 0, 0, 1) on every vertex of its armour: multiplied in, the
armour draws black and its chest logo disappears.

Two outcomes are wanted at once. A wearable already published has to keep the look its creator
approved, whatever its meshes carry. A creator who paints vertex colours on purpose, for tinting
or baked shading, has to be able to use them.

Nothing in the glb tells the two apart, so the wearable has to say which it is.

## Decision

**A wearable's entity metadata may carry `data.useVertexColor`, a boolean.** It sits beside
`outlineCompatible` and `blockVrmExport`.

| `data.useVertexColor` | The wearable's meshes |
| --- | --- |
| absent, `null` or `false` | draw without `COLOR_0` |
| `true` | keep `COLOR_0`, multiplied into the base colour |

**An absent flag is off, for the wearables published before the field existed.** Each of them
lacks it and draws as it did. This is compatibility for that content, not the default for new
wearables: the creator tools are to set `data.useVertexColor: true` on every new wearable, so a
new wearable draws its `COLOR_0` as the glTF specification says unless its creator turns the
flag off.

**The flag covers the wearable's own meshes.** A body shape is a wearable and answers for its
own meshes: the base bodies carry no flag, so they draw without vertex colours. Emote props and
scene glTFs are not wearables and keep their vertex colours as before.

**The Explorer reads the flag when it builds the avatar.** `WearableLoader` copies it to
`WearableModel::use_vertex_color`; `process_avatar` removes `Mesh::ATTRIBUTE_COLOR` from the
meshes of a model that does not set it, before the mesh is sent to the GPU. A wearable's mesh
assets are loaded under its entity hash, so the removal reaches every avatar wearing that
wearable and no other wearable or scene. `rendering/avatar-preview` links the same crates and
follows the same rule.

**The content server checks the type of a wearable deployed to it.**
`validate_new_deployment_metadata` in
`services/catalyst/content/src/validator/metadata_schema.rs` rejects a `data.useVertexColor`
that is neither a boolean nor `null`. The field is not in the `@dcl/schemas` version that
validator follows, which accepts it as an unknown key of `data` with any value. A wearable
synced from another content server is therefore not asked: refusing it would leave this server
without an entity its peers serve. Metadata is stored and served as deployed, so the flag
reaches clients unchanged.

**A value that is not a boolean is off.** A synced wearable can carry one, so the Explorer reads
a string, a number or any other value as an absent flag and loads the wearable.

## Consequences

- A published wearable is unaffected until its metadata is deployed again with the flag.
- The flag is part of the metadata a collection item's content hash covers, so it has to be set
  before the item is approved; setting it on an approved item changes its hash.
- A wearable that sets the flag draws with vertex colours only in a client that reads it. The
  Unity client and the web previews that do not use the Explorer's crates do not read it.
- A mesh either keeps `COLOR_0` or loses it for the life of the asset; nothing is decided per
  avatar or per frame.

## Not yet supported

- The creator tools do not write the flag. The item editor builds an entity's `data` from a
  fixed list of keys (`buildWearableData`, `apps/sites/src/data/lib/creators/catalystEntity.ts`)
  and leaves it out; its `wearable.json` import accepts `data.useVertexColor` and does not carry
  it over. When the editor writes it, it sets `true` on every new wearable and leaves an
  existing item's metadata as it is, so that the content hashes of existing items do not change.
  Until then no new wearable carries the flag, and each draws without `COLOR_0`.
- The SDK preview server (`serveWearable` in `@dcl/sdk-commands`) rebuilds `data` and drops the
  flag.
- `@dcl/schemas` does not declare the field.
- The contributor documentation of the wearable entity (`/docs`, vendored from the
  `decentraland/docs` repository) does not list it.
- `/explorer/{address}/wearables?trimmed=true` omits it, as it omits every flag of `data`; the
  Explorer builds avatars from full entities.
