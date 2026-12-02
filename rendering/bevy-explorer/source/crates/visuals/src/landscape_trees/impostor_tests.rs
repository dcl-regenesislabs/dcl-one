use std::{
    f32::consts::PI,
    path::PathBuf,
    time::{Duration, Instant},
};

use bevy::{
    asset::LoadState,
    gltf::{Gltf, GltfPlugin},
    log::LogPlugin,
    prelude::*,
    render::{
        mesh::{skinning::SkinnedMeshInverseBindposes, MeshAabb},
        pipelined_rendering::PipelinedRenderingPlugin,
    },
    scene::ScenePlugin,
    window::ExitCondition,
    winit::WinitPlugin,
};

use super::{
    bake::{
        add_bake_systems, baked_prototypes, check_written, colour_tile, normal_tile,
        normal_tile_size, tile_size, ImpostorBake, Stage,
    },
    impostor::{
        atlas_files, box_centre, frame_radius, grid_position, tree_impostor_plugin, view_axes,
        view_direction, TreeImpostor, GRID_SIZE,
    },
    layout::{TreeLayout, TreeLayouts},
    lod::{
        impostor_box, impostor_range, impostor_transform, lod_for, model_range, range_ends,
        screen_height, spawned_at, switch_distance, ImpostorDraw, ImpostorsEnabled, Lod,
        ModelRange, Spawned, FADE,
    },
    material::{StoneMaterial, TreeMaterial},
    prototypes::PROTOTYPES,
    spawn_tests::{layout, open_land, settle},
    LandscapeTreeAssets, LandscapeTreesPlugin, Tree, ASSET_DIR, IMPOSTOR_DIR,
};
use crate::solids::Solid;

const TREES: [usize; 3] = [5, 6, 7];

#[test]
fn lod_thresholds_match_unity() {
    for tree in TREES {
        assert_eq!(lod_for(tree, 0.1), Lod::Impostor, "{tree}");
        assert_eq!(lod_for(tree, 0.01), Lod::Culled, "{tree}");
    }
    // Tree01 and Tree02 keep their model to about 0.204 of the view, Tree03 to about 0.25
    assert_eq!(lod_for(5, 0.21), Lod::Mesh);
    assert_eq!(lod_for(5, 0.2), Lod::Impostor);
    assert_eq!(lod_for(6, 0.21), Lod::Mesh);
    assert_eq!(lod_for(6, 0.2), Lod::Impostor);
    assert_eq!(lod_for(7, 0.25), Lod::Mesh);
    assert_eq!(lod_for(7, 0.24), Lod::Impostor);
    // and their impostor to about 0.0196, 0.0203 and 0.0366
    assert_eq!(lod_for(5, 0.0197), Lod::Impostor);
    assert_eq!(lod_for(5, 0.0195), Lod::Culled);
    assert_eq!(lod_for(6, 0.0204), Lod::Impostor);
    assert_eq!(lod_for(6, 0.0202), Lod::Culled);
    assert_eq!(lod_for(7, 0.037), Lod::Impostor);
    assert_eq!(lod_for(7, 0.036), Lod::Culled);
    // the bushes' own groups
    assert_eq!(lod_for(0, 0.078), Lod::Mesh);
    assert_eq!(lod_for(0, 0.077), Lod::Impostor);
    assert_eq!(lod_for(0, 0.0013), Lod::Impostor);
    assert_eq!(lod_for(0, 0.0012), Lod::Culled);
    assert_eq!(lod_for(1, 0.087), Lod::Mesh);
    assert_eq!(lod_for(1, 0.086), Lod::Impostor);
    assert_eq!(lod_for(1, 0.0026), Lod::Impostor);
    assert_eq!(lod_for(1, 0.0025), Lod::Culled);
}

#[test]
fn rocks_have_no_impostor() {
    for (stone, prototype) in PROTOTYPES.iter().enumerate().take(5).skip(2) {
        assert!(prototype.lod.impostor.is_none());
        assert_eq!(lod_for(stone, 0.0211), Lod::Mesh, "{stone}");
        assert_eq!(lod_for(stone, 0.0209), Lod::Culled, "{stone}");
        assert_eq!(lod_for(stone, 0.001), Lod::Culled, "{stone}");
    }
}

/// The screen height is the group's size over the view's height at its distance, under the
/// player camera's default 60 degrees: Tree01 at scale 1 leaves its model about 92 m out.
#[test]
fn screen_height_follows_the_view() {
    let fov = PI / 3.0;
    let switch = 21.718613 * 0.5 / (0.2036845 * (fov * 0.5).tan());
    assert!((switch - 92.35).abs() < 0.05, "{switch}");
    assert!((switch_distance(5, 0.2036845) - switch).abs() < 1e-3);
    assert_eq!(lod_for(5, screen_height(5, 1.0, switch - 0.01)), Lod::Mesh);
    assert_eq!(
        lod_for(5, screen_height(5, 1.0, switch + 0.01)),
        Lod::Impostor
    );
    // twice as big, twice as far
    assert!((screen_height(5, 2.0, 200.0) - screen_height(5, 1.0, 100.0)).abs() < 1e-6);
}

/// The grid's views look down on the model or level with it, each cell's direction falls back on
/// its cell, and a view's image axes are those of a camera there with the world's up.
#[test]
fn view_grid_covers_the_upper_hemisphere() {
    for y in 0..GRID_SIZE {
        for x in 0..GRID_SIZE {
            let cell = UVec2::new(x, y);
            let direction = view_direction(cell, GRID_SIZE);
            assert!((direction.length() - 1.0).abs() < 1e-5);
            assert!(direction.y > -1e-6, "{cell}: {direction}");
            let edge = x == 0 || y == 0 || x == GRID_SIZE - 1 || y == GRID_SIZE - 1;
            assert_eq!(
                direction.y.abs() < 1e-5,
                edge,
                "{cell}: level on the edge only"
            );
            assert!(grid_position(direction, GRID_SIZE).abs_diff_eq(cell.as_vec2(), 1e-4));
            let (right, up) = view_axes(direction);
            assert!(right.dot(direction).abs() < 1e-5 && up.dot(direction).abs() < 1e-5);
            assert!(
                right.y.abs() < 1e-5 && up.y > 0.0,
                "{cell}: the image stands upright"
            );
            let camera = Transform::default().looking_to(-direction, Vec3::Y);
            assert!(camera.right().abs_diff_eq(right, 1e-4));
            assert!(camera.up().abs_diff_eq(up, 1e-4));
        }
    }
}

/// The impostor draws on the box of its model's bounds.
/// An impostor's box is its model's bounds, and stands at the instance's origin as the model's
/// meshes do: a range is measured from its entity's origin, so one origin keeps the model's
/// fade and the impostor's in step from wherever the camera looks, high above a tall tree
/// included.
#[test]
fn impostor_box_is_the_models_bounds() {
    for prototype in baked_prototypes() {
        let transform = impostor_transform(prototype);
        assert_eq!(transform.scale, PROTOTYPES[prototype].size());
        assert_eq!(transform.translation, Vec3::ZERO);
        let aabb = impostor_box(prototype).compute_aabb().unwrap();
        let centre = transform.transform_point(aabb.center.into());
        assert!(centre.abs_diff_eq(PROTOTYPES[prototype].centre(), 1e-4));
        let size = Vec3::from(aabb.half_extents) * 2.0 * transform.scale;
        assert!(size.abs_diff_eq(PROTOTYPES[prototype].size(), 1e-4));
        // the shader finds the same centre from its material
        assert!(box_centre(prototype).abs_diff_eq(aabb.center.into(), 1e-6));
        // the views frame a sphere inside the one around it, by the share its material holds
        let half_diagonal = (transform.scale * 0.5).length();
        assert!(frame_radius(prototype) < half_diagonal);
        let material = TreeImpostor::new(prototype, default(), default());
        assert!((material.grid.y * half_diagonal - frame_radius(prototype)).abs() < 1e-4);
        assert_eq!(material.centre.truncate(), box_centre(prototype));
    }
}

/// Over the last tenth of its range a model dithers out while its impostor dithers in, and both
/// are spawned wherever either shows; the impostor's own range ends the same way.
#[test]
fn model_and_impostor_overlap_over_the_fade() {
    for prototype in baked_prototypes() {
        for scale in [1.0, 2.5] {
            let (mesh, far) = range_ends(prototype, scale, true);
            let model = model_range(prototype, scale);
            let impostor = impostor_range(prototype, scale);
            assert_eq!(model.start_margin, 0.0..0.0);
            assert_eq!(model.end_margin, mesh * (1.0 - FADE)..mesh);
            assert_eq!(impostor.end_margin, far * (1.0 - FADE)..far);
            // the impostor's fade is as long as the model's and starts no later
            let lead = model.end_margin.start - impostor.start_margin.start;
            assert!(lead > 0.0 && lead < mesh * 0.05, "{lead}");
            let length = |range: &std::ops::Range<f32>| range.end - range.start;
            assert!((length(&impostor.start_margin) - length(&model.end_margin)).abs() < 1e-3);

            let model_only = Spawned {
                model: true,
                impostor: false,
            };
            let impostor_only = Spawned {
                model: false,
                impostor: true,
            };
            let both = Spawned {
                model: true,
                impostor: true,
            };
            let at = |distance| spawned_at(prototype, scale, distance, true);
            assert_eq!(at(mesh * 0.5), model_only);
            for distance in [impostor.start_margin.start, mesh * 0.95, mesh] {
                assert_eq!(at(distance), both, "{distance}");
            }
            assert_eq!(at(mesh * 1.5), impostor_only);
            assert_eq!(at(far), impostor_only);
            assert_eq!(at(far * 1.2), Spawned::default());
            // without impostors the model still dithers out, into nothing
            let alone = |distance| spawned_at(prototype, scale, distance, false);
            assert_eq!(alone(mesh), model_only);
            assert_eq!(alone(mesh * 1.5), Spawned::default());
        }
    }
}

/// A shot averages down into its tile in linear light, premultiplied by its coverage; the normal
/// under the colour shot's coverage, with the covered pixels' depth.
#[test]
fn shots_average_into_premultiplied_tiles() {
    let side = 512usize;
    // the left half of the shot covered: mid grey in the colour shot, a normal along +x with
    // depth 0.75 in the other (0.5 encodes as 188 in sRGB, 1.0 as 255)
    let mut colour = vec![0u8; side * side * 4];
    let mut normal = vec![0u8; side * side * 4];
    for row in 0..side {
        for column in 0..side / 2 {
            let at = (row * side + column) * 4;
            colour[at..at + 4].copy_from_slice(&[188, 188, 188, 255]);
            normal[at..at + 4].copy_from_slice(&[255, 188, 188, 191]);
        }
    }
    let mask: Vec<u8> = colour
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect();
    // one texel for the whole shot: half covered
    let texel = colour_tile(&colour, 1);
    // half of 0.5 in linear light is 0.25, which sRGB stores as 137
    assert!(texel[0].abs_diff(137) <= 1 && texel[1] == texel[0] && texel[2] == texel[0]);
    assert!(texel[3].abs_diff(128) <= 1, "{texel:?}");
    let texel = normal_tile(&normal, &mask, 1);
    // half of +x about 0.5, and the covered half's depth
    assert!(texel[0].abs_diff(191) <= 1, "{texel:?}");
    assert!(
        texel[1].abs_diff(128) <= 1 && texel[2].abs_diff(128) <= 1,
        "{texel:?}"
    );
    assert!(texel[3].abs_diff(191) <= 1, "{texel:?}");
    // two texels a side: the covered ones in full, the others empty with the middle depth
    let texels = colour_tile(&colour, 2);
    assert_eq!(texels[..4], [188, 188, 188, 255]);
    assert_eq!(texels[4..8], [0, 0, 0, 0]);
    let texels = normal_tile(&normal, &mask, 2);
    assert!(texels[0] == 255 && texels[1].abs_diff(128) <= 1 && texels[3] == 191);
    assert_eq!(texels[4..8], [128, 128, 128, 128]);
}

fn wait_loaded(app: &mut App, handles: &[UntypedHandle]) {
    let server = app.world().resource::<AssetServer>().clone();
    // The files decode on the IO task pool, which every test in the process shares: wait on the
    // clock, not on a count of frames.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.update();
        let pending: Vec<_> = handles
            .iter()
            .filter(|handle| {
                !matches!(
                    server.load_state(handle.id()),
                    LoadState::Loaded | LoadState::Failed(_)
                )
            })
            .map(|handle| handle.path().cloned())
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
    for handle in handles {
        assert!(
            matches!(server.load_state(handle.id()), LoadState::Loaded),
            "{:?}: {:?}",
            handle.path(),
            server.load_state(handle.id())
        );
    }
}

/// The embedded atlases load as images of the grid's views at their prototype's tile sizes: the
/// colour's, and half of it for the normal and depth.
#[test]
fn impostor_atlases_load_embedded() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        ImagePlugin::default(),
        assets::EmbedAssetsPlugin,
    ));
    app.finish();
    app.cleanup();
    let server = app.world().resource::<AssetServer>().clone();
    let atlases: Vec<(usize, u32, Handle<Image>)> = baked_prototypes()
        .flat_map(|prototype| {
            let [colour, normal] = atlas_files(PROTOTYPES[prototype].asset);
            [
                (colour, tile_size(prototype)),
                (normal, normal_tile_size(prototype)),
            ]
            .map(|(file, tile)| {
                let atlas = server.load(format!("{IMPOSTOR_DIR}/{file}"));
                (prototype, tile, atlas)
            })
        })
        .collect();
    // the three trees and the two bushes, two atlases each
    assert_eq!(
        atlases
            .iter()
            .map(|(prototype, ..)| *prototype)
            .collect::<Vec<_>>(),
        [0, 0, 1, 1, 5, 5, 6, 6, 7, 7]
    );
    let handles: Vec<_> = atlases
        .iter()
        .map(|(.., handle)| handle.clone().untyped())
        .collect();
    wait_loaded(&mut app, &handles);
    let images = app.world().resource::<Assets<Image>>();
    for (_, tile, handle) in atlases {
        let image = images.get(&handle).unwrap();
        let side = GRID_SIZE * tile;
        assert_eq!(image.size(), UVec2::splat(side), "{:?}", handle.path());
    }
}

/// The models' bounds as the prototypes list them are those of the embedded models.
#[test]
fn bounds_match_the_models() {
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
    .init_asset::<AnimationClip>();
    app.finish();
    app.cleanup();
    let server = app.world().resource::<AssetServer>().clone();
    let models: Vec<Handle<Gltf>> = PROTOTYPES
        .iter()
        .map(|prototype| server.load(format!("{ASSET_DIR}/{}.glb", prototype.asset)))
        .collect();
    let handles: Vec<_> = models
        .iter()
        .map(|handle| handle.clone().untyped())
        .collect();
    wait_loaded(&mut app, &handles);
    let gltfs = app.world().resource::<Assets<Gltf>>();
    let meshes = app.world().resource::<Assets<bevy::gltf::GltfMesh>>();
    let mesh_assets = app.world().resource::<Assets<Mesh>>();
    for (prototype, handle) in PROTOTYPES.iter().zip(&models) {
        let gltf = gltfs.get(handle).unwrap();
        let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
        let mut reach = 0.0f32;
        for mesh in &gltf.meshes {
            for primitive in &meshes.get(mesh).unwrap().primitives {
                let mesh = mesh_assets.get(&primitive.mesh).unwrap();
                let aabb = mesh.compute_aabb().unwrap();
                min = min.min(aabb.min().into());
                max = max.max(aabb.max().into());
                let positions = mesh
                    .attribute(Mesh::ATTRIBUTE_POSITION)
                    .and_then(|positions| positions.as_float3())
                    .unwrap();
                for position in positions {
                    reach = reach.max(Vec3::from_array(*position).distance(prototype.centre()));
                }
            }
        }
        assert!(
            min.abs_diff_eq(prototype.bounds.0, 1e-4) && max.abs_diff_eq(prototype.bounds.1, 1e-4),
            "{}: {min} {max}",
            prototype.name
        );
        assert!(
            (reach - prototype.reach).abs() < 1e-3,
            "{}: reach {reach}",
            prototype.name
        );
    }
}

/// Tree01's first instance of the open land around the origin, its entity, and where it stands.
fn a_tree01(app: &mut App) -> ((IVec2, u32), Vec3) {
    let layout = layout(false);
    super::spawn_tests::spawned(app)
        .into_iter()
        .find(|tree| layout.instances(tree.parcel)[tree.index as usize].prototype == 5)
        .map(|tree| ((tree.parcel, tree.index), tree.transform.translation))
        .expect("a Tree01 near the origin")
}

fn look_from(app: &mut App, position: Vec3) {
    let mut camera = app
        .world_mut()
        .query_filtered::<&mut GlobalTransform, With<common::structs::PrimaryCamera>>();
    *camera.single_mut(app.world_mut()).unwrap() = GlobalTransform::from_translation(position);
    app.update();
}

#[derive(Debug, PartialEq)]
enum Drawn {
    Model,
    Impostor,
}

/// The instance's entity, whether it is solid, and what it draws.
fn drawn(app: &mut App, key: (IVec2, u32)) -> Option<(Entity, bool, Vec<Drawn>)> {
    let mut trees = app
        .world_mut()
        .query::<(Entity, &Tree, Has<Solid>, Option<&Children>)>();
    let (entity, solid, children) = trees
        .iter(app.world())
        .find(|(_, tree, _, _)| (tree.parcel, tree.index) == key)
        .map(|(entity, _, solid, children)| {
            (
                entity,
                solid,
                children
                    .map(|children| children.to_vec())
                    .unwrap_or_default(),
            )
        })?;
    let world = app.world();
    let drawn = children
        .into_iter()
        .map(|child| {
            if world.get::<SceneRoot>(child).is_some() {
                Drawn::Model
            } else {
                assert!(world.get::<MeshMaterial3d<TreeImpostor>>(child).is_some());
                Drawn::Impostor
            }
        })
        .collect();
    Some((entity, solid, drawn))
}

/// Near, a tree draws its model; further, its impostor, on the same solid entity; far, nothing.
#[test]
fn lod_follows_the_camera() {
    let mut app = open_land(6, Vec3::ZERO);
    settle(&mut app);
    let (key, position) = a_tree01(&mut app);

    look_from(&mut app, position + Vec3::new(10.0, 2.0, 0.0));
    let (entity, solid, near) = drawn(&mut app, key).expect("drawn near");
    assert!(solid);
    assert_eq!(near, [Drawn::Model]);

    look_from(&mut app, position + Vec3::new(300.0, 2.0, 0.0));
    let (same, solid, far) = drawn(&mut app, key).expect("drawn further out");
    assert_eq!(same, entity, "the instance keeps its entity");
    assert!(solid, "and its colliders");
    assert_eq!(far, [Drawn::Impostor]);
    let mut added = app.world_mut().query_filtered::<(), Added<Tree>>();
    app.update();
    assert_eq!(added.iter(app.world()).count(), 0, "nothing respawns");

    // over the fade both are spawned, each with the range it shows over
    let transform = *app.world().get::<Transform>(entity).unwrap();
    let reference = transform.transform_point(PROTOTYPES[5].lod.reference);
    let (mesh, _) = range_ends(5, transform.scale.y, true);
    look_from(&mut app, reference + Vec3::X * mesh * 0.95);
    let (_, _, mut fading) = drawn(&mut app, key).expect("drawn over the fade");
    fading.sort_by_key(|drawn| *drawn == Drawn::Impostor);
    assert_eq!(fading, [Drawn::Model, Drawn::Impostor]);
    let children = app.world().get::<Children>(entity).unwrap().to_vec();
    for child in children {
        let world = app.world();
        if let Some(range) = world.get::<ModelRange>(child) {
            assert!(range.0 == model_range(5, transform.scale.y));
        } else {
            let range = world.get::<bevy::render::view::VisibilityRange>(child);
            assert!(range == Some(&impostor_range(5, transform.scale.y)));
            // measured from the instance's origin, as the model's is
            let origin = world.get::<Transform>(child).unwrap().translation;
            assert_eq!(origin, Vec3::ZERO);
        }
    }

    look_from(&mut app, position + Vec3::new(5000.0, 2.0, 0.0));
    assert!(drawn(&mut app, key).is_none(), "culled");

    look_from(&mut app, position + Vec3::new(10.0, 2.0, 0.0));
    assert_eq!(drawn(&mut app, key).expect("back").2, [Drawn::Model]);
}

/// Without impostors, a tree past its model's range is culled.
#[test]
fn impostors_off_culls_past_the_mesh() {
    let mut app = open_land(6, Vec3::ZERO);
    settle(&mut app);
    let (key, position) = a_tree01(&mut app);
    app.world_mut().resource_mut::<ImpostorsEnabled>().0 = false;

    look_from(&mut app, position + Vec3::new(300.0, 2.0, 0.0));
    assert!(drawn(&mut app, key).is_none());
    look_from(&mut app, position + Vec3::new(10.0, 2.0, 0.0));
    assert_eq!(drawn(&mut app, key).expect("near").2, [Drawn::Model]);

    app.world_mut().resource_mut::<ImpostorsEnabled>().0 = true;
    look_from(&mut app, position + Vec3::new(300.0, 2.0, 0.0));
    assert_eq!(drawn(&mut app, key).expect("impostor").2, [Drawn::Impostor]);
}

/// Zooming the camera changes no instance's class and works nothing out again: the switches are
/// measured under the player camera's default field of view.
#[test]
fn zoom_leaves_the_classes_alone() {
    use super::lod::TreeInstances;

    let mut app = open_land(6, Vec3::ZERO);
    settle(&mut app);
    let (_, position) = a_tree01(&mut app);
    look_from(&mut app, position + Vec3::new(150.0, 2.0, 0.0));
    let counts = app.world().resource::<TreeInstances>().counts();
    let passes = app.world().resource::<TreeInstances>().passes();
    for fov in [10f32, 120.0, 60.0] {
        let mut projection = app
            .world_mut()
            .query_filtered::<&mut Projection, With<common::structs::PrimaryCamera>>();
        *projection.single_mut(app.world_mut()).unwrap() =
            Projection::Perspective(PerspectiveProjection {
                fov: fov.to_radians(),
                ..default()
            });
        app.update();
        let instances = app.world().resource::<TreeInstances>();
        assert_eq!(instances.counts(), counts, "at {fov} degrees");
        assert_eq!(instances.passes(), passes, "at {fov} degrees");
    }
}

/// The plugin gives each prototype with an impostor its material, and the materials' atlases
/// their mips.
#[test]
fn impostor_materials_hold_their_atlases() {
    use super::{add_texture_mips, dress_trees, setup, TreeWind};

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
    .init_asset::<TreeMaterial>()
    .init_asset::<StoneMaterial>()
    .init_asset::<TreeImpostor>()
    .init_resource::<TreeWind>()
    .add_systems(Startup, setup)
    .add_systems(Update, add_texture_mips)
    .add_systems(PostUpdate, dress_trees);
    app.finish();
    app.cleanup();
    app.update();
    let atlases: Vec<_> = app
        .world()
        .resource::<ImpostorDraw>()
        .atlases
        .iter()
        .map(|handle| handle.clone().untyped())
        .collect();
    assert_eq!(atlases.len(), 10);
    wait_loaded(&mut app, &atlases);
    app.update();

    let draw = app.world().resource::<ImpostorDraw>();
    let materials = app.world().resource::<Assets<TreeImpostor>>();
    let images = app.world().resource::<Assets<Image>>();
    for (prototype, material) in draw.materials.iter().enumerate() {
        assert_eq!(
            material.is_some(),
            PROTOTYPES[prototype].lod.impostor.is_some()
        );
        let Some(material) = material.as_ref().and_then(|handle| materials.get(handle)) else {
            continue;
        };
        assert_eq!(material.grid.x, GRID_SIZE as f32);
        for (atlas, srgb) in [(&material.colour, true), (&material.normal_depth, false)] {
            let image = images.get(atlas).unwrap();
            assert_eq!(image.texture_descriptor.format.is_srgb(), srgb);
            // every level, down to one texel for the whole atlas
            assert_eq!(
                image.texture_descriptor.mip_level_count,
                image.width().ilog2() + 1
            );
        }
    }
}

/// A renderer with no window and no tree plugins.
fn windowless_renderer() -> App {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<LogPlugin>()
            .disable::<WinitPlugin>()
            // keeps the render app in this app, so the pipeline cache is readable
            .disable::<PipelinedRenderingPlugin>()
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                close_when_requested: false,
            }),
    );
    app
}

/// A renderer with no window: the tree material, the impostors' and the bake's.
fn gpu_app() -> App {
    let mut app = windowless_renderer();
    app.add_plugins((
        assets::EmbedAssetsPlugin,
        MaterialPlugin::<TreeMaterial>::default(),
        tree_impostor_plugin(),
    ));
    // the bake's system holds the wind while it runs
    app.init_resource::<super::TreeWind>();
    add_bake_systems(&mut app);
    super::embed_shaders(&mut app);
    app
}

/// The real landscape trees plugin finishes outside preview mode, where it brings the bake.
/// Needs a GPU, so `#[ignore]`d and skipped by CI:
///
/// ```text
/// cargo test -p visuals landscape_trees_plugin_finishes -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn landscape_trees_plugin_finishes_outside_preview_mode() {
    let mut app = windowless_renderer();
    app.insert_resource(common::structs::PreviewMode::default());
    app.add_plugins((assets::EmbedAssetsPlugin, LandscapeTreesPlugin));
    app.finish();
    app.cleanup();
}

/// A range keeps its place in the renderer's table of ranges while other ranges come and go. The
/// renderer copies that place into a mesh's instance data only when the mesh itself changes, so
/// a range that moved would leave every tree standing by to fade over another tree's distances:
/// trees vanish and return as the camera walks. Needs a GPU, so `#[ignore]`d:
///
/// ```text
/// cargo test -p visuals a_range_keeps_its_place -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn a_range_keeps_its_place_as_others_come_and_go() {
    use bevy::render::{view::RenderVisibilityRanges, RenderApp};

    let mut app = windowless_renderer();
    app.finish();
    app.cleanup();
    let place = |app: &App, entity: Entity| {
        app.sub_app(RenderApp)
            .world()
            .resource::<RenderVisibilityRanges>()
            .lod_index_for_entity(entity.into())
    };

    // three trees of three sizes, each with its own range
    let [first, second, third] =
        [0.9, 1.0, 1.1].map(|scale| app.world_mut().spawn(model_range(5, scale)).id());
    app.update();
    let (second_place, third_place) = (place(&app, second), place(&app, third));
    assert!(second_place.is_some() && third_place.is_some());
    assert_ne!(second_place, third_place);

    // one goes
    app.world_mut().despawn(first);
    app.update();
    assert_eq!(place(&app, second), second_place);
    assert_eq!(place(&app, third), third_place);

    // another comes, with the impostor's range, and one of the first size returns
    let impostor = app.world_mut().spawn(impostor_range(5, 1.0)).id();
    let returned = app.world_mut().spawn(model_range(5, 0.9)).id();
    app.update();
    assert_eq!(place(&app, second), second_place);
    assert_eq!(place(&app, third), third_place);
    let places = [second, third, impostor, returned].map(|entity| place(&app, entity));
    for (i, a) in places.iter().enumerate() {
        assert!(a.is_some());
        assert!(!places[..i].contains(a), "two ranges share a place");
    }
}

/// The trees' shaders compile on this machine's adapter: a leaf surface and the trunk as they
/// draw, with the prepasses, a shadowing light and a range to dither out over, and as each pass
/// of the bake writes them; and an embedded impostor, dithering in. Needs a GPU, so `#[ignore]`d
/// and skipped by CI:
///
/// ```text
/// cargo test -p visuals tree_bake_shader_compiles -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn tree_bake_shader_compiles() {
    use bevy::{
        asset::RenderAssetUsages,
        core_pipeline::prepass::{DepthPrepass, NormalPrepass},
        render::{
            camera::RenderTarget,
            render_resource::{
                CachedPipelineState, Extent3d, PipelineCache, PipelineDescriptor, ShaderRef,
                TextureDimension, TextureFormat, TextureUsages,
            },
            RenderApp,
        },
    };

    use super::{
        bake::{Pass, TreeBake, TreeBakeMaterial},
        impostor::atlas_settings,
        material::{surface_material, Surface},
    };

    let mut app = gpu_app();
    app.finish();
    app.cleanup();

    let server = app.world().resource::<AssetServer>().clone();
    let world = app.world_mut();
    let mut textures: Vec<UntypedHandle> = Vec::new();
    let cube = world.resource_mut::<Assets<Mesh>>().add(
        Mesh::from(Cuboid::new(0.5, 1.0, 0.5))
            .with_generated_tangents()
            .unwrap(),
    );
    for (x, surface) in [(-1.0, Surface::LeafYellow), (1.0, Surface::Trunk)] {
        let (material, loading) = surface_material(surface.spec(), &server, false);
        textures.extend(loading.into_iter().map(|texture| texture.untyped()));
        for (z, pass) in [(-2.0, Pass::Colour), (-4.0, Pass::Normal)] {
            let baked = world
                .resource_mut::<Assets<TreeBakeMaterial>>()
                .add(TreeBakeMaterial {
                    base: material.base.clone(),
                    extension: TreeBake::new(pass),
                });
            world.spawn((
                Mesh3d(cube.clone()),
                MeshMaterial3d(baked),
                Transform::from_xyz(x, 0.5, z),
            ));
        }
        let material = world.resource_mut::<Assets<TreeMaterial>>().add(material);
        world.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(material),
            Transform::from_xyz(x, 0.5, 0.0),
            model_range(5, 1.0),
        ));
    }
    let [colour, normal_depth] = atlas_files(PROTOTYPES[5].asset);
    let colour: Handle<Image> =
        server.load_with_settings(format!("{IMPOSTOR_DIR}/{colour}"), atlas_settings(true));
    let normal_depth: Handle<Image> = server.load_with_settings(
        format!("{IMPOSTOR_DIR}/{normal_depth}"),
        atlas_settings(false),
    );
    textures.extend([colour.clone().untyped(), normal_depth.clone().untyped()]);
    let impostor = world
        .resource_mut::<Assets<TreeImpostor>>()
        .add(TreeImpostor::new(5, colour, normal_depth));
    let unit = world.resource_mut::<Assets<Mesh>>().add(impostor_box(5));
    world.spawn((
        Mesh3d(unit),
        MeshMaterial3d(impostor),
        Transform::from_xyz(0.0, 1.5, 0.0),
        // half way in at the camera's distance
        bevy::render::view::VisibilityRange {
            start_margin: 0.0..8.0,
            end_margin: 100.0..110.0,
            use_aabb: false,
        },
    ));
    let mut target = Image::new_fill(
        Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 0],
        TextureFormat::Bgra8UnormSrgb,
        RenderAssetUsages::all(),
    );
    target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
    let target = world.resource_mut::<Assets<Image>>().add(target);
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
    wait_loaded(&mut app, &textures);

    let shader = |shader: ShaderRef| match shader {
        ShaderRef::Path(path) => server.load::<Shader>(path).id(),
        _ => unreachable!(),
    };
    let impostor_shader = shader(super::tree_impostor_shader());
    let bake_shader = shader(super::tree_bake_shader());
    let started = Instant::now();
    let mut frames = 0;
    let (ok, baking, drawing, errors) = loop {
        app.update();
        frames += 1;
        let cache = app.sub_app(RenderApp).world().resource::<PipelineCache>();
        let (mut ok, mut baking, mut drawing, mut pending) = (0, 0, 0, 0);
        let mut errors = Vec::new();
        for pipeline in cache.pipelines() {
            let fragment = match &pipeline.descriptor {
                PipelineDescriptor::RenderPipelineDescriptor(descriptor) => descriptor
                    .fragment
                    .as_ref()
                    .map(|fragment| fragment.shader.id()),
                _ => None,
            };
            match &pipeline.state {
                CachedPipelineState::Ok(_) => {
                    ok += 1;
                    baking += usize::from(fragment == Some(bake_shader));
                    drawing += usize::from(fragment == Some(impostor_shader));
                }
                CachedPipelineState::Err(error) => errors.push(error.to_string()),
                _ => pending += 1,
            }
        }
        // a few frames queue every pipeline; then they compile in the background
        if frames > 20 && pending == 0 {
            break (ok, baking, drawing, errors);
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{pending} pipelines still compiling"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    println!("{ok} pipelines compiled, {baking} of them baking, {drawing} drawing impostors");
    assert!(
        errors.is_empty(),
        "pipeline errors:\n{}",
        errors.join("\n\n")
    );
    // the leaf (cut out) and the trunk (opaque) bake
    assert!(baking >= 2, "only {baking} bake pipelines compiled");
    assert!(drawing >= 1, "no impostor pipeline compiled");
}

/// Bakes the impostors the client embeds, into `LANDSCAPE_IMPOSTORS_OUT` (the system's temporary
/// folder without it), and checks each frames its model. Needs a GPU, so `#[ignore]`d. From the
/// workspace folder (the test runs in the crate's, so the path is absolute):
///
/// ```text
/// LANDSCAPE_IMPOSTORS_OUT="$PWD/crates/assets/src/assets/landscape/impostors" \
///   cargo test -p visuals bake_landscape_impostors -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs a GPU; run with --ignored"]
fn bake_landscape_impostors() {
    use bevy::render::view::VisibilitySystems;

    use super::{
        add_texture_mips, apply_tree_wind, dress_trees, layout::TreeLayoutLoader, setup, TreeWind,
    };

    let out_dir = std::env::var_os("LANDSCAPE_IMPOSTORS_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("landscape_impostors"));
    std::fs::create_dir_all(&out_dir).unwrap();

    let mut app = gpu_app();
    // `setup` makes the stones' materials too
    app.add_plugins(MaterialPlugin::<StoneMaterial>::default())
        .init_asset::<TreeLayout>()
        .init_asset::<TreeLayouts>()
        .init_asset_loader::<TreeLayoutLoader>()
        .init_resource::<TreeWind>()
        .add_systems(Startup, setup)
        .add_systems(Update, (add_texture_mips, apply_tree_wind))
        .add_systems(
            PostUpdate,
            dress_trees.before(VisibilitySystems::CalculateBounds),
        );
    app.finish();
    app.cleanup();
    let since = std::time::SystemTime::now();
    app.insert_resource(ImpostorBake::new(out_dir.clone()));

    let started = Instant::now();
    loop {
        app.update();
        let stage = app.world().resource::<ImpostorBake>().stage();
        if stage == Stage::Finished {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(600),
            "the bake stalled at {stage:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(app.world().resource::<TreeWind>().0, "the wind is back");
    assert_eq!(app.world().resource::<ImpostorBake>().error(), None);

    let heights = app.world().resource::<ImpostorBake>().heights.clone();
    let mut misfits = Vec::new();
    for prototype in baked_prototypes() {
        let prototype_ = &PROTOTYPES[prototype];
        let paths = app.world().resource::<ImpostorBake>().paths(prototype);
        let mut bytes = 0;
        for path in &paths {
            // written by this run, not left from an earlier one
            check_written(path, since).unwrap();
            bytes += std::fs::metadata(path).unwrap().len();
        }
        let path = &paths[0];
        let height = heights
            .iter()
            .find(|(baked, _)| *baked == prototype)
            .map(|(_, height)| *height)
            .expect("baked");
        let model = prototype_.size().y;
        println!(
            "{}: {bytes} bytes, radius {:.3} m, silhouette {height:.3} m of {model:.3} m",
            path.display(),
            frame_radius(prototype)
        );
        // A tree's trunk and crown reach its bounds' bottom and top, so its silhouette spans
        // them; a bush's leaf cards are cut out at their edges, so its silhouette lies inside
        // them. Either way nothing is cropped, and the frame's scale is the radius it was given.
        let texel = frame_radius(prototype) * 2.0 / tile_size(prototype) as f32;
        let fits = if TREES.contains(&prototype) {
            (height / model - 1.0).abs() < 0.05
        } else {
            height <= model + texel && height > model * 0.5
        };
        if !fits {
            misfits.push(format!(
                "{}: the side views show {height} m of a {model} m model",
                prototype_.name
            ));
        }
    }
    assert!(misfits.is_empty(), "{misfits:#?}");
}

/// What the classes cost at the default and the farthest landscape distance, from the city's east
/// edge with every parcel of the layout counted as empty land (more than the client ever has in
/// range): the first pass, which works out every class and spawns the nearest `SPAWN_BUDGET`
/// instances that draw, the frames until the rest have spawned, a pass after each one-step move,
/// and a frame with the camera still. Timings in this build's profile; run in release for the
/// client's figures:
///
/// ```text
/// cargo test -p visuals lod_pass_cost -- --ignored --nocapture
/// ```
#[test]
#[ignore = "a measurement; run with --ignored"]
fn lod_pass_cost() {
    for distance in [1000.0, 7000.0] {
        lod_cost_at(distance);
    }
}

fn lod_cost_at(distance: f32) {
    use common::{
        structs::{PrimaryCamera, PLAYER_CAMERA_FOV},
        terrain::TerrainTargets,
    };

    use super::{desired_trees, lod::update_lods, lod::TreeInstances};
    use crate::terrain::TerrainSurface;

    let layout = layout(false);
    let edge = Vec3::new(150.0 * 16.0 + 8.0, 0.0, -8.0);
    let desired = desired_trees(&layout, edge, distance, |_| true);
    let total = desired.len();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TerrainSurface::settled(&TerrainTargets::default()))
        .init_resource::<TreeInstances>()
        .init_resource::<ImpostorsEnabled>()
        .init_resource::<ImpostorDraw>()
        .insert_resource(LandscapeTreeAssets {
            genesis: default(),
            worlds: default(),
            scenes: default(),
            meshes: default(),
        })
        .add_systems(Update, update_lods);
    let camera = app
        .world_mut()
        .spawn((
            PrimaryCamera::default(),
            GlobalTransform::from_translation(edge + Vec3::Y * 2.0),
            Projection::Perspective(PerspectiveProjection {
                fov: PLAYER_CAMERA_FOV,
                ..default()
            }),
        ))
        .id();
    app.update();
    let surface = TerrainSurface::settled(&TerrainTargets::default());
    app.world_mut()
        .resource_scope(|world, mut instances: Mut<TreeInstances>| {
            instances.replace(&mut world.commands(), &surface, desired);
        });
    app.world_mut().flush();

    let started = Instant::now();
    app.update();
    let first = started.elapsed();
    let started = Instant::now();
    let mut fill_frames = 0;
    while app.world().resource::<TreeInstances>().pending() {
        app.update();
        fill_frames += 1;
    }
    let fill = started.elapsed();
    let counts = app.world().resource::<TreeInstances>().counts();

    let steps = 100;
    let started = Instant::now();
    for step in 1..=steps {
        *app.world_mut().get_mut::<GlobalTransform>(camera).unwrap() =
            GlobalTransform::from_translation(edge + Vec3::new(-(step as f32), 2.0, 0.0));
        app.update();
    }
    let moving = started.elapsed() / steps;
    let started = Instant::now();
    for _ in 0..steps {
        app.update();
    }
    let still = started.elapsed() / steps;
    let (model_batches, impostor_batches, impostors) =
        app.world().resource::<TreeInstances>().batches();

    // the player crossing into the next parcel: the instances in range again, and the change
    let started = Instant::now();
    let next = desired_trees(&layout, edge - Vec3::X * 16.0, distance, |_| true);
    let scan = started.elapsed();
    let started = Instant::now();
    app.world_mut()
        .resource_scope(|world, mut instances: Mut<TreeInstances>| {
            instances.replace(&mut world.commands(), &surface, next);
        });
    app.world_mut().flush();
    let replace = started.elapsed();
    println!(
        "at {distance} m: {total} instances in range; mesh / impostor / culled {counts:?}; \
         first pass {first:?}, then {fill_frames} frames to spawn the rest in {fill:?}, a frame after a step {moving:?}, a still frame {still:?}; \
         on a parcel change, the scan {scan:?} and the update of the list {replace:?}; \
         batches: {model_batches} of models, {impostor_batches} of impostors over {impostors} impostors"
    );
}
