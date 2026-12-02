//! How long scenes take to become ready after they spawn, for load-time comparisons between
//! builds. Logged under the `scene_timing` target: one line per scene when it reaches its
//! last startup tick, and one per arrival when the nine parcels around the player are ready (the
//! rule [`FirstRingReady`] states). Filter the log with `scene_timing=info`.
//! [`FirstRingTiming::ready`] keys the same rule's result to the player's [`Arrivals`], for
//! `/scene_loading_state`.

use bevy::prelude::*;
use common::{
    runtime_analytics::RuntimeAnalytics,
    structs::{Arrivals, OutOfWorld, PrimaryUser},
};
use serde_json::{json, Value};
use web_time::Instant;

use crate::{
    initialize_scene::{NoParcelScene, PortableScenes, RequiredScenes, SceneHash, SceneLoading},
    renderer_context::{RendererSceneContext, FROZEN_BLOCK, STARTUP_TICKS},
    ring_parcels,
    update_world::gltf_container::GLTF_LOADING,
    vec3_to_parcel, ContainingScene,
};

/// The target every line here is logged under.
pub const LOG_TARGET: &str = "scene_timing";
/// How the arrival line starts, before its milliseconds.
pub const FIRST_RING_READY: &str = "player's scene and first ring ready";

/// Counts the player's [`Arrivals`]: one each time the player's `OutOfWorld` is removed, in
/// `PreUpdate`, before `Update` reads the count. [`crate::SceneRunnerPlugin`] adds it.
pub struct ArrivalsPlugin;

impl Plugin for ArrivalsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Arrivals>()
            .add_systems(PreUpdate, count_arrivals);
    }
}

fn count_arrivals(
    mut arrivals: ResMut<Arrivals>,
    mut released: RemovedComponents<OutOfWorld>,
    player: Query<(), With<PrimaryUser>>,
) {
    arrivals.0 += released
        .read()
        .filter(|entity| player.contains(*entity))
        .count() as u64;
}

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
    /// The latest arrival whose first ring around the player has been ready since.
    pub(crate) ready: Option<FirstRingReady>,
}

/// The first ring was ready at `at`, in world after arrival number `arrival` ([`Arrivals`]): the
/// first frame of that arrival when it was already loaded, else the frame it completed. Each of
/// the nine parcels around the player is resolved, and empty, its scene one the lifecycle does
/// not load there ([`RequiredScenes`]: banned, or outside the load distance and the live
/// ring), or its scene spawned and ready.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FirstRingReady {
    pub(crate) arrival: u64,
    pub(crate) at: Instant,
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
    player: Query<(Entity, &GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
    arrivals: Res<Arrivals>,
    containing_scene: ContainingScene,
    portables: Res<PortableScenes>,
    required: Res<RequiredScenes>,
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
    let Ok((player, player_transform, out_of_world)) = player.single() else {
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

    // one rule for the log line and `firstRing`, from the parcels, not the spawned scenes: the
    // lifecycle defers a neighbour's spawn until the player's scene has loaded. The lifecycle runs
    // later in the frame: its set is judged only around the parcel it saw
    let first_ring_ready = required.around == Some(player_parcel)
        && ring_parcels(player_parcel, 1).all(|parcel| {
            match containing_scene.parcel_hash(parcel) {
                Err(NoParcelScene::Empty) => true,
                Err(_) => false,
                Ok(hash) if !required.hashes.contains(hash) => true,
                Ok(_) => containing_scene
                    .parcel_scene(parcel)
                    .ok()
                    .and_then(|scene| scenes.get(scene).ok())
                    .is_some_and(|(_, _, _, context, loading, _)| {
                        matches!(loading, Some(SceneLoading::Failed))
                            || context.is_some_and(scene_is_ready)
                    }),
            }
        });

    for (entity, hash, spawned, context, loading, logged) in &scenes {
        let failed = matches!(loading, Some(SceneLoading::Failed));
        if logged || !(failed || context.is_some_and(scene_is_ready)) {
            continue;
        }
        let ring = context.map(|context| ring_of(player_parcel, context.parcels.iter().copied()));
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
            // A portable may fail before its renderer context exists.
            let portable = context.map_or_else(
                || portables.contains_key(&hash.0),
                |scene| scene.is_portable,
            );
            let broken = context.is_some_and(RendererSceneContext::broken);
            let started = context
                .is_some_and(|context| !context.inspected && context.tick_number >= STARTUP_TICKS);
            if !portable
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

    if first_ring_ready
        && !out_of_world
        && timing.ready.map_or(0, |ready| ready.arrival) < arrivals.0
    {
        timing.ready = Some(FirstRingReady {
            arrival: arrivals.0,
            at: now,
        });
    }

    if let Some((scene, arrival)) = timing.arrival {
        // a scene despawned before it was ready (a realm change during the landing) ends the
        // arrival unreported
        if scenes.get(scene).is_err() {
            timing.arrival = None;
        } else if !timing.reported && first_ring_ready {
            info!(
                target: LOG_TARGET,
                "{FIRST_RING_READY} {} ms after the scene spawned",
                now.duration_since(arrival).as_millis()
            );
            timing.reported = true;
        }
    }
}

/// `/scene_loading_state`'s `firstRing`: the latest arrival whose first ring has been ready, and
/// the milliseconds since; `null` before one.
pub(crate) fn first_ring_json(timing: &FirstRingTiming, now: Instant) -> Value {
    json!(timing.ready.map(|ready| json!({
        "arrival": ready.arrival,
        "sinceReadyMs": now.duration_since(ready.at).as_millis() as u64,
    })))
}

#[cfg(test)]
mod tests;
