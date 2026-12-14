use std::time::{Duration, Instant};

use bevy::{
    asset::LoadState,
    gltf::{Gltf, GltfPlugin},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::mesh::skinning::SkinnedMeshInverseBindposes,
    scene::ScenePlugin,
};
use common::{
    sets::RealmLifecycle,
    structs::{LandscapeDistance, PrimaryCamera, PrimaryUser, PLAYER_CAMERA_FOV},
    terrain::{Occupancy, TerrainTargets},
};
use scene_runner::initialize_scene::{PointerResult, ScenePointers};

use super::{
    add_spawn_systems,
    layout::{TreeLayout, TreeLayoutLoader, TreeLayouts, GENESIS_LABEL, WORLDS_LABEL},
    material::{Surface, SURFACES, TERRAIN_TEXTURE},
    prototypes::PROTOTYPES,
    tree_radius_parcels, LandscapeTreeAssets, Tree, ASSET_DIR, LAYOUT, SPAWN_BUDGET,
};
use crate::{
    solids::{prototype_capsules, prototype_solid, Solid},
    terrain::TerrainSurface,
};

const LAYOUT_FILE: &[u8] = include_bytes!(concat!(
    env!("DCL_ONE_ROOT"),
    "/rendering/bevy-explorer/source/crates/assets/src/assets/landscape/layout/landscape.trees"
));

/// A headless app running `update_trees` over a settled terrain from parcel -`extent` to
/// `extent` (plus the terrain's padding), in a realm spanning `realm`: parcels outside it read as
/// empty, parcels inside it as unknown until a test resolves them. The player stands at `player`,
/// and the camera with them.
fn app(extent: i32, realm: (IVec2, IVec2), player: Vec3) -> App {
    let corners = [IVec2::splat(-extent), IVec2::splat(extent)];
    let mut targets = TerrainTargets::default();
    targets.reset(false);
    for corner in corners {
        targets.mark(corner, true);
    }
    targets.resolve(
        |parcel| {
            if corners.contains(&parcel) {
                Occupancy::Occupied
            } else {
                Occupancy::Empty
            }
        },
        corners.into_iter(),
    );
    let mut pointers = ScenePointers::default();
    pointers.reset_terrain(false);
    pointers.set_realm(realm.0, realm.1);

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<TreeLayout>();
    let mut layouts = app.world_mut().resource_mut::<Assets<TreeLayout>>();
    let genesis = layouts.add(layout(false));
    let worlds = layouts.add(layout(true));
    app.insert_resource(LandscapeTreeAssets {
        genesis,
        worlds,
        scenes: default(),
        impostors: default(),
        meshes: default(),
    })
    .insert_resource(TerrainSurface::settled(&targets))
    .insert_resource(pointers)
    .insert_resource(LandscapeDistance::default());
    add_spawn_systems(&mut app);
    app.world_mut().spawn((
        PrimaryUser::default(),
        GlobalTransform::from_translation(player),
    ));
    app.world_mut().spawn((
        PrimaryCamera::default(),
        GlobalTransform::from_translation(player),
        Projection::Perspective(PerspectiveProjection {
            fov: PLAYER_CAMERA_FOV,
            ..default()
        }),
    ));
    app
}

/// The centre of a parcel, at height 0.
fn parcel_centre(parcel: IVec2) -> Vec3 {
    Vec3::new(
        parcel.x as f32 * 16.0 + 8.0,
        0.0,
        -(parcel.y as f32 * 16.0 + 8.0),
    )
}

/// A city whose realm is one parcel far from the origin, so the parcels around the origin are
/// outside it and read as empty.
pub(super) fn open_land(extent: i32, player: Vec3) -> App {
    app(extent, (IVec2::splat(1000), IVec2::splat(1000)), player)
}

fn resolve(app: &mut App, parcels: impl IntoIterator<Item = IVec2>, result: PointerResult) {
    let mut pointers = app.world_mut().resource_mut::<ScenePointers>();
    for parcel in parcels {
        pointers.insert(parcel, result.clone());
    }
}

fn block(centre: IVec2, half: i32) -> impl Iterator<Item = IVec2> {
    (-half..=half).flat_map(move |y| (-half..=half).map(move |x| centre + IVec2::new(x, y)))
}

fn occupied() -> PointerResult {
    PointerResult::Exists {
        hash: "bafkreiexample".to_owned(),
        urn: None,
    }
}

pub(super) struct Spawned {
    pub parcel: IVec2,
    pub index: u32,
    pub transform: Transform,
    pub solid: bool,
}

pub(super) fn spawned(app: &mut App) -> Vec<Spawned> {
    let mut trees = app
        .world_mut()
        .query::<(&Tree, &Transform, Option<&Solid>)>();
    trees
        .iter(app.world())
        .map(|(tree, transform, solid)| Spawned {
            parcel: tree.parcel,
            index: tree.index,
            transform: *transform,
            solid: solid.is_some(),
        })
        .collect()
}

/// Runs frames until the spawn queue has drained: a frame that spawns nothing.
pub(super) fn settle(app: &mut App) {
    let mut count = usize::MAX;
    for _ in 0..10_000 {
        app.update();
        let now = spawned(app).len();
        if now == count {
            return;
        }
        count = now;
    }
    panic!("the trees never settled");
}

/// Genesis City's layout, or the Worlds' when `worlds`.
pub(super) fn layout(worlds: bool) -> TreeLayout {
    TreeLayout::parse(LAYOUT_FILE, worlds).unwrap()
}

/// Parcel (-1,-1) holds three Genesis instances, a bush of each kind and a stone.
const PARCEL: IVec2 = IVec2::new(-1, -1);

#[test]
fn tree_assets_load_embedded() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        ImagePlugin::default(),
        assets::EmbedAssetsPlugin,
        ScenePlugin,
        GltfPlugin::default(),
    ))
    .init_asset::<Mesh>()
    .init_asset::<StandardMaterial>()
    .init_asset::<SkinnedMeshInverseBindposes>()
    .init_asset::<AnimationClip>()
    .init_asset::<TreeLayout>()
    .init_asset::<TreeLayouts>()
    .init_asset_loader::<TreeLayoutLoader>();
    app.finish();
    app.cleanup();
    let server = app.world().resource::<AssetServer>().clone();
    let layouts: Vec<Handle<TreeLayout>> = [GENESIS_LABEL, WORLDS_LABEL]
        .into_iter()
        .map(|label| server.load(format!("{LAYOUT}#{label}")))
        .collect();
    let models: Vec<Handle<Gltf>> = PROTOTYPES
        .iter()
        .map(|prototype| server.load(format!("{ASSET_DIR}/{}.glb", prototype.asset)))
        .collect();
    let textures: Vec<Handle<Image>> = SURFACES
        .iter()
        .flat_map(|surface| {
            [
                Some(surface.texture),
                surface.normal_map,
                surface.stone.as_ref().map(|_| TERRAIN_TEXTURE),
            ]
        })
        .flatten()
        .map(|texture| server.load(format!("{ASSET_DIR}/{texture}")))
        .collect();
    let paths = || {
        models
            .iter()
            .map(|handle| (handle.id().untyped(), handle.path()))
            .chain(
                textures
                    .iter()
                    .map(|handle| (handle.id().untyped(), handle.path())),
            )
            .chain(
                layouts
                    .iter()
                    .map(|handle| (handle.id().untyped(), handle.path())),
            )
    };
    // The files decode on the IO task pool, which every test in the process shares: wait on the
    // clock, not on a count of frames, and let the pool run between frames.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.update();
        let pending: Vec<_> = paths()
            .filter(|(id, _)| {
                !matches!(
                    server.load_state(*id),
                    LoadState::Loaded | LoadState::Failed(_)
                )
            })
            .map(|(_, path)| path)
            .collect();
        if pending.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "still loading after 30 s: {pending:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    for (id, path) in paths() {
        assert!(
            matches!(server.load_state(id), LoadState::Loaded),
            "{path:?}: {:?}",
            server.load_state(id)
        );
    }

    // the file holds both realms' layouts
    let loaded = app.world().resource::<Assets<TreeLayout>>();
    for handle in &layouts {
        assert_eq!(
            loaded.get(handle).unwrap().len(),
            303_020,
            "{:?}",
            handle.path()
        );
    }

    // each model's material slots carry the surface names, in the order the prototypes list them
    let gltfs = app.world().resource::<Assets<Gltf>>();
    for (prototype, handle) in PROTOTYPES.iter().zip(&models) {
        let gltf = gltfs.get(handle).unwrap();
        assert_eq!(gltf.scenes.len(), 1, "{}", prototype.asset);
        let names: Vec<_> = prototype
            .surfaces
            .iter()
            .map(|surface| format!("{surface:?}"))
            .collect();
        assert_eq!(gltf.materials.len(), names.len(), "{}", prototype.asset);
        for (index, name) in names.iter().enumerate() {
            assert_eq!(
                gltf.named_materials.get(name.as_str()),
                Some(&gltf.materials[index]),
                "{} material {index}",
                prototype.asset
            );
        }
    }
}

#[test]
fn spawns_layout_instances_on_empty_parcel() {
    let mut app = app(
        20,
        (IVec2::splat(-150), IVec2::splat(150)),
        parcel_centre(PARCEL),
    );
    resolve(&mut app, block(PARCEL, 1), PointerResult::Nothing);
    app.update();

    let genesis = layout(false);
    let expected = genesis.instances(PARCEL);
    assert_eq!(expected.len(), 3);
    let surface = app.world().resource::<TerrainSurface>();
    let heights: Vec<_> = expected
        .iter()
        .map(|instance| instance.transform(PARCEL, |x, z| surface.height(x, -z)))
        .collect();
    let trees: Vec<_> = spawned(&mut app)
        .into_iter()
        .filter(|tree| tree.parcel == PARCEL)
        .collect();
    assert_eq!(trees.len(), 3);
    for tree in trees {
        let expected = heights[tree.index as usize];
        assert!(
            tree.transform
                .translation
                .abs_diff_eq(expected.translation, 1e-4),
            "instance {}: {} != {}",
            tree.index,
            tree.transform.translation,
            expected.translation
        );
        assert_eq!(tree.transform.rotation, expected.rotation);
        assert_eq!(tree.transform.scale, expected.scale);
    }
}

#[test]
fn occupied_parcel_drops_its_trees() {
    let mut app = app(
        20,
        (IVec2::splat(-150), IVec2::splat(150)),
        parcel_centre(PARCEL),
    );
    resolve(&mut app, block(PARCEL, 1), PointerResult::Nothing);
    app.update();
    assert!(spawned(&mut app).iter().any(|tree| tree.parcel == PARCEL));

    resolve(&mut app, [PARCEL], occupied());
    app.update();
    assert!(spawned(&mut app).iter().all(|tree| tree.parcel != PARCEL));
}

#[test]
fn unknown_parcel_has_no_trees() {
    let mut app = app(
        20,
        (IVec2::splat(-150), IVec2::splat(150)),
        parcel_centre(PARCEL),
    );
    resolve(
        &mut app,
        block(PARCEL, 1).filter(|parcel| *parcel != PARCEL),
        PointerResult::Nothing,
    );
    app.update();
    assert!(spawned(&mut app).iter().all(|tree| tree.parcel != PARCEL));
}

#[test]
fn realm_switch_swaps_layout() {
    let mut app = open_land(6, Vec3::ZERO);
    settle(&mut app);
    let genesis = layout(false);
    let worlds = layout(true);
    let check = |trees: &[Spawned], layout: &TreeLayout| {
        assert!(!trees.is_empty());
        for tree in trees {
            let instance = layout.instances(tree.parcel)[tree.index as usize];
            let expected = instance.transform(tree.parcel, |_, _| 0.0);
            assert!(
                tree.transform
                    .translation
                    .xz()
                    .abs_diff_eq(expected.translation.xz(), 1e-4),
                "parcel {} instance {}",
                tree.parcel,
                tree.index
            );
            assert_eq!(tree.transform.scale, expected.scale);
        }
    };
    let before = spawned(&mut app);
    check(&before, &genesis);

    app.world_mut()
        .resource_mut::<ScenePointers>()
        .reset_terrain(true);
    settle(&mut app);
    let after = spawned(&mut app);
    check(&after, &worlds);
    // the two layouts place the same instances, each at its own scales
    let scales = |trees: &[Spawned]| {
        trees
            .iter()
            .map(|tree| ((tree.parcel, tree.index), tree.transform.scale))
            .collect::<HashMap<_, _>>()
    };
    let (before, after) = (scales(&before), scales(&after));
    assert!(after
        .iter()
        .any(|(key, scale)| before.get(key).is_some_and(|old| old != scale)));
}

#[test]
fn bush01_has_no_solid() {
    let mesh = Handle::<Mesh>::default();
    assert!(prototype_solid(0, &mesh).is_none());
    for prototype in 1..PROTOTYPES.len() {
        assert!(prototype_solid(prototype, &mesh).is_some(), "{prototype}");
    }

    let mut app = open_land(6, Vec3::ZERO);
    settle(&mut app);
    let genesis = layout(false);
    let trees = spawned(&mut app);
    let prototype = |tree: &Spawned| genesis.instances(tree.parcel)[tree.index as usize].prototype;
    assert!(trees.iter().any(|tree| prototype(tree) == 0));
    assert!(trees.iter().any(|tree| prototype(tree) != 0));
    for tree in &trees {
        assert_eq!(
            tree.solid,
            prototype(tree) != 0,
            "prototype {}",
            prototype(tree)
        );
    }
}

/// A stone collides with its own mesh, so the player stands on the rock rather than on a capsule
/// around it; the trees and bushes keep their capsules.
#[test]
fn stones_collide_with_their_mesh() {
    let mesh = Handle::<Mesh>::default();
    for (prototype, kind) in PROTOTYPES.iter().enumerate() {
        let stone = kind.asset.starts_with("stone");
        match prototype_solid(prototype, &mesh) {
            Some(Solid::Mesh(handle)) => {
                assert!(stone, "{prototype}");
                assert_eq!(handle, mesh);
            }
            Some(Solid::Capsules(capsules)) => {
                assert!(!stone, "{prototype}");
                assert!(!capsules.is_empty());
            }
            None => assert_eq!(prototype, 0),
        }
    }
}

/// The trunk and crown colliders in bevy's axes (z negated): Tree01's crown sphere and Bush02's
/// upright trunk.
#[test]
fn capsules_carry_into_bevy_axes() {
    let tree01 = prototype_capsules(5);
    assert_eq!(tree01.len(), 4);
    let crown = tree01
        .iter()
        .find(|capsule| capsule.radius > 5.0)
        .expect("a crown sphere");
    assert!((crown.radius - 5.3309493).abs() < 1e-5);
    assert!(crown
        .base
        .abs_diff_eq(Vec3::new(1.5728973, 9.667379, -1.2116734), 1e-4));
    assert!(crown.top.abs_diff_eq(crown.base, 1e-4));

    // Bush02's trunk: a capsule along x turned upright, 1.149 m long with 0.055 m caps
    let bush02 = prototype_capsules(1);
    assert_eq!(bush02.len(), 1);
    let trunk = &bush02[0];
    assert!((trunk.base.distance(trunk.top) - (1.1490948 - 2.0 * 0.054864246)).abs() < 1e-4);
    assert!((trunk.base.y - trunk.top.y).abs() > 1.0);
}

#[test]
fn lowering_distance_despawns_far_trees() {
    let player = Vec3::ZERO;
    let mut app = open_land(40, player);
    app.world_mut().resource_mut::<LandscapeDistance>().0 = 7000.0;
    settle(&mut app);
    let far = |trees: &[Spawned]| {
        trees
            .iter()
            .filter(|tree| tree.transform.translation.xz().distance(player.xz()) > 500.0)
            .count()
    };
    let all = spawned(&mut app);
    assert!(far(&all) > 0, "the open land reaches past 500 m");

    app.world_mut().resource_mut::<LandscapeDistance>().0 = 500.0;
    app.update();
    let near = spawned(&mut app);
    assert_eq!(far(&near), 0);
    assert!(!near.is_empty());

    app.update();
    let mut added = app.world_mut().query_filtered::<(), Added<Tree>>();
    assert_eq!(added.iter(app.world()).count(), 0, "nothing respawns");
    assert_eq!(spawned(&mut app).len(), near.len());
}

/// A prototype's instances are listed out to where one could draw from a camera near the player,
/// and no further: past that the Landscape Distance lists nothing that could show. Each
/// prototype has its own reach, so a bush or a stone is not listed as far as a tree.
#[test]
fn listing_reaches_every_drawn_instance() {
    use super::lod::{draw_reach, lod_at, screen_height, Lod};
    use super::{listing_distances, CAMERA_REACH};

    for impostors in [true, false] {
        let far = listing_distances(7000.0, impostors);
        let near = listing_distances(100.0, impostors);
        for (index, prototype) in PROTOTYPES.iter().enumerate() {
            let reach = draw_reach(index, impostors);
            let (low, high) = prototype.scale_y;
            for scale in (0..=8).map(|step| low + (high - low) * step as f32 / 8.0) {
                let offset = prototype.lod.reference.length() * scale;
                for metres in 1..20_000 {
                    let distance = metres as f32 * 0.5;
                    let height = screen_height(index, scale, distance);
                    if lod_at(index, scale, distance, height, impostors) != Lod::Culled {
                        assert!(
                            distance + offset <= reach,
                            "{} at {scale} draws {distance} m out, past {reach} m",
                            prototype.name
                        );
                    }
                }
            }
            assert!(far[index] < 7000.0, "{}", prototype.name);
            assert!(far[index] >= reach + CAMERA_REACH, "{}", prototype.name);
            assert_eq!(near[index], 100.0, "{}", prototype.name);
        }
    }
    let (with, without) = (
        listing_distances(7000.0, true),
        listing_distances(7000.0, false),
    );
    // a tree's impostor carries it further than its model; a stone has none
    assert!(without[5] < with[5]);
    assert_eq!(without[2], with[2]);
    // at the default distance the bushes and the stones stop well short of the trees
    let default = listing_distances(1000.0, true);
    for small in 0..5 {
        assert!(default[small] < 500.0, "{}", PROTOTYPES[small].name);
    }
    assert_eq!(default[5], 1000.0);
}

/// Switching the impostors lists the instances again: without them fewer instances can draw, so
/// fewer are listed, and switched back on the list is what it was.
#[test]
fn switching_impostors_relists() {
    use super::lod::ImpostorsEnabled;

    let mut app = open_land(40, Vec3::ZERO);
    app.world_mut().resource_mut::<LandscapeDistance>().0 = 7000.0;
    settle(&mut app);
    let listed = |app: &App| app.world().resource::<super::lod::TreeInstances>().listed();
    let with = listed(&app);

    app.world_mut().resource_mut::<ImpostorsEnabled>().0 = false;
    app.update();
    let without = listed(&app);
    assert!(without > 0 && without < with, "{without} of {with}");

    app.world_mut().resource_mut::<ImpostorsEnabled>().0 = true;
    settle(&mut app);
    assert_eq!(listed(&app), with);
}

/// Taking the pointers mutably without changing them, as the imposters' `crc` does every frame,
/// does not send the trees through the layout again: a tree removed behind its back stays gone.
#[test]
fn untouched_pointers_do_not_rescan() {
    let mut app = open_land(6, Vec3::ZERO);
    settle(&mut app);
    let count = spawned(&mut app).len();
    let mut trees = app.world_mut().query_filtered::<Entity, With<Tree>>();
    let one = trees.iter(app.world()).next().unwrap();
    app.world_mut().despawn(one);
    app.world_mut()
        .resource_mut::<ScenePointers>()
        .set_changed();
    app.update();
    assert_eq!(
        spawned(&mut app).len(),
        count - 1,
        "the trees were scanned again"
    );
}

/// Filling the distance spreads over frames, nearest first, at most the budget in each.
#[test]
fn spawning_spreads_over_frames_nearest_first() {
    let player = Vec3::ZERO;
    let mut app = open_land(40, player);
    app.update();
    let first = spawned(&mut app);
    assert_eq!(first.len(), SPAWN_BUDGET);

    app.update();
    assert_eq!(spawned(&mut app).len(), 2 * SPAWN_BUDGET);
    settle(&mut app);
    let all = spawned(&mut app);
    assert!(all.len() > 2 * SPAWN_BUDGET, "{}", all.len());

    let distance = |tree: &Spawned| tree.transform.translation.xz().distance(player.xz());
    let early: HashSet<_> = first.iter().map(|tree| (tree.parcel, tree.index)).collect();
    let farthest_early = first.iter().map(distance).fold(0.0, f32::max);
    let nearest_later = all
        .iter()
        .filter(|tree| !early.contains(&(tree.parcel, tree.index)))
        .map(distance)
        .fold(f32::INFINITY, f32::min);
    assert!(
        farthest_early <= nearest_later,
        "{farthest_early} > {nearest_later}"
    );
}

#[test]
fn trees_spawn_in_the_frame_the_pointer_resolves() {
    let mut app = app(
        20,
        (IVec2::splat(-150), IVec2::splat(150)),
        parcel_centre(PARCEL),
    );
    app.init_resource::<Resolve>()
        .add_systems(PostUpdate, resolve_in_realm.in_set(RealmLifecycle));
    resolve(
        &mut app,
        block(PARCEL, 1).filter(|parcel| *parcel != PARCEL),
        PointerResult::Nothing,
    );
    app.update();
    assert!(spawned(&mut app).iter().all(|tree| tree.parcel != PARCEL));

    // the realm writes the pointer in its PostUpdate set, as the client does
    app.insert_resource(Resolve(Some(PARCEL)));
    app.update();
    assert!(app.world().resource::<Resolve>().0.is_none(), "resolved");
    assert_eq!(
        spawned(&mut app)
            .iter()
            .filter(|tree| tree.parcel == PARCEL)
            .count(),
        3
    );
}

/// A parcel the realm resolves empty in its next PostUpdate.
#[derive(Resource, Default)]
struct Resolve(Option<IVec2>);

fn resolve_in_realm(mut resolve: ResMut<Resolve>, mut pointers: ResMut<ScenePointers>) {
    if let Some(parcel) = resolve.0.take() {
        pointers.insert(parcel, PointerResult::Nothing);
    }
}

/// A realm switch while the new realm's layout is still loading clears the old layout's trees
/// at once; the new ones come when the layout arrives.
#[test]
fn realm_switch_clears_trees_while_the_layout_loads() {
    let mut app = open_land(6, Vec3::ZERO);
    let worlds_id = app.world().resource::<LandscapeTreeAssets>().worlds.id();
    let worlds = app
        .world_mut()
        .resource_mut::<Assets<TreeLayout>>()
        .remove(worlds_id)
        .unwrap();
    app.update();
    assert!(!spawned(&mut app).is_empty());

    app.world_mut()
        .resource_mut::<ScenePointers>()
        .reset_terrain(true);
    app.update();
    assert!(spawned(&mut app).is_empty(), "the city's trees are gone");

    app.world_mut()
        .resource_mut::<Assets<TreeLayout>>()
        .insert(worlds_id, worlds);
    app.update();
    let trees = spawned(&mut app);
    assert!(!trees.is_empty());
    let worlds = layout(true);
    for tree in &trees {
        let expected =
            worlds.instances(tree.parcel)[tree.index as usize].transform(tree.parcel, |_, _| 0.0);
        assert!(tree
            .transform
            .translation
            .xz()
            .abs_diff_eq(expected.translation.xz(), 1e-4));
    }
}

/// A spawned instance's meshes draw with the surfaces' materials, the swaying ones inside bounds
/// padded for the wind: a tree's leaves and trunk, a stone's rock with its terrain colour and moss.
#[test]
fn spawned_meshes_wear_the_surface_materials() {
    use bevy::render::{mesh::MeshAabb, primitives::Aabb};

    use super::{
        dress_trees,
        material::{StoneMaterial, SurfaceMaterial, TreeMaterial, ALL_SURFACES},
        setup, wind_padding, TreeMaterials, TreeWind,
    };

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        ImagePlugin::default(),
        assets::EmbedAssetsPlugin,
        ScenePlugin,
        GltfPlugin::default(),
    ))
    .add_plugins(TransformPlugin)
    .register_type::<Visibility>()
    .register_type::<InheritedVisibility>()
    .register_type::<ViewVisibility>()
    .register_type::<bevy::render::view::VisibilityClass>()
    .register_type::<bevy::render::primitives::Aabb>()
    .register_type::<Mesh3d>()
    .register_type::<MeshMaterial3d<StandardMaterial>>()
    .init_asset::<Mesh>()
    .init_asset::<StandardMaterial>()
    .init_asset::<SkinnedMeshInverseBindposes>()
    .init_asset::<AnimationClip>()
    .init_asset::<TreeLayout>()
    .init_asset::<TreeMaterial>()
    .init_asset::<StoneMaterial>()
    .init_asset::<boimp::Imposter>()
    .init_asset::<super::material::TreeImpostor>()
    .init_resource::<TreeWind>()
    .add_systems(Startup, setup)
    .add_systems(PostUpdate, dress_trees);
    app.finish();
    app.cleanup();
    app.update();
    let scenes = app.world().resource::<LandscapeTreeAssets>().scenes.clone();
    // Tree01 and Stone01
    let roots = [5, 2].map(|prototype| {
        app.world_mut()
            .spawn(SceneRoot(scenes[prototype].clone()))
            .id()
    });

    let meshes = |app: &mut App| {
        let mut query = app.world_mut().query::<(
            Entity,
            &Mesh3d,
            Option<&MeshMaterial3d<TreeMaterial>>,
            Option<&MeshMaterial3d<StoneMaterial>>,
            Has<MeshMaterial3d<StandardMaterial>>,
            Option<&Aabb>,
        )>();
        query
            .iter(app.world())
            .map(|(entity, mesh, tree, stone, standard, aabb)| {
                let material = match (tree, stone) {
                    (Some(tree), None) => Some(SurfaceMaterial::Tree(tree.0.clone())),
                    (None, Some(stone)) => Some(SurfaceMaterial::Stone(stone.0.clone())),
                    (None, None) => None,
                    (Some(_), Some(_)) => panic!("a mesh with two surface materials"),
                };
                (entity, mesh.0.clone(), material, standard, aabb.copied())
            })
            .collect::<Vec<_>>()
    };
    // a tree has its leaves and trunk, a stone its rock; the files load on the shared IO pool
    let deadline = Instant::now() + Duration::from_secs(30);
    while meshes(&mut app).len() < 3 {
        assert!(Instant::now() < deadline, "the scenes never spawned");
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    app.update();

    let surfaces = app.world().resource::<TreeMaterials>().surfaces.clone();
    let mut tree = Vec::new();
    let mut stone = Vec::new();
    for (entity, mesh, material, standard, aabb) in meshes(&mut app) {
        assert!(!standard, "the model's own material is gone");
        let material = material.expect("a surface material");
        let surface = ALL_SURFACES[surfaces
            .iter()
            .position(|handle| *handle == material)
            .expect("one of the surfaces")];
        let mut root = entity;
        while let Some(parent) = app.world().get::<ChildOf>(root) {
            root = parent.parent();
        }
        if root == roots[0] {
            assert!(matches!(material, SurfaceMaterial::Tree(_)), "{surface:?}");
            tree.push(surface);
        } else {
            assert_eq!(root, roots[1]);
            // the rock blends the terrain colour and its moss with its own values
            let SurfaceMaterial::Stone(handle) = &material else {
                panic!("{surface:?} draws without the stone blend");
            };
            let blend = &app
                .world()
                .resource::<Assets<StoneMaterial>>()
                .get(handle)
                .unwrap()
                .extension;
            let moss = Color::srgb(0.043137256, 0.42745098, 0.3019608).to_linear();
            assert_eq!(
                blend.moss,
                Vec4::new(moss.red, moss.green, moss.blue, 0.0),
                "{surface:?}"
            );
            assert_eq!(blend.terrain, Vec4::new(0.9, 0.6, 0.5, 0.0), "{surface:?}");
            assert_eq!(
                blend.terrain_texture.path().map(ToString::to_string),
                Some(format!("{ASSET_DIR}/{TERRAIN_TEXTURE}")),
            );
            stone.push(surface);
        }

        // the swaying surfaces' bounds reach past the mesh by the wind's padding
        let tight = app
            .world()
            .resource::<Assets<Mesh>>()
            .get(&mesh)
            .unwrap()
            .compute_aabb()
            .unwrap();
        let padding = wind_padding(surface.spec().wind.as_ref());
        if surface.spec().wind.is_some() {
            assert!(padding > 0.0, "{surface:?}: {padding}");
            let aabb = aabb.expect("padded bounds");
            assert_eq!(aabb.center, tight.center);
            assert!(
                (Vec3::from(aabb.half_extents) - Vec3::from(tight.half_extents))
                    .abs_diff_eq(Vec3::splat(padding), 1e-4),
                "{surface:?}"
            );
        } else {
            assert_eq!(padding, 0.0);
        }
    }
    tree.sort_by_key(|surface| *surface as usize);
    assert_eq!(tree, [Surface::LeafYellow, Surface::Trunk]);
    assert_eq!(stone, [Surface::Rock01]);
}

#[test]
fn radius_covers_the_distance() {
    assert_eq!(tree_radius_parcels(500.0), 32);
    assert_eq!(tree_radius_parcels(1000.0), 63);
    assert_eq!(tree_radius_parcels(7000.0), 438);
}

/// The surfaces the prototypes name exist, and every surface is used.
#[test]
fn every_surface_is_used() {
    let used: HashMap<Surface, usize> = PROTOTYPES
        .iter()
        .flat_map(|prototype| prototype.surfaces.iter().copied())
        .fold(HashMap::new(), |mut used, surface| {
            *used.entry(surface).or_default() += 1;
            used
        });
    assert_eq!(used.len(), SURFACES.len());
}

/// The tree and stone shaders compile on this machine's adapter, in a renderer with no window: a
/// swaying leaf surface (cut out, both faces), the trunk (opaque, normal-mapped) and a stone (its
/// terrain colour and moss) in front of a camera with the prepasses and a shadowing light. Needs a
/// GPU, so `#[ignore]`d and skipped by CI:
///
/// ```text
/// cargo test -p visuals landscape_tree_shader_compiles -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn landscape_tree_shader_compiles() {
    use bevy::{
        core_pipeline::prepass::{DepthPrepass, NormalPrepass},
        render::{
            camera::RenderTarget,
            render_resource::{
                CachedPipelineState, PipelineCache, PipelineDescriptor, ShaderDefVal,
            },
            RenderApp,
        },
    };
    use pipeline_test::{compile_pipelines, headless_app, render_target};

    use super::{
        embed_shaders,
        material::{stone_material, surface_material, StoneMaterial},
        TreeMaterial,
    };

    let mut app = headless_app();
    app.add_plugins((
        MaterialPlugin::<TreeMaterial>::default(),
        MaterialPlugin::<StoneMaterial>::default(),
    ));
    embed_shaders(&mut app);
    app.finish();
    app.cleanup();

    let server = app.world().resource::<AssetServer>().clone();
    let target = render_target(&mut app);
    let mut textures = Vec::new();
    let world = app.world_mut();
    let mut materials = Vec::new();
    for surface in [Surface::LeafYellow, Surface::Trunk] {
        let (material, loading) = surface_material(surface.spec(), &server, true);
        textures.extend(loading);
        materials.push(world.resource_mut::<Assets<TreeMaterial>>().add(material));
    }
    let rock = Surface::Rock03.spec();
    let (material, loading) = stone_material(rock, rock.stone.as_ref().unwrap(), &server);
    textures.extend(loading);
    let stone = world.resource_mut::<Assets<StoneMaterial>>().add(material);
    let cube = world.resource_mut::<Assets<Mesh>>().add(
        Mesh::from(Cuboid::new(0.5, 1.0, 0.5))
            .with_generated_tangents()
            .unwrap(),
    );
    world.spawn((
        Camera3d::default(),
        Camera {
            target: RenderTarget::Image(target.into()),
            ..default()
        },
        DepthPrepass,
        NormalPrepass,
        Transform::from_xyz(0.0, 1.0, 4.0).looking_at(Vec3::Y, Vec3::Y),
    ));
    world.spawn((
        DirectionalLight {
            shadows_enabled: true,
            ..default()
        },
        Transform::from_xyz(1.0, 3.0, 1.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    for (x, material) in [-1.0, 1.0].into_iter().zip(materials) {
        world.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(material),
            Transform::from_xyz(x, 0.5, 0.0),
        ));
    }
    world.spawn((
        Mesh3d(cube.clone()),
        MeshMaterial3d(stone),
        Transform::from_xyz(0.0, 0.5, -1.0),
    ));

    // the materials are prepared once their textures are in
    let started = Instant::now();
    while textures
        .iter()
        .any(|texture| !matches!(server.load_state(texture), LoadState::Loaded))
    {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the textures never loaded"
        );
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    let ok = compile_pipelines(&mut app);
    // whether a pipeline's fragment shader is the stones' variant
    let is_stone = |descriptor: &PipelineDescriptor| {
        let PipelineDescriptor::RenderPipelineDescriptor(descriptor) = descriptor else {
            return false;
        };
        descriptor.fragment.as_ref().is_some_and(|fragment| {
            fragment.shader_defs.iter().any(
                |def| matches!(def, ShaderDefVal::Bool(name, true) if name == "LANDSCAPE_STONE"),
            )
        })
    };
    let stone_ok = app
        .sub_app(RenderApp)
        .world()
        .resource::<PipelineCache>()
        .pipelines()
        .filter(|pipeline| {
            matches!(pipeline.state, CachedPipelineState::Ok(_)) && is_stone(&pipeline.descriptor)
        })
        .count();
    // the three surfaces' main, depth and normal prepass, and shadow passes
    assert!(ok >= 9, "only {ok} pipelines compiled");
    assert!(stone_ok >= 1, "no stone pipeline compiled");
}
