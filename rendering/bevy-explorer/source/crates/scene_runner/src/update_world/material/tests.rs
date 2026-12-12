use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;

use common::{
    profile::{AvatarSnapshots, SerializedProfile},
    structs::{OutOfWorld, PrimaryUser},
};
use comms::profile::{ProfileCache, UserProfile};
use dcl_component::proto_components::{
    common::{AvatarTexture, Color4, VideoTexture},
    sdk::components::pb_material::{self, PbrMaterial, UnlitMaterial},
};

use super::*;
use crate::{
    scene_spawn_slice::{slice, tests::SIXTY_FPS},
    update_world::mesh_renderer::{
        tests::{
            a_box, charged, fit, marked, marker_written, preset_charges, record_charges,
            scene_entity, test_app,
        },
        PendingPrimitive, PRIMITIVE_COST,
    },
};
use scene_material::SceneMaterialExt;

/// `mesh_renderer`'s test app with the material systems as `MaterialDefinitionPlugin` adds
/// them, after `update_mesh`; the charges are recorded after both.
fn material_app() -> (App, Entity) {
    material_app_with(true)
}

/// `loading` off leaves a created material as it was built: `update_loading_materials` takes a
/// texture that fails to load off it, and a test's textures have no file.
fn material_app_with(loading: bool) -> (App, Entity) {
    let (mut app, root) = test_app();
    app.init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .init_resource::<ProfileCache>()
        .init_resource::<CachedMaterialOwners>()
        .add_systems(
            Update,
            (
                init_cache,
                remove_freed_cached_materials,
                follow_avatar_faces,
                update_materials,
                add_missing_tangents,
                update_bias,
                update_loading_materials.run_if(move || loading),
            )
                .chain()
                .after(update_mesh)
                .before(record_charges),
        );
    (app, root)
}

/// A distinct untextured material for each `index`.
fn material(index: usize) -> PbMaterialComponent {
    PbMaterialComponent(PbMaterial {
        material: Some(pb_material::Material::Pbr(PbrMaterial {
            albedo_color: Some(Color4 {
                r: index as f32 / 10_000.0,
                g: 0.5,
                b: 0.5,
                a: 1.0,
            }),
            ..Default::default()
        })),
        gltf: None,
    })
}

fn container(root: Entity) -> ContainerEntity {
    ContainerEntity {
        container: root,
        root,
        container_id: dcl_component::SceneEntityId::ROOT,
    }
}

/// Entities with only a material, as glTF node modifiers make them.
fn spawn_materials(
    app: &mut App,
    root: Entity,
    indices: impl Iterator<Item = usize>,
) -> Vec<Entity> {
    indices
        .map(|index| {
            app.world_mut()
                .spawn((container(root), material(index)))
                .id()
        })
        .collect()
}

fn created(app: &App, entities: &[Entity]) -> usize {
    entities
        .iter()
        .filter(|e| {
            app.world()
                .get::<MeshMaterial3d<SceneMaterial>>(**e)
                .is_some()
        })
        .count()
}

#[test]
fn new_materials_are_created_until_the_slice_is_charged() {
    let (mut app, root) = material_app();
    let fit = fit(NEW_MATERIAL_COST);
    let entities = spawn_materials(&mut app, root, 0..fit + 2);

    app.update();

    assert_eq!(created(&app, &entities), fit);
    assert_eq!(marked::<PendingMaterial>(&app, &entities), 2);
    let refused: Vec<_> = entities
        .iter()
        .filter(|e| app.world().get::<PendingMaterial>(**e).is_some())
        .collect();
    for entity in refused {
        assert!(app.world().get::<MeshMaterial3dLoading>(*entity).is_none());
    }
}

#[test]
fn a_cached_material_costs_less_than_a_new_one() {
    let (mut app, root) = material_app();
    spawn_materials(&mut app, root, [7, 7].into_iter());

    app.update();

    assert_eq!(charged(&app), NEW_MATERIAL_COST + MATERIAL_COST);
}

#[test]
fn waiting_materials_are_created_first_next_frame() {
    let (mut app, root) = material_app();
    let fit = fit(NEW_MATERIAL_COST);
    let first = spawn_materials(&mut app, root, 0..fit + 3);
    app.update();
    let left: Vec<_> = first
        .iter()
        .copied()
        .filter(|e| app.world().get::<PendingMaterial>(*e).is_some())
        .collect();

    let second = spawn_materials(&mut app, root, fit + 3..2 * fit + 3);
    app.update();

    assert_eq!(created(&app, &left), 3);
    assert_eq!(marked::<PendingMaterial>(&app, &left), 0);
    assert_eq!(created(&app, &second), fit - 3);
}

// guard: the consumer goes through the budget's bypass
#[test]
fn behind_the_loading_backdrop_every_material_is_created() {
    let (mut app, root) = material_app();
    let player = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryUser>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .entity_mut(player)
        .insert(OutOfWorld::default());
    let entities = spawn_materials(&mut app, root, 0..fit(NEW_MATERIAL_COST) + 50);

    app.update();

    assert_eq!(created(&app, &entities), entities.len());
    assert_eq!(charged(&app), Duration::ZERO);
}

fn material_handle(app: &App, entity: Entity) -> Option<AssetId<SceneMaterial>> {
    app.world()
        .get::<MeshMaterial3d<SceneMaterial>>(entity)
        .map(|material| material.id())
}

#[test]
fn a_changed_material_is_neither_charged_nor_deferred() {
    let (mut app, root) = material_app();
    let entities = spawn_materials(&mut app, root, 0..2);
    app.update();
    let before: Vec<_> = entities.iter().map(|e| material_handle(&app, *e)).collect();

    preset_charges(&mut app, Duration::from_millis(10));
    for (index, entity) in entities.iter().enumerate() {
        app.world_mut()
            .entity_mut(*entity)
            .insert(material(100 + index));
    }
    app.update();

    for (entity, before) in entities.iter().zip(before) {
        let after = material_handle(&app, *entity);
        assert!(after.is_some());
        assert_ne!(after, before);
    }
    assert_eq!(charged(&app), Duration::from_millis(10));
}

#[test]
fn a_prepaid_material_is_created_whatever_was_spent() {
    let (mut app, root) = material_app();
    let entity = app
        .world_mut()
        .spawn((container(root), material(1), MaterialPrepaid))
        .id();
    preset_charges(&mut app, Duration::from_millis(10));

    app.update();

    assert!(material_handle(&app, entity).is_some());
    assert!(app.world().get::<MaterialPrepaid>(entity).is_none());
    assert_eq!(charged(&app), Duration::from_millis(10));
}

#[test]
fn a_material_waits_for_its_waiting_primitive() {
    let (mut app, root) = material_app();
    let entity = app
        .world_mut()
        .spawn((container(root), material(1), PendingPrimitive))
        .id();

    app.update();

    assert!(material_handle(&app, entity).is_none());
    assert!(app.world().get::<PendingMaterial>(entity).is_some());
    assert_eq!(charged(&app), Duration::ZERO);
}

#[test]
fn a_material_removed_while_waiting_is_never_created() {
    let (mut app, root) = material_app();
    preset_charges(&mut app, Duration::from_millis(10));
    let entities = spawn_materials(&mut app, root, 0..2);
    app.update();
    let waiting_entity = entities[1];
    assert!(app.world().get::<PendingMaterial>(waiting_entity).is_some());

    app.world_mut()
        .entity_mut(waiting_entity)
        .remove::<PbMaterialComponent>();
    app.update();
    app.update();

    assert!(material_handle(&app, waiting_entity).is_none());
    assert!(app.world().get::<PendingMaterial>(waiting_entity).is_none());
}

#[test]
fn a_primitive_and_its_new_material_appear_in_the_same_frame() {
    let (mut app, root) = material_app();
    let primitives: Vec<_> = (0..3)
        .map(|index| {
            let scene_entity = scene_entity(&mut app, root);
            app.world_mut()
                .spawn((scene_entity, container(root), a_box(), material(index)))
                .id()
        })
        .collect();
    // room for exactly two primitives with their new materials
    preset_charges(
        &mut app,
        slice(Some(SIXTY_FPS)) - 2 * (PRIMITIVE_COST + NEW_MATERIAL_COST),
    );

    app.update();

    let materials = app.world().resource::<Assets<SceneMaterial>>();
    for entity in &primitives[..2] {
        assert!(app.world().get::<Mesh3d>(*entity).is_some());
        let own = materials
            .get(material_handle(&app, *entity).unwrap())
            .unwrap();
        // its own colour, not the scene's white default
        assert_ne!(own.base.base_color, StandardMaterial::default().base_color);
    }
    assert!(app.world().get::<Mesh3d>(primitives[2]).is_none());
    assert!(material_handle(&app, primitives[2]).is_none());
}

#[test]
fn waiting_materials_are_left_alone_once_the_slice_is_spent() {
    let (mut app, root) = material_app();
    preset_charges(&mut app, Duration::from_millis(10));
    let entities = spawn_materials(&mut app, root, 0..3);
    app.update();
    let waiting_entities: Vec<_> = entities
        .iter()
        .copied()
        .filter(|e| app.world().get::<PendingMaterial>(*e).is_some())
        .collect();
    assert_eq!(waiting_entities.len(), 2);
    let before: Vec<_> = waiting_entities
        .iter()
        .map(|e| marker_written::<PendingMaterial>(&app, *e))
        .collect();

    preset_charges(&mut app, Duration::from_millis(10));
    app.update();

    // one goes as the frame's first; the other is not touched again
    assert_eq!(created(&app, &waiting_entities), 1);
    let still_waiting = waiting_entities
        .iter()
        .position(|e| material_handle(&app, *e).is_none())
        .unwrap();
    assert_eq!(
        marker_written::<PendingMaterial>(&app, waiting_entities[still_waiting]),
        before[still_waiting]
    );
}

#[test]
fn a_material_waiting_for_its_primitive_is_left_alone() {
    let (mut app, root) = material_app();
    let entity = app
        .world_mut()
        .spawn((container(root), material(1), PendingPrimitive))
        .id();
    app.update();
    let before = marker_written::<PendingMaterial>(&app, entity);
    assert!(before.is_some());

    app.update();

    assert_eq!(marker_written::<PendingMaterial>(&app, entity), before);
}

#[test]
fn a_waiting_material_removed_and_added_in_one_tick_keeps_waiting() {
    let (mut app, root) = material_app();
    preset_charges(&mut app, Duration::from_millis(10));
    let entities = spawn_materials(&mut app, root, 0..3);
    app.update();
    let waiting_entities: Vec<_> = entities
        .iter()
        .copied()
        .filter(|e| app.world().get::<PendingMaterial>(*e).is_some())
        .collect();
    assert_eq!(waiting_entities.len(), 2);

    // both materials are deleted and put again before `update_materials` runs, with the slice
    // spent
    for (index, entity) in waiting_entities.iter().enumerate() {
        let mut entity = app.world_mut().entity_mut(*entity);
        entity.remove::<PbMaterialComponent>();
        entity.insert(material(10 + index));
    }
    preset_charges(&mut app, Duration::from_millis(10));
    app.update();
    app.update();

    assert_eq!(created(&app, &waiting_entities), 2);
}

#[test]
fn a_prepaid_material_whose_source_is_not_ready_is_gated_again() {
    let (mut app, root) = material_app();
    let video_id = SceneEntityId {
        id: 600,
        generation: 0,
    };
    let video = app.world_mut().spawn_empty().id();
    app.world_mut()
        .get_mut::<RendererSceneContext>(root)
        .unwrap()
        .associate_bevy_entity(video_id, video);
    let video_material = PbMaterialComponent(PbMaterial {
        material: Some(pb_material::Material::Pbr(PbrMaterial {
            texture: Some(TextureUnion {
                tex: Some(texture_union::Tex::VideoTexture(VideoTexture {
                    video_player_entity: video_id.as_proto_u32().unwrap(),
                    ..Default::default()
                })),
            }),
            ..Default::default()
        })),
        gltf: None,
    });
    let entity = app
        .world_mut()
        .spawn((container(root), video_material, MaterialPrepaid))
        .id();

    app.update();

    // it waits for the video, so the slice decides it again once the video is there
    assert!(material_handle(&app, entity).is_none());
    assert!(app.world().get::<PendingMaterial>(entity).is_some());
    assert!(app.world().get::<MaterialPrepaid>(entity).is_none());
}

// avatar textures

const OWNER: &str = "0x00000000000000000000000000000000000000a1";
const NEIGHBOUR: &str = "0x00000000000000000000000000000000000000b2";

fn avatar_material(user_id: &str) -> PbMaterialComponent {
    PbMaterialComponent(PbMaterial {
        material: Some(pb_material::Material::Pbr(PbrMaterial {
            texture: Some(TextureUnion {
                tex: Some(texture_union::Tex::AvatarTexture(AvatarTexture {
                    user_id: user_id.to_owned(),
                    ..Default::default()
                })),
            }),
            ..Default::default()
        })),
        gltf: None,
    })
}

/// Records the profile of `address` as the local player's own is published; an empty `face`
/// is a profile made here, whose face the server has not sent yet.
fn publish(app: &mut App, address: &str, version: u32, face: &str) {
    let mut content = SerializedProfile {
        eth_address: address.to_owned(),
        version: version.into(),
        ..Default::default()
    };
    content.avatar.snapshots = Some(AvatarSnapshots {
        face256: face.to_owned(),
        body: String::new(),
    });
    let profile = UserProfile {
        version,
        content,
        ..Default::default()
    };
    app.world_mut()
        .run_system_once(move |mut profiles: ProfileManager| profiles.update(profile.clone()))
        .unwrap();
}

/// The entity's material, applied or still loading, and its base colour texture.
fn drawn(app: &App, entity: Entity) -> (AssetId<SceneMaterial>, Option<Handle<Image>>) {
    let id = app
        .world()
        .get::<MeshMaterial3dLoading>(entity)
        .map(|loading| loading.0.id())
        .or_else(|| material_handle(app, entity))
        .expect("the material was not created");
    let material = app
        .world()
        .resource::<Assets<SceneMaterial>>()
        .get(id)
        .unwrap();
    (id, material.base.base_color_texture.clone())
}

#[test]
fn an_avatar_material_takes_the_face_its_profile_gains() {
    let (mut app, root) = material_app_with(false);
    publish(&mut app, OWNER, 1, "");
    let first = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    app.update();
    assert!(drawn(&app, first).1.is_none());

    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy/face.png",
    );
    // the same material on another entity is not the faceless one the scene's cache held
    let second = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    app.update();

    let (material, face) = drawn(&app, first);
    assert!(face.is_some());
    assert_eq!(drawn(&app, second), (material, face));
}

fn cached(app: &App, root: Entity) -> usize {
    app.world().get::<CachedMaterials>(root).unwrap().0.len()
}

#[test]
fn entities_that_show_one_face_share_its_material_and_the_next_faces() {
    let (mut app, root) = material_app_with(false);
    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy1/face.png",
    );
    let entities: Vec<_> = (0..3)
        .map(|_| {
            app.world_mut()
                .spawn((container(root), avatar_material(OWNER)))
                .id()
        })
        .collect();
    app.update();
    let (before, old_face) = drawn(&app, entities[0]);
    assert!(old_face.is_some());
    for entity in &entities {
        assert_eq!(drawn(&app, *entity).0, before);
    }
    assert_eq!(cached(&app, root), 1);

    publish(
        &mut app,
        OWNER,
        2,
        "https://cdn.example/entities/bafy2/face.png",
    );
    app.update();
    let (after, new_face) = drawn(&app, entities[0]);
    assert_ne!(after, before);
    assert_ne!(new_face, old_face);
    for entity in &entities {
        assert_eq!(drawn(&app, *entity).0, after);
    }

    // the previous face's material is freed with its last entity, and leaves the cache
    app.update();
    app.update();
    assert_eq!(cached(&app, root), 1);
}

#[test]
fn an_avatar_material_follows_a_new_face_of_its_own_profile_only() {
    let (mut app, root) = material_app_with(false);
    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy1/face.png",
    );
    let entity = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    app.update();
    let (before, old_face) = drawn(&app, entity);
    assert!(old_face.is_some());

    publish(
        &mut app,
        NEIGHBOUR,
        1,
        "https://cdn.example/entities/bafy3/face.png",
    );
    app.update();
    assert_eq!(drawn(&app, entity), (before, old_face.clone()));

    publish(
        &mut app,
        OWNER,
        2,
        "https://cdn.example/entities/bafy2/face.png",
    );
    app.update();
    let (after, new_face) = drawn(&app, entity);
    assert_ne!(after, before);
    assert!(new_face.is_some());
    assert_ne!(new_face, old_face);
}

#[test]
fn a_material_changed_to_no_avatar_texture_stops_following_the_profile() {
    let (mut app, root) = material_app_with(false);
    publish(&mut app, OWNER, 1, "");
    let entity = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    app.update();
    assert!(app.world().get::<AvatarMaterialSource>(entity).is_some());

    app.world_mut().entity_mut(entity).insert(material(1));
    app.update();
    assert!(app.world().get::<AvatarMaterialSource>(entity).is_none());
    let plain = drawn(&app, entity).0;

    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy/face.png",
    );
    app.update();
    assert_eq!(drawn(&app, entity).0, plain);
}

/// The face url the profile cache reads for `address`.
fn face_read(app: &mut App, address: &str) -> Option<String> {
    let address = address.as_h160().unwrap();
    app.world_mut()
        .run_system_once(move |profiles: ProfileManager| {
            profiles.face_url(address).map(str::to_owned)
        })
        .unwrap()
}

/// Updates until the image of the face of `address` has failed to load, as a test's images
/// do for having no file, and waits to be asked for again: the profile then reads as having
/// no face.
fn until_the_face_waits(app: &mut App, address: &str) {
    let mut updates = 0;
    while face_read(app, address).as_deref() != Some("") {
        updates += 1;
        assert!(updates < 2_000, "the failed image was not reported");
        std::thread::sleep(Duration::from_millis(1));
        app.update();
    }
}

#[test]
fn a_face_image_that_fails_to_load_is_reported_and_the_material_made_without_it() {
    let (mut app, root) = material_app();
    let face = "https://cdn.example/entities/bafy/face.png";
    publish(&mut app, OWNER, 1, face);
    let entity = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    until_the_face_waits(&mut app, OWNER);

    // so the material is made again as one of a profile without a face, which the end of
    // the wait makes stale
    app.update();
    app.update();
    assert!(drawn(&app, entity).1.is_none());
    let source = app.world().get::<AvatarMaterialSource>(entity).unwrap();
    assert_eq!(source.faces, [(OWNER.as_h160().unwrap(), String::new())]);
    assert!(!source.keeps);
    assert_eq!(face_read(&mut app, OWNER).as_deref(), Some(""));
}

#[test]
fn the_resolver_asks_for_a_face_whose_image_waits() {
    let (mut app, root) = material_app();
    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy/face.png",
    );
    app.world_mut()
        .spawn((container(root), avatar_material(OWNER)));
    until_the_face_waits(&mut app, OWNER);

    // only the materials follow the wait: a ui background or a light asks as it did
    let resolved = app
        .world_mut()
        .run_system_once(
            move |mut resolver: TextureResolver, scenes: Query<&RendererSceneContext>| {
                let avatar = texture_union::Tex::AvatarTexture(AvatarTexture {
                    user_id: OWNER.to_owned(),
                    ..Default::default()
                });
                resolver
                    .resolve_texture(scenes.get(root).unwrap(), &avatar)
                    .is_ok()
            },
        )
        .unwrap();
    assert!(resolved);
}

#[test]
fn a_face_image_that_fails_as_an_alpha_texture_is_reported() {
    let (mut app, root) = material_app();
    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy/face.png",
    );
    let avatar = TextureUnion {
        tex: Some(texture_union::Tex::AvatarTexture(AvatarTexture {
            user_id: OWNER.to_owned(),
            ..Default::default()
        })),
    };
    let entity = app
        .world_mut()
        .spawn((
            container(root),
            PbMaterialComponent(PbMaterial {
                material: Some(pb_material::Material::Unlit(UnlitMaterial {
                    alpha_texture: Some(avatar),
                    ..Default::default()
                })),
                gltf: None,
            }),
        ))
        .id();
    until_the_face_waits(&mut app, OWNER);

    app.update();
    app.update();
    let (material, _) = drawn(&app, entity);
    let materials = app.world().resource::<Assets<SceneMaterial>>();
    assert!(materials
        .get(material)
        .unwrap()
        .extension
        .alpha_texture
        .is_none());
}

#[test]
fn a_new_face_whose_image_waits_leaves_the_face_before_on_the_entity() {
    // A test's images have no file. The first face's material is put on the entity here, as
    // `update_loading_materials` does once the image has loaded, and that system runs from
    // then on.
    let (mut app, root) = material_app_with(false);
    publish(
        &mut app,
        OWNER,
        1,
        "https://cdn.example/entities/bafy1/face.png",
    );
    let entity = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    app.update();
    let (shown, old_face) = drawn(&app, entity);
    assert!(old_face.is_some());
    let loaded = app
        .world_mut()
        .entity_mut(entity)
        .take::<MeshMaterial3dLoading>()
        .unwrap();
    app.world_mut()
        .entity_mut(entity)
        .insert(MeshMaterial3d(loaded.0));
    app.add_systems(
        Update,
        update_loading_materials
            .after(update_bias)
            .before(record_charges),
    );

    publish(
        &mut app,
        OWNER,
        2,
        "https://cdn.example/entities/bafy2/face.png",
    );
    app.update();
    let source = app.world().get::<AvatarMaterialSource>(entity).unwrap();
    assert!(source.keeps);
    until_the_face_waits(&mut app, OWNER);
    app.update();
    app.update();

    // the material made for the new face is let go of, and the entity is recorded as showing
    // no face, which the end of the wait makes stale
    assert!(app.world().get::<MeshMaterial3dLoading>(entity).is_none());
    assert_eq!(drawn(&app, entity), (shown, old_face));
    let source = app.world().get::<AvatarMaterialSource>(entity).unwrap();
    assert_eq!(source.faces, [(OWNER.as_h160().unwrap(), String::new())]);
    assert!(source.keeps);
}

#[test]
fn only_another_face_of_the_same_avatars_replaces_a_material() {
    let (owner, neighbour) = (OWNER.as_h160().unwrap(), NEIGHBOUR.as_h160().unwrap());
    let made = |address, face: &str, keeps| AvatarMaterialSource {
        faces: vec![(address, face.to_owned())],
        keeps,
    };
    let with = |address, face: &str| [(address, face.to_owned())];

    assert!(made(owner, "old", false).replaced_by(&with(owner, "new")));
    // the same face, a first face and a face that is gone replace none
    assert!(!made(owner, "old", false).replaced_by(&with(owner, "old")));
    assert!(!made(owner, "", false).replaced_by(&with(owner, "new")));
    assert!(!made(owner, "old", false).replaced_by(&with(owner, "")));
    // one that keeps the face before goes on keeping it through the wait, for its own avatars
    assert!(made(owner, "", true).replaced_by(&with(owner, "new")));
    assert!(!made(owner, "old", true).replaced_by(&with(neighbour, "new")));
    assert!(!made(owner, "old", true).replaced_by(&[]));
}

#[test]
fn a_material_changed_to_another_avatar_does_not_keep_the_one_it_shows() {
    let (mut app, root) = material_app_with(false);
    for (address, face) in [(OWNER, "bafy1"), (NEIGHBOUR, "bafy3")] {
        let face = format!("https://cdn.example/entities/{face}/face.png");
        publish(&mut app, address, 1, &face);
    }
    let entity = app
        .world_mut()
        .spawn((container(root), avatar_material(OWNER)))
        .id();
    app.update();
    publish(
        &mut app,
        OWNER,
        2,
        "https://cdn.example/entities/bafy2/face.png",
    );
    app.update();
    assert!(
        app.world()
            .get::<AvatarMaterialSource>(entity)
            .unwrap()
            .keeps
    );

    // another avatar's face is not kept in the place of this one's
    app.world_mut()
        .entity_mut(entity)
        .insert(avatar_material(NEIGHBOUR));
    app.update();
    assert!(
        !app.world()
            .get::<AvatarMaterialSource>(entity)
            .unwrap()
            .keeps
    );
}

// the material cache
fn material_id(materials: &mut Assets<SceneMaterial>) -> AssetId<SceneMaterial> {
    materials
        .add(SceneMaterial::new_unbounded(StandardMaterial::default()))
        .id()
}

#[test]
fn removed_materials_leave_the_cache() {
    let mut app = App::new();
    app.add_event::<AssetEvent<SceneMaterial>>()
        .init_resource::<CachedMaterialOwners>();
    let mut materials = Assets::<SceneMaterial>::default();
    let (freed, live, stale, rebuilt) = (
        material_id(&mut materials),
        material_id(&mut materials),
        material_id(&mut materials),
        material_id(&mut materials),
    );

    // hash 3 was rebuilt with a new material before the stale one's removal was seen
    let scene = app
        .world_mut()
        .spawn(CachedMaterials(HashMap::from_iter([
            (1, (freed, true)),
            (2, (live, false)),
            (3, (rebuilt, true)),
        ])))
        .id();
    app.world_mut()
        .resource_mut::<CachedMaterialOwners>()
        .0
        .extend([
            (freed, (scene, 1)),
            (live, (scene, 2)),
            (stale, (scene, 3)),
            (rebuilt, (scene, 3)),
        ]);

    app.world_mut()
        .send_event_batch([freed, stale].map(|id| AssetEvent::Removed { id }));
    app.world_mut()
        .run_system_once(remove_freed_cached_materials)
        .unwrap();

    let cache = app.world().get::<CachedMaterials>(scene).unwrap();
    assert_eq!(cache.0.len(), 2);
    assert_eq!(cache.0.get(&2), Some(&(live, false)));
    assert_eq!(cache.0.get(&3), Some(&(rebuilt, true)));
    let owners = app.world().resource::<CachedMaterialOwners>();
    assert_eq!(owners.0.len(), 2);
    assert!(owners.0.contains_key(&live) && owners.0.contains_key(&rebuilt));
}

#[test]
fn removed_materials_of_despawned_scenes_leave_the_owners() {
    let mut app = App::new();
    app.add_event::<AssetEvent<SceneMaterial>>()
        .init_resource::<CachedMaterialOwners>();
    let id = material_id(&mut Assets::<SceneMaterial>::default());
    let scene = app.world_mut().spawn(CachedMaterials::default()).id();
    app.world_mut()
        .resource_mut::<CachedMaterialOwners>()
        .0
        .insert(id, (scene, 1));
    app.world_mut().despawn(scene);

    app.world_mut().send_event(AssetEvent::Removed { id });
    app.world_mut()
        .run_system_once(remove_freed_cached_materials)
        .unwrap();

    assert!(app.world().resource::<CachedMaterialOwners>().0.is_empty());
}

// guard: what waits when the player goes behind the backdrop is created at once
#[test]
fn waiting_materials_are_created_when_the_player_goes_behind_the_backdrop() {
    let (mut app, root) = material_app();
    preset_charges(&mut app, Duration::from_millis(10));
    let entities = spawn_materials(&mut app, root, 0..50);
    app.update();
    assert_eq!(marked::<PendingMaterial>(&app, &entities), 49);

    let player = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryUser>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .entity_mut(player)
        .insert(OutOfWorld::default());
    preset_charges(&mut app, Duration::from_millis(10));
    app.update();

    assert_eq!(created(&app, &entities), 50);
    assert_eq!(marked::<PendingMaterial>(&app, &entities), 0);
}

#[test]
fn a_material_waiting_for_its_primitive_comes_with_it_once_the_slice_is_spent() {
    let (mut app, root) = material_app();
    preset_charges(&mut app, Duration::from_millis(10));
    let primitives: Vec<_> = (0..2)
        .map(|index| {
            let scene_entity = scene_entity(&mut app, root);
            app.world_mut()
                .spawn((scene_entity, container(root), a_box(), material(index)))
                .id()
        })
        .collect();
    // glTF node modifiers' materials, which wait on their own
    let modifiers = spawn_materials(&mut app, root, 10..13);
    app.update();
    let waiting_primitive = primitives
        .iter()
        .copied()
        .find(|e| app.world().get::<PendingPrimitive>(*e).is_some())
        .unwrap();
    assert!(app
        .world()
        .get::<PendingMaterial>(waiting_primitive)
        .is_some());
    assert_eq!(marked::<PendingMaterial>(&app, &modifiers), 2);

    // the primitive goes as `update_mesh`'s first; the waiting modifiers spend the slice
    preset_charges(&mut app, Duration::from_millis(10));
    app.update();

    assert!(app.world().get::<Mesh3d>(waiting_primitive).is_some());
    let materials = app.world().resource::<Assets<SceneMaterial>>();
    let own = materials
        .get(material_handle(&app, waiting_primitive).unwrap())
        .unwrap();
    assert_ne!(own.base.base_color, StandardMaterial::default().base_color);
    assert_eq!(marked::<PendingMaterial>(&app, &modifiers), 1);
}

/// What `update_mesh` and `update_materials` cost a frame with the slice spent and `backlog`
/// boxes waiting, each with a new material: 10,000 boxes a tick for ten ticks leave about 95,000.
/// Each frame admits one box with its material, as the frame's first. The numbers are this
/// build's (a debug build's workspace crates are unoptimized); compare backlogs.
/// Run with `--ignored --nocapture`.
#[test]
#[ignore]
fn per_frame_cost_with_a_large_backlog() {
    const FRAMES: usize = 60;
    for backlog in [100, 10_000, 95_000] {
        let (mut app, root) = material_app();
        let flood: Vec<_> = (0..backlog)
            .map(|index| {
                let scene_entity = SceneEntity {
                    root,
                    scene_id: dcl_types::SceneId(root),
                    id: SceneEntityId {
                        id: (512 + index % 60_000) as u16,
                        generation: (index / 60_000) as u16,
                    },
                };
                (scene_entity, container(root), a_box(), material(index))
            })
            .collect();
        app.world_mut().spawn_batch(flood);
        preset_charges(&mut app, Duration::from_millis(10));
        app.update();

        let mesh = app.world_mut().register_system(update_mesh);
        let materials = app.world_mut().register_system(update_materials);
        let frame = |app: &mut App| {
            preset_charges(app, Duration::from_millis(10));
            let start = bevy::platform::time::Instant::now();
            app.world_mut().run_system(mesh).unwrap();
            let mesh_time = start.elapsed();
            let start = bevy::platform::time::Instant::now();
            app.world_mut().run_system(materials).unwrap();
            (mesh_time, start.elapsed())
        };
        // a new system's first run sees every component as changed
        for _ in 0..3 {
            frame(&mut app);
        }
        let (mut mesh_times, mut material_times): (Vec<_>, Vec<_>) =
            (0..FRAMES).map(|_| frame(&mut app)).unzip();
        mesh_times.sort();
        material_times.sort();
        println!(
            "backlog {backlog:>6}: update_mesh median {:>8.1} µs, max {:>8.1} µs; \
             update_materials median {:>8.1} µs, max {:>8.1} µs",
            mesh_times[FRAMES / 2].as_secs_f64() * 1e6,
            mesh_times[FRAMES - 1].as_secs_f64() * 1e6,
            material_times[FRAMES / 2].as_secs_f64() * 1e6,
            material_times[FRAMES - 1].as_secs_f64() * 1e6,
        );
    }
}

#[test]
fn a_mesh_drawn_with_a_normal_map_gets_tangents() {
    let (mut app, _) = material_app();
    let world = app.world_mut();
    let mut drawn = |normal_map: bool| {
        let mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::from(Cuboid::default()));
        let image = world.resource_mut::<Assets<Image>>().add(Image::default());
        let material = world
            .resource_mut::<Assets<SceneMaterial>>()
            .add(SceneMaterial {
                base: StandardMaterial {
                    normal_map_texture: normal_map.then_some(image),
                    ..Default::default()
                },
                extension: SceneBound::new_unbounded(),
            });
        world.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(material)));
        mesh
    };
    let (mapped, plain) = (drawn(true), drawn(false));
    app.update();
    let meshes = app.world().resource::<Assets<Mesh>>();
    let has_tangents = |mesh: &Handle<Mesh>| {
        meshes
            .get(mesh)
            .unwrap()
            .contains_attribute(Mesh::ATTRIBUTE_TANGENT)
    };
    assert!(has_tangents(&mapped));
    assert!(!has_tangents(&plain));
}

mod definition {
    use dcl_component::proto_components::{
        common::{texture_union::Tex, Color3, Color4, Texture, TextureUnion, Vector2},
        sdk::components::{
            pb_material::{self, PbrMaterial, UnlitMaterial},
            MaterialTransparencyMode, PbMaterial,
        },
    };

    use super::super::*;

    fn texture(src: &str) -> Option<TextureUnion> {
        Some(TextureUnion {
            tex: Some(Tex::Texture(Texture {
                src: src.to_owned(),
                ..Default::default()
            })),
        })
    }

    fn grey(v: f32, a: f32) -> Option<Color4> {
        Some(Color4 {
            r: v,
            g: v,
            b: v,
            a,
        })
    }

    fn pbr(pbr: PbrMaterial) -> MaterialDefinition {
        MaterialDefinition::from_base_and_material(
            None,
            &PbMaterial {
                material: Some(pb_material::Material::Pbr(pbr)),
                ..Default::default()
            },
        )
    }

    fn unlit(unlit: UnlitMaterial) -> MaterialDefinition {
        MaterialDefinition::from_base_and_material(
            None,
            &PbMaterial {
                material: Some(pb_material::Material::Unlit(unlit)),
                ..Default::default()
            },
        )
    }

    #[test]
    fn albedo_and_diffuse_colours_are_srgb() {
        let lit = pbr(PbrMaterial {
            albedo_color: grey(0.5, 1.0),
            ..Default::default()
        });
        let flat = unlit(UnlitMaterial {
            diffuse_color: grey(0.5, 1.0),
            ..Default::default()
        });
        for definition in [lit, flat] {
            let linear = definition.material.base_color.to_linear().red;
            assert!((linear - 0.214).abs() < 0.001, "{linear}");
        }
    }

    #[test]
    fn the_emissive_colour_is_linear_times_its_intensity() {
        let half = Some(Color3 {
            r: 0.5,
            g: 0.5,
            b: 0.5,
        });
        let default_intensity = pbr(PbrMaterial {
            emissive_color: half,
            ..Default::default()
        });
        let intensity_four = pbr(PbrMaterial {
            emissive_color: half,
            emissive_intensity: Some(4.0),
            ..Default::default()
        });
        assert_eq!(
            default_intensity.material.emissive.red,
            0.5 * 2.0 * SDK_EMISSIVE_SCALE
        );
        assert_eq!(
            intensity_four.material.emissive.red,
            0.5 * 4.0 * SDK_EMISSIVE_SCALE
        );
    }

    #[test]
    fn an_emissive_texture_emits_only_with_a_colour_and_an_intensity() {
        let white = Some(Color3 {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        });
        let no_colour = pbr(PbrMaterial {
            emissive_texture: texture("lava.png"),
            ..Default::default()
        });
        let no_intensity = pbr(PbrMaterial {
            emissive_texture: texture("lava.png"),
            emissive_color: white,
            emissive_intensity: Some(0.0),
            ..Default::default()
        });
        for definition in [no_colour, no_intensity] {
            let emissive = definition.material.emissive;
            assert_eq!([emissive.red, emissive.green, emissive.blue], [0.0; 3]);
            assert!(definition.emmissive_texture.is_none());
        }
        let lit = pbr(PbrMaterial {
            emissive_texture: texture("lava.png"),
            emissive_color: white,
            ..Default::default()
        });
        assert!(lit.emmissive_texture.is_some());
    }

    #[test]
    fn automatic_transparency_follows_the_albedo_alpha_alone() {
        let alpha_mode = |material: PbrMaterial| pbr(material).material.alpha_mode;
        assert_eq!(
            alpha_mode(PbrMaterial {
                albedo_color: grey(1.0, 0.5),
                ..Default::default()
            }),
            AlphaMode::Blend
        );
        assert_eq!(
            alpha_mode(PbrMaterial {
                alpha_test: Some(0.3),
                ..Default::default()
            }),
            AlphaMode::Opaque
        );
        assert_eq!(
            alpha_mode(PbrMaterial {
                alpha_texture: texture("alpha.png"),
                ..Default::default()
            }),
            AlphaMode::Opaque
        );
        assert_eq!(
            alpha_mode(PbrMaterial {
                transparency_mode: Some(MaterialTransparencyMode::MtmAlphaTest as i32),
                alpha_test: Some(0.3),
                ..Default::default()
            }),
            AlphaMode::Mask(0.3)
        );
    }

    #[test]
    fn an_unlit_material_blends_through_its_alpha_texture_only() {
        let alpha_mode = |material: UnlitMaterial| unlit(material).material.alpha_mode;
        assert_eq!(
            alpha_mode(UnlitMaterial {
                diffuse_color: grey(1.0, 0.5),
                alpha_test: Some(0.3),
                ..Default::default()
            }),
            AlphaMode::Opaque
        );
        assert_eq!(
            alpha_mode(UnlitMaterial {
                alpha_texture: texture("alpha.png"),
                ..Default::default()
            }),
            AlphaMode::Blend
        );
    }

    #[test]
    fn alpha_test_and_blend_is_premultiplied() {
        let definition = pbr(PbrMaterial {
            transparency_mode: Some(MaterialTransparencyMode::MtmAlphaTestAndAlphaBlend as i32),
            alpha_test: Some(0.3),
            ..Default::default()
        });
        assert_eq!(definition.material.alpha_mode, AlphaMode::Premultiplied);
    }

    #[test]
    fn only_an_unlit_material_carries_an_alpha_texture() {
        let flat = unlit(UnlitMaterial {
            alpha_texture: texture("alpha.png"),
            ..Default::default()
        });
        assert!(flat.alpha_texture.is_some());
        let empty = unlit(UnlitMaterial {
            alpha_texture: texture(""),
            ..Default::default()
        });
        assert!(empty.alpha_texture.is_none());
        assert_eq!(empty.material.alpha_mode, AlphaMode::Opaque);
        let lit = pbr(PbrMaterial {
            alpha_texture: texture("alpha.png"),
            ..Default::default()
        });
        assert!(lit.alpha_texture.is_none());
    }

    #[test]
    fn an_unlit_material_casts_no_shadow() {
        let definition = unlit(UnlitMaterial {
            cast_shadows: Some(true),
            ..Default::default()
        });
        assert!(!definition.shadow_caster);
    }

    #[test]
    fn a_bump_texture_is_read_with_its_green_channel_down() {
        let bumped = pbr(PbrMaterial {
            bump_texture: texture("bumps.png"),
            ..Default::default()
        });
        assert!(bumped.material.flip_normal_map_y);
        assert!(!pbr(PbrMaterial::default()).material.flip_normal_map_y);
    }

    #[test]
    fn tiling_keeps_the_bottom_left_of_the_texture() {
        // meshes carry `1 - v`, so `offset + uv * tiling` from the bottom left is, in mesh uvs,
        // `v * tiling + (1 - tiling - offset)`
        let tiled = pbr(PbrMaterial {
            texture: Some(TextureUnion {
                tex: Some(Tex::Texture(Texture {
                    src: "lava.png".to_owned(),
                    tiling: Some(Vector2 { x: 0.5, y: 0.25 }),
                    offset: Some(Vector2 { x: 0.1, y: 0.2 }),
                    ..Default::default()
                })),
            }),
            ..Default::default()
        });
        let transform = tiled.material.uv_transform;
        assert_eq!(transform.matrix2, Mat2::from_diagonal(Vec2::new(0.5, 0.25)));
        assert!((transform.translation - Vec2::new(0.1, 0.55)).length() < 1e-6);

        let plain = pbr(PbrMaterial {
            texture: texture("lava.png"),
            ..Default::default()
        });
        assert_eq!(plain.material.uv_transform, Affine2::IDENTITY);
    }
}

/// A glTF material written to the scene and read back with that glTF as its base, as when a
/// scene changes one field of the material it was given.
mod readback {
    use std::path::PathBuf;

    use dcl_component::proto_components::{
        common::{texture_union::Tex, Texture, TextureUnion},
        sdk::components::pb_material::{self, GltfMaterial},
    };
    use ipfs::ipfs_path::IpfsType;

    use super::{super::*, container, material_app, material_app_with};

    fn gltf() -> Option<GltfMaterial> {
        Some(GltfMaterial {
            gltf_src: "model.glb".to_owned(),
            name: "material".to_owned(),
        })
    }

    fn base(material: &StandardMaterial) -> BaseMaterial {
        BaseMaterial {
            material: material.clone(),
            gltf: "model.glb".to_owned(),
            name: "material".to_owned(),
        }
    }

    fn written(material: &StandardMaterial) -> PbMaterial {
        PbMaterial {
            material: Some(dcl_material_from_standard_material(
                material,
                &Assets::<Image>::default(),
            )),
            gltf: gltf(),
        }
    }

    fn read_back(material: &StandardMaterial) -> MaterialDefinition {
        MaterialDefinition::from_base_and_material(Some(&base(material)), &written(material))
    }

    /// A handle with a content path, as a glTF's own textures have.
    fn image(app: &App, file: &str) -> Handle<Image> {
        let path = IpfsPath::new(IpfsType::new_content_file(
            "bafyhash".to_owned(),
            file.to_owned(),
        ));
        app.world()
            .resource::<AssetServer>()
            .load(PathBuf::from(&path))
    }

    fn close(a: LinearRgba, b: LinearRgba) -> bool {
        (a.to_vec4() - b.to_vec4()).abs().max_element() < 1e-4
    }

    /// The shader reads an emissive's colour alone.
    fn close_rgb(a: LinearRgba, b: LinearRgba) -> bool {
        (a.to_vec3() - b.to_vec3()).abs().max_element() < 1e-4
    }

    #[test]
    fn an_unlit_colour_is_kept() {
        let material = StandardMaterial {
            unlit: true,
            base_color: Color::srgb(0.5, 0.25, 0.75),
            ..Default::default()
        };
        let definition = read_back(&material);
        assert!(
            close(
                definition.material.base_color.to_linear(),
                material.base_color.to_linear()
            ),
            "{:?}",
            definition.material.base_color
        );
        assert!(definition.material.unlit);
    }

    #[test]
    fn a_lit_colour_is_kept() {
        let material = StandardMaterial {
            base_color: Color::srgba(0.5, 0.25, 0.75, 0.5),
            alpha_mode: AlphaMode::Blend,
            ..Default::default()
        };
        let definition = read_back(&material);
        assert!(close(
            definition.material.base_color.to_linear(),
            material.base_color.to_linear()
        ));
        assert_eq!(definition.material.alpha_mode, AlphaMode::Blend);
    }

    #[test]
    fn an_unlit_cutout_stays_a_cutout() {
        let definition = read_back(&StandardMaterial {
            unlit: true,
            alpha_mode: AlphaMode::Mask(0.3),
            ..Default::default()
        });
        assert_eq!(definition.material.alpha_mode, AlphaMode::Mask(0.3));
    }

    #[test]
    fn an_unlit_blend_keeps_its_own_alpha() {
        let (app, _) = material_app();
        let textured = read_back(&StandardMaterial {
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            base_color_texture: Some(image(&app, "leaf.png")),
            ..Default::default()
        });
        assert_eq!(textured.material.alpha_mode, AlphaMode::Blend);
        // an alpha texture would scale the alpha by the texture's brightness
        assert!(textured.alpha_texture.is_none());

        let untextured = read_back(&StandardMaterial {
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            base_color: Color::srgba(1.0, 1.0, 1.0, 0.5),
            ..Default::default()
        });
        assert_eq!(untextured.material.alpha_mode, AlphaMode::Blend);
    }

    #[test]
    fn the_emissive_keeps_the_gltf_rules() {
        let definition = read_back(&StandardMaterial {
            emissive: LinearRgba::rgb(0.5, 0.25, 0.0),
            ..Default::default()
        });
        assert!(!definition.plain_emissive);
        assert!(close_rgb(
            definition.material.emissive,
            LinearRgba::rgb(0.5, 0.25, 0.0)
        ));
    }

    #[test]
    fn an_emissive_above_one_is_kept() {
        let emissive = LinearRgba::rgb(4.0, 2.0, 0.0);
        let definition = read_back(&StandardMaterial {
            emissive,
            ..Default::default()
        });
        assert!(
            close_rgb(definition.material.emissive, emissive),
            "{:?}",
            definition.material.emissive
        );
    }

    #[test]
    fn a_texture_transform_is_kept() {
        let (app, _) = material_app();
        let uv_transform = Affine2 {
            matrix2: Mat2::from_diagonal(Vec2::new(0.5, 0.25)),
            translation: Vec2::new(0.1, 0.2),
        };
        let definition = read_back(&StandardMaterial {
            base_color_texture: Some(image(&app, "bark.png")),
            uv_transform,
            ..Default::default()
        });
        let read = definition.material.uv_transform;
        assert_eq!(read.matrix2, uv_transform.matrix2);
        assert!(
            (read.translation - uv_transform.translation).length() < 1e-6,
            "{:?}",
            read.translation
        );
    }

    fn written_with_normal_map(app: &App) -> (StandardMaterial, PbMaterial) {
        let material = StandardMaterial {
            normal_map_texture: Some(image(app, "bumps.png")),
            ..Default::default()
        };
        let written = written(&material);
        (material, written)
    }

    fn with_bump_src(mut written: PbMaterial, src: &str) -> PbMaterial {
        let Some(pb_material::Material::Pbr(pbr)) = written.material.as_mut() else {
            panic!("not a PBR material");
        };
        pbr.bump_texture = Some(TextureUnion {
            tex: Some(Tex::Texture(Texture {
                src: src.to_owned(),
                ..Default::default()
            })),
        });
        written
    }

    #[test]
    fn a_normal_map_keeps_its_orientation() {
        let (app, _) = material_app();
        let (material, written) = written_with_normal_map(&app);
        let definition =
            MaterialDefinition::from_base_and_material(Some(&base(&material)), &written);
        assert!(definition.normal_map.is_some());
        assert!(!definition.material.flip_normal_map_y);
    }

    #[test]
    fn a_bump_texture_put_in_a_normal_maps_place_is_the_scenes() {
        let (app, _) = material_app();
        let (material, written) = written_with_normal_map(&app);
        let definition = MaterialDefinition::from_base_and_material(
            Some(&base(&material)),
            &with_bump_src(written, "scene-bumps.png"),
        );
        assert!(definition.material.flip_normal_map_y);
    }

    #[test]
    fn a_bump_texture_without_a_source_leaves_the_normal_map_as_it_is() {
        let (app, _) = material_app();
        let (material, written) = written_with_normal_map(&app);
        let definition = MaterialDefinition::from_base_and_material(
            Some(&base(&material)),
            &with_bump_src(written, ""),
        );
        assert!(!definition.material.flip_normal_map_y);
    }

    #[test]
    fn an_emissive_texture_without_a_factor_stays_bound() {
        let (mut app, root) = material_app_with(false);
        let material = StandardMaterial {
            emissive_texture: Some(image(&app, "glow.png")),
            ..Default::default()
        };
        let written = written_with(&app, &material);
        let entity = app
            .world_mut()
            .spawn((
                container(root),
                base(&material),
                PbMaterialComponent(written),
            ))
            .id();
        app.update();

        let handle = app
            .world()
            .get::<MeshMaterial3dLoading>(entity)
            .map(|loading| loading.0.id())
            .or_else(|| {
                app.world()
                    .get::<MeshMaterial3d<SceneMaterial>>(entity)
                    .map(|material| material.id())
            })
            .expect("the material was not created");
        let created = app
            .world()
            .resource::<Assets<SceneMaterial>>()
            .get(handle)
            .unwrap();
        assert!(created.base.emissive_texture.is_some());
        assert_eq!(created.base.emissive, LinearRgba::BLACK);
    }

    fn written_with(app: &App, material: &StandardMaterial) -> PbMaterial {
        PbMaterial {
            material: Some(dcl_material_from_standard_material(
                material,
                app.world().resource::<Assets<Image>>(),
            )),
            gltf: gltf(),
        }
    }
}

/// The materials changed by one update of an app that runs `update_bias` alone.
fn bias_changes(app: &mut App) -> usize {
    app.update();
    let mut changed = 0;
    let world = app.world_mut();
    world
        .resource_mut::<Events<AssetEvent<SceneMaterial>>>()
        .drain()
        .for_each(|event| changed += matches!(event, AssetEvent::Modified { .. }) as usize);
    changed
}

#[test]
fn the_transparency_bias_changes_a_material_only_when_its_value_does() {
    use bevy::render::view::DynamicSkinnedMeshBounds;
    use scene_material::SceneBound;

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<SceneMaterial>()
        .add_systems(Update, update_bias);
    let material = |app: &mut App, alpha_mode| {
        app.world_mut()
            .resource_mut::<Assets<SceneMaterial>>()
            .add(SceneMaterial {
                base: StandardMaterial {
                    alpha_mode,
                    ..Default::default()
                },
                extension: SceneBound::new_unbounded(),
            })
    };
    let aabb = |size: f32| Aabb::from_min_max(Vec3::ZERO, Vec3::splat(size));
    let bias = |app: &App, handle: &Handle<SceneMaterial>| {
        let materials = app.world().resource::<Assets<SceneMaterial>>();
        materials.get(handle).unwrap().base.depth_bias
    };
    let opaque = material(&mut app, AlphaMode::Opaque);
    let blend = material(&mut app, AlphaMode::Blend);
    let skinned = material(&mut app, AlphaMode::Blend);
    let world = app.world_mut();
    world.spawn((aabb(1.0), MeshMaterial3d(opaque.clone())));
    let blended = world.spawn((aabb(1.0), MeshMaterial3d(blend.clone()))).id();
    let by_joints = world
        .spawn((
            aabb(1.0),
            MeshMaterial3d(skinned.clone()),
            DynamicSkinnedMeshBounds,
        ))
        .id();
    // the first biases
    bias_changes(&mut app);

    assert_eq!(bias(&app, &opaque), 0.0);
    let first = bias(&app, &blend);
    assert!(first > 0.0);
    assert_eq!(bias(&app, &skinned), first);
    assert_eq!(bias_changes(&mut app), 0);

    for entity in [blended, by_joints] {
        app.world_mut().entity_mut(entity).insert(aabb(2.0));
    }
    assert_eq!(bias_changes(&mut app), 1);
    assert!(bias(&app, &blend) > first);
    assert_eq!(bias(&app, &skinned), first);

    app.world_mut().entity_mut(blended).insert(aabb(2.0));
    assert_eq!(bias_changes(&mut app), 0);
}
