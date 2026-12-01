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
    let mut app = App::new();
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
    let mut app = app_with_render_avatar();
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
const TEST_BODY_SHAPE: &str = "urn:decentraland:off-chain:base-avatars:basemale";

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
fn register_test_emote_gltf(world: &mut World, urn: &str, gltf: Handle<Gltf>) {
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
        bodies: HashSet::from([base_wearables::default_bodyshape_urn()]),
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
        bodies: HashSet::from([body.clone()]),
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
        bodies: HashSet::from([body.clone(), default.clone()]),
        ..Default::default()
    };
    assert_eq!(AvatarLoadFailures::body(Some(&failures), body), None);
    // the default body failing alone ends the fallback too
    let failures = AvatarLoadFailures {
        bodies: HashSet::from([default.clone()]),
        ..Default::default()
    };
    assert_eq!(AvatarLoadFailures::body(Some(&failures), default), None);
}

#[test]
fn only_the_wearables_that_failed_are_left_out() {
    let hat = urn("urn:decentraland:off-chain:base-avatars:cap");
    let shirt = urn("urn:decentraland:off-chain:base-avatars:f_sweater");
    let failures = AvatarLoadFailures {
        wearables: HashSet::from([hat.clone()]),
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
    let mut app = app_with_avatar_scenes();
    // the scene spawner fails an instance whose component types are not registered
    app.register_type::<Mesh3d>()
        .register_type::<bevy::render::view::VisibilityClass>();
    let coloured_mesh = |app: &mut App| {
        app.world_mut().resource_mut::<Assets<Mesh>>().add(
            Mesh::new(
                bevy::render::mesh::PrimitiveTopology::TriangleList,
                RenderAssetUsages::MAIN_WORLD,
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; 3])
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; 3])
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.0f32, 0.0, 0.0, 1.0]; 3]),
        )
    };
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
        scene.spawn((
            Name::new("Avatar_Hips"),
            Transform::default(),
            Visibility::default(),
            ChildOf(armature),
        ));
        scene.spawn((Name::new(name), Mesh3d(mesh.clone()), ChildOf(armature)));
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
    register_test_body_model(app.world_mut(), body.clone(), body_gltf, body_uses_them);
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
                                use_vertex_color: wearable_uses_them,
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

    let meshes = app.world().resource::<Assets<Mesh>>();
    [&body_mesh, &hat_mesh, &bystander_mesh].map(|handle| {
        let mesh = meshes.get(handle).unwrap();
        assert!(mesh.contains_attribute(Mesh::ATTRIBUTE_POSITION));
        assert!(mesh.contains_attribute(Mesh::ATTRIBUTE_UV_0));
        mesh.contains_attribute(Mesh::ATTRIBUTE_COLOR)
    })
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
                bodies: HashSet::from_iter([body.clone(), base_wearables::default_bodyshape_urn()]),
                ..Default::default()
            },
        ))
        .id();

    world.run_system_once(update_render_avatar).unwrap();

    let reports: Vec<_> = world
        .resource_mut::<Events<AvatarLoadReport>>()
        .drain()
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].owner, owner);
    assert_eq!(reports[0].body_shape, body.as_str());
    assert_eq!(reports[0].state, LoadingState::FinishedWithError);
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
            failed: vec![
                format!("{:?}", image(2).id()),
                format!("{:?}", image(3).id())
            ],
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

    assert!(world.resource::<Events<AvatarLoadReport>>().is_empty());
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

fn gltf_with_scene(default_scene: Option<Handle<Scene>>) -> Gltf {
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
    let mut app = app_with_emote_downloads();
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
        .init_resource::<crate::processing_timing::AvatarProcessingRun>();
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
            .all(|report| report.state != LoadingState::FinishedWithError),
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
            .all(|report| report.state != LoadingState::FinishedWithError),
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
            .filter(|report| report.state == LoadingState::FinishedWithError)
            .collect();
        assert_eq!(errors.len(), 1, "{failure:?}");
        assert_eq!(errors[0].owner, owner);
        assert_eq!(errors[0].body_shape, requested.as_str());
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
            .all(|report| report.state != LoadingState::FinishedWithError));
        assert!(reports.iter().any(|report| report.owner == owner
            && report.body_shape == default_body.as_str()
            && report.state == LoadingState::Finished));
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

#[test]
fn a_hidden_players_avatar_takes_no_max_avatars_slot() {
    let mut app = App::new();
    app.init_resource::<AppConfig>();
    app.world_mut().resource_mut::<AppConfig>().max_avatars = 1;
    app.init_resource::<SessionGraphics>();
    let world = app.world_mut();
    world.spawn((PrimaryUser::default(), GlobalTransform::default()));
    // a built avatar at `distance` from the player, under a player root shown or hidden
    let mut avatar = |distance: f32, shown: InheritedVisibility| {
        let root = world.spawn(shown).id();
        world
            .spawn((
                AvatarProcessed,
                GlobalTransform::from_translation(Vec3::X * distance),
                Visibility::Inherited,
                ChildOf(root),
            ))
            .id()
    };
    // the nearest is hidden for another reason, such as a block
    let blocked = avatar(1.0, InheritedVisibility::HIDDEN);
    let near = avatar(2.0, InheritedVisibility::VISIBLE);
    let far = avatar(3.0, InheritedVisibility::VISIBLE);

    world.run_system_once(set_avatar_visibility).unwrap();

    let visibility = |entity| *world.get::<Visibility>(entity).unwrap();
    assert_eq!(
        visibility(near),
        Visibility::Inherited,
        "the one slot is its"
    );
    assert_eq!(visibility(far), Visibility::Hidden);
    assert_eq!(
        visibility(blocked),
        Visibility::Inherited,
        "the cap leaves it alone: its player hides it"
    );
}

fn render_definition(avatar_outline: bool, disable_dither: bool) -> AvatarRenderDefinition {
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

/// An emote GLB that carries a prop, as the loader gives it: the avatar's clip named
/// `avatar_clip`, the prop's clip, and a default scene with the prop's animation player at a root
/// and the avatar's armature beside it.
#[cfg(feature = "explorer")]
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

/// A sound with nothing in it, loaded.
#[cfg(feature = "explorer")]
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

/// The scene the prop tests' player is in.
#[cfg(feature = "explorer")]
const PROP_SCENE: &str = "bafyscene";

/// Another scene the prop tests' player can be in.
#[cfg(feature = "explorer")]
const OTHER_SCENE: &str = "bafyother";

/// The emote of `PROP_SCENE`'s file with content hash `content`.
#[cfg(feature = "explorer")]
fn prop_scene_emote(content: &str) -> EmoteUrn {
    EmoteUrn::new(&format!(
        "urn:decentraland:off-chain:scene-emote:{PROP_SCENE}-{content}-false"
    ))
    .unwrap()
}

/// `PROP_SCENE` preloading (`AssetLoad`) its file with content hash `content`, as `gltf`.
#[cfg(feature = "explorer")]
fn preload_prop(world: &mut World, content: &str, gltf: Handle<Gltf>) -> Entity {
    use scene_runner::asset_preload::plugin::PreloadedGltf;

    world
        .spawn(PreloadedGltf {
            scene_hash: PROP_SCENE.to_owned(),
            content_hash: content.to_owned(),
            handle: gltf,
        })
        .id()
}

/// Put the player in `PROP_SCENE`, a portable experience (so in it wherever it is), or take it
/// out.
#[cfg(feature = "explorer")]
fn set_in_prop_scene(world: &mut World, inside: bool) {
    set_in_scene(world, PROP_SCENE, inside);
}

/// Put the player in the portable experience `hash` (so in it wherever it is), or take it out.
#[cfg(feature = "explorer")]
fn set_in_scene(world: &mut World, hash: &str, inside: bool) {
    use scene_runner::initialize_scene::{PortableScenes, PortableSource};

    let mut portables = world.resource_mut::<PortableScenes>();
    if inside {
        let source = PortableSource::new(hash.to_owned(), None, None, false);
        portables.insert(hash.to_owned(), source);
    } else {
        portables.remove(hash);
    }
}

/// A live scene `hash`, the player not in it yet.
#[cfg(feature = "explorer")]
fn spawn_live_scene(world: &mut World, hash: &str) -> Entity {
    use dcl_types::SceneId;
    use scene_runner::initialize_scene::LiveScenes;

    let scene = world.spawn_empty().id();
    let context = RendererSceneContext::new(
        SceneId(scene),
        hash.to_owned(),
        String::new(),
        true,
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
    world.entity_mut(scene).insert(context);
    world
        .resource_mut::<LiveScenes>()
        .scenes
        .insert(hash.to_owned(), scene);
    scene
}

/// The play systems.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct Play;

/// The play systems in their frame order, and the player with a body animation player and no
/// emote yet.
fn app_with_emote_player() -> (App, Entity, Entity) {
    let mut app = app_with_avatar_scenes();
    app.init_asset::<AnimationClip>()
        .init_asset::<bevy_kira_audio::AudioSource>()
        .init_resource::<common::structs::SceneDrivenAnimationFeedback>()
        .register_type::<AnimationPlayer>()
        .add_systems(Update, animate::play_systems().in_set(Play));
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

/// `app_with_emote_player` with the player's prop copies kept after the play, as the explorer
/// does, and the player in `PROP_SCENE`.
#[cfg(feature = "explorer")]
fn app_with_prop_emote_player() -> (App, Entity, Entity) {
    use scene_runner::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

    let (mut app, player, body) = app_with_emote_player();
    app.init_resource::<LiveScenes>()
        .init_resource::<PortableScenes>()
        .init_resource::<ScenePointers>()
        .add_systems(Update, animate::keep_preloaded_props.after(Play));
    let world = app.world_mut();
    spawn_live_scene(world, PROP_SCENE);
    set_in_prop_scene(world, true);
    (app, player, body)
}

/// The player's scene preloads `gltf` as its file `content`, and has been up a while.
#[cfg(feature = "explorer")]
fn preloaded_and_up(app: &mut App, content: &str, gltf: Gltf) -> Entity {
    let world = app.world_mut();
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    let preload = preload_prop(world, content, gltf);
    for _ in 0..3 {
        app.update();
    }
    preload
}

/// Ask the player for `urn` from the top on the next frame.
#[cfg(feature = "explorer")]
fn request_emote(app: &mut App, player: Entity, urn: &EmoteUrn) {
    let mut request = crate::animate::ActiveEmote::default();
    request.urn = urn.clone();
    request.restart = true;
    app.world_mut().entity_mut(player).insert(request);
}

/// The prop wrappers under the player, and their visibility.
#[cfg(feature = "explorer")]
fn prop_wrappers(world: &mut World, player: Entity) -> Vec<(Entity, Visibility)> {
    world
        .query::<(Entity, &Visibility, &ChildOf)>()
        .iter(world)
        .filter(|(_, _, parent)| parent.parent() == player)
        .map(|(wrapper, visibility, _)| (wrapper, *visibility))
        .collect()
}

/// The player's hidden prop copies: the hidden wrappers that go with it, under it or not.
#[cfg(feature = "explorer")]
fn copy_wrappers(world: &mut World, player: Entity) -> Vec<Entity> {
    world
        .query::<(
            Entity,
            &Visibility,
            Option<&ChildOf>,
            Option<&common::util::DespawnWith>,
        )>()
        .iter(world)
        .filter(|(_, visibility, parent, with)| {
            **visibility == Visibility::Hidden
                && (parent.is_some_and(|parent| parent.parent() == player)
                    || with.is_some_and(|with| with.0 == player))
        })
        .map(|(wrapper, ..)| wrapper)
        .collect()
}

/// How many hidden prop copies the player has.
#[cfg(feature = "explorer")]
fn hidden_copies(world: &mut World, player: Entity) -> usize {
    copy_wrappers(world, player).len()
}

/// `PROP_SCENE` preloading a loaded emote GLB with a prop as each of its files `contents`.
#[cfg(feature = "explorer")]
fn preload_props(world: &mut World, contents: impl IntoIterator<Item = String>) {
    for content in contents {
        let gltf = prop_emote_gltf(world, "Glide_Avatar");
        let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
        preload_prop(world, &content, gltf);
    }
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

/// The wrappers of the props that play a clip, and their visibility.
#[cfg(feature = "explorer")]
fn playing_props(world: &mut World, body: Entity) -> Vec<(Entity, Visibility)> {
    let wrappers: Vec<Entity> = world
        .query::<(Entity, &AnimationPlayer, &ChildOf)>()
        .iter(world)
        .filter(|(entity, player, _)| *entity != body && player.playing_animations().count() > 0)
        .map(|(_, _, wrapper)| wrapper.parent())
        .collect();
    wrappers
        .into_iter()
        .map(|wrapper| (wrapper, *world.get::<Visibility>(wrapper).unwrap()))
        .collect()
}

/// On this frame the body runs `urn`'s clip, and one prop plays its clip and shows.
#[cfg(feature = "explorer")]
fn assert_starts_with_its_prop(world: &mut World, body: Entity, urn: &EmoteUrn) {
    assert!(
        body_plays(world, body, urn),
        "the body plays the clip on the frame it is asked for"
    );
    let props = playing_props(world, body);
    assert_eq!(props.len(), 1, "the prop plays its clip with the body");
    assert_eq!(
        props[0].1,
        Visibility::Inherited,
        "the prop shows with the body"
    );
}

/// a clip with a prop whose GLB the player's scene preloaded starts on the frame it is asked
/// for, the body, the prop's clip and the prop's visibility together, as a clip without a prop
/// does
#[cfg(feature = "explorer")]
#[test]
fn a_preloaded_prop_clip_starts_with_its_prop_on_the_frame_it_is_asked_for() {
    let (mut app, player, body) = app_with_prop_emote_player();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);

    let urn = prop_scene_emote("glider");
    request_emote(&mut app, player, &urn);
    app.update();

    assert_starts_with_its_prop(app.world_mut(), body, &urn);
}

/// a preloaded GLB with no clip named for the avatar plays its first clip, and starts with its
/// prop on the frame it is asked for too
#[cfg(feature = "explorer")]
#[test]
fn a_preloaded_prop_clip_named_otherwise_starts_on_the_frame_it_is_asked_for() {
    let (mut app, player, body) = app_with_prop_emote_player();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide");
    preloaded_and_up(&mut app, "glider", gltf);

    let urn = prop_scene_emote("glider");
    request_emote(&mut app, player, &urn);
    app.update();

    assert_starts_with_its_prop(app.world_mut(), body, &urn);
}

/// a scene emote that resolved before its scene preloaded the GLB plays the GLB it loaded by
/// content hash, and still takes the preloaded prop, its sound firing with it
#[cfg(feature = "explorer")]
#[test]
fn a_scene_emote_resolved_before_its_preload_takes_the_preloaded_prop() {
    let (mut app, player, body) = app_with_prop_emote_player();
    let urn = prop_scene_emote("glider");
    let world = app.world_mut();
    let by_hash = prop_emote_gltf(world, "Glide_Avatar");
    let by_hash = world.resource_mut::<Assets<Gltf>>().add(by_hash);
    let sound = world
        .resource_mut::<Assets<bevy_kira_audio::AudioSource>>()
        .add(silent_sound());
    register_test_emote_repr(
        world,
        urn.as_str(),
        Emote {
            gltf: by_hash,
            default_repeat: false,
            sound: vec![(0.0, vec![sound])],
        },
    );
    let preloaded = prop_emote_gltf(world, "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", preloaded);

    request_emote(&mut app, player, &urn);
    app.update();

    let world = app.world_mut();
    assert_starts_with_its_prop(world, body, &urn);
    assert_eq!(
        world
            .query::<&common::structs::AudioEmitter>()
            .iter(world)
            .count(),
        1,
        "its sound fires with it"
    );
}

/// the player has a new copy on the frame a clip takes one, so the clip asked for again two
/// frames later, after another, also starts with its prop on the frame it is asked for
#[cfg(feature = "explorer")]
#[test]
fn the_next_request_of_a_preloaded_prop_clip_starts_on_its_frame_too() {
    let (mut app, player, body) = app_with_prop_emote_player();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    let gltf = plain_emote_gltf(app.world_mut());
    preloaded_and_up(&mut app, "walk", gltf);
    let glide = prop_scene_emote("glider");

    request_emote(&mut app, player, &glide);
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &glide);
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        1,
        "the next copy is made on the frame the clip took one"
    );

    request_emote(&mut app, player, &prop_scene_emote("walk"));
    app.update();
    request_emote(&mut app, player, &glide);
    app.update();

    assert_starts_with_its_prop(app.world_mut(), body, &glide);
}

/// the player keeps a copy only while it is in the scene that preloads the GLB, or left it a moment
/// ago; the copy is made once the GLB loads, and goes with the preload
#[cfg(feature = "explorer")]
#[test]
fn the_hidden_prop_copy_follows_the_preload_and_the_players_scene() {
    use bevy::time::TimeUpdateStrategy;

    let (mut app, player, _) = app_with_prop_emote_player();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
        200,
    )));
    spawn_live_scene(app.world_mut(), OTHER_SCENE);
    set_in_scene(app.world_mut(), OTHER_SCENE, true);
    // the scene preloads the GLB while it still loads
    let handle = app.world().resource::<Assets<Gltf>>().reserve_handle();
    let preload = preload_prop(app.world_mut(), "glider", handle.clone());
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        0,
        "nothing to copy yet"
    );

    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    app.world_mut()
        .resource_mut::<Assets<Gltf>>()
        .insert(handle.id(), gltf);
    for _ in 0..2 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        1,
        "made once it loads"
    );

    set_in_prop_scene(app.world_mut(), false);
    for _ in 0..30 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        0,
        "gone a while after the player leaves the scene"
    );

    set_in_prop_scene(app.world_mut(), true);
    app.update();
    assert_eq!(hidden_copies(app.world_mut(), player), 1, "back with it");

    app.world_mut().despawn(preload);
    app.update();
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        0,
        "gone with the preload"
    );
}

/// the copies go once the avatar is no longer the player: it lost `PrimaryUser`, or its
/// animation player
#[cfg(feature = "explorer")]
#[test]
fn the_hidden_prop_copies_go_when_the_avatar_is_no_longer_the_player() {
    #[derive(Debug)]
    enum Lost {
        PrimaryUser,
        AvatarAnimPlayer,
    }

    for lost in [Lost::PrimaryUser, Lost::AvatarAnimPlayer] {
        let (mut app, player, _) = app_with_prop_emote_player();
        let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
        preloaded_and_up(&mut app, "glider", gltf);
        assert_eq!(hidden_copies(app.world_mut(), player), 1, "{lost:?}");

        let mut avatar = app.world_mut().entity_mut(player);
        match lost {
            Lost::PrimaryUser => avatar.remove::<PrimaryUser>(),
            Lost::AvatarAnimPlayer => avatar.remove::<AvatarAnimPlayer>(),
        };
        app.update();

        assert_eq!(hidden_copies(app.world_mut(), player), 0, "{lost:?}");
    }
}

/// the copies go with the player when it is despawned (`DespawnWith`), and their props with them
#[cfg(feature = "explorer")]
#[test]
fn the_hidden_prop_copies_go_when_the_player_is_despawned() {
    let (mut app, player, _) = app_with_prop_emote_player();
    // the explorer's `despawn_with`, the only system of the plugin
    common::util::UtilsPlugin.build(&mut app);
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    let copies = copy_wrappers(app.world_mut(), player);
    assert_eq!(copies.len(), 1);

    app.world_mut().despawn(player);
    app.update();

    let world = app.world_mut();
    assert!(
        copies.iter().all(|copy| world.get_entity(*copy).is_err()),
        "the copies go"
    );
    let props = world
        .query::<&Name>()
        .iter(world)
        .filter(|name| name.as_str() == "Glider")
        .count();
    assert_eq!(props, 0, "and their props");
}

/// an avatar that becomes the player later gets the copies then, and its clip with a prop starts
/// on the frame it is asked for
#[cfg(feature = "explorer")]
#[test]
fn an_avatar_that_becomes_the_player_gets_the_prop_copies() {
    let (mut app, player, body) = app_with_prop_emote_player();
    app.world_mut().entity_mut(player).remove::<PrimaryUser>();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    assert_eq!(hidden_copies(app.world_mut(), player), 0, "not the player");

    app.world_mut()
        .entity_mut(player)
        .insert(PrimaryUser::default());
    for _ in 0..2 {
        app.update();
    }
    assert_eq!(hidden_copies(app.world_mut(), player), 1, "the player");

    let urn = prop_scene_emote("glider");
    request_emote(&mut app, player, &urn);
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &urn);
}

/// an upper-body clip takes the player's copy too, and starts with its prop on the frame it is
/// asked for
#[cfg(feature = "explorer")]
#[test]
fn an_upper_body_clip_takes_the_preloaded_prop() {
    let (mut app, player, body) = app_with_prop_emote_player();
    app.add_event::<common::structs::EmoteLifecycleEvent>()
        .add_systems(Update, animate::animate.before(Play));
    app.world_mut()
        .entity_mut(player)
        .insert(common::structs::AvatarDynamicState::default());
    let gltf = prop_emote_gltf(app.world_mut(), "Wave_Avatar");
    preloaded_and_up(&mut app, "wave", gltf);
    assert_eq!(hidden_copies(app.world_mut(), player), 1);

    let urn = prop_scene_emote("wave");
    app.world_mut().entity_mut(player).insert(EmoteCommand {
        urn: urn.as_str().to_owned(),
        timestamp: 1,
        r#loop: false,
        mask: EmoteMask::UpperBody,
    });
    app.update();

    let world = app.world_mut();
    let masked = world.get::<animate::MaskedEmote>(player).unwrap();
    assert_eq!(
        masked.active_request().map(|request| &request.urn),
        Some(&urn),
        "the upper body plays the clip"
    );
    let body_player = world.get::<AnimationPlayer>(body).unwrap();
    assert!(
        body_player.playing_animations().count() > 0,
        "the body runs the clip on the frame it is asked for"
    );
    let props = playing_props(world, body);
    assert_eq!(props.len(), 1, "the prop plays its clip with the body");
    assert_eq!(props[0].1, Visibility::Inherited, "the prop shows");
    assert_eq!(hidden_copies(world, player), 1, "and the next copy is made");
}

/// The player playing a walk clip that a scene asks for with `request`'s loop, speed, transition
/// time and seek, after the frame it is asked for; and its body.
fn play_scene_walk(request: common::structs::SceneDrivenAnimationRequest) -> (App, Entity, Entity) {
    let walk = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:4").unwrap();
    let case = format!("{request:?}");
    let (mut app, player, body) = app_with_emote_player();
    app.add_event::<common::structs::EmoteLifecycleEvent>()
        .add_systems(Update, animate::animate.before(Play));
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

/// a scene animation whose transition time no `Duration` holds plays with a usable one: the
/// default for NaN, an infinite one or one too long to hold, a cut for a negative one; a long one
/// is kept
#[test]
fn a_scene_animation_with_an_unusable_transition_time_plays_with_a_sane_one() {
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
fn a_scene_animation_with_a_nan_speed_or_seek_plays_from_a_sane_one() {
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

/// a scene's animated model that is no emote with a prop (no clip named for a prop: a door, a
/// character) gets no copy
#[cfg(feature = "explorer")]
#[test]
fn a_preloaded_gltf_without_a_prop_clip_gets_no_copy() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let mut door = prop_emote_gltf(app.world_mut(), "Door_Open");
    door.named_animations.remove("Glider_Prop");
    preloaded_and_up(&mut app, "door", door);
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);

    assert_eq!(hidden_copies(app.world_mut(), player), 1, "the glider only");
}

/// a scene that preloads more emote props than the cap (16) gets that many copies; the others
/// spawn when asked for
#[cfg(feature = "explorer")]
#[test]
fn a_scene_gets_at_most_sixteen_prop_copies() {
    let (mut app, player, _) = app_with_prop_emote_player();
    preload_props(
        app.world_mut(),
        (0..20).map(|prop| format!("glider{prop:02}")),
    );
    for _ in 0..10 {
        app.update();
    }

    assert_eq!(hidden_copies(app.world_mut(), player), 16);
}

/// the sixteen a scene keeps are its first by content hash, and a GLB still loading holds its
/// place: when one that sorts first loads late, the copies already made stay, so a clip asked for
/// on that frame still starts on it
#[cfg(feature = "explorer")]
#[test]
fn a_late_load_of_a_prop_that_sorts_first_leaves_the_copies_made() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let late = app.world().resource::<Assets<Gltf>>().reserve_handle();
    preload_prop(app.world_mut(), "glider00", late.clone());
    preload_props(
        app.world_mut(),
        (1..=16).map(|prop| format!("glider{prop:02}")),
    );
    for _ in 0..10 {
        app.update();
    }
    let made = copy_wrappers(app.world_mut(), player);

    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    app.world_mut()
        .resource_mut::<Assets<Gltf>>()
        .insert(late.id(), gltf);
    for _ in 0..2 {
        app.update();
    }

    let now = copy_wrappers(app.world_mut(), player);
    assert!(
        made.iter().all(|copy| now.contains(copy)),
        "the copies made stay: {made:?}, now {now:?}"
    );
    assert_eq!(
        (made.len(), now.len()),
        (15, 16),
        "the late GLB held its place, and has its copy"
    );
}

/// a scene's props past the sixteen spawn when asked for and start a frame late; a clip that
/// takes one of the sixteen copies gets that copy made again, not one of a prop past them
#[cfg(feature = "explorer")]
#[test]
fn a_prop_past_the_sixteen_spawns_when_asked_for() {
    let (mut app, player, body) = app_with_prop_emote_player();
    preload_props(
        app.world_mut(),
        (0..=16).map(|prop| format!("glider{prop:02}")),
    );
    for _ in 0..10 {
        app.update();
    }
    assert_eq!(hidden_copies(app.world_mut(), player), 16);

    let past = prop_scene_emote("glider16");
    request_emote(&mut app, player, &past);
    app.update();
    assert!(
        !body_plays(app.world(), body, &past),
        "its prop spawns when asked for, so the clip waits a frame"
    );
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &past);
    assert_eq!(hidden_copies(app.world_mut(), player), 16);

    let kept = prop_scene_emote("glider00");
    request_emote(&mut app, player, &kept);
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &kept);
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        16,
        "the copy taken is made again"
    );

    request_emote(&mut app, player, &past);
    app.update();
    assert!(
        !body_plays(app.world(), body, &past),
        "the prop past the sixteen still has no copy"
    );
}

/// a GLB a scene preloads twice takes one of its sixteen places
#[cfg(feature = "explorer")]
#[test]
fn a_prop_preloaded_twice_takes_one_of_the_sixteen_places() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let world = app.world_mut();
    let gltf = prop_emote_gltf(world, "Glide_Avatar");
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    preload_prop(world, "glider00", gltf.clone());
    preload_prop(world, "glider00", gltf);
    preload_props(world, (1..16).map(|prop| format!("glider{prop:02}")));
    for _ in 0..10 {
        app.update();
    }

    assert_eq!(
        hidden_copies(app.world_mut(), player),
        16,
        "a copy of each of the sixteen GLBs"
    );
}

/// the copies are rebuilt when a GLB that the player's scenes preload loads, not when another
/// does (a wearable, a scene model): a change only a rebuild picks up, a preloaded GLB changed in
/// place, waits for the next one
#[cfg(feature = "explorer")]
#[test]
fn another_gltf_loading_leaves_the_prop_copies_as_they_are() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let world = app.world_mut();
    let plain = plain_emote_gltf(world);
    let glider = world.resource_mut::<Assets<Gltf>>().add(plain);
    preload_prop(world, "glider", glider.clone());
    let wing = world.resource::<Assets<Gltf>>().reserve_handle();
    preload_prop(world, "wing", wing.clone());
    for _ in 0..3 {
        app.update();
    }
    // changed in place, as `resolve_playback` changes one: not a load
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    app.world_mut()
        .resource_mut::<Assets<Gltf>>()
        .insert(glider.id(), gltf);
    app.update();

    let other = plain_emote_gltf(app.world_mut());
    let _other = app.world_mut().resource_mut::<Assets<Gltf>>().add(other);
    for _ in 0..2 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        0,
        "another GLB loading rebuilds nothing"
    );

    let gltf = prop_emote_gltf(app.world_mut(), "Wing_Avatar");
    app.world_mut()
        .resource_mut::<Assets<Gltf>>()
        .insert(wing.id(), gltf);
    for _ in 0..2 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        2,
        "a preloaded GLB loading rebuilds them"
    );
}

/// the hidden copies stay out of the avatar: an emote GLB carries the avatar's armature, and the
/// IK rigs take the first bone of a name under the avatar (`find_bone`), so a body built after the
/// copies (an outfit change) still has its own bones found
#[cfg(feature = "explorer")]
#[test]
fn the_avatars_bones_are_its_bodys_with_hidden_prop_copies() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    assert_eq!(hidden_copies(app.world_mut(), player), 1);

    let hips = app
        .world_mut()
        .spawn((Name::new("Avatar_Hips"), ChildOf(player)))
        .id();
    app.update();

    assert_eq!(
        bone(app.world_mut(), player, "avatar_hips"),
        Some(hips),
        "the body's hips, not a copy's"
    );
}

/// The bone of `avatar` the IK rigs find by its lowercased `name` (`find_bone`).
#[cfg(feature = "explorer")]
fn bone(world: &mut World, avatar: Entity, name: &str) -> Option<Entity> {
    let mut bones = bevy::ecs::system::SystemState::<(
        Query<&Children>,
        Query<&Name>,
        Query<(), With<animate::EmoteProp>>,
    )>::new(world);
    let (children, names, props) = bones.get(world);
    find_bone(avatar, name, &children, &names, &props)
}

/// a prop whose clip waits for its sound stays hidden until the clip starts, and the prop of the
/// clip before it goes when it does
#[cfg(feature = "explorer")]
#[test]
fn a_prop_shows_on_the_frame_its_clip_starts() {
    let (mut app, player, body) = app_with_prop_emote_player();
    let world = app.world_mut();
    let wave = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:2").unwrap();
    let gltf = prop_emote_gltf(world, "Wave_Avatar");
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    register_test_emote_gltf(world, wave.as_str(), gltf);
    let dance = EmoteUrn::new("urn:decentraland:matic:collections-v2:0xabc:3").unwrap();
    let gltf = prop_emote_gltf(world, "Dance_Avatar");
    let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
    // its sound is still loading
    let sound = world
        .resource::<Assets<bevy_kira_audio::AudioSource>>()
        .reserve_handle();
    let emote = Emote {
        gltf,
        default_repeat: false,
        sound: vec![(0.0, vec![sound.clone()])],
    };
    register_test_emote_repr(world, dance.as_str(), emote);

    request_emote(&mut app, player, &wave);
    for _ in 0..3 {
        app.update();
    }
    let wave_prop = playing_props(app.world_mut(), body)[0].0;

    request_emote(&mut app, player, &dance);
    for _ in 0..3 {
        app.update();
    }
    let world = app.world_mut();
    assert!(
        !body_plays(world, body, &dance),
        "the clip waits for its sound"
    );
    let (dance_prop, visibility) = prop_wrappers(world, player)
        .into_iter()
        .find(|(wrapper, _)| *wrapper != wave_prop)
        .expect("the prop is up");
    assert_eq!(
        visibility,
        Visibility::Hidden,
        "the prop waits for its clip"
    );

    world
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

/// a preload of a GLB that sorts before a scene's sixteenth prop copy takes that place: the
/// sixteenth copy goes, and its clip spawns its prop when asked for
#[cfg(feature = "explorer")]
#[test]
fn a_new_preload_that_sorts_before_the_sixteenth_takes_its_place() {
    let (mut app, player, body) = app_with_prop_emote_player();
    preload_props(
        app.world_mut(),
        (1..=16).map(|prop| format!("glider{prop:02}")),
    );
    for _ in 0..10 {
        app.update();
    }
    let made = copy_wrappers(app.world_mut(), player);
    assert_eq!(made.len(), 16);

    preload_props(app.world_mut(), ["glider00".to_owned()]);
    for _ in 0..10 {
        app.update();
    }

    let now = copy_wrappers(app.world_mut(), player);
    assert_eq!(now.len(), 16);
    assert_eq!(
        made.iter().filter(|copy| now.contains(copy)).count(),
        15,
        "one copy made goes"
    );
    let sixteenth = prop_scene_emote("glider16");
    request_emote(&mut app, player, &sixteenth);
    app.update();
    assert!(
        !body_plays(app.world(), body, &sixteenth),
        "the sixteenth's copy went"
    );
    app.update();
    request_emote(&mut app, player, &prop_scene_emote("glider00"));
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &prop_scene_emote("glider00"));
}

/// a preloaded GLB that fails to load gives its place to the next: a scene with seventeen
/// preloads, the first failing, keeps a copy of each of the sixteen others
#[cfg(feature = "explorer")]
#[test]
fn a_preloaded_prop_that_fails_to_load_frees_its_place() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let failing = app
        .world()
        .resource::<AssetServer>()
        .load::<Gltf>("fake-missing-prop.gltf");
    preload_prop(app.world_mut(), "glider00", failing.clone());
    preload_props(
        app.world_mut(),
        (1..=16).map(|prop| format!("glider{prop:02}")),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !matches!(
        app.world()
            .resource::<AssetServer>()
            .get_load_state(&failing),
        Some(bevy::asset::LoadState::Failed(_))
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "the missing GLB never failed"
        );
        app.update();
        std::thread::yield_now();
    }
    for _ in 0..10 {
        app.update();
    }

    assert_eq!(hidden_copies(app.world_mut(), player), 16);
}

/// between scenes (a teleport: the player is in none) the copies stay as they are, and the
/// player back in the scene has the same copies
#[cfg(feature = "explorer")]
#[test]
fn the_prop_copies_stay_while_the_player_is_in_no_scene() {
    let (mut app, player, _) = app_with_prop_emote_player();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    let made = copy_wrappers(app.world_mut(), player);
    assert_eq!(made.len(), 1);

    set_in_prop_scene(app.world_mut(), false);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        copy_wrappers(app.world_mut(), player),
        made,
        "the copy stays"
    );

    set_in_prop_scene(app.world_mut(), true);
    app.update();
    assert_eq!(
        copy_wrappers(app.world_mut(), player),
        made,
        "and is the one the scene has"
    );
}

/// the copies of a scene the player left stay a few seconds, so walking back over the boundary
/// finds them as they are, and go after that
#[cfg(feature = "explorer")]
#[test]
fn a_left_scenes_prop_copies_stay_a_few_seconds() {
    use bevy::time::TimeUpdateStrategy;

    let (mut app, player, _) = app_with_prop_emote_player();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
        200,
    )));
    spawn_live_scene(app.world_mut(), OTHER_SCENE);
    set_in_scene(app.world_mut(), OTHER_SCENE, true);
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    let made = copy_wrappers(app.world_mut(), player);
    assert_eq!(made.len(), 1);

    // into the other scene, and back a second later
    set_in_prop_scene(app.world_mut(), false);
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(
        copy_wrappers(app.world_mut(), player),
        made,
        "the copy stays a while"
    );
    set_in_prop_scene(app.world_mut(), true);
    app.update();
    assert_eq!(
        copy_wrappers(app.world_mut(), player),
        made,
        "and is the one the scene has back"
    );

    set_in_prop_scene(app.world_mut(), false);
    for _ in 0..50 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        0,
        "ten seconds later it is gone"
    );
}

/// the copies are made two a frame, so a scene's preloads do not hold up the other spawns of the
/// frame; a clip asked for meanwhile spawns its prop when asked for, as one with no copy does
#[cfg(feature = "explorer")]
#[test]
fn prop_copies_are_made_two_a_frame() {
    let (mut app, player, body) = app_with_prop_emote_player();
    // the player has its copies
    app.update();
    preload_props(
        app.world_mut(),
        (0..16).map(|prop| format!("glider{prop:02}")),
    );
    app.update();
    assert_eq!(hidden_copies(app.world_mut(), player), 2, "the first frame");

    let last = prop_scene_emote("glider15");
    request_emote(&mut app, player, &last);
    app.update();
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &last);
    assert_eq!(hidden_copies(app.world_mut(), player), 6, "two a frame");

    for _ in 0..5 {
        app.update();
    }
    assert_eq!(
        hidden_copies(app.world_mut(), player),
        16,
        "in eight frames"
    );
}

/// a prop under the avatar (its clip took a copy) is not searched for the avatar's bones: a body
/// built while the prop plays, after it under the avatar, still has its own bones found
#[cfg(feature = "explorer")]
#[test]
fn the_avatars_bones_are_its_bodys_with_a_prop_under_it() {
    let (mut app, player, body) = app_with_prop_emote_player();
    let gltf = prop_emote_gltf(app.world_mut(), "Glide_Avatar");
    preloaded_and_up(&mut app, "glider", gltf);
    let urn = prop_scene_emote("glider");
    request_emote(&mut app, player, &urn);
    app.update();
    assert_starts_with_its_prop(app.world_mut(), body, &urn);

    let hips = app
        .world_mut()
        .spawn((Name::new("Avatar_Hips"), ChildOf(player)))
        .id();
    app.update();

    assert_eq!(
        bone(app.world_mut(), player, "avatar_hips"),
        Some(hips),
        "the body's hips, not the prop's"
    );
}
