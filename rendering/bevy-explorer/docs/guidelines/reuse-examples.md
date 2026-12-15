# Reuse what exists: worked examples

Cases where a new piece repeated one the engine already had, grouped by the kind of piece, so an
author or reviewer knows what to search for before adding one. They illustrate
[R3](review.md). Every existing piece named here was checked against `main`; paths are relative to
`rendering/bevy-explorer/`, and searches run from that folder.

When a code owner's review blocks a duplicate that the automated review passed, the PR that fixes
it adds the case here under its kind: the new piece, the existing one with its path, and the search
that finds it.

## Console commands and debug surfaces

- **New:** a set of console commands feeding their own action queue, with their own copy of the guest check.
- **Already there:** `/dm` writes `SystemApi::SendChat` and so takes the HUD's path and gating (`source/crates/comms/src/private_chat.rs`); voice has `SystemApi::VoiceChatAction`.
- **Search that finds it:** `git grep -n 'SystemApi::' -- source/crates/comms`; ask which `SystemApi` variant the HUD sends for the same action. (#220)

- **New:** a third command reporting the scene under the player.
- **Already there:** `/current_scene_state` and `/scene_loading_state` in `source/crates/scene_runner/src/debug_panel.rs`.
- **Search that finds it:** `git grep -n 'command(name = "/' -- source | grep -i scene`; add fields to the existing reply. (#1801)

- **New:** a second command setting the same parameters as an existing one.
- **Already there:** `/cloud` in `source/crates/visuals/src/lib.rs`; an optional argument covers the new case.
- **Search that finds it:** `git grep -n 'command(name = "/' -- source/crates/<crate>`. (#1075)

- **New:** a build-time switch that keeps a debug command away from players.
- **Already there:** `add_preview_console_command` (`source/crates/console/src/lib.rs`), used by `/avatar_look` in `source/crates/avatar/src/debug_avatars.rs`.
- **Search that finds it:** `git grep -n add_preview_console_command`. (#1825)

- **New:** a second counter set, command and debug section for scene messages.
- **Already there:** `SceneMessageTraffic` (`source/crates/comms/src/scene_messages.rs`), reported by `/scene_topics` (`source/crates/comms/src/scene_topics.rs`).
- **Search that finds it:** `git grep -n 'Traffic\b' -- source/crates/comms`; ask whether the path already counts its drops. (#575)

- **New:** timings or counters kept in statics, log lines or a command-only reply.
- **Already there:** Bevy diagnostics, as `RequestMetrics` (`source/crates/ipfs/src/download.rs`) and `VARIANT_LOAD_COUNT_DIAGNOSTICS` (`source/crates/ipfs/src/bevy_variants/mod.rs`) publish them; `source/src/perf/frame_inputs.rs` reads them for the benchmark summary.
- **Search that finds it:** `git grep -n 'DiagnosticPath::const_new'`. (#471, #732, #2193)

## Copies of state

- **New:** a session-only resource that overrides one player setting.
- **Already there:** `AppConfig::override_for_run` with a `ConfigValue` variant (`source/crates/common/src/structs.rs`).
- **Search that finds it:** `git grep -n -A20 'enum ConfigValue'`. (#1065)

- **New:** a "talking" flag on an avatar's nametag or panel.
- **Already there:** `comms::speaking::Speaking` on the avatar entity (`source/crates/comms/src/speaking.rs`).
- **Search that finds it:** `git grep -n 'struct Speaking'`. (#997, #220)

- **New:** a component that times a travel or loading episode for analytics.
- **Already there:** the loading episode in `source/crates/analytics/src/loading.rs`, which follows `OutOfWorld` and `ReturnedToWorld`.
- **Search that finds it:** `git grep -n ReturnedToWorld -- source/crates/analytics`. (#3019)

- **New:** a field holding a scene permission's answer, or a list of restrictions in force.
- **Already there:** `PermissionUsed` (`source/crates/common/src/structs.rs`, with `in_force`) and `PermissionManager` (`source/crates/scene_runner/src/permissions.rs`).
- **Search that finds it:** `git grep -n PermissionUsed`; ask whether the restriction is a permission the player already sees. (#2146, #2308)

- **New:** a hold that keeps the player in place until a reloaded scene is ready.
- **Already there:** `OutOfWorld` (`source/crates/common/src/structs.rs`), released by `handle_out_of_world` (`source/crates/restricted_actions/src/teleport.rs`).
- **Search that finds it:** `git grep -n 'OutOfWorld'`; ask whether teleport already waits for the same readiness. (#3048)

- **New:** a second static map keyed by scene id beside the runtime's handles.
- **Already there:** `VM_HANDLES` in `source/crates/dcl_deno/src/lib.rs`; widen its value instead.
- **Search that finds it:** `git grep -n 'static .*Lazy<Mutex<HashMap' -- source/crates/<crate>`. (#1210)

## Timers, pacers and failure memory

- **New:** a token bucket for one kind of send.
- **Already there:** `TokenBucket` (`source/crates/common/src/token_bucket.rs`), used by `DiscreteEventPacer` (`source/crates/comms/src/pulse/pacing.rs`) and `MovementPacer` (`source/crates/comms/src/pulse/movement_pacing.rs`).
- **Search that finds it:** `git grep -n 'refill\|try_spend'`. (#999)

- **New:** tap-or-hold timing for a key.
- **Already there:** `TapOrHold` and `CLICK_MAX_SECS` in `source/crates/input_manager/src/tap_or_hold.rs`.
- **Search that finds it:** `git grep -n 'TapOrHold\|CLICK_MAX_SECS'`. (#3818)

- **New:** a per-feature set of URLs that answered 404 this session.
- **Already there:** `failed_remotes` (`source/crates/ipfs/src/failed_remotes.rs`), consulted by the downloader in `source/crates/ipfs/src/download.rs`.
- **Search that finds it:** `git grep -n failed_remotes`. (#504)

- **New:** a per-frame work slice of a fixed number of milliseconds.
- **Already there:** `raycast_budget::budget` (`source/crates/scene_runner/src/update_scene/raycast_budget.rs`), a share of `SceneUpdates::frame_target` (`source/crates/scene_runner/src/lib.rs`).
- **Search that finds it:** `git grep -n frame_target`. (#471)

## Parcels and positions

- **New:** a helper for the centre of a parcel in world space.
- **Already there:** `scene_runner::parcel_to_vec3` (`source/crates/scene_runner/src/lib.rs`).
- **Search that finds it:** `git grep -n 'fn parcel_to\|fn .*_to_parcel'`. (#471)

- **New:** an inline loop over the parcels of a ring, or another ring-distance rule.
- **Already there:** `ring_parcels` (`source/crates/scene_runner/src/lib.rs`), `load_timing::ring_of` (`source/crates/scene_runner/src/load_timing.rs`) and `PartitionData::parcel_distance` (`source/crates/common/src/partition.rs`).
- **Search that finds it:** `git grep -n 'ring_parcels\|ring_of\|parcel_distance'`. (#501, #502)

- **New:** a lookup of the scene on a parcel.
- **Already there:** `ContainingScene::get_parcel_position` (`source/crates/scene_runner/src/lib.rs`).
- **Search that finds it:** `git grep -n -A40 'impl ContainingScene'`. (#1801)

## Loading paths and network requests

- **New:** a second path that instances a scene's glTF models.
- **Already there:** `update_gltf` and `update_ready_gltfs` in `source/crates/scene_runner/src/update_world/gltf_container.rs`.
- **Search that finds it:** `git grep -n 'fn update_.*gltf'`. (#503)

- **New:** a hand-built content file key or asset path.
- **Already there:** `ContentMap::key` and `IpfsAssetServer::load_content_file_with_settings` in `source/crates/ipfs/src/lib.rs`.
- **Search that finds it:** `git grep -n 'fn load_content_file\|fn key' -- source/crates/ipfs`. (#503, #1422)

- **New:** a request to the asset-pipeline CDN built beside the variants client.
- **Already there:** the variants client in `source/crates/ipfs/src/bevy_variants/mod.rs`, with `scene_eligibility` and its session breaker.
- **Search that finds it:** `git grep -n 'scene_eligibility\|fn disabled' -- source/crates/ipfs`. (#504)

- **New:** a fetcher, cache and admission limit for a remote media file.
- **Already there:** the `UrlCached` reader (`source/crates/ipfs/src/ipfs_path.rs`) and a loader that sniffs the bytes, as `ExtendedImageLoader` does (`source/crates/nft/src/extended_image_loader.rs`).
- **Search that finds it:** `git grep -n UrlCached`; ask whether the asset server already gives one load per path. (#3365)

- **New:** a backend URL composed from the base domain by hand.
- **Already there:** `base_domain::service` with the `Service` enum (`source/crates/common/src/base_domain.rs`, `source/crates/system_api_types/src/services.rs`).
- **Search that finds it:** `git grep -n 'base_domain::service'`. (#842)

## Rules written twice

- **New:** a scene ban or admin check in another crate.
- **Already there:** `SceneRoomModeration::is_banned` and `is_admin` (`source/crates/comms/src/moderation.rs`), behind `is_addr_banned_in_scene` in `source/crates/ban_block/src/lib.rs`.
- **Search that finds it:** `git grep -n 'is_banned\|banned_in_scene'`. (#575, #478)

- **New:** a rule for which URLs may receive the device identifier.
- **Already there:** `base_domain::device_identifier_domain` (`source/crates/common/src/base_domain.rs`).
- **Search that finds it:** `git grep -n device_identifier`. (#842)

- **New:** a parser for a feature flag's variant or payload, in Rust or the HUD.
- **Already there:** `FeatureFlags::is_on`, `variant` and `payload` (`source/crates/common/src/feature_flags.rs`); the HUD asks through `getFeatureFlags` (`source/react-web/bridge-scene/src/bevy-api.ts`).
- **Search that finds it:** `git grep -n 'fn payload\|getFeatureFlags'`. (#3230, #3292, #3367)

- **New:** a check, or a spend, of the player action that lets a scene open a page.
- **Already there:** `recent_user_gesture` and `spend_user_gesture` in `source/crates/restricted_actions/src/explorer_ui.rs`.
- **Search that finds it:** `git grep -n user_gesture`. (#1421, #3008)

- **New:** a clamp or fallback for a scene colour.
- **Already there:** `Color3DclToBevy::convert_srgb` (`source/crates/dcl_component/src/proto_components.rs`) and the nametag plate's rule in `source/crates/avatar/src/nametag/plate.rs`.
- **Search that finds it:** `git grep -n convert_srgb`. (#3284)

## Collider queries and highlighting

- **New:** a family of ray or sphere queries for one consumer.
- **Already there:** `SceneColliderData::cast_ray_nearest`, `cast_ball_nearest` and the `_in_scene` variants in `source/crates/scene_runner/src/update_world/mesh_collider.rs`; a filter parameter covers the difference.
- **Search that finds it:** `git grep -n 'pub.*fn cast_' -- source/crates/scene_runner`. (#2204, #3796)

- **New:** a system that walks an entity's descendants to put `Highlight` on each mesh.
- **Already there:** `Propagate<Highlight>` with `HighlightPlugin` (`source/crates/scene_material/src/highlight/mod.rs`), as `entity_highlighting` uses it (`source/crates/scene_runner/src/update_world/pointer_events.rs`).
- **Search that finds it:** `git grep -n 'Propagate<'`. (#1299)

## The HUD and the engine

- **New:** a nametag drawn in the HUD that follows where the engine's would be.
- **Already there:** the engine nametag from `NametagContent::from_shape` (`source/crates/avatar/src/nametag/mod.rs`).
- **Search that finds it:** ask whether the engine already draws the thing the HUD would copy. (#1356)

- **New:** the HUD reading engine state through a console command reply on a timer.
- **Already there:** a typed read or stream, as `getWorldTime` in `source/react-web/bridge-scene/src/domains/skyTime.ts` and `GetSettingsStream` (`source/crates/system_bridge/src/lib.rs`, `source/react-web/bridge-scene/src/domains/settings.ts`).
- **Search that finds it:** `git grep -n 'Stream(' -- source/crates/system_bridge/src/lib.rs`. (#1416, #2307)

## Settings and launch options

- **New:** a HUD preference whose value gates engine behaviour.
- **Already there:** an engine setting persisted in the config, as `MuteMicInBackgroundSetting` (`source/crates/system_bridge/src/settings/mute_mic_in_background_setting.rs`).
- **Search that finds it:** `git grep -n 'impl .*AppSetting for'`. (#3313)

- **New:** an engine parameter read from its own environment variable or flag.
- **Already there:** `ClientOptions` in `source/crates/system_api_types/src/launch_options.rs` (for example `compute_threads`).
- **Search that finds it:** `git grep -n -A80 'pub struct ClientOptions'`; see [a new engine parameter](recipes.md#a-new-engine-parameter). (#3386)
