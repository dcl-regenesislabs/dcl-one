//! How long scenes take to become ready after they spawn, for load-time comparisons between
//! builds. Logged under the `scene_timing` target: one line per scene when it reaches its
//! fifth tick, and one per arrival when the player's scene and every scene in its first ring
//! are ready. Filter the log with `scene_timing=info`.

use bevy::prelude::*;
use common::{runtime_analytics::RuntimeAnalytics, structs::PrimaryUser};
use web_time::Instant;

use crate::{
    initialize_scene::{SceneHash, SceneLoading},
    renderer_context::{RendererSceneContext, FROZEN_BLOCK, STARTUP_TICKS},
    update_world::gltf_container::GLTF_LOADING,
    vec3_to_parcel, ContainingScene,
};

/// The target every line here is logged under.
pub const LOG_TARGET: &str = "scene_timing";
/// How the arrival line starts, before its milliseconds.
pub const FIRST_RING_READY: &str = "player's scene and first ring ready";

/// When the lifecycle spawned the scene.
#[derive(Component, Clone, Copy, Debug)]
pub struct SpawnedAt(pub Instant);

/// The scene's readiness has been logged.
#[derive(Component, Debug)]
pub struct ReadyLogged;

/// One arrival: the player's scene spawned while the player stood in it or waited for it behind
/// the loading screen, and the time until it and its first ring of neighbours are ready has not
/// been reported yet.
#[derive(Resource, Default, Debug)]
pub struct FirstRingTiming {
    pub arrival: Option<(Entity, Instant)>,
    pub reported: bool,
}

/// Chebyshev distance in parcels from `parcel` to the nearest of `parcels`; `u16::MAX` with
/// none.
pub fn ring_of(parcel: IVec2, parcels: impl IntoIterator<Item = IVec2>) -> u16 {
    parcels
        .into_iter()
        .map(|p| (p - parcel).abs().max_element().min(u16::MAX as i32) as u16)
        .min()
        .unwrap_or(u16::MAX)
}

/// The scene will load no further on its own: it is broken, or frozen (`/freeze_scene`, the
/// editor's freeze) with none of its glTFs still loading. A frozen scene never advances its tick,
/// but its glTFs keep loading renderer-side, and with them the colliders the player lands on. The
/// load timing, the teleport's release of the player and the settling commands (`util::settle`)
/// all stop waiting for such a scene.
pub(crate) fn scene_is_halted(context: &RendererSceneContext) -> bool {
    context.broken()
        || (context.blocked.contains(FROZEN_BLOCK) && !context.blocked.contains(GLTF_LOADING))
}

/// The scene has loaded as far as it will: it has started
/// ([`RendererSceneContext::started`]: past its [`STARTUP_TICKS`], nothing blocking it), or it is
/// halted. The teleport releases the player onto the scene on this, and a settling command stops
/// waiting for it.
pub fn scene_has_loaded(context: &RendererSceneContext) -> bool {
    context.started() || scene_is_halted(context)
}

/// What the load timing logs a scene as ready on: its last startup tick ([`STARTUP_TICKS`], when
/// `animate_ready_scene` raises it), or a halted scene.
pub fn scene_is_ready(context: &RendererSceneContext) -> bool {
    context.tick_number >= STARTUP_TICKS || scene_is_halted(context)
}

pub fn report_scene_load_times(
    mut commands: Commands,
    player: Query<(Entity, &GlobalTransform), With<PrimaryUser>>,
    containing_scene: ContainingScene,
    scenes: Query<(
        Entity,
        &SceneHash,
        &SpawnedAt,
        Option<&RendererSceneContext>,
        Option<&SceneLoading>,
        Has<ReadyLogged>,
    )>,
    mut timing: ResMut<FirstRingTiming>,
    mut analytics: Option<ResMut<Events<RuntimeAnalytics>>>,
) {
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    let player_parcel = vec3_to_parcel(player_transform.translation());
    let now = Instant::now();

    // a new current scene is an arrival worth timing only while it is still loading; behind the
    // loading screen (spawn, teleport) the player's provisional parcel is the destination, which
    // is still loading there
    if let Some(current) = containing_scene.get_parcel_oow(player) {
        if timing.arrival.is_none_or(|(scene, _)| scene != current) {
            if let Ok((_, _, spawned, context, _, _)) = scenes.get(current) {
                let loading = context.is_none_or(|context| !scene_is_ready(context));
                timing.arrival = loading.then_some((current, spawned.0));
                timing.reported = !loading;
            }
        }
    }

    let mut first_ring_complete = true;
    for (entity, hash, spawned, context, loading, logged) in &scenes {
        let failed = matches!(loading, Some(SceneLoading::Failed));
        let ready = failed || context.is_some_and(scene_is_ready);
        let ring = context.map(|context| ring_of(player_parcel, context.parcels.iter().copied()));
        if ready && !logged {
            let elapsed = now.duration_since(spawned.0);
            info!(
                target: LOG_TARGET,
                "scene ready {} ms after spawn: {} ring {} tick {}{}",
                elapsed.as_millis(),
                hash.0,
                ring.map(|r| r.to_string()).unwrap_or_else(|| "?".to_owned()),
                context.map(|c| c.tick_number).unwrap_or(0),
                if failed { " (failed)" } else { "" }
            );
            if let Some(analytics) = analytics.as_deref_mut() {
                let broken = context.is_some_and(RendererSceneContext::broken);
                let started = context.is_some_and(|context| {
                    !context.inspected && context.tick_number >= STARTUP_TICKS
                });
                if context.is_none_or(|context| !context.is_portable)
                    && (failed || broken || started)
                    && (hash.0.starts_with("baf") || hash.0.starts_with("Qm"))
                    && (32..=128).contains(&hash.0.len())
                    && hash.0.bytes().all(|byte| byte.is_ascii_alphanumeric())
                {
                    analytics.send(RuntimeAnalytics::SceneLoadFinished {
                        scene_hash: hash.0.clone(),
                        elapsed,
                        success: !failed && !broken,
                    });
                }
            }
            commands.entity(entity).try_insert(ReadyLogged);
        }
        // a scene without a context yet has an unknown ring: it holds the report until known
        let near = ring.is_none_or(|ring| ring <= 1);
        if near && !ready {
            first_ring_complete = false;
        }
    }

    if let Some((scene, arrival)) = timing.arrival {
        // a scene despawned before it was ready (a realm change during the landing) ends the
        // arrival unreported
        if scenes.get(scene).is_err() {
            timing.arrival = None;
        } else if !timing.reported && first_ring_complete {
            info!(
                target: LOG_TARGET,
                "{FIRST_RING_READY} {} ms after the scene spawned",
                now.duration_since(arrival).as_millis()
            );
            timing.reported = true;
        }
    }
}

#[cfg(test)]
mod tests;
