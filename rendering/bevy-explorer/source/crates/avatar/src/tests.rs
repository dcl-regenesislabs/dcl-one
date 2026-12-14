use std::sync::Arc;

use bevy::{
    asset::io::memory::{Dir, MemoryAssetReader},
    ecs::system::RunSystemOnce,
    scene::ScenePlugin,
};
use collectibles::{Collectible, CollectibleData, Collectibles, Emote};
use ipfs::partition::PartitionedEmoteDownloads;
use ipfs::{IpfsIo, IpfsResource};

use super::*;

/// The resources `update_render_avatar` reads, with nothing resolved and one request slot.
fn app_with_render_avatar() -> App {
    render_avatar_app(App::new())
}

/// An asset source is registered before `AssetPlugin`: a test with its own passes an `App` that has it.
fn render_avatar_app(mut app: App) -> App {
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Collectible<Wearable>>()
        .init_asset::<CollectibleData<Wearable>>()
        .init_resource::<Collectibles<Wearable>>()
        .add_event::<AvatarLoadReport>()
        .init_resource::<AppConfig>()
        .insert_resource(IpfsResource {
            inner: Arc::new(IpfsIo::new(
                false,
                Box::new(MemoryAssetReader {
                    root: Dir::default(),
                }),
                None,
                Default::default(),
                1,
                tokio::sync::mpsc::unbounded_channel().0,
            )),
        });
    app
}

#[test]
fn a_removed_selection_releases_the_avatars_downloads() {
    let mut app = app_with_render_avatar();
    let world = app.world_mut();
    // a scene avatar, its outfit registered under its wearables' hashes
    let avatar = world
        .spawn((
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape::default()),
                automatic_delete: true,
                disable_dither: false,
            },
            PartitionedDownloads(vec!["hat".to_owned()]),
        ))
        .id();
    assert!(world
        .resource::<IpfsResource>()
        .scene_priority("hat")
        .is_some());

    // the scene removed the entity's AvatarShape, and select_avatar dropped the orphaned
    // selection; the entity itself stays
    world.entity_mut(avatar).remove::<AvatarSelection>();
    world.run_system_once(update_render_avatar).unwrap();

    assert!(
        world.get::<PartitionedDownloads>(avatar).is_none(),
        "the entity keeps nothing of the outfit"
    );
    assert_eq!(
        world.resource::<IpfsResource>().scene_priority("hat"),
        None,
        "the outfit's hashes are no longer registered"
    );
}

/// The resources `file_emote_downloads` reads, with no emote pointer resolved.
fn app_with_emote_downloads() -> App {
    emote_downloads_app(App::new())
}

fn emote_downloads_app(app: App) -> App {
    let mut app = render_avatar_app(app);
    app.init_asset::<Collectible<Emote>>()
        .init_asset::<CollectibleData<Emote>>()
        .init_resource::<Collectibles<Emote>>();
    app
}

#[test]
fn emote_downloads_are_filed_under_the_collectible_emotes_an_avatar_plays() {
    use crate::animate::emote_download_hashes;

    let dance = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:0").unwrap();
    let clap = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:1").unwrap();
    let unresolved = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:2").unwrap();
    let scene_emote =
        EmoteUrn::new("urn:decentraland:off-chain:scene-emote:bafyscene-bafyfile-false").unwrap();
    let mut asked = Vec::new();

    // the same emote in both slots is listed once; one whose pointer has not resolved yet is
    // listed when it has
    let hashes = emote_download_hashes([&dance, &clap, &dance, &unresolved, &scene_emote], |urn| {
        asked.push(urn.as_str().to_owned());
        match urn.as_str() {
            urn if urn == dance.as_str() => Some("bafydance".to_owned()),
            urn if urn == clap.as_str() => Some("bafyclap".to_owned()),
            _ => None,
        }
    });

    assert_eq!(hashes, vec!["bafyclap".to_owned(), "bafydance".to_owned()]);
    assert!(
        !asked.iter().any(|urn| urn == scene_emote.as_str()),
        "a scene emote is no collectible: its pointer is never asked for"
    );
}

#[test]
fn an_avatar_that_stops_its_emote_releases_the_emotes_downloads() {
    use crate::animate::{file_emote_downloads, ActiveEmote, AvatarAnimPlayer};

    let mut app = app_with_emote_downloads();
    let world = app.world_mut();
    // an avatar back on its idle pose, with the emote it just played still filed
    let avatar = world
        .spawn((
            ActiveEmote::default(),
            PartitionedEmoteDownloads(vec!["bafydance".to_owned()]),
        ))
        .id();
    world.entity_mut(avatar).insert(AvatarAnimPlayer(avatar));
    assert!(world
        .resource::<IpfsResource>()
        .scene_priority("bafydance")
        .is_some());

    world.run_system_once(file_emote_downloads).unwrap();

    assert!(world.get::<PartitionedEmoteDownloads>(avatar).is_none());
    assert_eq!(
        world.resource::<IpfsResource>().scene_priority("bafydance"),
        None,
        "the emote's hash has no owner once nothing plays it"
    );
}

const EQUIPPED_DANCE: &str = "urn:decentraland:matic:collections-v2:0xabc:0";
const EQUIPPED_CLAP: &str = "urn:decentraland:matic:collections-v2:0xabc:1";
pub(crate) const TEST_BODY_SHAPE: &str = "urn:decentraland:off-chain:base-avatars:basemale";

/// An avatar on its idle pose with `emotes` equipped and their pointers resolved; the player
/// when `primary`.
fn spawn_equipped_avatar(world: &mut World, emotes: &[&str], primary: bool) -> Entity {
    use crate::animate::{ActiveEmote, AvatarAnimPlayer};

    for (urn, hash) in [(EQUIPPED_DANCE, "bafydance"), (EQUIPPED_CLAP, "bafyclap")] {
        world
            .resource_mut::<Collectibles<Emote>>()
            .insert_inline(EmoteUrn::new(urn).unwrap(), hash.to_owned());
    }
    let shape = AvatarShape(PbAvatarShape {
        emotes: emotes.iter().map(|urn| urn.to_string()).collect(),
        ..default()
    });
    let avatar = world.spawn((ActiveEmote::default(), shape)).id();
    world.entity_mut(avatar).insert(AvatarAnimPlayer(avatar));
    if primary {
        world.entity_mut(avatar).insert(PrimaryUser::default());
    }
    avatar
}

#[test]
fn the_players_equipped_emotes_are_filed_under_the_player() {
    use crate::animate::file_emote_downloads;

    let mut app = app_with_emote_downloads();
    let world = app.world_mut();
    // an empty slot and a value that resolves to no emote add nothing
    let player = spawn_equipped_avatar(
        world,
        &[EQUIPPED_DANCE, "", "not a urn:", EQUIPPED_CLAP],
        true,
    );

    world.run_system_once(file_emote_downloads).unwrap();

    assert_eq!(
        world.get::<PartitionedEmoteDownloads>(player),
        Some(&PartitionedEmoteDownloads(vec![
            "bafyclap".to_owned(),
            "bafydance".to_owned()
        ]))
    );
}

#[test]
fn another_avatars_equipped_emotes_are_not_filed() {
    use crate::animate::file_emote_downloads;

    let mut app = app_with_emote_downloads();
    let world = app.world_mut();
    let other = spawn_equipped_avatar(world, &[EQUIPPED_DANCE, EQUIPPED_CLAP], false);

    world.run_system_once(file_emote_downloads).unwrap();

    assert!(
        world.get::<PartitionedEmoteDownloads>(other).is_none(),
        "only the player's equipped emotes download before they are played"
    );
}

/// Register `urn` as a built-in emote for the test body shape, its clip loaded when `loaded`.
fn register_test_emote(world: &mut World, urn: &str, loaded: bool) {
    let gltf = if loaded {
        let mut gltf = gltf_with_scene(None);
        gltf.named_animations
            .insert("_Avatar".into(), Handle::<AnimationClip>::default());
        world.resource_mut::<Assets<Gltf>>().add(gltf)
    } else {
        // a handle with no asset behind it: the clip is still loading
        Handle::default()
    };
    register_test_emote_gltf(world, urn, gltf);
}

/// Register `urn` as a built-in emote for the test body shape, its clip in `gltf`.
pub(crate) fn register_test_emote_gltf(world: &mut World, urn: &str, gltf: Handle<Gltf>) {
    let emote = Emote {
        gltf,
        default_repeat: false,
        sound: Vec::new(),
    };
    register_test_emote_repr(world, urn, emote);
}

/// Register `urn` as a built-in emote for the test body shape, as `emote`.
fn register_test_emote_repr(world: &mut World, urn: &str, emote: Emote) {
    let urn = EmoteUrn::new(urn).unwrap();
    world
        .run_system_once(move |mut emotes: CollectibleManager<Emote>| {
            emotes.add_builtin(
                urn.clone(),
                Collectible {
                    representations: HashMap::from_iter([(
                        TEST_BODY_SHAPE.to_owned(),
                        emote.clone(),
                    )]),
                    data: CollectibleData {
                        hash: String::new(),
                        urn: urn.as_str().to_owned(),
                        thumbnail: String::new(),
                        available_representations: HashSet::from_iter([TEST_BODY_SHAPE.to_owned()]),
                        name: String::new(),
                        description: String::new(),
                        extra_data: collectibles::EmoteExtraData::default(),
                    },
                },
            );
        })
        .unwrap();
}

/// The player with `emotes` equipped and a built avatar of `body_shape`.
fn spawn_preloading_player(world: &mut World, emotes: &[&str], body_shape: &str) -> Entity {
    let shape = AvatarShape(PbAvatarShape {
        emotes: emotes.iter().map(|urn| urn.to_string()).collect(),
        ..default()
    });
    let player = world.spawn((PrimaryUser::default(), shape)).id();
    let mut render = render_definition(false, false);
    render.body_shape = body_shape.to_owned();
    world.spawn((
        AvatarDefinition {
            render,
            emote: None,
        },
        ChildOf(player),
    ));
    player
}

fn set_equipped(world: &mut World, player: Entity, emotes: &[&str]) {
    world.get_mut::<AvatarShape>(player).unwrap().0.emotes =
        emotes.iter().map(|urn| urn.to_string()).collect();
}

#[test]
fn the_preload_stops_asking_once_the_equipped_clips_have_loaded() {
    use crate::animate::{preload_equipped_emotes, EquippedEmotesLoaded};

    let mut app = app_with_avatar_scenes();
    let world = app.world_mut();
    register_test_emote(world, EQUIPPED_DANCE, true);
    register_test_emote(world, EQUIPPED_CLAP, false);
    let player = spawn_preloading_player(world, &[EQUIPPED_DANCE], TEST_BODY_SHAPE);

    world.run_system_once(preload_equipped_emotes).unwrap();
    assert_eq!(
        world.get::<EquippedEmotesLoaded>(player),
        Some(&EquippedEmotesLoaded {
            body_shape: TEST_BODY_SHAPE.to_owned(),
            urns: vec![EQUIPPED_DANCE.to_owned()],
        })
    );

    // the marker matches, so a clip that is still loading is not looked at again
    world.insert_resource(Assets::<Gltf>::default());
    world.run_system_once(preload_equipped_emotes).unwrap();
    assert!(world.get::<EquippedEmotesLoaded>(player).is_some());

    // a player still waiting on a clip carries no marker
    let waiting = spawn_preloading_player(world, &[EQUIPPED_CLAP], TEST_BODY_SHAPE);
    world.entity_mut(player).despawn();
    world.run_system_once(preload_equipped_emotes).unwrap();
    assert!(world.get::<EquippedEmotesLoaded>(waiting).is_none());
}

#[test]
fn the_preload_stops_asking_for_a_clip_whose_glb_failed_to_load() {
    use crate::animate::{preload_equipped_emotes, EquippedEmotesLoaded};

    let mut app = app_with_avatar_scenes();
    let failed = broken_body_gltf(&mut app, BodyGltfFailure::FailedLoad);
    let world = app.world_mut();
    register_test_emote_gltf(world, EQUIPPED_CLAP, failed);
    let player = spawn_preloading_player(world, &[EQUIPPED_CLAP], TEST_BODY_SHAPE);

    world.run_system_once(preload_equipped_emotes).unwrap();
    assert!(world.get::<EquippedEmotesLoaded>(player).is_some());
}

#[test]
fn the_preload_asks_again_when_the_equipped_set_or_body_shape_changes() {
    use crate::animate::{preload_equipped_emotes, EquippedEmotesLoaded};

    let mut app = app_with_avatar_scenes();
    let world = app.world_mut();
    register_test_emote(world, EQUIPPED_DANCE, true);
    register_test_emote(world, EQUIPPED_CLAP, false);
    let player = spawn_preloading_player(world, &[EQUIPPED_DANCE], TEST_BODY_SHAPE);
    world.run_system_once(preload_equipped_emotes).unwrap();
    assert!(world.get::<EquippedEmotesLoaded>(player).is_some());

    // a newly equipped emote whose clip is still loading drops the stale marker
    set_equipped(world, player, &[EQUIPPED_DANCE, EQUIPPED_CLAP]);
    world.run_system_once(preload_equipped_emotes).unwrap();
    assert!(world.get::<EquippedEmotesLoaded>(player).is_none());

    // back to a loaded set, the marker records it
    set_equipped(world, player, &[EQUIPPED_DANCE]);
    world.run_system_once(preload_equipped_emotes).unwrap();
    assert_eq!(
        world
            .get::<EquippedEmotesLoaded>(player)
            .map(|l| l.urns.clone()),
        Some(vec![EQUIPPED_DANCE.to_owned()])
    );

    // another body shape has no representation of the emote: asked again and recorded for it
    let other_shape = "urn:decentraland:off-chain:base-avatars:basefemale";
    let build = avatar_build(world, player);
    world
        .get_mut::<AvatarDefinition>(build)
        .unwrap()
        .render
        .body_shape = other_shape.to_owned();
    world.run_system_once(preload_equipped_emotes).unwrap();
    assert_eq!(
        world
            .get::<EquippedEmotesLoaded>(player)
            .map(|l| l.body_shape.clone()),
        Some(other_shape.to_owned())
    );
}

fn urn(urn: &str) -> WearableUrn {
    WearableUrn::new(urn).unwrap()
}

/// A body that is not the default one.
fn other_body() -> WearableUrn {
    let male = urn("urn:decentraland:off-chain:base-avatars:BaseMale");
    let female = urn("urn:decentraland:off-chain:base-avatars:BaseFemale");
    if male == base_wearables::default_bodyshape_urn() {
        female
    } else {
        male
    }
}

#[test]
fn an_avatar_keeps_its_body_until_the_body_fails() {
    let body = other_body();
    assert_eq!(
        AvatarLoadFailures::body(None, body.clone()),
        Some(body.clone())
    );
    // another body failing does not move this one
    let default_failed = AvatarLoadFailures {
        bodies: HashMap::from([(base_wearables::default_bodyshape_urn(), false)]),
        ..Default::default()
    };
    assert_eq!(
        AvatarLoadFailures::body(Some(&default_failed), body.clone()),
        Some(body)
    );
}

#[test]
fn a_failed_body_falls_back_to_the_default_body() {
    let body = other_body();
    let failures = AvatarLoadFailures {
        bodies: HashMap::from([(body.clone(), false)]),
        ..Default::default()
    };
    assert_eq!(
        AvatarLoadFailures::body(Some(&failures), body),
        Some(base_wearables::default_bodyshape_urn())
    );
}

#[test]
fn an_avatar_whose_body_and_default_body_failed_has_no_body_to_build() {
    let default = base_wearables::default_bodyshape_urn();
    let body = other_body();
    let failures = AvatarLoadFailures {
        bodies: HashMap::from([(body.clone(), false), (default.clone(), false)]),
        ..Default::default()
    };
    assert_eq!(AvatarLoadFailures::body(Some(&failures), body), None);
    // the default body failing alone ends the fallback too
    let failures = AvatarLoadFailures {
        bodies: HashMap::from([(default.clone(), false)]),
        ..Default::default()
    };
    assert_eq!(AvatarLoadFailures::body(Some(&failures), default), None);
}

#[test]
fn only_the_wearables_that_failed_are_left_out() {
    let hat = urn("urn:decentraland:off-chain:base-avatars:cap");
    let shirt = urn("urn:decentraland:off-chain:base-avatars:f_sweater");
    let failures = AvatarLoadFailures {
        wearables: HashMap::from([(hat.clone(), false)]),
        ..Default::default()
    };
    assert!(AvatarLoadFailures::wearable_failed(Some(&failures), &hat));
    assert!(!AvatarLoadFailures::wearable_failed(
        Some(&failures),
        &shirt
    ));
    assert!(!AvatarLoadFailures::wearable_failed(None, &hat));
}

/// Whether the body's mesh, the wearable's and a mesh of no avatar, in that order, keep `COLOR_0`.
fn vertex_colours_kept_by_a_built_avatar(
    body_uses_them: bool,
    wearable_uses_them: bool,
) -> [bool; 3] {
    let (app, handles) = built_avatar(body_uses_them, wearable_uses_them, false);
    let meshes = app.world().resource::<Assets<Mesh>>();
    handles.map(|handle| {
        let mesh = meshes.get(&handle).unwrap();
        assert!(mesh.contains_attribute(Mesh::ATTRIBUTE_POSITION));
        assert!(mesh.contains_attribute(Mesh::ATTRIBUTE_UV_0));
        mesh.contains_attribute(Mesh::ATTRIBUTE_COLOR)
    })
}

/// An avatar built from a body ("Body") and one wearable ("Hat"), with the meshes of the body,
/// of the wearable and of no avatar. `skinned` skins the two models: the first vertex to
/// `Avatar_Hips`, the others to a bone of the model's own under it ("Body_Bone", "Hat_Bone").
fn built_avatar(
    body_uses_colours: bool,
    wearable_uses_colours: bool,
    skinned: bool,
) -> (App, [Handle<Mesh>; 3]) {
    built_avatar_with(body_uses_colours, wearable_uses_colours, skinned, |_| ())
}

/// `built_avatar`, with `extend` run on the app before it is finished.
fn built_avatar_with(
    body_uses_colours: bool,
    wearable_uses_colours: bool,
    skinned: bool,
    extend: impl FnOnce(&mut App),
) -> (App, [Handle<Mesh>; 3]) {
    use bevy::render::mesh::VertexAttributeValues;

    let mut app = app_with_avatar_scenes_and(extend);
    // the scene spawner fails an instance whose component types are not registered
    app.register_type::<Mesh3d>()
        .register_type::<SkinnedMesh>()
        .register_type::<bevy::render::view::VisibilityClass>();
    let coloured_mesh = |app: &mut App| {
        let mut mesh = Mesh::new(
            bevy::render::mesh::PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD,
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; 3])
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.0f32, 0.0, 0.0, 1.0]; 3]);
        if skinned {
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(vec![[0; 4], [1, 0, 0, 0], [1, 0, 0, 0]]),
            );
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_WEIGHT,
                vec![[1.0f32, 0.0, 0.0, 0.0]; 3],
            );
        }
        app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh)
    };
    let inverse_bindposes = app
        .world_mut()
        .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
        .add(vec![Mat4::IDENTITY; 2]);
    let body_mesh = coloured_mesh(&mut app);
    let hat_mesh = coloured_mesh(&mut app);
    let bystander_mesh = coloured_mesh(&mut app);
    // added through the asset server: a wearable's model is instanced only once the server
    // holds it as loaded
    let model = |app: &mut App, name: &'static str, mesh: &Handle<Mesh>| {
        let mut scene = World::new();
        let armature = scene
            .spawn((
                Name::new("Armature"),
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        let hips = scene
            .spawn((
                Name::new("Avatar_Hips"),
                Transform::default(),
                Visibility::default(),
                ChildOf(armature),
            ))
            .id();
        let mesh = scene
            .spawn((
                Name::new(name),
                Mesh3d(mesh.clone()),
                Transform::default(),
                ChildOf(armature),
            ))
            .id();
        if skinned {
            let own = scene
                .spawn((
                    Name::new(format!("{name}_Bone")),
                    Transform::default(),
                    ChildOf(hips),
                ))
                .id();
            scene.entity_mut(mesh).insert(SkinnedMesh {
                inverse_bindposes: inverse_bindposes.clone(),
                joints: vec![hips, own],
            });
        }
        let scene = app
            .world_mut()
            .resource_mut::<Assets<Scene>>()
            .add(Scene::new(scene));
        app.world()
            .resource::<AssetServer>()
            .add(gltf_with_scene(Some(scene)))
    };
    let body_gltf = model(&mut app, "Body", &body_mesh);
    let hat_gltf = model(&mut app, "Hat", &hat_mesh);
    app.update();
    for gltf in [&body_gltf, &hat_gltf] {
        assert!(app.world().resource::<AssetServer>().is_loaded(gltf));
    }

    let body = base_wearables::default_bodyshape_urn();
    let hat = urn("urn:decentraland:off-chain:base-avatars:fake_hat");
    register_test_body_model(app.world_mut(), body.clone(), body_gltf, body_uses_colours);
    let (hat_urn, body_urn) = (hat.clone(), body.clone());
    app.world_mut()
        .run_system_once(move |mut wearables: CollectibleManager<Wearable>| {
            wearables.add_builtin(
                hat_urn.clone(),
                Collectible {
                    representations: HashMap::from_iter([(
                        body_urn.as_str().to_owned(),
                        Wearable {
                            category: WearableCategory::UPPER_BODY,
                            hides: HashSet::default(),
                            model: Some(WearableModel {
                                gltf: hat_gltf.clone(),
                                outline_compatible: true,
                                use_vertex_color: wearable_uses_colours,
                                spring_bones: None,
                            }),
                            texture: None,
                            mask: None,
                        },
                    )]),
                    data: test_wearable_data(&hat_urn),
                },
            );
        })
        .unwrap();
    let owner = app
        .world_mut()
        .spawn((
            Transform::default(),
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape {
                    body_shape: Some(body.as_str().to_owned()),
                    wearables: vec![hat.as_str().to_owned()],
                    ..default()
                }),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();

    app.world_mut()
        .run_system_once(update_render_avatar)
        .unwrap();
    app.world_mut().run_system_once(spawn_scenes).unwrap();
    let build = avatar_build(app.world_mut(), owner);
    let instances = &app
        .world()
        .get::<AvatarLoaded>(build)
        .expect("the avatar's models are instanced")
        .wearable_instances;
    assert!(matches!(instances.as_slice(), [Some(_)]), "{instances:?}");
    app.update();
    app.world_mut().run_system_once(process_avatar).unwrap();
    assert!(app.world().get::<AvatarProcessed>(build).is_some());

    (app, [body_mesh, hat_mesh, bystander_mesh])
}

/// A built avatar whose bevy animation runs, and its body's armature.
fn animated_avatar_armature() -> (App, Entity) {
    let (mut app, _) = built_avatar_with(false, false, false, |app| {
        app.add_plugins(bevy::animation::AnimationPlugin).add_systems(
            PostUpdate,
            restore_armature_rest.before(bevy::app::Animation),
        );
    });
    let world = app.world_mut();
    let armature = world
        .query_filtered::<(Entity, &Name), With<AnimationTarget>>()
        .iter(world)
        .find(|(_, name)| name.as_str() == "Armature")
        .map(|(entity, _)| entity)
        .expect("the body's armature is animated");
    (app, armature)
}

/// A tilt of 30 degrees about X, as a prop emote's armature curve leaves the skeleton.
fn tilt() -> Quat {
    Quat::from_rotation_x(30f32.to_radians())
}

#[test]
fn an_avatar_stands_straight_again_after_an_emote_that_turned_its_armature() {
    use bevy::animation::{animated_field, AnimatableCurve};
    use bevy::math::curve::{ConstantCurve, Interval};

    let (mut app, armature) = animated_avatar_armature();
    let player = app.world().get::<AnimationTarget>(armature).unwrap().player;
    let mut clip = AnimationClip::default();
    clip.add_curve_to_target(
        AnimationTargetId::from_name(&Name::new("Armature")),
        AnimatableCurve::new(
            animated_field!(Transform::rotation),
            ConstantCurve::new(Interval::UNIT, tilt()),
        ),
    );
    let clip = app
        .world_mut()
        .resource_mut::<Assets<AnimationClip>>()
        .add(clip);
    let (graph, node) = AnimationGraph::from_clip(clip);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut emote = AnimationPlayer::default();
    emote.play(node).repeat();
    app.world_mut()
        .entity_mut(player)
        .remove::<AnimationTransitions>()
        .insert((emote, AnimationGraphHandle(graph)));

    app.update();
    let rotation = app.world().get::<Transform>(armature).unwrap().rotation;
    assert!(
        rotation.angle_between(tilt()) < 1e-4,
        "the emote turns the armature: {rotation:?}"
    );

    app.world_mut()
        .get_mut::<AnimationPlayer>(player)
        .unwrap()
        .stop_all();
    app.update();
    assert_eq!(
        *app.world().get::<Transform>(armature).unwrap(),
        Transform::default(),
        "the armature is back at its rest once the emote ends"
    );
}

#[test]
fn a_paused_avatar_keeps_its_armatures_pose() {
    let (mut app, armature) = animated_avatar_armature();
    app.world_mut()
        .entity_mut(armature)
        .remove::<AnimationTarget>()
        .insert(Transform::from_rotation(tilt()));
    app.update();
    let rotation = app.world().get::<Transform>(armature).unwrap().rotation;
    assert!(
        rotation.angle_between(tilt()) < 1e-4,
        "a paused armature is left as it is: {rotation:?}"
    );
}

fn body_and_hat(app: &mut App) -> [Entity; 2] {
    let world = app.world_mut();
    let mut meshes = world.query_filtered::<(Entity, &Name), With<Mesh3d>>();
    ["Body", "Hat"].map(|name| {
        meshes
            .iter(world)
            .find(|(_, n)| n.as_str() == name)
            .map(|(entity, _)| entity)
            .expect("the avatar has the mesh")
    })
}

#[test]
fn a_built_avatars_skinned_meshes_are_culled_by_their_joints() {
    use bevy::render::{
        mesh::skinning::entity_aabb_from_skinned_mesh_bounds, view::DynamicSkinnedMeshBounds,
    };

    let (mut app, _) = built_avatar(false, false, true);
    // the wearable's armature is gone, and the transforms are current
    app.update();
    for mesh in body_and_hat(&mut app) {
        assert!(app.world().get::<DynamicSkinnedMeshBounds>(mesh).is_some());
        // every joint the box is built from is there, the wearable's own bone included: bevy
        // leaves the box of a mesh with a missing joint as it was
        app.world_mut()
            .run_system_once(
                move |meshes: Query<(&Mesh3d, &SkinnedMesh, &GlobalTransform)>,
                      joints: Query<&GlobalTransform>,
                      mesh_assets: Res<Assets<Mesh>>,
                      inverse_bindposes: Res<Assets<SkinnedMeshInverseBindposes>>| {
                    let (handle, skin, transform) = meshes.get(mesh).unwrap();
                    entity_aabb_from_skinned_mesh_bounds(
                        &joints,
                        mesh_assets.get(handle).unwrap(),
                        skin,
                        inverse_bindposes.get(&skin.inverse_bindposes).unwrap(),
                        Some(transform),
                    )
                    .expect("the joints resolve");
                },
            )
            .unwrap();
    }
}

#[test]
fn a_built_avatars_unskinned_meshes_keep_the_box_of_their_vertices() {
    use bevy::render::view::DynamicSkinnedMeshBounds;

    let (mut app, _) = built_avatar(false, false, false);
    for mesh in body_and_hat(&mut app) {
        assert!(app.world().get::<DynamicSkinnedMeshBounds>(mesh).is_none());
    }
}

#[test]
fn a_built_avatar_draws_its_body_and_wearables_without_vertex_colours() {
    assert_eq!(
        vertex_colours_kept_by_a_built_avatar(false, false),
        [false, false, true]
    );
}

#[test]
fn a_wearable_that_asks_for_its_vertex_colours_keeps_them() {
    assert_eq!(
        vertex_colours_kept_by_a_built_avatar(false, true),
        [false, true, true]
    );
    assert_eq!(
        vertex_colours_kept_by_a_built_avatar(true, false),
        [true, false, true]
    );
}

#[test]
fn a_bone_is_scaled_below_its_avatar_whatever_scales_the_avatar() {
    let mut world = World::new();
    // a scene holds the avatar at a scale of nothing while its body is built
    let scene_entity = world.spawn(Transform::from_scale(Vec3::ZERO)).id();
    let avatar = world
        .spawn((Transform::default(), ChildOf(scene_entity)))
        .id();
    let armature = world
        .spawn((Transform::from_scale(Vec3::splat(0.01)), ChildOf(avatar)))
        .id();
    let head = world
        .spawn((Transform::from_scale(Vec3::splat(150.0)), ChildOf(armature)))
        .id();
    let stray = world.spawn(Transform::default()).id();

    let (head_scale, stray_scale) = world
        .run_system_once(move |transforms: Query<(&Transform, &ChildOf)>| {
            (
                scale_below(head, avatar, &transforms),
                scale_below(stray, avatar, &transforms),
            )
        })
        .unwrap();
    assert!((head_scale.unwrap() - 1.5).abs() < 1e-6, "{head_scale:?}");
    assert_eq!(stray_scale, None);
}

#[test]
fn a_wearables_own_branch_moves_under_the_body_bone_it_hangs_off() {
    let mut world = World::new();
    let body_hips = world.spawn(Name::new("Avatar_Hips")).id();
    let scene = world.spawn(Name::new("Scene")).id();
    let armature = world.spawn((Name::new("Armature"), ChildOf(scene))).id();
    let mut node =
        |name: &'static str, parent: Entity| world.spawn((Name::new(name), ChildOf(parent))).id();
    let hips = node("Avatar_Hips", armature);
    // a bone straight under a body bone, and one below it
    let tail_01 = node("Tail_01", hips);
    let tail_02 = node("Tail_02", tail_01);
    // bones under a node that is no joint
    let holder = node("Holder", hips);
    let cape_01 = node("Cape_01", holder);
    // bones under an `avatar_*` bone the body lacks, below a body bone and below the armature
    let wing = node("Avatar_Wing", hips);
    let wing_01 = node("Wing_01", wing);
    let prop = node("Avatar_Prop", armature);
    let prop_01 = node("Prop_01", prop);
    // a node of the wearable's own under the armature, which moves to the body's by itself
    let loose = node("Loose", armature);
    let loose_01 = node("Loose_01", loose);
    let stray = world.spawn(Name::new("Stray")).id();

    let body_bones = HashMap::from_iter([("avatar_hips".to_owned(), body_hips)]);
    let joints = [tail_02, cape_01, wing_01, prop_01, loose_01, stray];
    let branches = world
        .run_system_once(
            move |nodes: Query<(&Name, &ChildOf)>, names: Query<&Name>| {
                joints.map(|joint| {
                    wearable_branch(joint, &nodes, &names, &body_bones)
                        .map(|branch| (branch.top, branch.body_bone, branch.body_lacks_top))
                })
            },
        )
        .unwrap();
    assert_eq!(
        branches,
        [
            Some((tail_01, Some(body_hips), false)),
            Some((holder, Some(body_hips), false)),
            Some((wing, Some(body_hips), true)),
            Some((prop, None, true)),
            None,
            None,
        ]
    );
}

#[test]
fn a_body_that_exhausted_its_fallback_reports_failure_to_the_renderer_host() {
    let mut app = app_with_render_avatar();
    let world = app.world_mut();
    let body = other_body();
    let owner = world
        .spawn((
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape {
                    body_shape: Some(body.as_str().to_owned()),
                    ..Default::default()
                }),
                automatic_delete: true,
                disable_dither: false,
            },
            AvatarLoadFailures {
                bodies: HashMap::from([
                    (body.clone(), false),
                    (base_wearables::default_bodyshape_urn(), false),
                ]),
                ..Default::default()
            },
        ))
        .id();

    world.run_system_once(update_render_avatar).unwrap();

    let reports: Vec<_> = world
        .resource_mut::<Events<AvatarLoadReport>>()
        .drain()
        .filter(|report| report.scene_state().is_some())
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].owner, owner);
    assert_eq!(
        reports[0].scene_state(),
        Some((LoadingState::FinishedWithError, body.as_str()))
    );
    assert!(world.get::<RetryRenderAvatar>(owner).is_none());
}

#[test]
fn a_build_waits_for_the_face_textures_and_masks() {
    use bevy::asset::{uuid::Uuid, LoadState};
    let image = |id: u128| {
        Handle::<Image>::Weak(AssetId::Uuid {
            uuid: Uuid::from_u128(id),
        })
    };
    let face = |texture: u128, mask: Option<u128>| Wearable {
        category: WearableCategory::MOUTH,
        hides: HashSet::default(),
        model: None,
        texture: Some(image(texture)),
        mask: mask.map(image),
    };
    let loading = |ids: &'static [u128]| {
        move |handle: &Handle<Image>| {
            if ids.iter().any(|id| handle.id() == image(*id).id()) {
                Some(LoadState::Loading)
            } else {
                Some(LoadState::Loaded)
            }
        }
    };
    let worn = [face(1, Some(2)), face(3, None)];
    assert!(!face_images(&worn, loading(&[])).loading);
    // a texture or a mask still on its way holds the build
    assert!(face_images(&worn, loading(&[3])).loading);
    assert!(face_images(&worn, loading(&[2])).loading);
    // a failed image does not: the face is built without it, and the build names it
    let failed = |ids: &'static [u128]| {
        move |handle: &Handle<Image>| {
            if ids.iter().any(|id| handle.id() == image(*id).id()) {
                Some(LoadState::Failed(Arc::new(
                    bevy::asset::AssetLoadError::RequestedHandleTypeMismatch {
                        path: "face.png".into(),
                        requested: std::any::TypeId::of::<Image>(),
                        actual_asset_name: "",
                        loader_name: "",
                    },
                )))
            } else {
                Some(LoadState::Loaded)
            }
        }
    };
    assert_eq!(face_images(&worn, failed(&[])), FaceImages::default());
    assert_eq!(
        face_images(&worn, failed(&[2, 3])),
        FaceImages {
            loading: false,
            failed: AvatarFailedImages {
                paths: vec![
                    format!("{:?}", image(2).id()),
                    format!("{:?}", image(3).id())
                ],
                definitive: true,
            },
        }
    );
}

/// A wearable whose fetch failed is kept with the failures of the avatar for a capture to read.
/// The build passes over it, and no fallback reads it: the next pass asks again.
#[test]
fn a_wearable_whose_fetch_failed_is_noted_until_the_next_pass() {
    let mut app = app_with_avatar_scenes();
    let body = base_wearables::default_bodyshape_urn();
    let gltf = usable_body_gltf(app.world_mut());
    register_test_body(app.world_mut(), body.clone(), gltf);
    let hat = WearableUrn::new("urn:decentraland:matic:collections-v2:0xabc:0").unwrap();
    // the content server names a file for the hat, and the file cannot load
    app.world_mut()
        .resource_mut::<Collectibles<Wearable>>()
        .insert_inline(hat.clone(), "bafyabsent".to_owned());
    let owner = app
        .world_mut()
        .spawn((
            Transform::default(),
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape {
                    body_shape: Some(body.as_str().to_owned()),
                    wearables: vec![hat.as_str().to_owned()],
                    ..default()
                }),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while app.world().get::<AvatarLoadFailures>(owner).is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the fetch of the hat did not fail"
        );
        app.world_mut()
            .run_system_once(update_render_avatar)
            .unwrap();
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    let failures = app.world().get::<AvatarLoadFailures>(owner).unwrap();
    assert_eq!(
        failures.sorted(),
        [Vec::new(), Vec::new(), vec![hat.to_string()]]
    );
    // the file is not there: a retry cannot fix it
    assert!(failures.definitive());
    // the hat is passed over, not held against the avatar: the build is there without it
    assert!(!AvatarLoadFailures::wearable_failed(Some(failures), &hat));
    let build = avatar_build(app.world_mut(), owner);
    let definition = app.world().get::<AvatarDefinition>(build).unwrap();
    assert!(definition.render.wearables.is_empty());

    // the avatar takes the hat off: the next pass has no fetch that failed
    app.world_mut()
        .get_mut::<AvatarSelection>(owner)
        .unwrap()
        .shape
        .0
        .wearables
        .clear();
    app.world_mut()
        .run_system_once(update_render_avatar)
        .unwrap();
    let failures = app.world().get::<AvatarLoadFailures>(owner).unwrap();
    assert_eq!(failures.sorted(), <[Vec<String>; 3]>::default());
}

#[test]
fn a_build_waits_for_the_models_textures() {
    use bevy::asset::{uuid::Uuid, RecursiveDependencyLoadState};
    let gltf = |id: u128| {
        Handle::<Gltf>::Weak(AssetId::Uuid {
            uuid: Uuid::from_u128(id),
        })
    };
    let model = |id: u128| WearableModel {
        gltf: gltf(id),
        outline_compatible: true,
        use_vertex_color: false,
        spring_bones: None,
    };
    let state = |loading: &'static [u128], failed: &'static [u128]| {
        move |handle: &Handle<Gltf>| {
            let is = |ids: &[u128]| ids.iter().any(|id| handle.id() == gltf(*id).id());
            Some(if is(loading) {
                RecursiveDependencyLoadState::Loading
            } else if is(failed) {
                RecursiveDependencyLoadState::Failed(Arc::new(
                    bevy::asset::AssetLoadError::RequestedHandleTypeMismatch {
                        path: "jacket.png".into(),
                        requested: std::any::TypeId::of::<Image>(),
                        actual_asset_name: "",
                        loader_name: "",
                    },
                ))
            } else {
                RecursiveDependencyLoadState::Loaded
            })
        }
    };
    let worn = [model(1), model(2)];
    assert!(!models_textures_loading(&worn, state(&[], &[])));
    assert!(models_textures_loading(&worn, state(&[2], &[])));
    // a failed texture does not hold the build
    assert!(!models_textures_loading(&worn, state(&[], &[1])));
}

/// A body model whose material's texture is another file: a dependency that loads after the model.
struct TexturedGltfLoader;

impl bevy::asset::AssetLoader for TexturedGltfLoader {
    type Asset = Gltf;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        _reader: &mut dyn bevy::asset::io::Reader,
        _settings: &(),
        context: &mut bevy::asset::LoadContext<'_>,
    ) -> Result<Gltf, Self::Error> {
        let mut scene = World::new();
        let armature = scene
            .spawn((
                Name::new("Armature"),
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        scene.spawn((
            Name::new("Avatar_Hips"),
            Transform::default(),
            Visibility::default(),
            ChildOf(armature),
        ));
        let scene = context.add_labeled_asset("Scene0".to_owned(), Scene::new(scene));
        let texture = context.load::<Image>("textures://skin.held");
        let material = context.add_labeled_asset(
            "Material0".to_owned(),
            StandardMaterial {
                base_color_texture: Some(texture),
                ..default()
            },
        );
        Ok(Gltf {
            materials: vec![material],
            ..gltf_with_scene(Some(scene))
        })
    }

    fn extensions(&self) -> &[&str] {
        &["texgltf"]
    }
}

/// A texture that stays on its way until the test lets it in.
struct HeldImageLoader(Arc<std::sync::atomic::AtomicBool>);

impl bevy::asset::AssetLoader for HeldImageLoader {
    type Asset = Image;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        _reader: &mut dyn bevy::asset::io::Reader,
        _settings: &(),
        _context: &mut bevy::asset::LoadContext<'_>,
    ) -> Result<Image, Self::Error> {
        while !self.0.load(std::sync::atomic::Ordering::Relaxed) {
            bevy::tasks::futures_lite::future::yield_now().await;
        }
        Ok(Image::default())
    }

    fn extensions(&self) -> &[&str] {
        &["held"]
    }
}

#[test]
fn a_build_waits_until_the_models_textures_have_loaded() {
    use bevy::asset::{io::AssetSource, LoadState, RecursiveDependencyLoadState};
    use std::sync::atomic::{AtomicBool, Ordering};

    let files = Dir::default();
    files.insert_asset_text(std::path::Path::new("body.texgltf"), "");
    files.insert_asset_text(std::path::Path::new("skin.held"), "");
    let mut app = App::new();
    app.register_asset_source(
        "textures",
        AssetSource::build().with_reader(move || {
            Box::new(MemoryAssetReader {
                root: files.clone(),
            })
        }),
    );
    let mut app = avatar_scenes_app(app);
    let texture_let_in = Arc::new(AtomicBool::new(false));
    app.init_asset::<Image>()
        .register_asset_loader(TexturedGltfLoader)
        .register_asset_loader(HeldImageLoader(texture_let_in.clone()));

    let update_until = |app: &mut App, what: &str, reached: &dyn Fn(&AssetServer) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            if reached(app.world().resource::<AssetServer>()) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "{what}");
            std::thread::yield_now();
        }
    };

    let gltf = app
        .world()
        .resource::<AssetServer>()
        .load::<Gltf>("textures://body.texgltf");
    update_until(&mut app, "the model never loaded", &|server| {
        matches!(server.get_load_state(&gltf), Some(LoadState::Loaded))
    });
    assert!(matches!(
        app.world()
            .resource::<AssetServer>()
            .get_recursive_dependency_load_state(&gltf),
        Some(RecursiveDependencyLoadState::Loading)
    ));

    let body = base_wearables::default_bodyshape_urn();
    register_test_body(app.world_mut(), body.clone(), gltf.clone());
    let owner = app
        .world_mut()
        .spawn((
            Transform::default(),
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape {
                    body_shape: Some(body.as_str().to_owned()),
                    ..default()
                }),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();
    app.world_mut()
        .run_system_once(update_render_avatar)
        .unwrap();
    app.world_mut().run_system_once(spawn_scenes).unwrap();
    let build = avatar_build(app.world_mut(), owner);
    assert!(
        app.world().get::<AvatarLoaded>(build).is_none(),
        "built before its texture loaded"
    );

    texture_let_in.store(true, Ordering::Relaxed);
    update_until(&mut app, "the texture never loaded", &|server| {
        matches!(
            server.get_recursive_dependency_load_state(&gltf),
            Some(RecursiveDependencyLoadState::Loaded)
        )
    });
    app.world_mut().run_system_once(spawn_scenes).unwrap();
    assert!(app.world().get::<AvatarLoaded>(build).is_some());
}

#[test]
fn a_body_failure_waits_for_its_fallback_before_reporting_a_terminal_error() {
    let mut app = app_with_render_avatar();
    let world = app.world_mut();
    let body = other_body();
    let failed_body = body.clone();
    world
        .run_system_once(move |mut wearables: CollectibleManager<Wearable>| {
            wearables.add_builtin(
                failed_body.clone(),
                Collectible {
                    representations: HashMap::default(),
                    data: CollectibleData {
                        hash: "fake-body-hash".to_owned(),
                        urn: failed_body.as_str().to_owned(),
                        thumbnail: String::new(),
                        available_representations: HashSet::default(),
                        name: String::new(),
                        description: String::new(),
                        extra_data: collectibles::wearables::WearableExtraData {
                            category: WearableCategory::BODY_SHAPE,
                            scene_json_files: Vec::new(),
                        },
                    },
                },
            );
        })
        .unwrap();
    let owner = world
        .spawn(AvatarSelection {
            scene: None,
            shape: AvatarShape(PbAvatarShape {
                body_shape: Some(body.as_str().to_owned()),
                ..Default::default()
            }),
            automatic_delete: true,
            disable_dither: false,
        })
        .id();

    world.run_system_once(update_render_avatar).unwrap();

    assert!(world
        .resource::<Events<AvatarLoadReport>>()
        .iter_current_update_events()
        .all(|report| report.scene_state().is_none()));
    assert!(world.get::<RetryRenderAvatar>(owner).is_some());
    assert_eq!(
        AvatarLoadFailures::body(world.get::<AvatarLoadFailures>(owner), body),
        Some(base_wearables::default_bodyshape_urn()),
    );
}

#[derive(Clone, Copy, Debug)]
enum BodyGltfFailure {
    FailedLoad,
    MissingAsset,
    NoDefaultScene,
}

#[derive(Default)]
struct TestGltfLoader;

impl bevy::asset::AssetLoader for TestGltfLoader {
    type Asset = Gltf;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        _reader: &mut dyn bevy::asset::io::Reader,
        _settings: &(),
        _context: &mut bevy::asset::LoadContext<'_>,
    ) -> Result<Gltf, Self::Error> {
        Err(std::io::Error::other("fake invalid GLTF"))
    }

    fn extensions(&self) -> &[&str] {
        &["gltf"]
    }
}

pub(crate) fn gltf_with_scene(default_scene: Option<Handle<Scene>>) -> Gltf {
    Gltf {
        scenes: default_scene.iter().cloned().collect(),
        named_scenes: default(),
        meshes: default(),
        named_meshes: default(),
        materials: default(),
        named_materials: default(),
        nodes: default(),
        named_nodes: default(),
        skins: default(),
        named_skins: default(),
        default_scene,
        animations: default(),
        named_animations: default(),
        source: None,
    }
}

pub(crate) fn app_with_avatar_scenes() -> App {
    avatar_scenes_app(App::new())
}

/// `app_with_avatar_scenes`, with `extend` run on the app before it is finished.
pub(crate) fn app_with_avatar_scenes_and(extend: impl FnOnce(&mut App)) -> App {
    avatar_scenes_app_and(App::new(), extend)
}

fn avatar_scenes_app(app: App) -> App {
    avatar_scenes_app_and(app, |_| ())
}

fn avatar_scenes_app_and(app: App, extend: impl FnOnce(&mut App)) -> App {
    let mut app = emote_downloads_app(app);
    app.add_plugins((TransformPlugin, ScenePlugin))
        .register_type::<Name>()
        .register_type::<ChildOf>()
        .register_type::<Children>()
        .register_type::<Visibility>()
        .register_type::<InheritedVisibility>()
        .register_type::<ViewVisibility>()
        .init_asset::<Gltf>()
        .register_asset_loader(TestGltfLoader)
        .init_asset::<StandardMaterial>()
        .init_asset::<SceneMaterial>()
        .init_asset::<MaskMaterial>()
        .init_asset::<Mesh>()
        .init_asset::<SkinnedMeshInverseBindposes>()
        .init_asset::<AnimationGraph>()
        .init_resource::<AssetCache<AvatarMatKey, SceneMaterial>>()
        .init_resource::<AssetCache<AvatarMaskKey, MaskMaterial>>()
        .init_resource::<AssetCache<crate::material_cache::PropMatKey, SceneMaterial>>()
        .init_resource::<crate::processing_timing::AvatarProcessingRun>()
        .init_resource::<animate::StandingIdle>();
    extend(&mut app);
    app.finish();
    app.cleanup();
    app
}

fn broken_body_gltf(app: &mut App, failure: BodyGltfFailure) -> Handle<Gltf> {
    match failure {
        BodyGltfFailure::FailedLoad => {
            let handle = app
                .world()
                .resource::<AssetServer>()
                .load::<Gltf>("fake-missing-body.gltf");
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                app.update();
                if matches!(
                    app.world()
                        .resource::<AssetServer>()
                        .get_load_state(&handle),
                    Some(bevy::asset::LoadState::Failed(_))
                ) {
                    return handle;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the missing GLTF never failed"
                );
                std::thread::yield_now();
            }
        }
        BodyGltfFailure::MissingAsset => app.world().resource::<Assets<Gltf>>().reserve_handle(),
        BodyGltfFailure::NoDefaultScene => app
            .world_mut()
            .resource_mut::<Assets<Gltf>>()
            .add(gltf_with_scene(None)),
    }
}

pub(crate) fn usable_body_gltf(world: &mut World) -> Handle<Gltf> {
    let mut scene = World::new();
    let armature = scene
        .spawn((
            Name::new("Armature"),
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    scene.spawn((
        Name::new("Avatar_Hips"),
        Transform::default(),
        Visibility::default(),
        ChildOf(armature),
    ));
    let scene = world.resource_mut::<Assets<Scene>>().add(Scene::new(scene));
    world
        .resource_mut::<Assets<Gltf>>()
        .add(gltf_with_scene(Some(scene)))
}

pub(crate) fn register_test_body(world: &mut World, urn: WearableUrn, gltf: Handle<Gltf>) {
    register_test_body_model(world, urn, gltf, false);
}

fn register_test_body_model(
    world: &mut World,
    urn: WearableUrn,
    gltf: Handle<Gltf>,
    use_vertex_color: bool,
) {
    world
        .run_system_once(move |mut wearables: CollectibleManager<Wearable>| {
            // The base body supplies all geometry; no default garment needs to resolve in this fixture.
            for default in base_wearables::default_wearables(&urn) {
                let name = default.base().clone();
                wearables.add_builtin(
                    name.clone(),
                    Collectible {
                        representations: HashMap::default(),
                        data: test_wearable_data(&name),
                    },
                );
            }
            wearables.add_builtin(
                urn.clone(),
                Collectible {
                    representations: HashMap::from_iter([(
                        urn.as_str().to_owned(),
                        Wearable {
                            category: WearableCategory::BODY_SHAPE,
                            hides: HashSet::default(),
                            model: Some(WearableModel {
                                gltf: gltf.clone(),
                                outline_compatible: true,
                                use_vertex_color,
                                spring_bones: None,
                            }),
                            texture: None,
                            mask: None,
                        },
                    )]),
                    data: test_wearable_data(&urn),
                },
            );
        })
        .unwrap();
}

fn test_wearable_data(urn: &WearableUrn) -> CollectibleData<Wearable> {
    CollectibleData {
        hash: "fake-body-hash".to_owned(),
        urn: urn.as_str().to_owned(),
        thumbnail: String::new(),
        available_representations: HashSet::default(),
        name: String::new(),
        description: String::new(),
        extra_data: collectibles::wearables::WearableExtraData {
            category: WearableCategory::BODY_SHAPE,
            scene_json_files: Vec::new(),
        },
    }
}

pub(crate) fn avatar_build(world: &mut World, owner: Entity) -> Entity {
    world
        .query::<(Entity, &AvatarDefinition, &ChildOf)>()
        .iter(world)
        .find(|(_, _, parent)| parent.parent() == owner)
        .map(|(entity, _, _)| entity)
        .expect("the avatar must have a pending build")
}

#[cfg(feature = "explorer")]
#[test]
fn removing_a_scene_avatar_shape_despawns_the_render_child() {
    use scene_runner::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

    let mut app = app_with_avatar_scenes();
    app.add_observer(add_attach_points_to_avatar_shape)
        .add_observer(remove_attach_points_from_avatar_shape)
        .init_resource::<LiveScenes>()
        .init_resource::<PortableScenes>()
        .init_resource::<ScenePointers>();
    let world = app.world_mut();
    let body = usable_body_gltf(world);
    register_test_body(world, base_wearables::default_bodyshape_urn(), body);

    let scene = world.spawn_empty().id();
    let owner = world
        .spawn((
            AvatarShape(PbAvatarShape::default()),
            SceneEntity {
                root: scene,
                scene_id: dcl_types::SceneId(scene),
                id: SceneEntityId {
                    id: 42,
                    generation: 0,
                },
            },
        ))
        .id();
    let other_child = world.spawn(ChildOf(owner)).id();
    world.run_system_once(select_avatar).unwrap();
    world.run_system_once(update_render_avatar).unwrap();
    let render = avatar_build(world, owner);

    world.entity_mut(owner).remove::<AvatarShape>();
    world.run_system_once(select_avatar).unwrap();
    assert!(world.get::<AttachPoints>(owner).is_none());
    assert!(world.get::<AvatarSelection>(owner).is_none());

    world.run_system_once(update_render_avatar).unwrap();

    assert!(world.get_entity(render).is_err());
    assert!(world.get_entity(other_child).is_ok());
}

fn take_load_reports(
    world: &World,
    cursor: &mut bevy::ecs::event::EventCursor<AvatarLoadReport>,
) -> Vec<AvatarLoadReport> {
    cursor
        .read(world.resource::<Events<AvatarLoadReport>>())
        .cloned()
        .collect()
}

#[test]
fn avatar_load_stages_identify_the_assembly_that_finished() {
    let mut app = app_with_avatar_scenes();
    let world = app.world_mut();
    let model = usable_body_gltf(world);
    let owner = world
        .spawn((
            Transform::default(),
            PrimaryUser::default(),
            AvatarShape(PbAvatarShape::default()),
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape::default()),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();
    let mut cursor = bevy::ecs::event::EventCursor::default();
    world.run_system_once(update_render_avatar).unwrap();
    let requested = take_load_reports(world, &mut cursor);
    assert!(
        matches!(requested.as_slice(), [AvatarLoadReport { owner: resolving, stage: AvatarLoadStage::Resolving, .. }] if *resolving == owner)
    );

    register_test_body(world, base_wearables::default_bodyshape_urn(), model);
    world.run_system_once(update_render_avatar).unwrap();
    let build = avatar_build(world, owner);
    let loading = take_load_reports(world, &mut cursor);
    assert!(loading.iter().any(|report| report.owner == owner
        && matches!(report.stage, AvatarLoadStage::Loading { build: actual, outfit_key: Some(_), .. } if actual == build)));

    world.run_system_once(spawn_scenes).unwrap();
    app.update();
    let world = app.world_mut();
    world.run_system_once(process_avatar).unwrap();
    assert!(world.get::<AvatarProcessed>(build).is_some());
    let finished = take_load_reports(world, &mut cursor);
    assert!(finished.iter().any(|report| report.owner == owner
        && matches!(report.stage, AvatarLoadStage::Finished { build: actual, .. } if actual == build)));
}

#[cfg(feature = "explorer")]
#[test]
fn account_switch_reuses_the_rendered_avatar_until_an_outline_change_rebuilds_it() {
    use scene_runner::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

    let mut app = app_with_avatar_scenes();
    app.init_resource::<LiveScenes>()
        .init_resource::<PortableScenes>()
        .init_resource::<ScenePointers>()
        .add_systems(
            Update,
            (
                update_base_avatar_shape,
                select_avatar,
                retag_avatars_on_style_change,
                update_render_avatar,
                spawn_scenes,
                process_avatar,
            )
                .chain(),
        );
    let body = usable_body_gltf(app.world_mut());
    let body_urn = base_wearables::default_bodyshape_urn();
    register_test_body(app.world_mut(), body_urn.clone(), body);
    let profile = |address: &str| {
        let mut profile = UserProfile::default();
        profile.content.eth_address = address.to_owned();
        profile.content.user_id = Some(address.to_owned());
        profile.content.avatar.body_shape = Some(body_urn.to_string());
        profile.content.avatar.wearables.clear();
        profile
    };
    let first = "0x0000000000000000000000000000000000000001";
    let second = "0x0000000000000000000000000000000000000002";
    let owner = app
        .world_mut()
        .spawn((Transform::default(), PrimaryUser::default(), profile(first)))
        .id();
    let mut cursor = Default::default();
    let mut stages = |app: &mut App| {
        let mut stages = Vec::new();
        // The scene spawner instantiates the body after Update; the next Update processes it.
        for _ in 0..3 {
            app.update();
            for report in take_load_reports(app.world(), &mut cursor) {
                assert_eq!(report.owner, owner);
                stages.push(report.stage);
            }
        }
        stages
    };
    let completed = |stages: &[AvatarLoadStage]| match stages {
        [AvatarLoadStage::Resolving, AvatarLoadStage::Loading {
            build,
            outfit_key: Some(key),
            ..
        }, AvatarLoadStage::Finished {
            build: finished, ..
        }] if build == finished => (*build, *key),
        _ => panic!("expected one completed player build, got {stages:?}"),
    };
    let (original, key) = completed(&stages(&mut app));
    app.world_mut().entity_mut(owner).remove::<UserProfile>();
    assert!(stages(&mut app).is_empty());
    app.world_mut().entity_mut(owner).insert(profile(second));
    assert!(matches!(
        stages(&mut app).as_slice(),
        [AvatarLoadStage::Resolving, AvatarLoadStage::Unchanged]
    ));
    assert_eq!(app.world().get::<AvatarShape>(owner).unwrap().0.id, second);
    assert!(app.world().get::<AvatarProcessed>(original).is_some());

    let mut config = app.world_mut().resource_mut::<AppConfig>();
    config.graphics.avatar_outline = !config.graphics.avatar_outline;
    let (rebuilt, rebuilt_key) = completed(&stages(&mut app));
    assert_ne!(rebuilt, original);
    assert_eq!(rebuilt_key, key);
    assert!(app.world().get::<AvatarProcessed>(rebuilt).is_some());
}

#[test]
fn scene_selection_never_supplies_an_outfit_key_even_when_it_matches_the_player() {
    let mut app = app_with_avatar_scenes();
    let world = app.world_mut();
    let model = usable_body_gltf(world);
    register_test_body(world, base_wearables::default_bodyshape_urn(), model);
    let scene = world.spawn_empty().id();
    let owner = world
        .spawn((
            Transform::default(),
            PrimaryUser::default(),
            AvatarShape(PbAvatarShape::default()),
            AvatarSelection {
                scene: Some(scene),
                shape: AvatarShape(PbAvatarShape::default()),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();
    world.run_system_once(update_render_avatar).unwrap();
    let reports = take_load_reports(world, &mut Default::default());
    assert!(reports.iter().any(|report| report.owner == owner
        && matches!(
            report.stage,
            AvatarLoadStage::Loading {
                outfit_key: None,
                ..
            }
        )));
}

#[test]
fn restoring_a_refreshed_profile_reuses_the_rendered_outfit_key() {
    let mut app = app_with_avatar_scenes();
    let world = app.world_mut();
    let model = usable_body_gltf(world);
    register_test_body(world, base_wearables::default_bodyshape_urn(), model);
    let base = AvatarShape(PbAvatarShape::default());
    let other = AvatarShape(PbAvatarShape {
        skin_color: Some(Color3 {
            r: 0.1,
            g: 0.2,
            b: 0.3,
        }),
        ..default()
    });
    let owner = world
        .spawn((Transform::default(), PrimaryUser::default(), base.clone()))
        .id();
    let scene = world.spawn_empty().id();
    let mut cursor = Default::default();
    let mut build = |world: &mut World, scene, shape| {
        world.entity_mut(owner).insert(AvatarSelection {
            scene,
            shape,
            automatic_delete: true,
            disable_dither: false,
        });
        world.run_system_once(update_render_avatar).unwrap();
        take_load_reports(world, &mut cursor)
            .into_iter()
            .find_map(|report| match report.stage {
                AvatarLoadStage::Loading { outfit_key, .. } => Some(outfit_key),
                _ => None,
            })
            .expect("the changed selection should build a new avatar")
    };
    let own = build(world, None, base.clone()).expect("player outfit");
    assert_eq!(build(world, Some(scene), other.clone()), None);
    // The profile system re-inserts AvatarShape when it refreshes, even if its contents are identical.
    world.entity_mut(owner).insert(base.clone());
    assert_eq!(build(world, None, base), Some(own));
    world.entity_mut(owner).insert(other.clone());
    let changed = build(world, None, other).expect("changed player outfit");
    assert_ne!(changed, own);
}

fn exercise_gltf_fallback(
    failure: BodyGltfFailure,
    exhaust_fallback: bool,
    scene_owned: bool,
) -> (App, Entity, Vec<AvatarLoadReport>) {
    let mut app = app_with_avatar_scenes();
    let failed = broken_body_gltf(&mut app, failure);
    let requested = other_body();
    let default_body = base_wearables::default_bodyshape_urn();
    register_test_body(app.world_mut(), requested.clone(), failed.clone());
    let fallback = if exhaust_fallback {
        failed
    } else {
        usable_body_gltf(app.world_mut())
    };
    register_test_body(app.world_mut(), default_body.clone(), fallback);
    let owner = app
        .world_mut()
        .spawn((
            Transform::default(),
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape {
                    body_shape: Some(requested.as_str().to_owned()),
                    ..default()
                }),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();
    #[cfg(feature = "explorer")]
    if scene_owned {
        use dcl_types::SceneId;
        let scene = app.world_mut().spawn_empty().id();
        let context = RendererSceneContext::new(
            SceneId(scene),
            "fake-scene".to_owned(),
            String::new(),
            false,
            0,
            String::new(),
            IVec2::ZERO,
            default(),
            Vec::new(),
            default(),
            Vec::new(),
            scene,
            0.0,
            false,
            "",
            false,
            false,
        );
        app.world_mut().entity_mut(scene).insert(context);
        app.world_mut().entity_mut(owner).insert(SceneEntity {
            root: scene,
            scene_id: SceneId(scene),
            id: SceneEntityId {
                id: 42,
                generation: 0,
            },
        });
        app.world_mut()
            .get_mut::<AvatarSelection>(owner)
            .unwrap()
            .scene = Some(scene);
        app.init_resource::<MonotonicTimestamp<PbAssetLoadLoadingState>>();
    }
    #[cfg(not(feature = "explorer"))]
    assert!(!scene_owned);

    let mut cursor = bevy::ecs::event::EventCursor::default();
    app.world_mut()
        .run_system_once(update_render_avatar)
        .unwrap();
    let mut reports = take_load_reports(app.world(), &mut cursor);
    let first_build = avatar_build(app.world_mut(), owner);
    app.world_mut().run_system_once(spawn_scenes).unwrap();
    assert!(app.world().get_entity(first_build).is_err(), "{failure:?}");
    assert!(
        app.world().get::<RetryRenderAvatar>(owner).is_some(),
        "{failure:?}"
    );
    reports.extend(take_load_reports(app.world(), &mut cursor));
    assert!(
        reports
            .iter()
            .all(|report| !matches!(report.stage, AvatarLoadStage::Failed { .. })),
        "{failure:?}"
    );

    app.world_mut()
        .run_system_once(update_render_avatar)
        .unwrap();
    let fallback_build = avatar_build(app.world_mut(), owner);
    assert_eq!(
        app.world()
            .get::<AvatarDefinition>(fallback_build)
            .unwrap()
            .render
            .body_shape,
        default_body.as_str()
    );
    // the fallback build is not the avatar that the shape names: a capture reads the failure
    let [failed_bodies, ..] = app
        .world()
        .get::<AvatarLoadFailures>(owner)
        .unwrap()
        .sorted();
    assert_eq!(failed_bodies, [requested.to_string()], "{failure:?}");
    app.world_mut().run_system_once(spawn_scenes).unwrap();
    reports.extend(take_load_reports(app.world(), &mut cursor));
    assert!(
        reports
            .iter()
            .all(|report| !matches!(report.stage, AvatarLoadStage::Failed { .. })),
        "{failure:?}"
    );

    if exhaust_fallback {
        assert!(app.world().get_entity(fallback_build).is_err());
        assert!(app.world().get::<RetryRenderAvatar>(owner).is_some());
        app.world_mut()
            .run_system_once(update_render_avatar)
            .unwrap();
        reports.extend(take_load_reports(app.world(), &mut cursor));
        let errors: Vec<_> = reports
            .iter()
            .filter(|report| matches!(report.stage, AvatarLoadStage::Failed { .. }))
            .collect();
        assert_eq!(errors.len(), 1, "{failure:?}");
        assert_eq!(errors[0].owner, owner);
        assert_eq!(
            errors[0].scene_state(),
            Some((LoadingState::FinishedWithError, requested.as_str()))
        );
        assert!(app.world().get::<RetryRenderAvatar>(owner).is_none());
    } else {
        assert!(app.world().get::<AvatarLoaded>(fallback_build).is_some());
        app.update();
        app.world_mut().run_system_once(process_avatar).unwrap();
        reports.extend(take_load_reports(app.world(), &mut cursor));
        assert!(
            app.world().get::<AvatarProcessed>(fallback_build).is_some(),
            "{failure:?}"
        );
        assert!(app
            .world()
            .get::<animate::AvatarAnimPlayer>(owner)
            .is_some());
        assert!(matches!(
            app.world().get::<Visibility>(fallback_build),
            Some(Visibility::Inherited)
        ));
        assert!(reports
            .iter()
            .all(|report| !matches!(report.stage, AvatarLoadStage::Failed { .. })));
        assert!(reports.iter().any(|report| report.owner == owner
            && report.scene_state() == Some((LoadingState::Finished, default_body.as_str()))));
    }
    (app, owner, reports)
}

#[test]
fn a_failed_gltf_can_fall_back_without_terminal_error() {
    exercise_gltf_fallback(BodyGltfFailure::FailedLoad, false, false);
}

#[test]
fn a_missing_gltf_can_fall_back_without_terminal_error() {
    exercise_gltf_fallback(BodyGltfFailure::MissingAsset, false, false);
}

#[test]
fn a_gltf_without_a_default_scene_can_fall_back_without_terminal_error() {
    exercise_gltf_fallback(BodyGltfFailure::NoDefaultScene, false, false);
}

#[test]
fn failed_gltfs_report_terminal_error_only_after_both_bodies_fail() {
    exercise_gltf_fallback(BodyGltfFailure::FailedLoad, true, false);
}

#[test]
fn missing_gltfs_report_terminal_error_only_after_both_bodies_fail() {
    exercise_gltf_fallback(BodyGltfFailure::MissingAsset, true, false);
}

#[test]
fn gltfs_without_default_scenes_report_terminal_error_only_after_both_bodies_fail() {
    exercise_gltf_fallback(BodyGltfFailure::NoDefaultScene, true, false);
}

#[cfg(feature = "explorer")]
#[test]
fn an_exhausted_gltf_fallback_reports_terminal_error_to_the_scene_crdt() {
    use dcl_component::DclReader;
    let (mut app, owner, _) = exercise_gltf_fallback(BodyGltfFailure::NoDefaultScene, true, true);
    app.world_mut()
        .run_system_once(apply_avatar_load_reports)
        .unwrap();
    let scene_ent = app.world().get::<SceneEntity>(owner).unwrap();
    let context = app
        .world()
        .get::<RendererSceneContext>(scene_ent.root)
        .unwrap();
    let entries = &context.crdt_store.go[&SceneComponentId::ASSET_LOAD_LOADING_STATE].0;
    assert_eq!(entries.len(), 1);
    let reports: Vec<PbAssetLoadLoadingState> = entries[&scene_ent.id]
        .iter()
        .map(|entry| DclReader::new(&entry.data).read().unwrap())
        .collect();
    let errors: Vec<_> = reports
        .iter()
        .filter(|report| report.current_state == LoadingState::FinishedWithError as i32)
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].asset, other_body().as_str());
    assert!(errors[0].timestamp > 0);
}

pub(crate) fn render_definition(
    avatar_outline: bool,
    disable_dither: bool,
) -> AvatarRenderDefinition {
    AvatarRenderDefinition {
        body: Wearable {
            category: WearableCategory::BODY_SHAPE,
            hides: default(),
            model: Some(WearableModel {
                gltf: default(),
                outline_compatible: true,
                use_vertex_color: false,
                spring_bones: None,
            }),
            texture: None,
            mask: None,
        },
        body_shape: String::new(),
        skin_color: Color::WHITE,
        hair_color: Color::WHITE,
        eyes_color: Color::WHITE,
        wearables: Vec::new(),
        hides: default(),
        bounds: SceneBounds::unbounded(),
        disable_dither,
        avatar_outline,
    }
}

/// a wearable material derives an avatar material that culls its back faces, double-sided or
/// not, and emits 12.5 times its emissive factor
#[test]
fn derived_materials_cull_back_faces_and_emit_their_factor() {
    let mut standard_materials = Assets::<StandardMaterial>::default();
    let mut scene_materials = Assets::<SceneMaterial>::default();
    let mut mat_cache = AssetCache::<AvatarMatKey, SceneMaterial>::default();
    let def = render_definition(true, false);
    let mat = StandardMaterial {
        emissive: LinearRgba::rgb(0.25, 0.25, 0.25),
        double_sided: true,
        cull_mode: None,
        ..default()
    };
    let h_mat = MeshMaterial3d(standard_materials.add(mat.clone()));
    let loaded = AvatarLoaded {
        body_instance: SceneSpawner::default().spawn(Handle::default()),
        wearable_instances: Vec::new(),
        skin_materials: default(),
        hair_materials: default(),
    };
    let handle = derived_scene_material(
        &mat,
        &h_mat,
        &def,
        &loaded,
        0.0,
        &bounds_bits(&def.bounds),
        0.0,
        &mut mat_cache,
        &mut scene_materials,
    );
    let base = &scene_materials.get(&handle).unwrap().base;
    assert_eq!(base.cull_mode, Some(Face::Back));
    assert!(!base.double_sided);
    assert_eq!(base.emissive.to_vec3(), Vec3::splat(3.125));
}

/// the glTF loader's copy of a material for a mirrored node is found from the material, has its
/// emissive strength divided out with it and culls its front-wound faces
#[test]
fn a_mirrored_copy_culls_front_faces_and_drops_the_emissive_strength() {
    use bevy::gltf::GltfAssetLabel;

    let mut app = app_with_avatar_scenes();
    let asset_server = app.world().resource::<AssetServer>().clone();
    let label = |is_scale_inverted| GltfAssetLabel::Material {
        index: 0,
        is_scale_inverted,
    };
    // never loaded (no loader for the extension): only the paths matter
    let material: Handle<StandardMaterial> = asset_server.load(label(false).from_asset("w.glb"));
    let mirrored: Handle<StandardMaterial> = asset_server.load(label(true).from_asset("w.glb"));
    let lone: Handle<StandardMaterial> = asset_server.load(label(false).from_asset("lone.glb"));

    assert!(is_mirrored_material(&mirrored));
    assert!(!is_mirrored_material(&material));
    let ids = |h: &Handle<StandardMaterial>| -> Vec<_> {
        material_and_mirrored(h, &asset_server)
            .map(|h| h.id())
            .collect()
    };
    assert_eq!(ids(&material), vec![material.id(), mirrored.id()]);
    assert_eq!(ids(&lone), vec![lone.id()]);

    let def = render_definition(true, false);
    let loaded = AvatarLoaded {
        body_instance: SceneSpawner::default().spawn(Handle::default()),
        wearable_instances: Vec::new(),
        skin_materials: default(),
        hair_materials: default(),
    };
    let copies = [(&material, Face::Back), (&mirrored, Face::Front)];
    for double_sided in [false, true] {
        let mut materials = app.world_mut().resource_mut::<Assets<StandardMaterial>>();
        for (handle, cull) in copies {
            // as the glTF loader builds it: the factor 0.25 times the strength 4
            materials.insert(
                handle.id(),
                StandardMaterial {
                    emissive: LinearRgba::rgb(1.0, 1.0, 1.0),
                    double_sided,
                    cull_mode: (!double_sided).then_some(cull),
                    ..default()
                },
            );
        }
        divide_emissive(&mut materials, &material, 4.0, &asset_server);

        let mut scene_materials = Assets::<SceneMaterial>::default();
        let mut mat_cache = AssetCache::<AvatarMatKey, SceneMaterial>::default();
        for (handle, cull) in copies {
            let derived = derived_scene_material(
                materials.get(handle).unwrap(),
                &MeshMaterial3d(handle.clone()),
                &def,
                &loaded,
                0.0,
                &bounds_bits(&def.bounds),
                0.0,
                &mut mat_cache,
                &mut scene_materials,
            );
            let base = &scene_materials.get(&derived).unwrap().base;
            let case = format!("{:?} double-sided {double_sided}", handle.path());
            assert_eq!(base.cull_mode, Some(cull), "{case}");
            assert_eq!(base.emissive.to_vec3(), Vec3::splat(3.125), "{case}");
        }
    }
}

/// the face masks carry the body's tag, so they are outlined and faded by the camera dither
/// exactly when the body is, plus the face-feature tag that lights them by the ambient alone
#[test]
fn mask_tag_matches_the_body() {
    let face = SCENE_MATERIAL_FACIAL_FEATURE_MESH_TAG;
    let outlined = render_definition(true, false);
    assert_eq!(
        outlined.mask_tag(),
        SCENE_MATERIAL_TOON_MESH_TAG | SCENE_MATERIAL_OUTLINE_MESH_TAG | face
    );
    assert_eq!(outlined.mask_tag(), outlined.body_tag() | face);

    let plain = render_definition(false, false);
    assert_eq!(plain.mask_tag(), SCENE_MATERIAL_TOON_MESH_TAG | face);
    assert_eq!(plain.mask_tag(), plain.body_tag() | face);

    let undithered = render_definition(true, true);
    assert_eq!(
        undithered.mask_tag(),
        SCENE_MATERIAL_TOON_MESH_TAG
            | SCENE_MATERIAL_OUTLINE_MESH_TAG
            | SCENE_MATERIAL_NO_DITHERING_MESH_TAG
            | face
    );
    assert_eq!(undithered.mask_tag(), undithered.body_tag() | face);

    // the body itself is not a face feature
    assert_eq!(outlined.body_tag() & face, 0);
}

/// a wearable opts out of the hover glow with `outlineCompatible: false`, with the outline
/// setting on or off, and takes no outline tag either
#[test]
fn a_wearable_opts_out_of_the_hover_glow() {
    let model = |outline_compatible| WearableModel {
        gltf: default(),
        outline_compatible,
        use_vertex_color: false,
        spring_bones: None,
    };
    for avatar_outline in [true, false] {
        let def = render_definition(avatar_outline, false);
        assert!(hover_glows(def.body.model.as_ref()));
        assert!(hover_glows(Some(&model(true))));
        assert!(!hover_glows(Some(&model(false))));
        assert_eq!(
            def.model_tag(Some(&model(false))) & SCENE_MATERIAL_OUTLINE_MESH_TAG,
            0
        );
    }
}

/// A `FrozenPose` owner and its body, written and ready to be processed.
fn loaded_frozen_avatar() -> (App, Entity, Entity) {
    let mut app = app_with_avatar_scenes();
    let body = base_wearables::default_bodyshape_urn();
    let gltf = usable_body_gltf(app.world_mut());
    register_test_body(app.world_mut(), body.clone(), gltf);
    let owner = app
        .world_mut()
        .spawn((
            Transform::default(),
            animate::FrozenPose,
            AvatarSelection {
                scene: None,
                shape: AvatarShape(PbAvatarShape {
                    body_shape: Some(body.as_str().to_owned()),
                    ..default()
                }),
                automatic_delete: true,
                disable_dither: false,
            },
        ))
        .id();
    app.world_mut()
        .run_system_once(update_render_avatar)
        .unwrap();
    app.world_mut().run_system_once(spawn_scenes).unwrap();
    let build = avatar_build(app.world_mut(), owner);
    app.update();
    (app, owner, build)
}

/// The standing clip a frozen avatar waits for decides whether it is built: unasked and loading,
/// it is not; failed, it is recorded on the avatar for the renderer to end the run on; in, it is,
/// and holds the clip at its first frame.
#[test]
fn a_frozen_avatar_is_built_only_once_its_standing_clip_is_in() {
    let (mut app, owner, build) = loaded_frozen_avatar();
    let built = |app: &App| app.world().get::<AvatarProcessed>(build).is_some();
    let failure = |app: &App| app.world().get::<animate::FrozenPoseFailed>(owner).cloned();

    // nobody has asked for the clip yet
    app.world_mut().run_system_once(process_avatar).unwrap();
    assert!(!built(&app));
    assert_eq!(failure(&app), None);

    // the clip is on its way
    let loading = app
        .world()
        .resource::<AssetServer>()
        .load::<Gltf>("fake-standing-idle.gltf");
    app.world_mut().resource_mut::<animate::StandingIdle>().gltf = Some(loading);
    app.world_mut().run_system_once(process_avatar).unwrap();
    assert!(!built(&app), "the clip is still loading");
    assert_eq!(failure(&app), None);

    // the clip failed to load: no avatar, and the reason
    let failed = broken_body_gltf(&mut app, BodyGltfFailure::FailedLoad);
    app.world_mut().resource_mut::<animate::StandingIdle>().gltf = Some(failed);
    app.world_mut().run_system_once(process_avatar).unwrap();
    assert!(!built(&app), "a failed clip does not build a T-pose");
    let reason = failure(&app).expect("the failure is recorded").0;
    assert!(reason.contains("failed to load"), "{reason}");

    // the clip is in: the avatar is built, on the clip, at speed 0 and time 0
    let clip = Handle::<AnimationClip>::Weak(AssetId::Uuid {
        uuid: bevy::asset::uuid::Uuid::from_u128(7),
    });
    let mut gltf = gltf_with_scene(None);
    gltf.named_animations = [("Idle".into(), clip)].into_iter().collect();
    let gltf = app.world_mut().resource_mut::<Assets<Gltf>>().add(gltf);
    app.world_mut().resource_mut::<animate::StandingIdle>().gltf = Some(gltf);
    app.world_mut().run_system_once(process_avatar).unwrap();
    assert!(built(&app));
    let (idle, _) = app.world().get::<Clips>(owner).unwrap().named["Idle_Male"];
    let player = app.world().get::<AnimationPlayer>(owner).unwrap();
    let playing = player.animation(idle).expect("the clip is playing");
    assert_eq!((playing.speed(), playing.seek_time()), (0.0, 0.0));
    assert_eq!(
        app.world()
            .get::<AnimationTransitions>(owner)
            .unwrap()
            .get_main_animation(),
        Some(idle)
    );
}

/// A frozen avatar keeps its pose while `animate` runs: the system leaves it alone (a frozen
/// avatar gets no emote state and no clip change), so the clip stays on the standing idle's first
/// frame however many frames pass.
#[test]
fn a_frozen_avatar_holds_its_pose_while_animate_runs() {
    let (mut app, owner, build) = loaded_frozen_avatar();
    let clip = Handle::<AnimationClip>::Weak(AssetId::Uuid {
        uuid: bevy::asset::uuid::Uuid::from_u128(7),
    });
    let mut gltf = gltf_with_scene(None);
    gltf.named_animations = [("Idle".into(), clip)].into_iter().collect();
    let gltf = app.world_mut().resource_mut::<Assets<Gltf>>().add(gltf);
    app.world_mut().resource_mut::<animate::StandingIdle>().gltf = Some(gltf);
    app.world_mut().run_system_once(process_avatar).unwrap();
    assert!(app.world().get::<AvatarProcessed>(build).is_some());

    let pose = |app: &App| {
        let (idle, _) = app.world().get::<Clips>(owner).unwrap().named["Idle_Male"];
        let player = app.world().get::<AnimationPlayer>(owner).unwrap();
        let playing = player.animation(idle).expect("the clip is playing");
        (
            app.world()
                .get::<AnimationTransitions>(owner)
                .unwrap()
                .get_main_animation(),
            playing.speed(),
            playing.seek_time(),
        )
    };
    let before = pose(&app);
    assert_eq!((before.1, before.2), (0.0, 0.0));

    // what a booth avatar carries, so that `animate` would match it without its filter
    app.world_mut()
        .entity_mut(owner)
        .insert(common::structs::AvatarDynamicState::default());
    app.init_resource::<Time>()
        .add_event::<common::structs::EmoteLifecycleEvent>();
    for _ in 0..5 {
        app.world_mut().run_system_once(animate::animate).unwrap();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
    }
    assert!(
        app.world().get::<animate::ActiveEmote>(owner).is_none(),
        "animate gave the frozen avatar an emote state"
    );
    assert_eq!(pose(&app), before);
}

/// The load state of an image by id: 1 is loading, 2 and 3 have failed, 4 is loaded, any other is
/// unknown to the asset server.
fn texture_states(handle: &Handle<Image>) -> Option<bevy::asset::LoadState> {
    let image = |id: u128| {
        Handle::<Image>::Weak(AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(id),
        })
    };
    let failed = || {
        bevy::asset::LoadState::Failed(Arc::new(
            bevy::asset::AssetLoadError::RequestedHandleTypeMismatch {
                path: "wearable.png".into(),
                requested: std::any::TypeId::of::<Image>(),
                actual_asset_name: "",
                loader_name: "",
            },
        ))
    };
    (1..=4)
        .find(|id| handle.id() == image(*id).id())
        .map(|id| match id {
            1 => bevy::asset::LoadState::Loading,
            2 | 3 => failed(),
            _ => bevy::asset::LoadState::Loaded,
        })
}

#[test]
fn only_the_textures_that_failed_are_named_and_each_once() {
    let image = |id: u128| {
        Handle::<Image>::Weak(AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(id),
        })
    };
    assert_eq!(
        failed_textures([], texture_states),
        AvatarFailedImages::default()
    );
    // loaded, loading and unknown ones are not failures
    let handles = [image(1), image(4), image(9)];
    assert_eq!(
        failed_textures(&handles, texture_states),
        AvatarFailedImages::default()
    );
    // two failed ones, one shared by two materials
    let handles = [image(2), image(4), image(3), image(2)];
    assert_eq!(
        failed_textures(&handles, texture_states),
        AvatarFailedImages {
            paths: vec![
                format!("{:?}", image(2).id()),
                format!("{:?}", image(3).id())
            ],
            definitive: true,
        }
    );
}

/// An image failure a retry cannot fix makes the images' failure one; downloads that may pass
/// alone do not.
#[test]
fn failed_images_are_definitive_unless_every_one_may_pass() {
    use bevy::asset::{io::AssetReaderError, AssetLoadError, LoadState};
    let image = |id: u128| {
        Handle::<Image>::Weak(AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(id),
        })
    };
    let download = |may_pass: bool| {
        LoadState::Failed(Arc::new(AssetLoadError::AssetReaderError(
            ipfs::DownloadFailed::reader_error("failed to retrieve".into(), may_pass),
        )))
    };
    let not_found = || {
        LoadState::Failed(Arc::new(AssetLoadError::AssetReaderError(
            AssetReaderError::NotFound("absent.png".into()),
        )))
    };
    // 1 and 2 could not be downloaded for a reason that may pass, 3 not for one that may, 4 is
    // not there
    let states = |handle: &Handle<Image>| {
        Some(match handle.id() {
            id if id == image(1).id() || id == image(2).id() => download(true),
            id if id == image(3).id() => download(false),
            id if id == image(4).id() => not_found(),
            _ => LoadState::Loaded,
        })
    };
    let failed = failed_textures(&[image(1), image(2), image(5)], states);
    assert_eq!(failed.paths.len(), 2);
    assert!(!failed.definitive);
    for other in [3, 4] {
        let mut images = failed.clone();
        images.extend(failed_textures(&[image(other)], states));
        assert_eq!(images.paths.len(), 3);
        assert!(images.definitive, "{other}");
    }
}

#[test]
fn failed_bodies_wearables_and_fetches_are_definitive_unless_each_may_pass() {
    let body = other_body();
    let hat = urn("urn:decentraland:off-chain:base-avatars:cap");
    let shirt = urn("urn:decentraland:off-chain:base-avatars:f_sweater");
    let mut failures = AvatarLoadFailures::default();
    assert!(!failures.definitive());

    note_failure(&mut failures.bodies, body.clone(), true);
    note_failure(&mut failures.wearables, hat.clone(), true);
    failures.fetches = HashMap::from([(shirt.clone(), true)]);
    assert!(!failures.definitive());

    // a fetch that may not pass
    failures.fetches.insert(shirt.clone(), false);
    assert!(failures.definitive());
    failures.fetches.insert(shirt, true);
    assert!(!failures.definitive());

    // a later failure a retry cannot fix stays one, whatever comes after it
    note_failure(&mut failures.wearables, hat.clone(), false);
    assert!(failures.definitive());
    note_failure(&mut failures.wearables, hat, true);
    assert!(failures.definitive());
    // as does a body
    let mut failures = AvatarLoadFailures::default();
    note_failure(&mut failures.bodies, body, false);
    assert!(failures.definitive());
}

/// A body whose one mesh, `Head`, has a material with `texture`.
fn body_with_textured_mesh(world: &mut World, texture: Handle<Image>) -> Handle<Gltf> {
    let mut scene = World::new();
    let armature = scene
        .spawn((
            Name::new("Armature"),
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    scene.spawn((
        Name::new("Avatar_Hips"),
        Transform::default(),
        Visibility::default(),
        ChildOf(armature),
    ));
    let mesh = world.resource_mut::<Assets<Mesh>>().add(Mesh::new(
        bevy::render::mesh::PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    ));
    let material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color_texture: Some(texture),
            ..default()
        });
    scene.spawn((
        Name::new("Head"),
        Transform::default(),
        Visibility::default(),
        ChildOf(armature),
        Mesh3d(mesh),
        MeshMaterial3d(material),
    ));
    let scene = world.resource_mut::<Assets<Scene>>().add(Scene::new(scene));
    world
        .resource_mut::<Assets<Gltf>>()
        .add(gltf_with_scene(Some(scene)))
}

/// A built avatar records the textures of the meshes it shows that failed to load, with the face
/// images it was drawn without, for a capture to read; one it hides is not looked at.
#[test]
fn a_build_records_the_failed_textures_of_the_meshes_it_shows() {
    let build_with = |hides: Option<WearableCategory>| {
        let mut app = app_with_avatar_scenes();
        app.init_asset::<Image>();
        app.register_type::<Mesh3d>()
            .register_type::<MeshMaterial3d<StandardMaterial>>()
            .register_type::<bevy::render::view::VisibilityClass>();
        let texture = app
            .world()
            .resource::<AssetServer>()
            .load::<Image>("missing/body.png");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !matches!(
            app.world()
                .resource::<AssetServer>()
                .get_load_state(&texture),
            Some(bevy::asset::LoadState::Failed(_))
        ) {
            app.update();
            assert!(std::time::Instant::now() < deadline, "the load never ended");
            std::thread::sleep(Duration::from_millis(1));
        }
        let body = base_wearables::default_bodyshape_urn();
        let gltf = body_with_textured_mesh(app.world_mut(), texture);
        register_test_body(app.world_mut(), body.clone(), gltf);
        let owner = app
            .world_mut()
            .spawn((
                Transform::default(),
                AvatarSelection {
                    scene: None,
                    shape: AvatarShape(PbAvatarShape {
                        body_shape: Some(body.as_str().to_owned()),
                        ..default()
                    }),
                    automatic_delete: true,
                    disable_dither: false,
                },
            ))
            .id();
        app.world_mut()
            .run_system_once(update_render_avatar)
            .unwrap();
        app.world_mut().run_system_once(spawn_scenes).unwrap();
        let build = avatar_build(app.world_mut(), owner);
        if let Some(category) = hides {
            app.world_mut()
                .get_mut::<AvatarDefinition>(build)
                .unwrap()
                .render
                .hides
                .insert(category);
        }
        app.update();
        app.world_mut().run_system_once(process_avatar).unwrap();
        assert!(app.world().get::<AvatarProcessed>(build).is_some());
        app.world()
            .get::<AvatarFailedImages>(build)
            .map(|images| images.paths.clone())
    };

    let shown = build_with(None).expect("the head shows with a texture that failed");
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains("missing/body.png"), "{shown:?}");
    assert_eq!(
        build_with(Some(WearableCategory::HEAD)),
        None,
        "a hidden head is not drawn, so what it lacks is not missed"
    );
}

/// An emote GLB without a prop: an avatar clip and nothing else.
fn plain_emote_gltf(world: &mut World) -> Gltf {
    let mut clip = AnimationClip::default();
    clip.set_duration(1.0);
    let clip = world.resource_mut::<Assets<AnimationClip>>().add(clip);
    let mut gltf = gltf_with_scene(None);
    gltf.animations = vec![clip.clone()];
    gltf.named_animations.insert("Walk_Avatar".into(), clip);
    gltf
}

/// An emote GLB that carries a prop, as the loader gives it: the avatar's clip named
/// `avatar_clip`, the prop's clip, and a default scene with the prop's animation player at a root
/// and the avatar's armature beside it.
fn prop_emote_gltf(world: &mut World, avatar_clip: &str) -> Gltf {
    let mut clip = AnimationClip::default();
    clip.set_duration(1.0);
    let mut clips = world.resource_mut::<Assets<AnimationClip>>();
    let avatar = clips.add(clip.clone());
    let prop = clips.add(clip);
    let mut scene = World::new();
    scene.spawn((
        Name::new("Glider"),
        Transform::default(),
        Visibility::default(),
        AnimationPlayer::default(),
    ));
    scene.spawn((
        Name::new("Avatar_Hips"),
        Transform::default(),
        Visibility::default(),
    ));
    let scene = world.resource_mut::<Assets<Scene>>().add(Scene::new(scene));
    let mut gltf = gltf_with_scene(Some(scene));
    gltf.meshes.push(Handle::default());
    gltf.animations = vec![avatar.clone(), prop.clone()];
    gltf.named_animations.insert(avatar_clip.into(), avatar);
    gltf.named_animations.insert("Glider_Prop".into(), prop);
    gltf
}

/// A sound with nothing in it, loaded.
fn silent_sound() -> bevy_kira_audio::AudioSource {
    use bevy_kira_audio::prelude::{StaticSoundData, StaticSoundSettings};

    bevy_kira_audio::AudioSource {
        sound: StaticSoundData {
            sample_rate: 1,
            frames: Vec::new().into(),
            settings: StaticSoundSettings::default(),
            slice: None,
        },
    }
}

/// The play systems in their frame order, and the player with a body animation player and no
/// emote yet.
fn app_with_emote_player() -> (App, Entity, Entity) {
    let mut app = app_with_avatar_scenes();
    app.init_asset::<AnimationClip>()
        .init_asset::<bevy_kira_audio::AudioSource>()
        .init_resource::<common::structs::SceneDrivenAnimationFeedback>()
        .register_type::<AnimationPlayer>()
        .add_systems(Update, animate::play_systems());
    let world = app.world_mut();
    let player = spawn_preloading_player(world, &[], TEST_BODY_SHAPE);
    let graph = world
        .resource_mut::<Assets<AnimationGraph>>()
        .add(AnimationGraph::new());
    let body = world
        .spawn((
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            common::structs::Clips::default(),
            AnimationGraphHandle(graph),
            ChildOf(player),
        ))
        .id();
    world
        .entity_mut(player)
        .insert((Transform::default(), AvatarAnimPlayer(body)));
    (app, player, body)
}

/// Ask the player for `urn` from the top on the next frame.
fn request_emote(app: &mut App, player: Entity, urn: &EmoteUrn) {
    let mut request = crate::animate::ActiveEmote::default();
    request.urn = urn.clone();
    request.restart = true;
    app.world_mut().entity_mut(player).insert(request);
}

/// The wrappers under the player, and their visibility.
fn prop_wrappers(world: &mut World, player: Entity) -> Vec<(Entity, Visibility)> {
    world
        .query::<(Entity, &Visibility, &ChildOf)>()
        .iter(world)
        .filter(|(_, _, parent)| parent.parent() == player)
        .map(|(wrapper, visibility, _)| (wrapper, *visibility))
        .collect()
}

/// The wrappers of the props that play a clip.
fn playing_props(world: &mut World, body: Entity) -> Vec<Entity> {
    world
        .query::<(Entity, &AnimationPlayer, &ChildOf)>()
        .iter(world)
        .filter(|(entity, player, _)| *entity != body && player.playing_animations().count() > 0)
        .map(|(_, _, wrapper)| wrapper.parent())
        .collect()
}

/// Whether the body runs `urn`'s clip as its main animation.
fn body_plays(world: &World, body: Entity, urn: &EmoteUrn) -> bool {
    let node = world
        .get::<common::structs::Clips>(body)
        .and_then(|clips| clips.named.get(urn.as_str()))
        .map(|(node, _)| *node);
    let main = world
        .get::<AnimationTransitions>(body)
        .and_then(AnimationTransitions::get_main_animation);
    node.is_some() && main == node
}

/// The player playing a walk clip that a scene asks for with `request`'s loop, speed, transition
/// time and seek, after the frame it is asked for; and its body.
fn play_scene_walk(request: common::structs::SceneDrivenAnimationRequest) -> (App, Entity, Entity) {
    let walk = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:4").unwrap();
    let case = format!("{request:?}");
    let (mut app, player, body) = app_with_emote_player();
    // `animate` runs before the play systems, as in the plugin
    app.add_event::<common::structs::EmoteLifecycleEvent>()
        .add_systems(PreUpdate, animate::animate);
    let world = app.world_mut();
    let gltf = plain_emote_gltf(world);
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    register_test_emote_gltf(world, walk.as_str(), gltf);
    world
        .entity_mut(player)
        .insert(common::structs::AvatarDynamicState::default());
    // the avatar's animation state is set up
    app.update();

    app.world_mut()
        .entity_mut(player)
        .insert(common::structs::SceneDrivenAnim {
            active: Some(common::structs::SceneDrivenAnimationRequest {
                src: "assets/walk.glb".to_owned(),
                urn: walk.as_str().to_owned(),
                ..request
            }),
        });
    app.update();
    assert!(
        body_plays(app.world(), body, &walk),
        "{case}: the clip plays"
    );
    (app, player, body)
}

/// a scene animation that is not idle ends the player's emote, and holds one asked for over it
/// until the scene's animation is idle again. It is how the movement scene ends an emote for a
/// walk or for a move the engine makes itself, and lets the next one play on arrival.
#[test]
fn a_scene_animation_that_is_not_idle_ends_an_emote_and_holds_the_next() {
    use animate::ActiveEmoteSource::{SceneMovementAnim, TriggeredEmote};
    use common::structs::{EmoteCommand, EmoteMask, SceneDrivenAnim};

    let (mut app, player, body) = play_scene_walk(common::structs::SceneDrivenAnimationRequest {
        r#loop: true,
        speed: 1.0,
        transition_seconds: 0.2,
        idle: true,
        ..Default::default()
    });
    let wave = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:5").unwrap();
    let world = app.world_mut();
    let gltf = plain_emote_gltf(world);
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    register_test_emote_gltf(world, wave.as_str(), gltf);

    let source = |app: &App| {
        app.world()
            .get::<animate::ActiveEmote>(player)
            .unwrap()
            .source()
    };
    let trigger = |app: &mut App, timestamp: i64| {
        app.world_mut().entity_mut(player).insert(EmoteCommand {
            urn: wave.as_str().to_owned(),
            timestamp,
            r#loop: true,
            mask: EmoteMask::FullBody,
        });
    };
    let scene_idle = |app: &mut App, idle: bool| {
        let mut animation = app.world_mut().get_mut::<SceneDrivenAnim>(player).unwrap();
        animation.active.as_mut().unwrap().idle = idle;
    };
    let run = |app: &mut App, frames: usize| {
        for _ in 0..frames {
            app.update();
        }
    };

    // over the scene's idle animation an emote plays
    trigger(&mut app, 1);
    run(&mut app, 2);
    assert_eq!(source(&app), TriggeredEmote);
    assert!(body_plays(app.world(), body, &wave));

    // the scene's animation is no longer idle: the emote ends, and stays ended
    scene_idle(&mut app, false);
    app.update();
    assert_eq!(source(&app), SceneMovementAnim);
    run(&mut app, 3);
    assert_eq!(source(&app), SceneMovementAnim);

    // an emote asked for now waits
    trigger(&mut app, 2);
    run(&mut app, 3);
    assert_eq!(source(&app), SceneMovementAnim);

    // and plays once the scene's animation is idle again
    scene_idle(&mut app, true);
    run(&mut app, 2);
    assert_eq!(source(&app), TriggeredEmote);
    app.update();
    assert!(body_plays(app.world(), body, &wave));
}

/// a triggered emote ends on motion for the local player alone. A scene's avatar keeps the emote
/// its scene triggered while the scene moves it, as when it is parented to a moving player, and a
/// remote player's avatar keeps its emote until the stop arrives.
#[test]
fn only_the_local_players_emote_ends_when_the_avatar_moves() {
    use animate::ActiveEmoteSource::{TriggeredEmote, VelocitySelected};
    use common::structs::{
        AvatarDynamicState, EmoteCommand, EmoteLifecycleEvent, EmoteMask, ForeignAvatar,
    };

    let mut app = App::new();
    app.init_resource::<Time>()
        .add_event::<EmoteLifecycleEvent>();
    let world = app.world_mut();
    let mut emoting_avatar = || {
        world
            .spawn((
                GlobalTransform::default(),
                AvatarDynamicState::default(),
                EmoteCommand {
                    urn: "urn:decentraland:off-chain:scene-emote:scene-emote-false".to_owned(),
                    timestamp: 1,
                    r#loop: false,
                    mask: EmoteMask::FullBody,
                },
            ))
            .id()
    };
    let scene_avatar = emoting_avatar();
    let remote = emoting_avatar();
    let player = emoting_avatar();
    world.entity_mut(remote).insert(ForeignAvatar);
    world.entity_mut(player).insert(PrimaryUser::default());

    let run = |app: &mut App, frames: usize| {
        for _ in 0..frames {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(100));
            app.world_mut().run_system_once(animate::animate).unwrap();
        }
    };
    let source = |app: &App, avatar: Entity| {
        app.world()
            .get::<animate::ActiveEmote>(avatar)
            .unwrap()
            .source()
    };

    // the emote state is set up, the emote is taken and it plays a frame at rest
    run(&mut app, 3);
    for avatar in [scene_avatar, remote, player] {
        assert_eq!(source(&app, avatar), TriggeredEmote);
    }

    for avatar in [scene_avatar, remote, player] {
        app.world_mut()
            .get_mut::<AvatarDynamicState>(avatar)
            .unwrap()
            .velocity = Vec3::new(3.0, 0.0, 0.0);
    }
    run(&mut app, 5);
    assert_eq!(source(&app, scene_avatar), TriggeredEmote);
    assert_eq!(source(&app, remote), TriggeredEmote);
    assert_eq!(source(&app, player), VelocitySelected);
}

/// a scene animation whose transition time no `Duration` holds plays with a usable one: the
/// default for NaN, an infinite one or one too long to hold, a cut for a negative one; a long one
/// is kept
#[test]
fn a_scene_animation_with_an_unusable_transition_time_plays_with_a_usable_one() {
    for (asked, expected) in [
        (f32::NAN, 0.2),
        (-1.0, 0.0),
        (f32::NEG_INFINITY, 0.0),
        (f32::INFINITY, 0.2),
        (f32::MAX, 0.2),
        (30.0, 30.0),
    ] {
        let (app, player, _) = play_scene_walk(common::structs::SceneDrivenAnimationRequest {
            r#loop: true,
            speed: 1.0,
            transition_seconds: asked,
            ..Default::default()
        });

        let active = app.world().get::<animate::ActiveEmote>(player).unwrap();
        assert_eq!(active.transition_seconds(), expected, "{asked}");
    }
}

/// a scene animation asked for at a NaN speed plays at 1, and a NaN or negative seek starts it
/// from the top: the avatar moves, and the scene reads a speed and a playback time back
#[test]
fn a_scene_animation_with_a_nan_speed_or_seek_plays_from_a_usable_one() {
    for (speed, seek) in [(f32::NAN, None), (1.0, Some(f32::NAN)), (1.0, Some(-1.0))] {
        let (app, _, body) = play_scene_walk(common::structs::SceneDrivenAnimationRequest {
            r#loop: true,
            speed,
            transition_seconds: 0.2,
            seek,
            ..Default::default()
        });

        let world = app.world();
        let case = format!("speed {speed}, seek {seek:?}");
        let feedback = world
            .resource::<common::structs::SceneDrivenAnimationFeedback>()
            .state
            .clone()
            .expect("the scene reads its animation back");
        assert_eq!(
            (feedback.speed, feedback.playback_time),
            (1.0, 0.0),
            "{case}: the scene reads"
        );
        let player = world.get::<AnimationPlayer>(body).unwrap();
        let (_, animation) = player.playing_animations().next().unwrap();
        assert_eq!(
            (animation.speed(), animation.seek_time()),
            (1.0, 0.0),
            "{case}: the body plays"
        );
    }
}

/// a prop playing under the avatar is not searched for the avatar's bones: a body rebuilt while
/// the prop plays (an outfit change), after the prop under the avatar, has its own bones taken by
/// the IK rigs, not the prop's armature
#[test]
fn the_ik_rigs_take_the_bodys_bones_with_a_prop_under_the_avatar() {
    let (mut app, player, body) = app_with_emote_player();
    let world = app.world_mut();
    let glide = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:2").unwrap();
    let gltf = prop_emote_gltf(world, "Glide_Avatar");
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    register_test_emote_gltf(world, glide.as_str(), gltf);
    request_emote(&mut app, player, &glide);
    for _ in 0..3 {
        app.update();
    }
    let props = playing_props(app.world_mut(), body);
    assert_eq!(props.len(), 1, "the prop plays");

    // the prop's armature has the bones the IK rigs look for, as an emote GLB's does
    let world = app.world_mut();
    let prop = props[0];
    for name in [
        "Avatar_LeftUpLeg",
        "Avatar_LeftLeg",
        "Avatar_LeftFoot",
        "Avatar_RightUpLeg",
        "Avatar_RightLeg",
        "Avatar_RightFoot",
        "Avatar_RightArm",
        "Avatar_RightForeArm",
        "Avatar_RightHand",
    ] {
        world.spawn((Name::new(name), Transform::default(), ChildOf(prop)));
    }
    // the rebuilt body's armature, after the prop
    let bone = |world: &mut World, name: &str| {
        world
            .spawn((
                Name::new(name.to_owned()),
                Transform::default(),
                GlobalTransform::default(),
                ChildOf(player),
            ))
            .id()
    };
    let hips = bone(world, "Avatar_Hips");
    let legs = [
        "Avatar_LeftUpLeg",
        "Avatar_LeftLeg",
        "Avatar_LeftFoot",
        "Avatar_RightUpLeg",
        "Avatar_RightLeg",
        "Avatar_RightFoot",
    ]
    .map(|name| bone(world, name));
    let arm = ["Avatar_RightArm", "Avatar_RightForeArm", "Avatar_RightHand"]
        .map(|name| bone(world, name));

    world
        .run_system_once(crate::point_at_ik::cache_point_at_rig)
        .unwrap();
    let rig = world
        .get::<crate::point_at_ik::PointAtIkRig>(player)
        .expect("the point-at rig");
    assert_eq!([rig.upper, rig.lower, rig.hand], arm, "the body's arm");

    #[cfg(feature = "explorer")]
    {
        world.init_resource::<crate::foot_ik::FootIkConfig>();
        world
            .run_system_once(crate::foot_ik::cache_foot_ik_rig)
            .unwrap();
        let rig = world
            .get::<crate::foot_ik::FootIkRig>(player)
            .expect("the foot rig");
        assert_eq!(
            (
                rig.hips,
                [
                    rig.left.upper,
                    rig.left.lower,
                    rig.left.foot,
                    rig.right.upper,
                    rig.right.lower,
                    rig.right.foot
                ]
            ),
            (hips, legs),
            "the body's hips and legs"
        );
    }
    // the foot rig is part of the explorer feature; without it only the arm is checked
    #[cfg(not(feature = "explorer"))]
    let _ = (hips, legs);
}

/// Register `urn` as an emote whose clip waits for its sound, which is still loading, with a prop
/// when `prop`; the sound, to load later.
fn register_emote_held_for_its_sound(
    world: &mut World,
    urn: &EmoteUrn,
    prop: bool,
) -> Handle<bevy_kira_audio::AudioSource> {
    let mut gltf = prop_emote_gltf(world, "Held_Avatar");
    if !prop {
        // a GLB without meshes has no prop
        gltf.meshes.clear();
    }
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    let sound = world
        .resource::<Assets<bevy_kira_audio::AudioSource>>()
        .reserve_handle();
    let emote = Emote {
        gltf,
        default_repeat: false,
        sound: vec![(0.0, vec![sound.clone()])],
    };
    register_test_emote_repr(world, urn.as_str(), emote);
    sound
}

/// The player playing an emote with a prop until its prop shows, then asked for `held`, an emote
/// whose prop waits for its clip's sound, for a few frames; the prop shown, the prop that waits,
/// and the sound it waits for.
fn show_a_prop_then_hold_one(
    app: &mut App,
    player: Entity,
    body: Entity,
    held: &EmoteUrn,
) -> (Entity, Entity, Handle<bevy_kira_audio::AudioSource>) {
    let world = app.world_mut();
    let wave = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:2").unwrap();
    let gltf = prop_emote_gltf(world, "Wave_Avatar");
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    register_test_emote_gltf(world, wave.as_str(), gltf);
    let sound = register_emote_held_for_its_sound(world, held, true);

    request_emote(app, player, &wave);
    for _ in 0..3 {
        app.update();
    }
    let wave_prop = playing_props(app.world_mut(), body)[0];

    request_emote(app, player, held);
    for _ in 0..3 {
        app.update();
    }
    let world = app.world_mut();
    assert!(
        !body_plays(world, body, held),
        "the clip waits for its sound"
    );
    let (held_prop, visibility) = prop_wrappers(world, player)
        .into_iter()
        .find(|(wrapper, _)| *wrapper != wave_prop && *wrapper != body)
        .expect("the prop is up");
    assert_eq!(
        visibility,
        Visibility::Hidden,
        "the prop waits for its clip"
    );
    assert!(
        world.get_entity(wave_prop).is_ok(),
        "the prop of the clip before stays while this one waits"
    );
    (wave_prop, held_prop, sound)
}

/// a prop whose clip waits for its sound stays hidden until the clip starts, and the prop of the
/// clip before it goes when it does
#[test]
fn a_prop_shows_on_the_frame_its_clip_starts() {
    let (mut app, player, body) = app_with_emote_player();
    let dance = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:3").unwrap();
    let (wave_prop, dance_prop, sound) = show_a_prop_then_hold_one(&mut app, player, body, &dance);

    app.world_mut()
        .resource_mut::<Assets<bevy_kira_audio::AudioSource>>()
        .insert(sound.id(), silent_sound());
    app.update();

    let world = app.world_mut();
    assert!(body_plays(world, body, &dance), "the clip starts");
    assert_eq!(
        world.get::<Visibility>(dance_prop),
        Some(&Visibility::Inherited),
        "the prop shows with its clip"
    );
    assert!(
        world.get_entity(wave_prop).is_err(),
        "the prop of the clip before goes"
    );
}

/// A switch, while a prop waits for its clip's sound, to `next`, itself waiting for its own sound
/// and with a prop when `prop`: the prop shown before stays and the one that waited goes; once
/// `next` starts, only its own prop, if any, is up.
fn switch_while_a_prop_waits(prop: bool) {
    let (mut app, player, body) = app_with_emote_player();
    let dance = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:3").unwrap();
    let (wave_prop, dance_prop, _) = show_a_prop_then_hold_one(&mut app, player, body, &dance);
    let next = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:4").unwrap();
    let sound = register_emote_held_for_its_sound(app.world_mut(), &next, prop);

    request_emote(&mut app, player, &next);
    for _ in 0..3 {
        app.update();
    }
    let world = app.world_mut();
    assert!(
        !body_plays(world, body, &next),
        "the clip waits for its sound"
    );
    assert_eq!(
        world.get::<Visibility>(wave_prop),
        Some(&Visibility::Inherited),
        "the prop shown before stays while the next clip waits"
    );
    assert!(
        world.get_entity(dance_prop).is_err(),
        "the prop that waited goes"
    );

    world
        .resource_mut::<Assets<bevy_kira_audio::AudioSource>>()
        .insert(sound.id(), silent_sound());
    app.update();

    let world = app.world_mut();
    assert!(body_plays(world, body, &next), "the clip starts");
    let visibilities: Vec<Visibility> = prop_wrappers(world, player)
        .into_iter()
        .filter(|(wrapper, _)| *wrapper != body)
        .map(|(_, visibility)| visibility)
        .collect();
    let expected = if prop {
        vec![Visibility::Inherited]
    } else {
        Vec::new()
    };
    assert_eq!(visibilities, expected, "only the next clip's prop is up");
}

/// a third emote with a prop asked for while a prop waits for its clip's sound: the prop shown
/// before stays until the third emote's prop shows, and the prop that waited goes at once
#[test]
fn a_switch_to_another_prop_while_a_prop_waits_keeps_the_prop_shown_before() {
    switch_while_a_prop_waits(true);
}

/// a clip without a prop, as an idle, asked for while a prop waits for its clip's sound: the prop
/// shown before stays until that clip starts, and the prop that waited goes at once
#[test]
fn a_switch_to_a_clip_without_a_prop_while_a_prop_waits_keeps_the_prop_shown_before() {
    switch_while_a_prop_waits(false);
}
