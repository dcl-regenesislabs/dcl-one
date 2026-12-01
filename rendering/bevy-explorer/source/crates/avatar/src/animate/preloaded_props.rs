//! The player's hidden copies of the props its scenes preload, which a clip with a prop takes to
//! start on the frame it is asked for.

use bevy::{
    asset::{AssetLoadFailedEvent, LoadState},
    ecs::system::SystemParam,
    gltf::Gltf,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    scene::InstanceId,
};
use collectibles::{Emote, EmoteUrn};
use common::{structs::PrimaryUser, util::DespawnWith};
use scene_runner::{
    asset_preload::plugin::PreloadedGltf, renderer_context::RendererSceneContext, ContainingScene,
};

use super::{scene_emote_hashes, spawn_hidden_prop, AvatarAnimPlayer, PlayParams};

/// The most hidden prop copies the player keeps for one scene: the movement scene's glide set
/// takes seven, each a whole copy of its GLB (a glider rig is 80 nodes). A scene's further props
/// spawn on request, a frame late.
const PRELOADED_PROPS_PER_SCENE: usize = 16;

/// The player's hidden copies of the props in the emote GLBs that the scenes it is in preload
/// (`AssetLoad`), one per GLB, made before a clip asks for one: a clip with a prop then starts on
/// the frame it is asked for, as a clip without one does, where a prop spawned on request is up a
/// frame later at the earliest. Each copy is a hidden wrapper outside the avatar with the prop's
/// scene instance in it, by the scene and content hashes a scene emote urn names; under the
/// avatar, its armature would be one more for the avatar's bone searches to find. A full-body and
/// an upper-body clip asking for the same GLB on one frame do not share the copy: the second
/// spawns its own.
#[derive(Component, Default)]
pub(crate) struct PreloadedProps {
    /// the scenes the player was in when the copies were last kept
    scenes: HashSet<Entity>,
    copies: HashMap<(String, String), (Entity, InstanceId)>,
}

impl PreloadedProps {
    /// Keep a copy of each of `props`, the props of the player's `scenes`, and of nothing else.
    fn keep(
        &mut self,
        commands: &mut Commands,
        scene_spawner: &mut SceneSpawner,
        avatar: Entity,
        scenes: HashSet<Entity>,
        props: HashMap<(String, String), Handle<Scene>>,
    ) {
        self.copies.retain(|key, (wrapper, _)| {
            let keep = props.contains_key(key);
            if !keep {
                commands.entity(*wrapper).try_despawn();
            }
            keep
        });
        for (key, scene) in props {
            self.copies.entry(key).or_insert_with(|| {
                spawn_hidden_prop(commands, scene_spawner, scene, DespawnWith(avatar))
            });
        }
        self.scenes = scenes;
    }
}

/// Take the avatar's copy of the prop of the scene emote `urn` once it is up, and put it under the
/// avatar; the caller owns it from then on. Taking it changes the player's `PreloadedProps`, so
/// `keep_preloaded_props` makes the next one on the same frame.
pub(super) fn take_preloaded_prop(
    commands: &mut Commands,
    params: &mut PlayParams,
    avatar: Entity,
    urn: &EmoteUrn,
) -> Option<(Entity, InstanceId)> {
    let key = scene_emote_hashes(urn.scene_emote()?)?;
    let mut props = params.preloaded_props.get_mut(avatar).ok()?;
    let (_, instance) = props.copies.get(&key)?;
    if !params.scene_spawner.instance_is_ready(*instance) {
        return None;
    }
    let (wrapper, instance) = props.copies.remove(&key)?;
    commands.entity(wrapper).try_insert(ChildOf(avatar));
    Some((wrapper, instance))
}

/// The scenes' preloaded GLBs (`AssetLoad`), as the player's prop copies read them.
#[derive(SystemParam)]
pub(crate) struct ScenePreloads<'w, 's> {
    preloads: Query<'w, 's, &'static PreloadedGltf>,
    gltfs: Res<'w, Assets<Gltf>>,
    asset_server: Res<'w, AssetServer>,
    contexts: Query<'w, 's, &'static RendererSceneContext>,
}

impl ScenePreloads<'_, '_> {
    /// Whether `preload` is one of `scenes`'.
    fn in_scenes(&self, scenes: &HashSet<Entity>, preload: &PreloadedGltf) -> bool {
        scenes.iter().any(|scene| {
            self.contexts
                .get(*scene)
                .is_ok_and(|context| *context.hash == *preload.scene_hash)
        })
    }

    /// Whether one of the GLBs `settled` (loaded, or failed to) is preloaded by one of `scenes`.
    fn settled_in(&self, scenes: &HashSet<Entity>, settled: &HashSet<AssetId<Gltf>>) -> bool {
        !settled.is_empty()
            && self.preloads.iter().any(|preload| {
                settled.contains(&preload.handle.id()) && self.in_scenes(scenes, preload)
            })
    }

    /// The props of the loaded GLBs that `scenes` preload, by scene and content hash: the GLBs of
    /// an emote with an animated prop (a prop scene and a clip named for the prop, which
    /// `resolve_playback` plays), the first `PRELOADED_PROPS_PER_SCENE` of each scene by content
    /// hash. A GLB still loading holds its place, and one preloaded twice takes one, so a load or
    /// a preload of a later GLB leaves the copies made as they are. An animated model with no prop
    /// clip, a door or a character, gets none and holds no place once loaded, nor does a GLB that
    /// failed to load.
    fn props(&self, scenes: &HashSet<Entity>) -> HashMap<(String, String), Handle<Scene>> {
        // each scene's places by content hash: the prop, or `None` while the GLB loads
        let mut per_scene: HashMap<&str, std::collections::BTreeMap<&str, Option<Handle<Scene>>>> =
            HashMap::new();
        for preload in &self.preloads {
            if !self.in_scenes(scenes, preload) {
                continue;
            }
            let prop = match self.gltfs.get(preload.handle.id()) {
                None if matches!(
                    self.asset_server.get_load_state(preload.handle.id()),
                    Some(LoadState::Failed(_))
                ) =>
                {
                    continue
                }
                None => None,
                Some(gltf) => match (Emote::prop_scene_of(gltf), Emote::prop_anim_of(gltf)) {
                    (Some(scene), Some(_)) => Some(scene),
                    _ => continue,
                },
            };
            let place = per_scene
                .entry(preload.scene_hash.as_str())
                .or_default()
                .entry(preload.content_hash.as_str())
                .or_default();
            if place.is_none() {
                *place = prop;
            }
        }
        let mut props = HashMap::new();
        for (scene_hash, places) in per_scene {
            let mut places = places.into_iter();
            for (content_hash, prop) in places.by_ref().take(PRELOADED_PROPS_PER_SCENE) {
                if let Some(prop) = prop {
                    props.insert((scene_hash.to_owned(), content_hash.to_owned()), prop);
                }
            }
            if places.any(|(_, prop)| prop.is_some()) {
                warn_once!(
                    "a scene preloads more than {PRELOADED_PROPS_PER_SCENE} emote props; \
                     the others spawn when asked for"
                );
            }
        }
        props
    }
}

/// Keep the player's `PreloadedProps` to the props the scenes it is in preload: a copy is made for
/// a GLB that has none (a scene preloads it, it loads, the player comes into the scene, or a clip
/// took the copy), a GLB that fails to load gives its place to the next, and a copy is dropped
/// once the player leaves the scene or the scene stops preloading the GLB. All go once the avatar
/// is no longer the player, and with the avatar (`DespawnWith`). Despawning a wrapper drops its
/// instance: the scene spawner forgets an instance whose parent is gone. The copies are rebuilt
/// only on a frame one of those inputs changed; the other frames look up the player's scenes.
pub(crate) fn keep_preloaded_props(
    mut commands: Commands,
    new_players: Query<
        Entity,
        (
            With<PrimaryUser>,
            With<AvatarAnimPlayer>,
            Without<PreloadedProps>,
        ),
    >,
    former_players: Query<
        (Entity, &PreloadedProps),
        Or<(Without<PrimaryUser>, Without<AvatarAnimPlayer>)>,
    >,
    mut players: Query<(Entity, &mut PreloadedProps), (With<PrimaryUser>, With<AvatarAnimPlayer>)>,
    preloads: ScenePreloads,
    added_preloads: Query<(), Added<PreloadedGltf>>,
    mut removed_preloads: RemovedComponents<PreloadedGltf>,
    mut gltf_events: EventReader<AssetEvent<Gltf>>,
    mut failed_gltfs: EventReader<AssetLoadFailedEvent<Gltf>>,
    containing: ContainingScene,
    mut scene_spawner: ResMut<SceneSpawner>,
) {
    for player in &new_players {
        commands
            .entity(player)
            .try_insert(PreloadedProps::default());
    }
    for (avatar, props) in &former_players {
        for (wrapper, _) in props.copies.values() {
            commands.entity(*wrapper).try_despawn();
        }
        commands.entity(avatar).try_remove::<PreloadedProps>();
    }
    // each read to the end, so the next frame sees only its own
    let preloads_changed = removed_preloads.read().count() > 0 || !added_preloads.is_empty();
    let settled: HashSet<AssetId<Gltf>> = gltf_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } => Some(*id),
            _ => None,
        })
        .chain(failed_gltfs.read().map(|failed| failed.id))
        .collect();
    for (avatar, mut props) in &mut players {
        let scenes = containing.get(avatar);
        let changed = preloads_changed
            || props.is_changed()
            || scenes != props.scenes
            || preloads.settled_in(&scenes, &settled);
        if changed {
            let wanted = preloads.props(&scenes);
            props.keep(&mut commands, &mut scene_spawner, avatar, scenes, wanted);
        }
    }
}
