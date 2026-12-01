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

/// The most copies made in a frame: each is a scene instance spawned with the frame's other
/// scene instances (scene models, wearables, a clip's prop), so a scene's preloads do not hold
/// those up. A prop a clip asks for spawns on request whatever the copies wait for.
const PROP_COPIES_PER_FRAME: usize = 2;

/// How long the copies of a scene the player left stay, in seconds: walking back over the
/// boundary finds them as they are.
const LEFT_SCENE_SECONDS: f64 = 5.0;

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
    /// the scenes the player was last in (none while it is between scenes)
    scenes: HashSet<Entity>,
    /// the scenes the player left, and when their copies go
    left: HashMap<Entity, f64>,
    /// copies wait for a later frame (`PROP_COPIES_PER_FRAME`)
    unmade: bool,
    copies: HashMap<(String, String), (Entity, InstanceId)>,
}

impl PreloadedProps {
    /// Follow the player into `scenes`, which it is in at `now`: the copies of a scene it left
    /// stay `LEFT_SCENE_SECONDS`. Whether that changes the scenes whose props it keeps.
    fn follow(&mut self, scenes: HashSet<Entity>, now: f64) -> bool {
        let moved = scenes != self.scenes;
        if moved {
            for left in self.scenes.difference(&scenes) {
                self.left.insert(*left, now + LEFT_SCENE_SECONDS);
            }
            for scene in &scenes {
                self.left.remove(scene);
            }
            self.scenes = scenes;
        }
        let gone = self.left.values().any(|until| *until <= now);
        if gone {
            self.left.retain(|_, until| *until > now);
        }
        moved || gone
    }

    /// The scenes whose props the player keeps: the ones it is in, and the ones it left a moment
    /// ago.
    fn kept_scenes(&self) -> HashSet<Entity> {
        self.scenes
            .iter()
            .chain(self.left.keys())
            .copied()
            .collect()
    }

    /// Keep a copy of each of `props`, the props of the player's kept scenes, and of nothing
    /// else: the copies missing are made `PROP_COPIES_PER_FRAME` a frame, by key.
    fn keep(
        &mut self,
        commands: &mut Commands,
        scene_spawner: &mut SceneSpawner,
        avatar: Entity,
        props: HashMap<(String, String), Handle<Scene>>,
    ) {
        self.copies.retain(|key, (wrapper, instance)| {
            let keep = props.contains_key(key);
            if !keep {
                scene_spawner.despawn_instance(*instance);
                commands.entity(*wrapper).try_despawn();
            }
            keep
        });
        let mut missing: Vec<_> = props
            .into_iter()
            .filter(|(key, _)| !self.copies.contains_key(key))
            .collect();
        missing.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        self.unmade = missing.len() > PROP_COPIES_PER_FRAME;
        for (key, scene) in missing.into_iter().take(PROP_COPIES_PER_FRAME) {
            let copy = spawn_hidden_prop(commands, scene_spawner, scene, DespawnWith(avatar));
            self.copies.insert(key, copy);
        }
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
/// took the copy), two a frame, a GLB that fails to load gives its place to the next, and a copy
/// is dropped `LEFT_SCENE_SECONDS` after the player leaves the scene, or once the scene stops
/// preloading the GLB. Between scenes (a teleport) the copies stay as they are. All go once the
/// avatar is no longer the player, and with the avatar (`DespawnWith`). The copies are rebuilt
/// only on a frame one of those inputs changed or copies wait to be made; the other frames look
/// up the player's scenes.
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
    time: Res<Time>,
) {
    for player in &new_players {
        commands
            .entity(player)
            .try_insert(PreloadedProps::default());
    }
    for (avatar, props) in &former_players {
        for (wrapper, instance) in props.copies.values() {
            scene_spawner.despawn_instance(*instance);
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
    let now = time.elapsed_secs_f64();
    for (avatar, mut props) in &mut players {
        let scenes = containing.get(avatar);
        if scenes.is_empty() {
            // between scenes: a teleport, or a scene still loading
            continue;
        }
        // a clip took a copy, or the props are new; read before `follow` changes them
        let taken = props.is_changed();
        let moved = props.follow(scenes, now);
        let kept = props.kept_scenes();
        let changed = preloads_changed
            || taken
            || moved
            || props.unmade
            || preloads.settled_in(&kept, &settled);
        if changed {
            let wanted = preloads.props(&kept);
            props.keep(&mut commands, &mut scene_spawner, avatar, wanted);
        }
    }
}
