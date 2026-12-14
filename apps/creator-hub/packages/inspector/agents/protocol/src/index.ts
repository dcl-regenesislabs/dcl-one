/**
 * The `dcl-editor-bus` message protocol — the SINGLE source of truth for the
 * same-origin BroadcastChannel between the inspector (host page) and the Bevy
 * editor-agent scene (`agents/bevy`, which runs in the engine's wasm sandbox).
 *
 * A standalone, dependency-free package (`@dcl/inspector-bevy-protocol`) both
 * sides depend on via `file:` — so neither reaches into the other's source. It
 * also holds the wire format of the engine's `/editor_mesh` command (see the
 * end of this file). It MUST stay types, constants and plain functions with ZERO
 * imports: the two sides build with
 * different toolchains/SDKs, and only a dependency-free module resolves + bundles
 * cleanly in both (the same reason bevy-editor keeps its bus protocol in a
 * pure-types `@dcl-editor/contract`). Vectors are plain `{x,y,z}`, entity ids are
 * numbers — no `@dcl/ecs` types cross the wire.
 */

/** The BroadcastChannel name both sides open. */
export const EDITOR_BUS_CHANNEL = 'dcl-editor-bus';

/** A plain position on the wire (no engine vector type). */
export interface BusVec3 {
  x: number;
  y: number;
  z: number;
}

/** A plain quaternion on the wire (no engine quaternion type). */
export interface BusQuat {
  x: number;
  y: number;
  z: number;
  w: number;
}

/**
 * Which gizmo the agent should show/drag. Mirrors the inspector's `GizmoType`
 * (POSITION/ROTATION/SCALE/FREE) as plain strings so no `@dcl/*` enum crosses the
 * wire. `free` = no gizmo (nothing selected for transform).
 */
export type GizmoMode = 'translate' | 'rotate' | 'scale' | 'free';

/**
 * The editor camera. `avatar` = the engine's native player camera; `free` = an
 * editor fly-camera the agent drives (avatar input disabled while active).
 */
export type CameraMode = 'avatar' | 'free';

/** Which fly-camera movement keys are held (WASD = planar, E/Space = up, Q = down). */
export interface FlyInput {
  forward: boolean;
  backward: boolean;
  left: boolean;
  right: boolean;
  up: boolean;
  down: boolean;
}

/**
 * A spawn area to draw in the editor (#1374). `center` is the scene-local spawn
 * position (the range midpoint on each axis); `halfExtents` is the box's half-size
 * on X/Z derived from the coordinate ranges (0 when an axis is a single value —
 * i.e. a point, not an area). `isDefault` marks the scene's default spawn point
 * (drawn emphasized). Multiple spawn points → multiple areas.
 */
export interface SpawnArea {
  center: BusVec3;
  halfExtents: { x: number; z: number };
  isDefault: boolean;
  // The avatar's Y rotation (radians) so it faces the camera target, matching the
  // Babylon editor. Omitted/0 when there's no camera target.
  facingY?: number;
  // The spawn point's camera target (scene-local), drawn as its own marker nested
  // under the spawn in the tree. Sent only for the selected spawn point (the
  // Babylon editor shows no other), and omitted when it has no camera target.
  cameraTarget?: BusVec3;
  // The spawn point's index in the scene metadata — so a viewport click on this
  // area's avatar/target markers can select the right spawn point / target.
  index: number;
}

/**
 * An entity whose GltfContainer references a missing/invalid asset (#1465). The
 * inspector flags the src as "Invalid" but the engine renders nothing, leaving no
 * viewport indication when the entity is deselected — so the agent draws a
 * placeholder marker at `position` (scene-local, like SpawnArea) instead.
 */
export interface BrokenAsset {
  // The inspector entity id (for dedupe/tracking; the marker is a separate agent
  // entity).
  entity: number;
  // The broken entity's world position, scene-local (the agent adds the scene
  // offset), matching how SpawnArea centers are sent.
  position: BusVec3;
}

/**
 * What the user does in the viewport, for the session recorder — the bus form of the
 * inspector's `RendererActivity`. Positions are scene-local (the agent subtracts the
 * scene offset); `entity` 0 = nothing pickable. `meshName` is the raycast hit's glTF
 * mesh name, when the engine reports one.
 *  - `pointerTarget`: the scene entity under the pointer changed (deduped by the agent).
 *  - `sceneClick`: a pointer-down that reached the RUNNING scene (editing off).
 *  - `playerMove`: the player moved while the scene runs (throttled).
 */
export type BusActivity =
  | { kind: 'pointerTarget'; entity: number; point?: BusVec3; meshName?: string }
  | { kind: 'sceneClick'; entity: number; point?: BusVec3; meshName?: string }
  | { kind: 'playerMove'; position: BusVec3 };

/**
 * An NPC (an entity with AvatarShape). The engine gives a scene's avatars no collider, so the
 * agent puts an invisible pointer box over each one and reports a click on it as a pick of
 * `entity`. The pose is the entity's world pose, composed down its whole parent chain, and
 * scene-local (the agent adds the scene offset).
 */
export interface AvatarHitbox {
  entity: number;
  position: BusVec3;
  rotation: BusQuat;
  scale: BusVec3;
}

/**
 * agent → inspector (`to: 'page'`). Viewport interaction results:
 *  - `pick`: entity under the click (entity 0 = clean miss / deselect).
 *  - `gizmoCommit`: the committed transform(s) of a gizmo drag (position only
 *    today; the inspector merges into the entity's real Transform).
 *  - `gizmoCommitEnd`: flush — commit the batch as one undo step.
 */
export type AgentToPage =
  | { kind: 'pick'; entity: number; shift: boolean; ctrl: boolean }
  // A committed gizmo drag. Only the field(s) the active mode changes are sent;
  // the inspector merges them into the entity's existing Transform, preserving
  // the rest. The agent can't read the entity's base transform (separate engine),
  // so rotation/scale are DELTAS the inspector composes onto the current value:
  //  - position: ABSOLUTE world point (the agent is given the anchor up front).
  //  - rotation: a WORLD-frame DELTA quaternion about the dragged ring's world
  //    normal → newRotation = delta ⊗ current. (A locally-aligned ring's normal
  //    is the entity's rotated axis, which makes the same composition apply the
  //    delta about the entity's local axis.)
  //  - scale:    a per-axis MULTIPLIER → newScale = current * factor.
  | {
      kind: 'gizmoCommit';
      // A free move: the inspector sets each position's height to the editor tools'
      // ground (a terrain) where there is one.
      onGround?: boolean;
      transforms: {
        entity: number;
        position?: BusVec3;
        rotation?: BusQuat;
        scale?: BusVec3;
      }[];
    }
  | { kind: 'gizmoCommitEnd' }
  // A LIVE (mid-drag) gizmo update — same delta shape as `gizmoCommit`, emitted
  // every frame the drag changes. The inspector merges it into the entity's real
  // Transform and previews it in the engine WITHOUT touching the CRDT / undo
  // history (that happens once on `gizmoCommit` + `gizmoCommitEnd` at release), so
  // the entity tracks the gizmo continuously but a whole drag stays one undo step.
  | {
      kind: 'gizmoPreview';
      onGround?: boolean;
      transforms: {
        entity: number;
        position?: BusVec3;
        rotation?: BusQuat;
        scale?: BusVec3;
      }[];
    }
  // Reply to `query-drop-point`: the world point under the engine's current
  // pointer on the scene ground plane (null if the pointer ray misses / isn't
  // available), and that pointer ray, scene-local, which the inspector meets with
  // the editor tools' ground (a terrain). `id` correlates the reply with its request.
  | {
      kind: 'drop-point';
      id: number;
      position: BusVec3 | null;
      ray?: { origin: BusVec3; direction: BusVec3 } | null;
    }
  // A committed spawn-point handle drag (world position). The inspector routes it
  // to the active spawn point's onPositionChange (scene metadata, not a Transform).
  | { kind: 'spawn-gizmo-commit'; position: BusVec3 }
  // A viewport click on a spawn point's avatar or camera-target marker (#2). The
  // inspector selects that spawn point / target (spawn points are scene metadata,
  // not entities, so this is separate from the entity `pick`).
  | { kind: 'spawn-pick'; index: number; target: 'position' | 'cameraTarget' }
  // The editor (free-fly) camera's live pose, streamed while free-cam is active so
  // the inspector's minimap can track it (the camera lives in the engine). Both
  // vectors are SCENE-LOCAL (the agent subtracts the scene offset) since the
  // inspector works in the scene's origin frame. `target` is a point the camera
  // looks at (position + forward). Throttled by the agent.
  | { kind: 'camera-pose'; position: BusVec3; target: BusVec3 }
  // The agent has booted and is listening. One-shot editor state that the host
  // pushes (rather than the user triggering) — notably the spawn areas (#1374) —
  // is lost if posted before the agent's message listener is up. The agent emits
  // this once its bus is wired so the host can (re)send that state. Also fires
  // after an engine reboot (#1369/#1376), which restarts the agent.
  | { kind: 'editor-ready' }
  // A Stop/reset (`reset-scene`) finished: the reloaded scene has been re-pinned
  // and re-frozen (or the agent gave up after its retries — `ok:false`). Until
  // this arrives the reloaded scene isn't pinned, so unfreeze/play targets nothing
  // (#1420 false-play) and the editor overrides / animation pause aren't replayed
  // (#1421 anims run a few frames). The host waits for this to re-enable Play and
  // to reconcile overrides, instead of guessing with a fixed timeout.
  | { kind: 'reset-complete'; ok: boolean }
  // The inspected scene logged a runtime error (a throw in main()/a system — the
  // engine records it as a SceneError). The agent polls the scene logs and reports
  // each NEW error so the host can notify the user and stop the scene (#1448).
  // `message` is the error's first log line.
  | { kind: 'scene-error'; message: string }
  // The scene entity under the pointer while editing is OFF (Interact toggled on),
  // so the host can show its PointerEvents hover hint — e.g. "Press E" (#1476). The
  // engine's own hover-hint HUD isn't mounted in the editor. `entity` 0 = pointer
  // over nothing / cleared. Only the id is sent; the host reads the hoverText/key
  // from its own ECS (the agent's separate engine can't read the scene's values).
  | { kind: 'hover'; entity: number }
  // Session-recorder activity, sent only while the host has turned reporting on
  // (`set-activity-reporting`). Wrapped rather than flattened so its own `kind`
  // can't collide with the bus message kinds.
  | { kind: 'activity'; activity: BusActivity }
  // An editor tool's pointer ray, streamed while the host asks for it
  // (`set-tool-pointer`): the ray under the pointer in scene-local coordinates, sent
  // each frame it changes. The host reads the buttons from the DOM.
  | { kind: 'tool-ray'; origin: BusVec3; direction: BusVec3 };

/** A line an editor tool draws over the scene (scene-local points, linear RGB). */
export interface ToolOverlayLine {
  points: BusVec3[];
  color: [number, number, number];
}

/** One selected entity's world pose, supplied by the inspector (the agent can't
 * read the inspected scene's Transform from its own engine). */
export interface SelectionEntity {
  entity: number;
  position: BusVec3;
  // World rotation, so gizmos can align their handles to the entity's local axes
  // (single-selection only — a multi-selection gizmo is world/identity aligned,
  // matching the Babylon gizmos).
  rotation: BusQuat;
}

/**
 * inspector → agent (`to: 'scene'`).
 *  - `set-selection`: the agent can't read the inspected scene's Transform from
 *    its own engine, so the inspector supplies every selected entity's world
 *    pose. The gizmo anchors to their centroid; a drag transforms each entity
 *    about that virtual pivot (empty array = cleared).
 *  - `query-drop-point`: ask the agent to raycast the ground under the current
 *    pointer (for placing a drag-dropped asset); answered by `drop-point`. `id`
 *    correlates request/reply.
 */
export type PageToScene =
  | {
      kind: 'set-selection';
      // Every GIZMO-able selected entity's world pose. The gizmo anchors to their
      // centroid; each entity's offset from the centroid is cached at drag start
      // and the drag transforms them about that pivot. Empty = no gizmo. Excludes
      // locked + hidden entities (they must not be movable in the viewport).
      entities: SelectionEntity[];
      // Entity ids to OUTLINE (render-only selection highlight). Broader than
      // `entities`: it includes LOCKED entities — they can't be moved (no gizmo)
      // but should still show they're selected when picked from the tree (#1444).
      // Hidden entities are excluded (nothing to outline). Omitted by old callers →
      // the agent falls back to `entities`.
      highlight?: number[];
      // The toolbar's "align to world" checkbox: true = translate/rotate handles
      // on the WORLD axes, false = on the entity's local axes. Scale ignores it
      // (always local). Local alignment applies to single selection only.
      alignToWorld: boolean;
      // The editor's snap increments (position: world units, rotation: RADIANS,
      // scale: factor) when snapping is enabled, or null when it's off. The
      // agent quantizes drag feedback + committed deltas to these; the inspector
      // additionally snaps the merged Transform authoritatively on commit.
      snap: { position: number; rotation: number; scale: number } | null;
      // Which gizmo to show for the selection (translate/rotate/scale), or `free`
      // when none is active. Drives which handles the agent draws + how a drag
      // commits. The inspector owns the mode (its Gizmos toolbar writes it to the
      // Selection component); it's forwarded here so the agent needn't read it.
      mode: GizmoMode;
    }
  // Ask the agent for the ground point under a viewport position. `ndc` is the
  // drop location in normalized device coords (x,y ∈ [-1,1], y up) so the agent
  // can raycast from the real cursor — during an HTML5 drag the engine's own
  // pointer is stale (the host overlay captures the drag). Omit `ndc` to fall back
  // to the engine's current pointer. `id` correlates the `drop-point` reply.
  | { kind: 'query-drop-point'; id: number; ndc?: { x: number; y: number } }
  // Toggle the editor camera. `avatar` = the engine's native player camera (walk
  // /look/zoom); `free` = an editor fly-camera the agent drives (WASD + mouse-
  // look), with avatar input disabled. The inspector's camera toggle sends this.
  | { kind: 'set-camera'; mode: CameraMode }
  // Frame an entity with the editor camera (the inspector's focusOnEntity / F).
  // The agent can't read the inspected scene's Transform, so the inspector sends
  // the target's WORLD position; the agent switches to the fly-camera and tweens
  // it to a standoff aimed at the target.
  | { kind: 'focus-camera'; position: BusVec3 }
  // Reset the editor camera to a default framing of the scene (toolbar / Space).
  // The inspector sends the scene-local point to frame (its center); the agent
  // tweens the fly-camera to a fixed default standoff looking at it.
  | { kind: 'reset-camera'; position: BusVec3 }
  // Dolly the editor fly-camera along its look direction (the toolbar zoom in/out
  // buttons + scroll). `delta` > 0 zooms IN (move forward), < 0 zooms OUT; its
  // magnitude is a step count. The agent moves a fixed distance per step along the
  // camera forward vector. Only meaningful in free-camera mode (the native avatar
  // camera owns its own zoom); the agent engages free mode so the buttons act.
  | { kind: 'zoom-camera'; delta: number }
  // Show a position-only handle for a spawn point (or its camera target) at the
  // given scene-local position, or hide it (null). Dragging it reports back over
  // `spawn-gizmo-commit`. Spawn points are scene metadata, so this is a bare
  // move-handle, not tied to a scene entity.
  | { kind: 'set-spawn-gizmo'; position: BusVec3 | null }
  // The inspected scene's base parcel (`scene.json` `scene.base`). Every
  // scene-local position on the bus (entity Transforms, spawn points, camera
  // targets) is relative to this parcel's south-west corner, as the engine places
  // the scene. The engine's live scene info lists the parcels but not the base,
  // so the agent needs this to turn scene-local positions into engine-world ones.
  // Sent when the agent reports `editor-ready` and whenever the base changes.
  | { kind: 'set-scene-base'; base: { x: number; y: number } }
  // Draw the scene's spawn AREAS (#1374): a translucent box per spawn point, so
  // the user sees where the avatar can spawn (incl. ranges and multiple points).
  // The inspector recomputes + resends the full set whenever the scene's
  // spawnPoints metadata, the spawn selection or the run state changes; an empty
  // array clears them. `shown` is false while the scene is not stopped (it plays,
  // is paused, or a Play waits on a reload): the agent then draws nothing but
  // keeps the areas, for the Stop teleport to the default spawn.
  | { kind: 'set-spawn-areas'; areas: SpawnArea[]; shown: boolean }
  // Draw a placeholder marker for each entity whose GltfContainer asset is
  // missing/invalid (#1465), so a broken asset is visible in the viewport even
  // when deselected. The inspector recomputes + resends the full set whenever a
  // GltfContainer, its transform, or the asset catalog changes; an empty array
  // clears the markers.
  | { kind: 'set-broken-assets'; assets: BrokenAsset[] }
  // Make the scene's NPCs clickable in the viewport (see AvatarHitbox). The inspector resends
  // the full set when an AvatarShape, a transform or a Hide toggle changes, and sends an empty
  // one while the scene runs, so a running scene's NPCs are not picked.
  | { kind: 'set-avatar-hitboxes'; hitboxes: AvatarHitbox[] }
  // Freeze (`frozen: true`) or run (`false`) the inspected scene. Frozen = the
  // scene stops ticking (no SDK7 systems / timers / onUpdate) so it's a static
  // subject to edit; the editor agent keeps running regardless. Editor default is
  // frozen; the toolbar toggle sends this. Enacted via the engine's
  // `/freeze_scene` / `/unfreeze_scene` console commands on the pinned scene.
  | { kind: 'set-scene-frozen'; frozen: boolean }
  // Stop/reset the inspected scene to its authored initial state (the toolbar's
  // Stop button, #1376). The agent restarts the scene in place via the engine's
  // `reload <hash>` console command on the pinned scene — fast, scene-scoped
  // (leaves the editor-agent portable running), and re-runs the SDK7 code from
  // scratch so anything that moved (a walking NPC) returns to start. Freeze is
  // re-asserted by the inspector afterwards (a fresh scene starts running).
  | { kind: 'reset-scene' }
  | { kind: 'reload-scene' }
  // The fly-camera movement keys currently held on the HOST. While the editor
  // camera is free, the inspector swallows WASD / Space / E / Q on the engine window
  // (so the same keys can't also walk the engine's avatar — the engine never sees
  // them) and forwards their held state here; the agent's fly camera reads it in
  // place of the engine InputActions. Q has no InputAction at all, so it could only
  // ever arrive this way. Each flag is keydown → true, keyup → false; opposite
  // flags may both be true (net zero). Ignored outside free-camera mode.
  | ({ kind: 'set-fly-input' } & FlyInput)
  // Show or hide the player's avatar in the editor viewport. The engine always
  // spawns the player, but an avatar standing at the spawn point while you edit
  // reads as scene content — it belongs only while the scene runs (Play) or the
  // user drives the player camera. The agent enacts it with a HIDE_AVATARS
  // AvatarModifierArea covering the world (the engine hides the local avatar
  // through the same modifier it applies to other players).
  | { kind: 'set-avatar-visible'; visible: boolean }
  // Enable (`true`, default) or disable (`false`) viewport EDITING — the agent's
  // click-to-pick + gizmo grab. Disabled lets a viewport click reach the running
  // scene instead (so a button opens its door, etc.) rather than selecting/moving
  // the entity (#1458). The inspector's "Interact" toolbar toggle sends this; scene
  // pointer events are delivered by the engine regardless, so this only turns the
  // agent's editing interception off. While disabled the agent does not draw the
  // transform gizmo or the spawn-point handle; `set-selection` and
  // `set-spawn-gizmo` still update its state, and re-enabling draws the latest.
  // The selection outline stays. The host re-sends it on every `editor-ready`.
  | { kind: 'set-editing-enabled'; enabled: boolean }
  // Turn session-recorder activity reporting on/off. Off by default: reporting
  // costs a hover raycast every few frames even while editing, so the agent only
  // runs it while the host has a recorder subscribed. Not persisted — an agent
  // reboot comes back off, so the host re-sends it on `editor-ready`.
  | { kind: 'set-activity-reporting'; enabled: boolean }
  // An editor tool (terrain) works in the viewport. `stream` sends `tool-ray`
  // messages; `capture` keeps the primary button from picking or grabbing the gizmo,
  // so it goes to the tool alone. The camera keeps working. Not persisted — the host
  // re-sends it on `editor-ready`.
  | { kind: 'set-tool-pointer'; capture: boolean; stream: boolean }
  // Whether the camera button (right) is held over the viewport, as the host's DOM saw it.
  // While a tool works in the viewport the camera turns only while it is held: the engine's
  // own rules would keep turning it after a quick right click, until another one. Not
  // persisted — the host re-sends it on `editor-ready`.
  | { kind: 'set-tool-camera-held'; held: boolean }
  // Draw an editor tool's lines under an id it owns; an empty list removes them.
  | { kind: 'set-tool-overlay'; id: string; lines: ToolOverlayLine[] }
  // Answers an `onGround` gizmoPreview: how far the host lifted the dragged item to
  // stand it on the editor tools' ground, so the free handle follows it.
  | { kind: 'gizmo-ground'; lift: number };

/** Every message is wrapped so a peer ignores its own posts / the wrong direction. */
export interface BusEnvelope {
  to: 'page' | 'scene';
  msg: AgentToPage | PageToScene;
}

// ---------------------------------------------------------------------------
// `/editor_mesh`: an editor tool's live mesh, drawn by the engine itself.
//
// The inspector sends it straight to the engine console (the editor-only write
// path), not over the bus: an SDK scene such as the agent cannot build a mesh
// from arrays. The engine side is `scene_inspector/src/editor_mesh.rs` in
// bevy-explorer, which documents the same layout; both read version 1. An engine
// without the command answers an unknown-command error, which the inspector
// takes as "not supported".
// ---------------------------------------------------------------------------

/** The `/editor_mesh` payload layout this package writes. */
export const EDITOR_MESH_VERSION = 1;
/** The largest decoded payload the engine takes in one command. */
export const EDITOR_MESH_MAX_PAYLOAD_BYTES = 4 * 1024 * 1024;
export const EDITOR_MESH_MAX_VERTICES = 131_072;
export const EDITOR_MESH_MAX_PARTS = 16;

/** A mesh in scene space (+z north), as `put` draws it. */
export interface EditorMeshData {
  positions: Float32Array;
  normals?: Float32Array;
  /** Linear RGBA per vertex. */
  colors?: Float32Array;
  uvs?: Float32Array;
  /** Linear RGBA multiplied with every part. */
  color: [number, number, number, number];
  /** Lit like a rough PBR surface; otherwise unlit. */
  lit: boolean;
  transform?: { position: BusVec3; rotation: BusQuat; scale: BusVec3 };
  parts: Array<{
    indices: Uint32Array;
    doubleSided?: boolean;
    roughness?: number;
    /** Linear RGBA multiplied with `color`, as a glTF material's base colour factor. */
    color?: [number, number, number, number];
    /** A file of the scene, drawn repeating. */
    texture?: string;
  }>;
}

/** New values for a vertex range of a mesh `put` drew; its triangles stay. */
export interface EditorMeshPatch {
  start: number;
  count: number;
  positions?: Float32Array;
  normals?: Float32Array;
  colors?: Float32Array;
  uvs?: Float32Array;
}

/** UTF-8 bytes of `text`, without `TextEncoder`: the scene runtime that also builds this file lacks it. */
function utf8(text: string): Uint8Array {
  const out: number[] = [];
  for (const char of text) {
    const c = char.codePointAt(0)!;
    if (c < 0x80) out.push(c);
    else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f));
    else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
    else
      out.push(
        0xf0 | (c >> 18),
        0x80 | ((c >> 12) & 0x3f),
        0x80 | ((c >> 6) & 0x3f),
        0x80 | (c & 0x3f),
      );
  }
  return Uint8Array.from(out);
}
const pad4 = (n: number) => (4 - (n % 4)) % 4;

/** The `put` payload's bytes; throws when the mesh is over the engine's limits. */
export function encodeEditorMeshPut(mesh: EditorMeshData): Uint8Array {
  const vertices = mesh.positions.length / 3;
  if (!Number.isInteger(vertices)) throw new Error('positions are not whole vertices');
  if (vertices > EDITOR_MESH_MAX_VERTICES) {
    throw new Error(`${vertices} vertices; at most ${EDITOR_MESH_MAX_VERTICES}`);
  }
  if (mesh.parts.length === 0 || mesh.parts.length > EDITOR_MESH_MAX_PARTS) {
    throw new Error(`${mesh.parts.length} parts; 1 to ${EDITOR_MESH_MAX_PARTS} allowed`);
  }
  const check = (values: Float32Array | undefined, per: number, name: string) => {
    if (values && values.length !== vertices * per) throw new Error(`${name} do not match`);
  };
  check(mesh.normals, 3, 'normals');
  check(mesh.colors, 4, 'colours');
  check(mesh.uvs, 2, 'uvs');
  const textures = mesh.parts.map(part => utf8(part.texture ?? ''));
  let size = 64 + vertices * 4 * (3 + (mesh.normals ? 3 : 0) + (mesh.colors ? 4 : 0));
  size += mesh.uvs ? vertices * 8 : 0;
  mesh.parts.forEach((part, i) => {
    size += 12 + (part.color ? 16 : 0) + textures[i].length + pad4(textures[i].length);
    size += part.indices.length * 4;
  });
  if (size > EDITOR_MESH_MAX_PAYLOAD_BYTES) {
    throw new Error(`${size} bytes; at most ${EDITOR_MESH_MAX_PAYLOAD_BYTES}`);
  }
  const bytes = new Uint8Array(size);
  const view = new DataView(bytes.buffer);
  const flags =
    (mesh.normals ? 1 : 0) | (mesh.colors ? 2 : 0) | (mesh.uvs ? 4 : 0) | (mesh.lit ? 8 : 0);
  bytes.set([EDITOR_MESH_VERSION, 1, flags, mesh.parts.length]);
  view.setUint32(4, vertices, true);
  const t = mesh.transform;
  const head = [
    t?.position.x ?? 0,
    t?.position.y ?? 0,
    t?.position.z ?? 0,
    t?.rotation.x ?? 0,
    t?.rotation.y ?? 0,
    t?.rotation.z ?? 0,
    t?.rotation.w ?? 1,
    t?.scale.x ?? 1,
    t?.scale.y ?? 1,
    t?.scale.z ?? 1,
    ...mesh.color,
  ];
  let at = 8;
  for (const v of head) {
    view.setFloat32(at, v, true);
    at += 4;
  }
  const floats = (values?: Float32Array) => {
    if (!values) return;
    for (let i = 0; i < values.length; i++, at += 4) view.setFloat32(at, values[i], true);
  };
  floats(mesh.positions);
  floats(mesh.normals);
  floats(mesh.colors);
  floats(mesh.uvs);
  mesh.parts.forEach((part, i) => {
    view.setUint32(at, part.indices.length, true);
    bytes[at + 4] = (part.doubleSided ? 1 : 0) | (part.color ? 2 : 0);
    view.setUint16(at + 6, textures[i].length, true);
    view.setFloat32(at + 8, part.roughness ?? 1, true);
    at += 12;
    for (const v of part.color ?? []) {
      view.setFloat32(at, v, true);
      at += 4;
    }
    bytes.set(textures[i], at);
    at += textures[i].length + pad4(textures[i].length);
    for (let k = 0; k < part.indices.length; k++, at += 4) {
      view.setUint32(at, part.indices[k], true);
    }
  });
  return bytes;
}

/** The `patch` payload's bytes. */
export function encodeEditorMeshPatch(patch: EditorMeshPatch): Uint8Array {
  const n = patch.count;
  const attrs: Array<[Float32Array | undefined, number]> = [
    [patch.positions, 3],
    [patch.normals, 3],
    [patch.colors, 4],
    [patch.uvs, 2],
  ];
  let mask = 0;
  let size = 12;
  attrs.forEach(([values, per], i) => {
    if (!values) return;
    if (values.length !== n * per) throw new Error('a patch attribute does not match its count');
    mask |= 1 << i;
    size += values.length * 4;
  });
  if (size > EDITOR_MESH_MAX_PAYLOAD_BYTES) {
    throw new Error(`${size} bytes; at most ${EDITOR_MESH_MAX_PAYLOAD_BYTES}`);
  }
  const bytes = new Uint8Array(size);
  const view = new DataView(bytes.buffer);
  bytes.set([EDITOR_MESH_VERSION, 2, mask, 0]);
  view.setUint32(4, patch.start, true);
  view.setUint32(8, n, true);
  let at = 12;
  for (const [values] of attrs) {
    if (!values) continue;
    for (let i = 0; i < values.length; i++, at += 4) view.setFloat32(at, values[i], true);
  }
  return bytes;
}

/** Base64 of bytes, in pieces small enough for `String.fromCharCode`. */
const BASE64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

/** Standard padded base64, without `btoa`: the scene runtime that also builds this file lacks it. */
export function editorMeshBase64(bytes: Uint8Array): string {
  const out: string[] = [];
  for (let i = 0; i < bytes.length; i += 3) {
    const a = bytes[i];
    const b = i + 1 < bytes.length ? bytes[i + 1] : 0;
    const c = i + 2 < bytes.length ? bytes[i + 2] : 0;
    const n = (a << 16) | (b << 8) | c;
    out.push(
      BASE64[(n >> 18) & 63] +
        BASE64[(n >> 12) & 63] +
        (i + 1 < bytes.length ? BASE64[(n >> 6) & 63] : '=') +
        (i + 2 < bytes.length ? BASE64[n & 63] : '='),
    );
  }
  return out.join('');
}

// ---------------------------------------------------------------------------
// Editor instances: many copies of one scene model, drawn by the engine
// ---------------------------------------------------------------------------
// `/editor_instances put <id> <base64>` draws copies of one model file of the
// scene, each at its own transform; `patch <id> <base64>` sets, adds or drops
// copies by key; `remove <id>` and `clear` take sets away; `version` answers
// `editor_instances 1`. The engine loads the model once per set and shares its
// meshes and materials across the copies. Copies are editor-only: never
// pickable, never colliding, never part of the scene's state. The engine side is
// `scene_inspector/src/editor_instances.rs` in bevy-explorer, which documents the
// same layout.
//
// put:   u8 version, u8 1, u16 path bytes, u32 count, path (UTF-8, padded to 4),
//        count x instance
// patch: u8 version, u8 2, u16 0, u32 set count, u32 drop count,
//        set count x instance, drop count x u32 key
// instance: u32 key, f32 x 10 (position xyz, rotation xyzw, scale xyz), in
//        scene space, as an entity's Transform. Little-endian throughout.
// ---------------------------------------------------------------------------

export const EDITOR_INSTANCES_VERSION = 1;
export const EDITOR_INSTANCES_MAX_PAYLOAD_BYTES = 4 * 1024 * 1024;
/** Most copies one set holds. */
export const EDITOR_INSTANCES_MAX_COUNT = 16_384;
/** Most sets the engine keeps at once. */
export const EDITOR_INSTANCES_MAX_SETS = 256;
export const EDITOR_INSTANCES_MAX_PATH_BYTES = 512;
const INSTANCE_BYTES = 44;

/** Where one copy stands, in scene space. */
export interface EditorInstance {
  position: BusVec3;
  rotation: BusQuat;
  scale: BusVec3;
}

function writeInstance(view: DataView, at: number, key: number, t: EditorInstance) {
  view.setUint32(at, key >>> 0, true);
  const values = [
    t.position.x,
    t.position.y,
    t.position.z,
    t.rotation.x,
    t.rotation.y,
    t.rotation.z,
    t.rotation.w,
    t.scale.x,
    t.scale.y,
    t.scale.z,
  ];
  for (let i = 0; i < 10; i++) view.setFloat32(at + 4 + i * 4, values[i], true);
}

/** The `put` payload's bytes; throws when the set is over the engine's limits. */
export function encodeEditorInstancesPut(
  src: string,
  instances: ReadonlyMap<number, EditorInstance>,
): Uint8Array {
  const path = utf8(src);
  if (path.length === 0 || path.length > EDITOR_INSTANCES_MAX_PATH_BYTES) {
    throw new Error(
      `a model path of ${path.length} bytes; 1 to ${EDITOR_INSTANCES_MAX_PATH_BYTES}`,
    );
  }
  if (instances.size > EDITOR_INSTANCES_MAX_COUNT) {
    throw new Error(`${instances.size} copies; at most ${EDITOR_INSTANCES_MAX_COUNT}`);
  }
  const start = 8 + path.length + pad4(path.length);
  const bytes = new Uint8Array(start + instances.size * INSTANCE_BYTES);
  const view = new DataView(bytes.buffer);
  bytes.set([EDITOR_INSTANCES_VERSION, 1]);
  view.setUint16(2, path.length, true);
  view.setUint32(4, instances.size, true);
  bytes.set(path, 8);
  let at = start;
  for (const [key, t] of instances) {
    writeInstance(view, at, key, t);
    at += INSTANCE_BYTES;
  }
  return bytes;
}

/** The `patch` payload's bytes: copies to set or add, and keys to drop. */
export function encodeEditorInstancesPatch(
  set: ReadonlyMap<number, EditorInstance>,
  drop: Iterable<number>,
): Uint8Array {
  const dropped = [...drop];
  const size = 12 + set.size * INSTANCE_BYTES + dropped.length * 4;
  if (set.size + dropped.length > EDITOR_INSTANCES_MAX_COUNT * 2) {
    throw new Error(
      `${set.size + dropped.length} changes; at most ${EDITOR_INSTANCES_MAX_COUNT * 2}`,
    );
  }
  const bytes = new Uint8Array(size);
  const view = new DataView(bytes.buffer);
  bytes.set([EDITOR_INSTANCES_VERSION, 2]);
  view.setUint32(4, set.size, true);
  view.setUint32(8, dropped.length, true);
  let at = 12;
  for (const [key, t] of set) {
    writeInstance(view, at, key, t);
    at += INSTANCE_BYTES;
  }
  for (const key of dropped) {
    view.setUint32(at, key >>> 0, true);
    at += 4;
  }
  return bytes;
}
