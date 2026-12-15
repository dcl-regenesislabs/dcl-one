# Where things belong (candidate)

A candidate map of which part of the engine owns each kind of decision, written from the code owner's past
findings. Reviewers do not read it: on the review exam it found no more duplicates than the rules without it.
[engine-review-learn](../../.claude/skills/engine-review-learn/SKILL.md) may improve it and measure it again; it
moves beside the review rules only after it passes. Paths are relative to `rendering/bevy-explorer/`.

## Avatars

- **Decided in:** which remote avatars draw under the avatar cap: `set_avatar_visibility` and
  `BeyondMaxAvatars` in `source/crates/avatar/src/lib.rs`, which caps remote players only and
  hides the player entity.
  **Not in:** a new system that hides the avatar's build and then patches up what hangs off it.
  **Signal:** `Visibility::Hidden` written on avatar children, a second count of shown avatars,
  or the local player included in a cap. (#4285)
- **Decided in:** the ordering of the spring bone systems: `SpringBonesPlugin`
  (`source/crates/avatar/src/spring_bones/mod.rs`), the plugin that adds them.
  **Not in:** an app or test harness that adds the plugin (the avatar preview included).
  **Signal:** `.after(`/`.before(` against spring bone systems outside the `avatar` crate. (#3446)
- **Decided in:** how a nametag faces, scales and fades: `source/crates/avatar/src/nametag/`,
  one tag as a child of its player, turned and faded in `nametag.wgsl`; a scene plate's colour by
  `display` in `nametag/plate.rs`.
  **Not in:** a pool of tag entities in a resource, per-frame CPU facing, a nametag drawn by the
  HUD, a second colour fallback.
  **Signal:** `Vec<Entity>` of tags, a system writing tag rotations every frame, a CSS nametag
  that follows a projected position. (#961, #1356, #3284)
- **Decided in:** seeded random avatar looks for testing: `/avatar_look` in
  `source/crates/avatar/src/debug_avatars.rs`.
  **Not in:** a second generator in automation, benchmark or console code.
  **Signal:** a new RNG seeded from an index that picks wearables or colours. (#2197)

## Movement and the movement scene

- **Decided in:** which animation or emote the local player plays: the movement scene
  (`source/movement-scene/src/character-animator.ts`, `emote.ts`), from what the engine reports
  in `AvatarMovementInfo`.
  **Not in:** the `avatar` or `user_input` crates choosing clips or triggering emotes from motion.
  **Signal:** Rust that picks a clip name or starts an emote from speed, gait or a jump. (#3360)
- **Decided in:** the engine's own motion facts (take-off, grounded, landed): engine state,
  `AvatarDynamicState` (`source/crates/common/src/structs.rs`) and the thresholds in
  `source/crates/common/src/dynamics.rs` (`PLAYER_LANDED_THRESHOLD`, 0.2 m). Reading clip file
  names stays in `source/crates/common/src/movement_clip.rs`, for what goes to other clients.
  **Not in:** new logic keyed on the movement scene's clip names; a new height threshold.
  **Signal:** string matches on clip names such as `"Jump_Start"` outside `movement_clip.rs`; a
  literal grounded distance. (#1254, #498)
- **Decided in:** the animation fields sent to other clients: `source/crates/comms/src/movement_animation.rs`
  and `broadcast_position.rs`, encoded the way the receiving client decodes them.
  **Not in:** values tuned for a receiver that does not exist, or thresholds that differ from
  the receiver's.
  **Signal:** a changed blend scale or falling threshold with no reference to the receiver's
  decoding. (#1002)
- **Decided in:** moving or teleporting the player: `RpcCall::TeleportPlayer` and
  `RpcCall::move_player` (`source/crates/common/src/rpc/mod.rs`), handled in
  `source/crates/restricted_actions/src/teleport.rs` and `restricted_actions/src/lib.rs`; the
  engine sends its own as `RpcCallEvent::engine(...)`.
  **Not in:** a new `SystemApi` request or console path that moves the player.
  **Signal:** a new `SystemApi::Teleport*` or a system writing the player's `Transform` for a
  jump to a parcel. (#1827)

## Camera and photo mode

- **Decided in:** opening and closing photo mode: the HUD, which declares it as focus over
  `SystemApi::SetUiFocus` (`handle_set_ui_focus` in `source/crates/input_manager/src/lib.rs`);
  `source/crates/camera_reel/src/mode.rs` runs the mode once open.
  **Not in:** an engine key handler that toggles photo mode.
  **Signal:** a Rust system reading a photo key and inserting or removing `PhotoMode`. (#309)
- **Decided in:** turning the camera from input: `update_camera` in
  `source/crates/user_input/src/camera.rs`, with `PrimaryCamera.sensitivity`; the photo camera
  takes the same path.
  **Not in:** a ported mouse look in another crate.
  **Signal:** raw mouse motion multiplied by a constant with no frame time or sensitivity. (#309)
- **Decided in:** the photo camera's mode and pose: the `PhotoMode` marker on the primary camera
  (`source/crates/common/src/structs.rs`) and `source/crates/camera_reel/src/photo_camera.rs`.
  **Not in:** a second camera mode ("free camera") that is on exactly when photo mode is.
  **Signal:** a new camera mode marker or enum set together with `PhotoMode`. (#2133)
- **Decided in:** which scene holds the camera: `PrimaryCamera.scene_override` and
  `scene_override_owner`.
  **Not in:** a resource or component that copies the holder.
  **Signal:** a new field or resource storing the entity that controls the camera. (#2133)
- **Decided in:** pointing the camera at a target: `camera_target` of `RpcCall::move_player`
  (`source/crates/common/src/rpc/mod.rs`).
  **Not in:** a second aim path or command.
  **Signal:** new code computing yaw and pitch toward a point for the primary camera. (#2133)

## Scene loading and the scene runtime

- **Decided in:** the order downloads run in: `PriorityGate` (`source/crates/ipfs/src/priority_gate.rs`),
  with keys `scene_runner` publishes; the entity that owns a hash registers it and releases it
  when it goes.
  **Not in:** distance keys rebuilt and rescanned every frame, or a feature's own download queue.
  **Signal:** a system rebuilding a hash-to-priority map each frame. (#80)
- **Decided in:** fetching entity definitions and scene files: asset loads, such as
  `EntityDefinitionLoader` in `source/crates/ipfs`, through `IpfsAssetServer`.
  **Not in:** a resolver or a session-long map of definitions in a resource, or a hand-rolled
  fetch.
  **Signal:** a `HashMap` of entity definitions in a resource; an HTTP call to `/entities` or
  `/contents` outside `ipfs`. (#230, #503)
- **Decided in:** decoding and large allocations for fetched bytes: the `AssetLoader` that reads
  them, inside the asset limits.
  **Not in:** the reader or download layer (`source/crates/ipfs/src/ipfs_path.rs`,
  `download.rs`).
  **Signal:** decompression, unwrapping or a large buffer allocated in a `Reader`. (#591)
- **Decided in:** the stage a scene's load is at, and when the first ring is ready:
  `Stage` and `state_of` in `source/crates/scene_runner/src/stage.rs`, `FirstRingReady` in
  `load_timing.rs`; the loading screen's rule in `source/crates/system_ui/src/oow.rs`.
  **Not in:** a new classification or readiness rule in a console command, debug section,
  reload path or loading screen.
  **Signal:** a new match over `SceneLoading` or `RendererSceneContext` fields that names a
  stage; a second "ready" predicate. (#1801, #2190)
- **Decided in:** which scenes contain the player or a position: `ContainingScene`
  (`source/crates/scene_runner/src/lib.rs`); a cache that helps its callers goes there.
  **Not in:** a lookup or lazy cache local to one caller.
  **Signal:** a new `SystemParam` or helper that scans `LiveScenes` for a parcel. (#3582, #1801)
- **Decided in:** the set of live scenes: `LiveScenes` (`source/crates/scene_runner/src/initialize_scene.rs`).
  Other sets of scenes are their own resources.
  **Not in:** fields added to `LiveScenes` to save a system parameter.
  **Signal:** a set that is not "live scenes" stored on `LiveScenes`. (#2190)
- **Decided in:** spawning scenes by the player's position: `process_scene_lifecycle` in
  `source/crates/scene_runner/src/initialize_scene.rs`, which a headless server skips.
  **Not in:** a new ring, preload or always-load path that spawns scenes on its own.
  **Signal:** a spawn path with no `server_mode()` check. (#501)
- **Decided in:** a scene's stand-ins while in range but not live:
  `source/crates/scene_runner/src/scene_lod.rs`, which uses `update_gltf`, the variants client,
  and `Tiling` (`tile_distance`, `level`) shared with the imposters.
  **Not in:** a second glTF path, a URL built beside the variants client, or tile arithmetic
  repeated in `source/crates/imposters`.
  **Signal:** tile-distance math outside `Tiling`; a stand-in model loaded without
  `update_gltf`. (#503, #504)
- **Decided in:** a scene's storage folder: `storage_root`
  (`source/crates/scene_runner/src/initialize_scene.rs`).
  **Not in:** a path built again from the realm or scene hash elsewhere.
  **Signal:** a new function joining a realm, scene id and folder name. (#3017)
- **Decided in:** collider shapes for a scene mesh, on first build and on rebuild:
  `ColliderShapes` in `source/crates/scene_runner/src/update_world/mesh_collider.rs`.
  **Not in:** a second shape builder, behind an environment switch or for a rebuild.
  **Signal:** a new function that turns a mesh into a collider shape. (#3388)

## Comms and voice

- **Decided in:** the connection state and its retries: the watchdog in
  `source/crates/comms/src/connectivity.rs`, published as `ConnectivitySnapshot`
  (`GetConnectivityStream`, `RetryConnectivity`); `RetryState` in `comms/src/recovery.rs`.
  **Not in:** new room-state markers or retry counters, or a state the HUD derives itself.
  **Signal:** a new connected/connecting enum or retry counter in `comms` or the HUD. (#220, #476)
- **Decided in:** LiveKit participant state: entities and components in
  `source/crates/comms/src/livekit/participant/` (`ParticipantIndex`, `HostedBy`).
  **Not in:** a map of participants in a resource, diffed every frame.
  **Signal:** `HashMap<String, …Participant…>` in a `Resource`. (#220)
- **Decided in:** who a remote player is: `ForeignPlayer` on the avatar entity
  (`source/crates/comms/src/global_crdt.rs`), which holds the address.
  **Not in:** an address carried beside that entity, or a wire field repeating a participant's
  own entry.
  **Signal:** a struct or message with both an `Entity` and its `Address`. (#2310, #1316)
- **Decided in:** whether a broadcast reached any transport: the count `broadcast_to` returns
  (`source/crates/comms/src/lib.rs`).
  **Not in:** a caller re-deriving the transport filter.
  **Signal:** a caller iterating transports to test `BroadcastTarget` before or after sending.
  (#2310, #552)
- **Decided in:** whether the microphone is available, enabled or refused: `MicState`
  (`source/crates/common/src/structs.rs`), read through `GetMicState`
  (`source/crates/comms/src/livekit/plugin.rs`).
  **Not in:** a separate refusal flag or route for one HUD button.
  **Signal:** a new `SystemApi` variant or HUD state for mic refusal. (#635)
- **Decided in:** web microphone devices: the web bindings (`source/crates/comms/livekit_web_bindings.js`)
  over livekit-client's own device switching; one plugin owns the device list.
  **Not in:** engine code that rebuilds tracks to switch devices, or a device list seeded,
  filled and read by three plugins.
  **Signal:** Rust unpublishing and republishing a track on a device change. (#1416)
- **Decided in:** whether a player is banned or blocked: `ban_block`
  (`source/crates/ban_block/src/lib.rs`), reported to the HUD by `GetSceneBanStream`
  (`ban_block/src/ban_stream.rs`).
  **Not in:** the HUD filtering lists by its own rule.
  **Signal:** HUD code removing players from a list by a ban list it built. (#3796)

## Rendering and visuals

- **Decided in:** render pipelines: queued through Bevy's `PipelineCache`.
  **Not in:** a pipeline built directly on the render device.
  **Signal:** `create_render_pipeline` or `create_compute_pipeline` on `RenderDevice`. (#1718)
- **Decided in:** bloom weights: `scatter_bloom` and `scaled_bloom` in
  `source/crates/platform/src/lib.rs`.
  **Not in:** a preview or view that derives its own weights.
  **Signal:** a new function computing `Bloom` fields from scatter or scale. (#1825)
- **Decided in:** reading back, scaling and encoding a frame: `source/crates/common/src/frame.rs`
  (`encode`, `JPEG_QUALITY`).
  **Not in:** a second encoder or quality constant for one feature.
  **Signal:** `JpegEncoder` or an image resize outside `frame.rs`. (#1872)
- **Decided in:** the emoji font handle: the `EmojiFont` resource
  (`source/crates/ui_core/src/lib.rs`).
  **Not in:** a static, or a copy of the handle in another resource.
  **Signal:** `static`/`OnceLock` holding a `Handle<Font>`. (#2311)

## HUD and the engine bridge

- **Decided in:** reading feature flags: the engine, `source/crates/common/src/feature_flags.rs`
  (service resolution, `Referer`, installation id `AppConfig::user_id`); the HUD asks with
  `GetFeatureFlags` (`source/crates/system_ui/src/feature_flags.rs`) and reads its own flag's
  payload.
  **Not in:** the page fetching flags or scraping them from analytics; one `SystemApi` call per
  flag; a second machine id.
  **Signal:** a feature-flags URL in TypeScript; a `SystemApi` variant named after one flag.
  (#842, #3230, #3292)
- **Decided in:** service URLs for the HUD: `base_domain::service` and `hud_services`
  (`source/crates/common/src/base_domain.rs`), read by the bridge's `serviceBase`
  (`source/react-web/bridge-scene/src/http.ts`).
  **Not in:** a URL composed from the base domain in the HUD or in a feature.
  **Signal:** a hard-coded host or base-domain concatenation in TypeScript or Rust. (#842, #723)
- **Decided in:** signed requests from the HUD: `signed`, `signedBody` and `signedForm` in
  `source/react-web/bridge-scene/src/http.ts`, over `SystemApi::SignRequest`, with the bridge
  domains (`events.ts`, `places.ts`) for those services.
  **Not in:** a new signing call or a feature's own events or places fetches.
  **Signal:** a second `SystemApi` sign variant; a map or panel calling the events or places
  service directly. (#723, #3591)
- **Decided in:** whether the player may enter a world: `source/crates/ipfs/src/world_access.rs`,
  answered to the HUD by `GetWorldAccess` (`source/crates/restricted_actions/src/world_access.rs`).
  **Not in:** the HUD re-implementing the access check.
  **Signal:** TypeScript reading a world's permissions to decide entry. (#996)
- **Decided in:** quitting: `SystemApi::Quit`, handled by `handle_exit`
  (`source/crates/system_bridge/src/lib.rs`).
  **Not in:** a second exit path per surface or platform.
  **Signal:** a new `AppExit` writer or page-close call for a menu's quit. (#996)
- **Decided in:** the lobby stage: the system scene, through `SystemApi::SetLobbyStage`
  (`source/crates/system_ui/src/lobby_stage/mod.rs`).
  **Not in:** a global resource that outlives the system scene that asked.
  **Signal:** a stage request kept in a `Resource` with no owning scene. (#996)
- **Decided in:** which items a scene may ask the player to buy: the gates in
  `source/crates/restricted_actions/src/item_purchase.rs`; the HUD owns only the confirmation.
  **Not in:** a second allowlist in TypeScript.
  **Signal:** a list of chains, contracts or collections in the HUD. (#3019)
- **Decided in:** types that cross to the HUD: Rust structs in `source/crates/system_api_types`,
  with TypeScript generated by `source/scripts/gen-ts-bindings.sh`.
  **Not in:** hand-written TypeScript copies; enums sent as strings.
  **Signal:** a new TS interface mirroring a Rust payload; `to_string()` on an enum for the
  wire. (#220)
- **Decided in:** who sent a call: `RpcOrigin` on `RpcCallEvent` (`source/crates/common/src/rpc/mod.rs`).
  **Not in:** a sender field on each variant.
  **Signal:** a `scene`, `sender` or `origin` field added to individual `SystemApi` or `RpcCall`
  variants. (#3087)

## Platforms, headless and network clients

- **Decided in:** the platform part of HTTP clients: `http_client_builder`
  (`source/crates/platform/src/http_client.rs`) and the wasm leaf in `platform/src/wasm.rs`.
  **Not in:** `cfg(target_arch = "wasm32")` blocks in shared request code.
  **Signal:** several `cfg` blocks in one shared HTTP module. (#261)
- **Decided in:** HTTP clients for scene requests: `scene_client_builder`
  (`source/crates/common/src/scene_http.rs`, which refuses private addresses at connect), and
  `source/crates/restricted_actions/src/signed_service.rs` for the signed services (storage,
  Credits).
  **Not in:** a feature's own client or resolver.
  **Signal:** `reqwest::Client::builder()` or a custom DNS resolver in a scene-facing feature.
  (#3591, #3745)
- **Decided in:** whether a realm string is a world name, and which hosts are trusted:
  `is_world_name` in `source/crates/common/src/trusted_realm.rs`, and
  `source/crates/common/src/base_domain.rs`.
  **Not in:** a copied predicate or domain-suffix check.
  **Signal:** `.ends_with(".eth")` or a base-domain suffix test outside those files. (#3681)
- **Decided in:** whether this is the headless server: `server_mode()`
  (`source/crates/common/src/structs.rs`).
  **Not in:** a worker reading the page URL; a headless-only gate on behaviour the native client
  needs too.
  **Signal:** URL or query parsing for the mode; `server_mode()` gating a wait or reply both
  clients use. (#176, #3386)
- **Decided in:** the body hash of a signed scene request: the scene side, sent as
  `SignRequest.body_hash` (`source/crates/common/src/rpc/mod.rs`); on the web the scene's worker
  hashes it.
  **Not in:** the engine thread on the web.
  **Signal:** a hash of a request body computed in an engine system or behind an engine-side
  yield. (#91)

## Analytics, logs and debug surfaces

- **Decided in:** analytics sampling, deduplication and filtering: the `analytics` crate
  (`source/crates/analytics/src/segment_system.rs` and its event modules).
  **Not in:** the crates that produce the facts.
  **Signal:** a sampling rate, dedupe set or event filter in a producer crate. (#3019)
- **Decided in:** the settings and flags analytics reports: `settings_snapshot.rs` and
  `feature_flags.rs` in `source/crates/analytics/src`.
  **Not in:** a HUD quality report or a second flags event.
  **Signal:** HUD code reporting settings by their display titles; a new flags event. (#3019)
- **Decided in:** the client's log lines: `source/crates/console/src/log_ring.rs`
  (`LogRingLayer`), with tracing's own level as severity and the sequence stored with each line.
  **Not in:** a second deque kept in step by position, or a new severity enum.
  **Signal:** an enum of log levels; two collections indexed together. (#1804)
- **Decided in:** driving input from automation: `/press_key` in `source/src/automation.rs`.
  **Not in:** a new console command for one camera or movement action.
  **Signal:** a command that turns the camera or moves the player by name. (#2133)
- **Decided in:** parsing an `x,y` parcel argument: `IVec2Arg` (`source/crates/common/src/structs.rs`).
  **Not in:** a command's own parser.
  **Signal:** `split(',')` and `parse::<i32>` in a console command. (#2197)
