use bevy::{
    gltf::Gltf,
    platform::{
        collections::{HashMap, HashSet},
        time::Instant,
    },
    render::mesh::PrimitiveTopology,
    scene::{scene_spawner_system, InstanceId, ScenePlugin, SceneSpawner},
    transform::components::TransformTreeChanged,
};
use common::structs::AppConfig;
use dcl_component::{proto_components::sdk::components::PbGltfContainer, SceneEntityId};
use dcl_types::SceneId;
use prost::Message;
use scene_material::{SceneBounds, SceneMaterial};

use super::*;
use crate::{renderer_context::RendererSceneContext, update_world::ComponentTracker, SceneEntity};

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), ScenePlugin))
        .init_asset::<Gltf>()
        .init_asset::<StandardMaterial>()
        .init_asset::<SceneMaterial>()
        .init_asset::<AnimationGraph>()
        .init_asset::<AnimationClip>()
        .init_asset::<Mesh>()
        .init_resource::<AppConfig>()
        .init_resource::<GltfNameCache>()
        .init_resource::<SharedGltfs>()
        .init_resource::<SharedMeshes>()
        .init_resource::<ColliderShapes>()
        .init_resource::<ProcessingDeadline>()
        .init_resource::<SlowestProcessing>()
        .register_type::<Transform>()
        .register_type::<GlobalTransform>()
        .register_type::<TransformTreeChanged>()
        .register_type::<Visibility>()
        .register_type::<InheritedVisibility>()
        .register_type::<ViewVisibility>()
        .register_type::<Name>()
        .add_systems(SpawnScene, update_ready_gltfs.after(scene_spawner_system))
        .add_observer(on_gltf_container_removed);
    app
}

/// A scene root, with a context only once `give_context` runs: without one `update_ready_gltfs`
/// cannot process its glTFs yet.
fn scene_root(app: &mut App) -> Entity {
    app.world_mut().spawn_empty().id()
}

fn give_context(app: &mut App, root: Entity) {
    app.world_mut().entity_mut(root).insert((
        RendererSceneContext::new(
            SceneId(root),
            "hash".to_owned(),
            String::new(),
            false,
            0,
            String::new(),
            IVec2::ZERO,
            HashSet::default(),
            Vec::new(),
            SceneBounds::default(),
            Vec::new(),
            root,
            0.0,
            false,
            "",
            false,
            false,
        ),
        SceneResourceLookup::default(),
        ComponentTracker::default(),
    ));
}

/// A glTF container in `root` whose model is a node named `nodes[0]` with the other names as
/// its children, spawned the way `update_gltf` spawns it.
fn spawn_container(app: &mut App, root: Entity, nodes: &[&str]) -> (Entity, InstanceId) {
    let world = app.world_mut();

    let mut model = World::new();
    let top = model
        .spawn((
            Transform::default(),
            Visibility::Inherited,
            Name::new(nodes[0].to_owned()),
        ))
        .id();
    for name in &nodes[1..] {
        model.spawn((
            Transform::default(),
            Visibility::Inherited,
            Name::new(name.to_string()),
            ChildOf(top),
        ));
    }
    let h_scene = world.resource_mut::<Assets<Scene>>().add(Scene::new(model));
    let h_gltf = world.resource_mut::<Assets<Gltf>>().add(Gltf {
        scenes: vec![h_scene.clone()],
        named_scenes: HashMap::default(),
        meshes: Vec::new(),
        named_meshes: HashMap::default(),
        materials: Vec::new(),
        named_materials: HashMap::default(),
        nodes: Vec::new(),
        named_nodes: HashMap::default(),
        skins: Vec::new(),
        named_skins: HashMap::default(),
        default_scene: Some(h_scene.clone()),
        animations: Vec::new(),
        named_animations: HashMap::default(),
        source: None,
    });

    let container = world
        .spawn((
            SceneEntity {
                root,
                scene_id: SceneId(root),
                id: SceneEntityId {
                    id: 512,
                    generation: 0,
                },
            },
            GltfDefinition(PbGltfContainer::default()),
            GltfHandle(h_gltf),
        ))
        .id();
    let instance = world
        .resource_mut::<SceneSpawner>()
        .spawn_as_child_hidden(h_scene, container);
    world
        .entity_mut(container)
        .insert(GltfLoaded::start(Some(instance)));
    (container, instance)
}

/// From now on processing starts past its deadline each frame, so it processes one node.
fn one_node_per_frame(app: &mut App) {
    let past = Instant::now();
    app.world_mut()
        .resource_mut::<SceneSpawner>()
        .set_spawn_deadline(Some(past));
    app.insert_resource(ProcessingDeadline(Some(past)));
}

fn is_processed(app: &App, container: Entity) -> bool {
    app.world().get::<GltfProcessed>(container).is_some()
}

fn node_visibility(app: &App, container: Entity) -> Option<Visibility> {
    let node = app.world().get::<Children>(container).expect("the node")[0];
    app.world().get::<Visibility>(node).copied()
}

/// The spawned node named `name`.
fn node(app: &mut App, name: &str) -> Entity {
    app.world_mut()
        .query::<(Entity, &Name)>()
        .iter(app.world())
        .find(|(_, node)| node.as_str() == name)
        .map(|(entity, _)| entity)
        .expect("a node with that name")
}

fn has_node(app: &mut App, name: &str) -> bool {
    app.world_mut()
        .query::<&Name>()
        .iter(app.world())
        .any(|node| node.as_str() == name)
}

/// A glTF container in `root` with nothing to process: its file failed or has no scene.
fn spawn_empty_container(app: &mut App, root: Entity) -> Entity {
    app.world_mut()
        .spawn((
            SceneEntity {
                root,
                scene_id: SceneId(root),
                id: SceneEntityId {
                    id: 513,
                    generation: 0,
                },
            },
            GltfDefinition(PbGltfContainer::default()),
            GltfHandle(Handle::default()),
            GltfLoaded::start(None),
        ))
        .id()
}

/// The node paths processing recorded, sorted.
fn processed_names(app: &App, container: Entity) -> Vec<String> {
    let mut names: Vec<_> = app
        .world()
        .get::<GltfProcessed>(container)
        .expect("a processed container")
        .named_nodes
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

#[test]
fn a_processed_gltf_is_revealed() {
    let mut app = app();
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    let (container, _) = spawn_container(&mut app, root, &["node"]);

    app.update();

    assert!(is_processed(&app, container));
    assert_eq!(
        node_visibility(&app, container),
        Some(Visibility::Inherited)
    );
}

#[test]
fn a_gltf_waiting_to_be_processed_stays_hidden() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (container, instance) = spawn_container(&mut app, root, &["node"]);

    app.update();

    assert!(app
        .world()
        .resource::<SceneSpawner>()
        .instance_is_ready(instance));
    assert!(!is_processed(&app, container));
    assert_eq!(node_visibility(&app, container), Some(Visibility::Hidden));
}

#[test]
fn past_its_deadline_processing_takes_one_node_per_frame() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (container, _) = spawn_container(&mut app, root, &["top", "a", "b"]);
    // spawned whole, not processed: no context yet
    app.update();
    give_context(&mut app, root);
    one_node_per_frame(&mut app);

    app.update();
    app.update();
    assert!(!is_processed(&app, container));
    assert_eq!(node_visibility(&app, container), Some(Visibility::Hidden));

    app.update();
    assert!(is_processed(&app, container));
    assert_eq!(
        node_visibility(&app, container),
        Some(Visibility::Inherited)
    );
}

#[test]
fn a_gltf_processed_over_frames_names_every_node() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (container, _) = spawn_container(&mut app, root, &["top", "a", "b"]);
    app.update();
    give_context(&mut app, root);
    one_node_per_frame(&mut app);

    while !is_processed(&app, container) {
        app.update();
    }

    assert_eq!(processed_names(&app, container), ["top", "top/a", "top/b"]);
}

#[test]
fn a_light_node_despawned_by_an_earlier_slice_does_not_stop_processing() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (container, _) = spawn_container(&mut app, root, &["top", "sun", "moon", "a"]);
    // spawned whole, not processed: no context yet
    app.update();
    // processing despawns directional lights; with two, whatever the node order, a later
    // frame goes back to the model after one of them is gone
    for name in ["sun", "moon"] {
        let light = node(&mut app, name);
        app.world_mut()
            .entity_mut(light)
            .insert(DirectionalLight::default());
    }
    give_context(&mut app, root);
    one_node_per_frame(&mut app);

    for _ in 0..4 {
        app.update();
    }

    assert!(is_processed(&app, container));
    assert_eq!(processed_names(&app, container), ["top", "top/a"]);
    assert_eq!(
        node_visibility(&app, container),
        Some(Visibility::Inherited)
    );
}

fn triangle() -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    )
}

#[test]
fn a_model_whose_material_is_gone_is_spawned_again() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (container, instance) = spawn_container(&mut app, root, &["top", "painted"]);
    // spawned whole, not processed: no context yet
    app.update();
    let mesh = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(triangle());
    let mut materials = app.world_mut().resource_mut::<Assets<StandardMaterial>>();
    let material = materials.add(StandardMaterial::default());
    materials.remove(&material);
    let painted = node(&mut app, "painted");
    app.world_mut()
        .entity_mut(painted)
        .insert((Mesh3d(mesh), MeshMaterial3d(material)));
    give_context(&mut app, root);

    app.update();
    // update_gltf spawns a container again once it has no GltfLoaded
    assert!(app.world().get::<GltfLoaded>(container).is_none());

    app.update();
    assert!(!app
        .world()
        .resource::<SceneSpawner>()
        .instance_is_ready(instance));
}

/// Nodes of every model that processing has reached.
fn processed_nodes(app: &mut App) -> usize {
    app.world_mut()
        .query_filtered::<(), (With<Name>, With<ContainerEntity>)>()
        .iter(app.world())
        .count()
}

#[test]
fn a_gltf_in_progress_finishes_before_the_next_one_starts() {
    let mut app = app();
    let (first_scene, second_scene) = (scene_root(&mut app), scene_root(&mut app));
    let (first, _) = spawn_container(&mut app, first_scene, &["top", "a"]);
    let (second, _) = spawn_container(&mut app, second_scene, &["top", "a"]);
    app.update();
    one_node_per_frame(&mut app);
    // the later model starts first: the earlier one's scene has no context yet
    give_context(&mut app, second_scene);
    app.update();
    give_context(&mut app, first_scene);
    assert_eq!(processed_nodes(&mut app), 1);

    // the earlier model comes first in the query: only the order processing keeps puts the
    // started one before it
    app.update();
    assert!(is_processed(&app, second));
    assert!(!is_processed(&app, first));
    assert_eq!(processed_nodes(&mut app), 2);

    app.update();
    app.update();
    assert!(is_processed(&app, first));
}

#[test]
fn without_a_deadline_every_gltf_is_processed_at_once() {
    let mut app = app();
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    let (first, _) = spawn_container(&mut app, root, &["top", "a", "b"]);
    let (second, _) = spawn_container(&mut app, root, &["top", "a"]);

    app.update();

    assert!(is_processed(&app, first) && is_processed(&app, second));
}

#[test]
fn removing_the_container_drops_its_progress() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (container, _) = spawn_container(&mut app, root, &["top", "a", "b"]);
    app.update();
    give_context(&mut app, root);
    one_node_per_frame(&mut app);
    app.update();
    // processing has started: one node is done
    assert_eq!(processed_nodes(&mut app), 1);
    assert!(!is_processed(&app, container));

    app.world_mut()
        .entity_mut(container)
        .remove::<GltfDefinition>();
    app.update();

    assert!(app.world().get::<GltfProcessing>(container).is_none());
    // and its model, whose nodes processed so far already collide
    assert!(!has_node(&mut app, "top"));
    assert!(!has_node(&mut app, "a"));
}

/// What an animated model leaves on its container.
fn animated(app: &mut App, container: Entity) {
    app.world_mut().entity_mut(container).insert((
        AnimationPlayer::default(),
        AnimationGraphHandle::default(),
        Clips {
            default: None,
            named: HashMap::default(),
        },
        PlaysOnce,
    ));
}

fn is_animated(app: &App, container: Entity) -> bool {
    let container = app.world().entity(container);
    container.contains::<AnimationPlayer>()
        || container.contains::<AnimationGraphHandle>()
        || container.contains::<Clips>()
        || container.contains::<PlaysOnce>()
}

#[test]
fn a_model_without_animations_drops_the_player_of_the_model_it_replaces() {
    let mut app = app();
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    let (container, _) = spawn_container(&mut app, root, &["node"]);
    animated(&mut app, container);

    app.update();

    assert!(is_processed(&app, container));
    assert!(!is_animated(&app, container));
}

#[test]
fn removing_the_container_drops_its_player() {
    let mut app = app();
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    let (container, _) = spawn_container(&mut app, root, &["node"]);
    app.update();
    animated(&mut app, container);

    app.world_mut()
        .entity_mut(container)
        .remove::<GltfDefinition>();
    app.update();

    assert!(!is_animated(&app, container));
}

#[test]
fn removing_the_container_while_its_model_spawns_leaves_nothing() {
    let mut app = app();
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    // the spawner's deadline too: it writes one entity a frame
    one_node_per_frame(&mut app);
    let (container, instance) = spawn_container(&mut app, root, &["top", "a", "b"]);
    app.update();
    let spawner = |app: &App| {
        app.world()
            .resource::<SceneSpawner>()
            .instance_is_ready(instance)
    };
    assert!(!spawner(&app));

    app.world_mut()
        .entity_mut(container)
        .remove::<GltfDefinition>();
    for _ in 0..4 {
        app.update();
    }

    assert!(!spawner(&app));
    assert!(!has_node(&mut app, "top"));
    assert!(!has_node(&mut app, "a"));
}

#[test]
fn a_model_with_nothing_to_process_does_not_wait_behind_one_in_progress() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (busy, _) = spawn_container(&mut app, root, &["top", "a", "b"]);
    app.update();
    give_context(&mut app, root);
    one_node_per_frame(&mut app);
    app.update();
    let empty = spawn_empty_container(&mut app, root);

    app.update();

    assert!(is_processed(&app, empty));
    assert!(!is_processed(&app, busy));
}

/// The name of the primitive `spawn_mesh_node` gives its node.
const PRIMITIVE: &str = "mesh";

/// A glTF container in `root` whose model is a node named `name` with one primitive, laid out
/// as the loader does it: the node has the name and the extras, and its child, named
/// [`PRIMITIVE`], has the mesh. Spawned whole and not processed: the scene has no context yet.
fn spawn_mesh_node(app: &mut App, root: Entity, name: &str, mesh: Mesh) -> Entity {
    let (container, _) = spawn_container(app, root, &[name, PRIMITIVE]);
    app.update();
    let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
    let primitive = node(app, PRIMITIVE);
    app.world_mut().entity_mut(primitive).insert(Mesh3d(mesh));
    container
}

/// Gives the spawned node named `name` the glTF extras `json`.
fn give_extras(app: &mut App, name: &str, json: &str) {
    let node = node(app, name);
    app.world_mut().entity_mut(node).insert(GltfExtras {
        value: json.to_owned(),
    });
}

/// Sets the masks the container gives its visible and its invisible meshes.
fn set_container_masks(
    app: &mut App,
    container: Entity,
    visible: Option<u32>,
    invisible: Option<u32>,
) {
    let mut definition = app
        .world_mut()
        .get_mut::<GltfDefinition>(container)
        .expect("the container");
    definition.0.visible_meshes_collision_mask = visible;
    definition.0.invisible_meshes_collision_mask = invisible;
}

/// Processes the models of `root`, then gives the mask of the collider the primitive got.
fn processed_collider_mask<T: ColliderType>(app: &mut App, root: Entity) -> Option<u32> {
    give_context(app, root);
    app.update();
    let primitive = node(app, PRIMITIVE);
    app.world()
        .get::<MeshCollider<T>>(primitive)
        .map(|collider| collider.collision_mask)
}

#[test]
fn a_nodes_collider_mask_extra_beats_the_containers_mask() {
    let mut app = app();
    let root = scene_root(&mut app);
    let container = spawn_mesh_node(&mut app, root, "floor_collider", triangle());
    set_container_masks(&mut app, container, None, Some(512));
    give_extras(&mut app, "floor_collider", r#"{"dcl_collider_mask":256}"#);

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(256)
    );
}

#[test]
fn a_primitives_collider_mask_extra_is_read_too() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "floor_collider", triangle());
    give_extras(&mut app, PRIMITIVE, r#"{"dcl_collider_mask":256}"#);

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(256)
    );
}

#[test]
fn the_extra_spelled_collision_mask_is_read_too() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "floor_collider", triangle());
    give_extras(&mut app, "floor_collider", r#"{"dcl_collision_mask":256}"#);

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(256)
    );
}

#[test]
fn a_node_naming_its_mask_both_ways_gets_the_collider_mask_one() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "floor_collider", triangle());
    give_extras(
        &mut app,
        "floor_collider",
        r#"{"dcl_collider_mask":256,"dcl_collision_mask":512}"#,
    );

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(256)
    );
}

#[test]
fn a_collider_mask_extra_that_is_not_a_u32_leaves_the_other_spelling() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "floor_collider", triangle());
    give_extras(
        &mut app,
        "floor_collider",
        r#"{"dcl_collider_mask":"256","dcl_collision_mask":512}"#,
    );

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(512)
    );
}

#[test]
fn a_node_with_other_extras_leaves_the_containers_visible_mask() {
    let mut app = app();
    let root = scene_root(&mut app);
    let container = spawn_mesh_node(&mut app, root, "wall", triangle());
    let pointer_only = ColliderLayer::ClPointer as u32;
    set_container_masks(&mut app, container, Some(pointer_only), None);
    give_extras(&mut app, "wall", r#"{"author":"someone"}"#);

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(pointer_only)
    );
}

#[test]
fn a_node_with_other_extras_leaves_the_containers_invisible_mask() {
    let mut app = app();
    let root = scene_root(&mut app);
    let container = spawn_mesh_node(&mut app, root, "wall_collider", triangle());
    set_container_masks(&mut app, container, None, Some(512));
    give_extras(&mut app, "wall_collider", r#"{"author":"someone"}"#);

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(512)
    );
}

#[test]
fn a_trigger_under_a_node_with_other_extras_gets_the_containers_invisible_mask() {
    let mut app = app();
    let root = scene_root(&mut app);
    let container = spawn_mesh_node(&mut app, root, "zone_trigger", triangle());
    set_container_masks(&mut app, container, None, Some(512));
    give_extras(&mut app, "zone_trigger", r#"{"author":"someone"}"#);

    assert_eq!(
        processed_collider_mask::<CtTrigger>(&mut app, root),
        Some(512)
    );
}

#[test]
fn a_skinned_mesh_under_a_node_with_other_extras_gets_no_collider() {
    let mut app = app();
    let root = scene_root(&mut app);
    let skinned = triangle()
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_JOINT_INDEX,
            VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]; 3]);
    spawn_mesh_node(&mut app, root, "arm_collider", skinned);
    let primitive = node(&mut app, PRIMITIVE);
    app.world_mut().entity_mut(primitive).insert(SkinnedMesh {
        inverse_bindposes: Handle::default(),
        joints: Vec::new(),
    });
    give_extras(&mut app, "arm_collider", r#"{"author":"someone"}"#);

    assert_eq!(processed_collider_mask::<CtCollider>(&mut app, root), None);
    // processed as a skinned mesh, which is what leaves it without a collider
    assert!(app.world().get::<NoFrustumCulling>(primitive).is_some());
}

#[test]
fn a_file_with_its_data_inside_references_no_file() {
    assert!(uris_in_file([None, Some("data:image/png;base64,AAAA")]));
    assert!(uris_in_file([]));
    assert!(!uris_in_file([None, Some("textures/wood.png")]));
    assert!(!uris_in_file([Some("model.bin")]));
    assert!(!uris_in_file([Some("data:tex.png")]));
}

/// A container in `root` whose node `primitive` draws a new triangle, ready to be processed.
fn spawn_triangle(app: &mut App, root: Entity, primitive: &str) -> (Entity, Handle<Mesh>) {
    spawn_drawn_mesh(app, root, primitive, triangle())
}

/// A container in `root` whose node `primitive` draws `mesh`, ready to be processed.
fn spawn_drawn_mesh(
    app: &mut App,
    root: Entity,
    primitive: &str,
    mesh: Mesh,
) -> (Entity, Handle<Mesh>) {
    let (container, _) = spawn_container(app, root, &[&format!("top_{primitive}"), primitive]);
    app.update();
    let mesh = app.world().resource::<AssetServer>().add(mesh);
    let node = node(app, primitive);
    app.world_mut()
        .entity_mut(node)
        .insert(Mesh3d(mesh.clone()));
    (container, mesh)
}

/// The mesh the node `primitive` draws.
fn drawn_mesh(app: &mut App, primitive: &str) -> AssetId<Mesh> {
    let node = node(app, primitive);
    app.world().get::<Mesh3d>(node).expect("a mesh").id()
}

#[test]
fn two_scenes_with_the_same_mesh_draw_one_copy() {
    let mut app = app();
    let roots = [scene_root(&mut app), scene_root(&mut app)];
    let primitives = ["primitive_a", "primitive_b"];
    for (root, primitive) in roots.into_iter().zip(primitives) {
        spawn_triangle(&mut app, root, primitive);
    }
    for root in roots {
        give_context(&mut app, root);
    }
    app.update();

    let [a, b] = primitives.map(|primitive| drawn_mesh(&mut app, primitive));
    assert_eq!(a, b);
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 1);
    for root in roots {
        let lookup = app.world().get::<SceneResourceLookup>(root).unwrap();
        assert_eq!(lookup.mesh_ids_by_hash.len(), 1);
    }
}

#[test]
fn without_a_salt_a_scene_takes_only_its_own_cached_mesh() {
    let mut app = app();
    // `getrandom` failing cannot be caused from a test
    app.world_mut().resource_mut::<SharedMeshes>().hash_salt = None;
    let [a, b] = [scene_root(&mut app), scene_root(&mut app)];

    // scene A: two containers with the triangle
    spawn_triangle(&mut app, a, "a_first");
    spawn_triangle(&mut app, a, "a_second");
    give_context(&mut app, a);
    app.update();
    let a_mesh = drawn_mesh(&mut app, "a_first");
    assert_eq!(drawn_mesh(&mut app, "a_second"), a_mesh);

    // scene B: one container with the same triangle
    spawn_triangle(&mut app, b, "b_first");
    give_context(&mut app, b);
    app.update();
    let b_mesh = drawn_mesh(&mut app, "b_first");
    assert_ne!(b_mesh, a_mesh);

    // a later container of A
    let context = app
        .world_mut()
        .entity_mut(a)
        .take::<RendererSceneContext>()
        .expect("a context");
    let (_, a_later) = spawn_triangle(&mut app, a, "a_later");
    app.world_mut().entity_mut(a).insert(context);
    app.update();
    let lookup = app.world().get::<SceneResourceLookup>(a).unwrap();
    assert!(lookup
        .mesh_ids_by_hash
        .values()
        .any(|id| *id == a_later.id()));
    assert_eq!(drawn_mesh(&mut app, "a_later"), a_later.id());
}

/// [`app`] that also runs `update_gltf`, with an ipfs client that has nothing to read.
fn update_app() -> App {
    use bevy::asset::io::memory::{Dir, MemoryAssetReader};

    let mut app = app();
    let ipfs = ipfs::IpfsResource {
        inner: std::sync::Arc::new(ipfs::IpfsIo::new(
            false,
            Box::new(MemoryAssetReader {
                root: Dir::default(),
            }),
            None,
            Default::default(),
            1,
            tokio::sync::mpsc::unbounded_channel().0,
        )),
    };
    app.init_asset::<ipfs::EntityDefinition>()
        .init_asset::<Image>()
        .init_resource::<crate::ScenePointers>()
        .init_resource::<crate::LiveScenes>()
        .init_resource::<crate::PortableScenes>()
        .insert_resource(ipfs)
        .add_systems(Update, update_gltf);
    app
}

/// A container in `root` whose model, a node named `name`, the asset server reports loaded, and
/// whose definition is the source already acted on.
fn spawn_loaded_container(app: &mut App, root: Entity, name: &str) -> Entity {
    let mut model = World::new();
    model.spawn((
        Transform::default(),
        Visibility::Inherited,
        Name::new(name.to_owned()),
    ));
    let world = app.world_mut();
    let h_scene = world.resource_mut::<Assets<Scene>>().add(Scene::new(model));
    let h_gltf = world.resource::<AssetServer>().add(Gltf {
        scenes: vec![h_scene.clone()],
        named_scenes: HashMap::default(),
        meshes: Vec::new(),
        named_meshes: HashMap::default(),
        materials: Vec::new(),
        named_materials: HashMap::default(),
        nodes: Vec::new(),
        named_nodes: HashMap::default(),
        skins: Vec::new(),
        named_skins: HashMap::default(),
        default_scene: Some(h_scene),
        animations: Vec::new(),
        named_animations: HashMap::default(),
        source: None,
    });
    let definition = PbGltfContainer {
        src: "model.glb".to_owned(),
        ..Default::default()
    };
    world
        .spawn((
            SceneEntity {
                root,
                scene_id: SceneId(root),
                id: SceneEntityId {
                    id: 512,
                    generation: 0,
                },
            },
            GltfDefinition(definition.clone()),
            GltfSource(definition),
            GltfHandle(h_gltf),
        ))
        .id()
}

#[test]
fn a_container_whose_definition_is_put_again_every_frame_is_spawned() {
    let mut app = update_app();
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    let container = spawn_loaded_container(&mut app, root, "model_node");

    // the same definition put again each frame
    for _ in 0..3 {
        let definition = app
            .world()
            .get::<GltfDefinition>(container)
            .unwrap()
            .0
            .clone();
        app.world_mut()
            .entity_mut(container)
            .insert(GltfDefinition(definition));
        app.update();
    }
    assert!(matches!(
        app.world().get::<GltfLoaded>(container),
        Some(GltfLoaded(Some(_)))
    ));
}

const URL: &str = "https://content.example/contents/bafkreimodel";

/// An app that keeps the shared caches as the explorer does.
fn sharing_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Gltf>()
        .init_asset::<Mesh>()
        .init_resource::<GltfNameCache>()
        .init_resource::<SharedGltfs>()
        .add_systems(Update, maintain_gltf_caches);
    app
}

/// A model loaded through the asset server, as a scene's glTF is.
fn load_model(app: &mut App) -> Handle<Gltf> {
    let model = Gltf {
        scenes: Vec::new(),
        named_scenes: HashMap::default(),
        meshes: Vec::new(),
        named_meshes: HashMap::default(),
        materials: Vec::new(),
        named_materials: HashMap::default(),
        nodes: Vec::new(),
        named_nodes: HashMap::default(),
        skins: Vec::new(),
        named_skins: HashMap::default(),
        default_scene: None,
        animations: Vec::new(),
        named_animations: HashMap::default(),
        source: None,
    };
    let handle = app.world().resource::<AssetServer>().add(model);
    app.update();
    handle
}

/// What a container whose model loaded as `h_gltf` from [`URL`] takes instead.
fn adopt(app: &mut App, h_gltf: &Handle<Gltf>, references_no_file: bool) -> Option<AssetId<Gltf>> {
    let asset_server = app.world().resource::<AssetServer>().clone();
    app.world_mut()
        .resource_mut::<SharedGltfs>()
        .adopt(
            &asset_server,
            GltfUrl(URL.to_owned()),
            h_gltf,
            references_no_file,
        )
        .map(|h_shared| h_shared.id())
}

/// Frames enough for a dropped asset's removal to reach the caches.
fn settle(app: &mut App) {
    for _ in 0..3 {
        app.update();
    }
}

#[test]
fn scenes_that_load_a_model_at_the_same_time_end_on_the_first_copy() {
    let mut app = sharing_app();
    let first = load_model(&mut app);
    let second = load_model(&mut app);

    assert_eq!(adopt(&mut app, &first, true), None);
    // the second copy, loaded
    assert_eq!(adopt(&mut app, &second, true), Some(first.id()));
    // the first copy, for another container
    assert_eq!(adopt(&mut app, &first, true), None);
    assert_eq!(app.world().resource::<SharedGltfs>().models(), 1);
}

#[test]
fn a_copy_that_loads_after_the_shared_one_goes_is_shared_instead() {
    let mut app = sharing_app();
    let first = load_model(&mut app);
    assert_eq!(adopt(&mut app, &first, true), None);
    let second = load_model(&mut app);

    // the first copy dropped while the second loads
    drop(first);
    assert_eq!(adopt(&mut app, &second, true), None);

    let third = load_model(&mut app);
    assert_eq!(adopt(&mut app, &third, true), Some(second.id()));
}

#[test]
fn a_model_that_references_other_files_is_not_shared() {
    let mut app = sharing_app();
    let first = load_model(&mut app);
    let second = load_model(&mut app);
    assert_eq!(adopt(&mut app, &first, false), None);
    assert_eq!(adopt(&mut app, &second, false), None);
    assert_eq!(app.world().resource::<SharedGltfs>().models(), 0);
}

#[test]
fn a_removed_model_is_no_longer_shared() {
    let mut app = sharing_app();
    let first = load_model(&mut app);
    assert_eq!(adopt(&mut app, &first, true), None);
    assert_eq!(app.world().resource::<SharedGltfs>().models(), 1);

    drop(first);
    settle(&mut app);
    assert_eq!(app.world().resource::<SharedGltfs>().models(), 0);
}

#[test]
fn a_shared_mesh_stays_until_the_last_scene_drawing_it_goes() {
    let mut app = app();
    app.add_systems(Update, maintain_shared_meshes);
    let roots = [scene_root(&mut app), scene_root(&mut app)];
    let containers = [("primitive_a", roots[0]), ("primitive_b", roots[1])]
        .map(|(primitive, root)| spawn_triangle(&mut app, root, primitive).0);
    for root in roots {
        give_context(&mut app, root);
    }
    app.update();
    let shared_mesh = drawn_mesh(&mut app, "primitive_b");
    assert_eq!(drawn_mesh(&mut app, "primitive_a"), shared_mesh);

    app.world_mut().despawn(containers[0]);
    settle(&mut app);
    assert_eq!(drawn_mesh(&mut app, "primitive_b"), shared_mesh);
    assert!(app.world().resource::<Assets<Mesh>>().contains(shared_mesh));
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 1);

    app.world_mut().despawn(containers[1]);
    settle(&mut app);
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 0);
}

#[test]
fn a_shared_mesh_that_loads_again_is_converted_again() {
    let mut app = app();
    app.add_systems(Update, maintain_shared_meshes);
    let roots = [scene_root(&mut app), scene_root(&mut app)];
    for (primitive, root) in [("primitive_a", roots[0]), ("primitive_b", roots[1])] {
        spawn_triangle(&mut app, root, primitive);
    }
    for root in roots {
        give_context(&mut app, root);
    }
    app.update();
    let shared_mesh = drawn_mesh(&mut app, "primitive_b");

    // a model loading again puts its unconverted mesh under the labeled id, as the asset server
    // does: the asset replaced in place, then its load reported
    let mut loaded = triangle()
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_JOINT_INDEX,
            VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]; 3]);
    loaded.asset_usage = RenderAssetUsages::MAIN_WORLD;
    app.world_mut()
        .resource_mut::<Assets<Mesh>>()
        .insert(shared_mesh, loaded);
    app.world_mut()
        .send_event(AssetEvent::LoadedWithDependencies { id: shared_mesh });
    app.update();

    let mesh = app
        .world()
        .resource::<Assets<Mesh>>()
        .get(shared_mesh)
        .expect("the shared mesh");
    assert!(mesh.asset_usage.contains(RenderAssetUsages::RENDER_WORLD));
    assert!(mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_none());
    assert!(mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_none());
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 1);
}

/// A triangle with joints and weights, in main-world memory only, as the scene loader loads it.
fn loaded_jointed_triangle() -> Mesh {
    let mut mesh = triangle()
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_JOINT_INDEX,
            VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]; 3]);
    mesh.asset_usage = RenderAssetUsages::MAIN_WORLD;
    mesh
}

#[test]
fn the_same_data_skinned_and_unskinned_is_not_shared() {
    let mut app = app();
    let roots = [scene_root(&mut app), scene_root(&mut app)];
    spawn_drawn_mesh(&mut app, roots[0], "skinned", loaded_jointed_triangle());
    spawn_drawn_mesh(&mut app, roots[1], "unskinned", loaded_jointed_triangle());
    let skinned = node(&mut app, "skinned");
    app.world_mut().entity_mut(skinned).insert(SkinnedMesh {
        inverse_bindposes: Handle::default(),
        joints: Vec::new(),
    });
    for root in roots {
        give_context(&mut app, root);
    }
    app.update();

    assert_ne!(
        drawn_mesh(&mut app, "skinned"),
        drawn_mesh(&mut app, "unskinned")
    );
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 2);
}

#[test]
fn a_colliders_part_and_a_visuals_part_of_the_same_data_keep_their_own_meshes() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (colliders, _) = spawn_drawn_mesh(&mut app, root, "colliders", loaded_jointed_triangle());
    app.world_mut()
        .entity_mut(colliders)
        .insert(GltfPart::Colliders);
    let (visuals, _) = spawn_drawn_mesh(&mut app, root, "visuals", loaded_jointed_triangle());
    app.world_mut()
        .entity_mut(visuals)
        .insert(GltfPart::Visuals);
    give_context(&mut app, root);
    app.update();

    let lookup = app.world().get::<SceneResourceLookup>(root).unwrap();
    assert_eq!(lookup.mesh_ids_by_hash.len(), 2);
    let meshes = app.world().resource::<Assets<Mesh>>();
    for (&(_, drawn), &id) in &lookup.mesh_ids_by_hash {
        let usage = meshes.get(id).expect("a mesh").asset_usage;
        assert_eq!(usage.contains(RenderAssetUsages::RENDER_WORLD), drawn);
    }
}

#[test]
fn a_converted_mesh_is_not_changed_by_its_load_event() {
    let mut app = app();
    app.add_systems(Update, maintain_shared_meshes);
    let roots = [scene_root(&mut app), scene_root(&mut app)];
    for (primitive, root) in [("primitive_a", roots[0]), ("primitive_b", roots[1])] {
        spawn_drawn_mesh(&mut app, root, primitive, loaded_jointed_triangle());
    }
    for root in roots {
        give_context(&mut app, root);
    }
    app.update();
    let shared_mesh = drawn_mesh(&mut app, "primitive_b");

    // a first load's event, which the asset server sends after processing converted the mesh
    let mut cursor = app
        .world()
        .resource::<Events<AssetEvent<Mesh>>>()
        .get_cursor_current();
    app.world_mut()
        .send_event(AssetEvent::LoadedWithDependencies { id: shared_mesh });
    app.update();

    let events = app.world().resource::<Events<AssetEvent<Mesh>>>();
    assert!(!cursor
        .read(events)
        .any(|event| *event == AssetEvent::Modified { id: shared_mesh }));
}

/// What a `MeshRenderer` of `root` draws for `mesh`: `update_mesh`'s call.
fn renderer_mesh(app: &mut App, root: Entity, mesh: &Handle<Mesh>) -> Option<ProcessedMesh> {
    let world = app.world_mut();
    world.resource_scope(|world, mut shared: Mut<SharedMeshes>| {
        world.resource_scope(|world, mut meshes: Mut<Assets<Mesh>>| {
            let asset_server = world.resource::<AssetServer>().clone();
            let mut lookup = world
                .get_mut::<SceneResourceLookup>(root)
                .expect("a lookup");
            shared
                .get_or_convert(
                    mesh,
                    false,
                    true,
                    &mut lookup,
                    false,
                    &mut meshes,
                    &asset_server,
                )
                .map(|(mesh, ..)| mesh)
        })
    })
}

fn assert_drawable_without_joints(app: &App, id: AssetId<Mesh>) {
    let mesh = app
        .world()
        .resource::<Assets<Mesh>>()
        .get(id)
        .expect("the mesh");
    assert!(mesh.asset_usage.contains(RenderAssetUsages::RENDER_WORLD));
    assert!(mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_none());
    assert!(mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_none());
}

#[test]
fn a_mesh_renderer_after_a_container_hit_draws_the_shared_converted_mesh() {
    let mut app = app();
    let [a, b] = [scene_root(&mut app), scene_root(&mut app)];
    spawn_drawn_mesh(&mut app, a, "a", loaded_jointed_triangle());
    give_context(&mut app, a);
    app.update();
    let shared_mesh = drawn_mesh(&mut app, "a");

    // scene B's own copy of the same data, which its container takes from the cache
    let (_, b_own) = spawn_drawn_mesh(&mut app, b, "b", loaded_jointed_triangle());
    give_context(&mut app, b);
    app.update();
    assert_eq!(drawn_mesh(&mut app, "b"), shared_mesh);

    let drawn = renderer_mesh(&mut app, b, &b_own).expect("a mesh");
    assert_eq!(drawn.handle().id(), shared_mesh);
    assert_drawable_without_joints(&app, shared_mesh);
    let own = app.world().resource::<Assets<Mesh>>().get(&b_own).unwrap();
    assert!(!own.asset_usage.contains(RenderAssetUsages::RENDER_WORLD));
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 1);
}

#[test]
fn a_mesh_renderer_first_converts_and_the_container_reuses_it() {
    let mut app = app();
    let root = scene_root(&mut app);
    let (_, source) = spawn_drawn_mesh(&mut app, root, "node", loaded_jointed_triangle());
    // the renderer comes before the container's processing, which waits for the context
    app.world_mut()
        .entity_mut(root)
        .insert(SceneResourceLookup::default());
    app.update();
    let drawn = renderer_mesh(&mut app, root, &source).expect("a mesh");
    assert_drawable_without_joints(&app, drawn.handle().id());

    give_context(&mut app, root);
    app.update();
    assert_eq!(drawn_mesh(&mut app, "node"), drawn.handle().id());
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 1);
}

#[test]
fn a_reloaded_mesh_a_mesh_renderer_converted_is_converted_again() {
    let mut app = app();
    app.add_systems(Update, maintain_shared_meshes);
    let root = scene_root(&mut app);
    give_context(&mut app, root);
    let source = app
        .world()
        .resource::<AssetServer>()
        .add(loaded_jointed_triangle());
    app.update();
    let drawn = renderer_mesh(&mut app, root, &source).expect("a mesh");

    // a model loading again puts its unconverted mesh under the labeled id
    app.world_mut()
        .resource_mut::<Assets<Mesh>>()
        .insert(&source, loaded_jointed_triangle());
    app.world_mut()
        .send_event(AssetEvent::LoadedWithDependencies { id: source.id() });
    app.update();

    assert_drawable_without_joints(&app, drawn.handle().id());
    assert_eq!(app.world().resource::<SharedMeshes>().meshes(), 1);
}

/// Whether something besides this call holds the unscaled shape of `mesh`.
fn shape_held(app: &mut App, mesh: AssetId<Mesh>) -> bool {
    app.world_mut()
        .resource_scope(|world, mut shapes: Mut<ColliderShapes>| {
            shapes
                .unscaled_shape(mesh, world.resource::<Assets<Mesh>>())
                .is_some_and(|shape| std::sync::Arc::strong_count(&shape.0) > 1)
        })
}

/// The mesh of the collider the node `name` got.
fn collider_mesh<T: ColliderType>(app: &mut App, name: &str) -> Handle<Mesh> {
    let node = node(app, name);
    match app.world().get::<MeshCollider<T>>(node).map(|c| &c.shape) {
        Some(MeshColliderShape::Shape(_, h_mesh)) => h_mesh.clone(),
        other => panic!("the node's collider is {other:?}"),
    }
}

// a visible mesh with mask 0 builds no shape
#[test]
fn a_visible_mesh_without_a_collider_builds_no_shape() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "wall", triangle());

    assert_eq!(processed_collider_mask::<CtCollider>(&mut app, root), None);
    let mesh = drawn_mesh(&mut app, PRIMITIVE);
    assert!(!shape_held(&mut app, mesh));
}

// a collider node gets its shape, keyed by its mesh, and its default mask
#[test]
fn a_collider_node_builds_its_shape() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "floor_collider", triangle());

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(ColliderLayer::ClPhysics as u32 | ColliderLayer::ClPointer as u32)
    );
    let mesh = collider_mesh::<CtCollider>(&mut app, PRIMITIVE);
    assert!(shape_held(&mut app, mesh.id()));
}

// a mesh processed without a shape gets one once a later model makes a collider from it
#[test]
fn a_mesh_builds_its_shape_when_a_later_model_needs_a_collider() {
    let mut app = app();
    let root = scene_root(&mut app);
    let first = spawn_mesh_node(&mut app, root, "wall", triangle());
    give_context(&mut app, root);
    app.update();
    assert!(is_processed(&app, first));
    let primitive = node(&mut app, PRIMITIVE);
    assert!(app
        .world()
        .get::<MeshCollider<CtCollider>>(primitive)
        .is_none());
    let shared = app.world().get::<Mesh3d>(primitive).unwrap().0.clone();
    assert!(!shape_held(&mut app, shared.id()));

    // hold the second model back until its node has the same mesh
    let context = app
        .world_mut()
        .entity_mut(root)
        .take::<RendererSceneContext>()
        .expect("the context");
    let (second, _) = spawn_container(&mut app, root, &["wall2", "mesh2"]);
    app.update();
    let primitive2 = node(&mut app, "mesh2");
    app.world_mut()
        .entity_mut(primitive2)
        .insert(Mesh3d(shared.clone()));
    let pointer_only = ColliderLayer::ClPointer as u32;
    set_container_masks(&mut app, second, Some(pointer_only), None);
    app.world_mut().entity_mut(root).insert(context);
    app.update();

    assert!(is_processed(&app, second));
    assert_eq!(
        app.world()
            .get::<MeshCollider<CtCollider>>(primitive2)
            .map(|collider| collider.collision_mask),
        Some(pointer_only)
    );
    assert!(shape_held(&mut app, shared.id()));
}

// a node that only makes a trigger builds the shape its trigger needs
#[test]
fn a_trigger_node_builds_its_shape() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "zone_trigger", triangle());

    assert_eq!(
        processed_collider_mask::<CtTrigger>(&mut app, root),
        Some(ColliderLayer::ClPlayer as u32)
    );
    let primitive = node(&mut app, PRIMITIVE);
    assert!(app
        .world()
        .get::<MeshCollider<CtCollider>>(primitive)
        .is_none());
    let mesh = collider_mesh::<CtTrigger>(&mut app, PRIMITIVE);
    assert!(shape_held(&mut app, mesh.id()));
}

// the mesh cache keeps no shape: the collider node holds it, and it goes with the node's collider
#[test]
fn a_collider_node_is_the_only_holder_of_its_shape() {
    let mut app = app();
    let root = scene_root(&mut app);
    spawn_mesh_node(&mut app, root, "floor_collider", triangle());

    assert!(processed_collider_mask::<CtCollider>(&mut app, root).is_some());
    let h_mesh = collider_mesh::<CtCollider>(&mut app, PRIMITIVE);
    assert!(shape_held(&mut app, h_mesh.id()));

    let primitive = node(&mut app, PRIMITIVE);
    app.world_mut()
        .entity_mut(primitive)
        .remove::<MeshCollider<CtCollider>>();
    assert!(!shape_held(&mut app, h_mesh.id()));
}

// a skinned mesh's collider is built from the skinned mesh the node draws and keyed by it: no
// other mesh is made for it, and the mesh keeps the main-world data a rebuild reads
#[test]
fn a_skinned_collider_is_built_and_keyed_from_the_skinned_mesh() {
    let mut app = app();
    let root = scene_root(&mut app);
    let container = spawn_mesh_node(&mut app, root, "arm", loaded_jointed_triangle());
    let primitive = node(&mut app, PRIMITIVE);
    app.world_mut().entity_mut(primitive).insert(SkinnedMesh {
        inverse_bindposes: Handle::default(),
        joints: Vec::new(),
    });
    let pointer_only = ColliderLayer::ClPointer as u32;
    set_container_masks(&mut app, container, Some(pointer_only), None);

    assert_eq!(
        processed_collider_mask::<CtCollider>(&mut app, root),
        Some(pointer_only)
    );
    let h_mesh = collider_mesh::<CtCollider>(&mut app, PRIMITIVE);
    assert_eq!(h_mesh.id(), drawn_mesh(&mut app, PRIMITIVE));
    assert!(shape_held(&mut app, h_mesh.id()));
    let meshes = app.world().resource::<Assets<Mesh>>();
    assert_eq!(meshes.len(), 1);
    let mesh = meshes.get(&h_mesh).expect("the skinned mesh");
    assert!(mesh.asset_usage.contains(RenderAssetUsages::MAIN_WORLD));
    assert!(mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some());
}

/// [`app`] with the systems that follow a scene's writes, in the plugin's order.
fn written_app() -> App {
    use std::sync::Arc;

    use bevy::asset::io::memory::{Dir, MemoryAssetReader};
    use ipfs::{IpfsIo, IpfsResource};

    use crate::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

    let mut app = app();
    app.init_asset::<EntityDefinition>()
        .init_asset::<Image>()
        .init_resource::<ScenePointers>()
        .init_resource::<LiveScenes>()
        .init_resource::<PortableScenes>()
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
        })
        .add_systems(Update, model_write_systems());
    app
}

/// A glTF container as [`spawn_mesh_node`] spawns it, in a scene of [`written_app`].
fn spawn_written(app: &mut App, name: &str) -> (Entity, Entity) {
    spawn_written_nodes(app, &[name, PRIMITIVE])
}

/// A glTF container in a scene of [`written_app`]: under the scene's root, whose definition
/// `update_gltf` resolves a file in, and holding the value its model was loaded for. Its model
/// is the node `nodes[0]` with a primitive for each other name.
fn spawn_written_nodes(app: &mut App, nodes: &[&str]) -> (Entity, Entity) {
    let root = scene_root(app);
    let definition = app
        .world_mut()
        .resource_mut::<Assets<EntityDefinition>>()
        .add(EntityDefinition {
            id: "hash".to_owned(),
            ..Default::default()
        });
    app.world_mut()
        .entity_mut(root)
        .insert(SceneEntityDefinitionHandle(definition));
    let (container, _) = spawn_container(app, root, nodes);
    app.world_mut()
        .entity_mut(container)
        .insert((GltfSource(PbGltfContainer::default()), ChildOf(root)));
    app.update();
    for name in &nodes[1..] {
        let mesh = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(triangle());
        let primitive = node(app, name);
        app.world_mut().entity_mut(primitive).insert(Mesh3d(mesh));
    }
    (root, container)
}

/// Processes the models of `root`, whose `container` was loaded for the value it has now.
fn process_loaded(app: &mut App, root: Entity, container: Entity) {
    give_context(app, root);
    let definition = app.world().get::<GltfDefinition>(container).unwrap();
    let loaded_for = GltfSource(definition.0.clone());
    app.world_mut().entity_mut(container).insert(loaded_for);
    app.update();
}

/// The scene, having read what the engine wrote for it, writes the container's masks, and a
/// frame passes.
fn write_masks(
    app: &mut App,
    root: Entity,
    container: Entity,
    visible: Option<u32>,
    invisible: Option<u32>,
) {
    if let Some(mut context) = app.world_mut().get_mut::<RendererSceneContext>(root) {
        context.crdt_store.take_updates();
    }
    set_container_masks(app, container, visible, invisible);
    app.update();
}

/// The loading state of the container that the scene has yet to read.
fn told(app: &App, root: Entity, container: Entity) -> Option<LoadingState> {
    let id = app.world().get::<SceneEntity>(container).unwrap().id;
    let context = app.world().get::<RendererSceneContext>(root)?;
    let state = context
        .crdt_store
        .lww
        .get(&SceneComponentId::GLTF_CONTAINER_LOADING_STATE)?;
    if !state.updates.contains(&id) {
        return None;
    }
    let message =
        PbGltfContainerLoadingState::decode(state.last_write.get(&id)?.data.as_slice()).unwrap();
    Some(message.current_state())
}

/// Whether the container still shows the model it showed: processed, and the scene told of no
/// new load.
fn model_kept(app: &App, root: Entity, container: Entity) -> bool {
    is_processed(app, container) && told(app, root, container).is_none()
}

/// Whether the container's model is being loaded again: the scene is told so, and the
/// container waits for the new model.
fn loads_again(app: &App, root: Entity, container: Entity) -> bool {
    !is_processed(app, container) && told(app, root, container) == Some(LoadingState::Loading)
}

/// The collider of the spawned node named `name`, as its mask and index.
fn collider_of<T: ColliderType>(app: &mut App, name: &str) -> Option<(u32, u32)> {
    let node = node(app, name);
    app.world()
        .get::<MeshCollider<T>>(node)
        .map(|collider| (collider.collision_mask, collider.index))
}

const POINTER: u32 = ColliderLayer::ClPointer as u32;
const PHYSICS: u32 = ColliderLayer::ClPhysics as u32;

#[test]
fn a_change_of_the_masks_alone_keeps_the_model_and_changes_its_collider() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    set_container_masks(&mut app, container, Some(POINTER), None);
    process_loaded(&mut app, root, container);
    assert_eq!(
        collider_of::<CtCollider>(&mut app, PRIMITIVE),
        Some((POINTER, 1))
    );
    assert_eq!(told(&app, root, container), Some(LoadingState::Finished));

    write_masks(&mut app, root, container, Some(POINTER | PHYSICS), None);

    assert_eq!(
        collider_of::<CtCollider>(&mut app, PRIMITIVE),
        Some((POINTER | PHYSICS, 1))
    );
    assert!(model_kept(&app, root, container));

    // the same value again, and a frame with no write
    write_masks(&mut app, root, container, Some(POINTER | PHYSICS), None);
    app.update();
    assert!(model_kept(&app, root, container));
}

#[test]
fn a_visible_mesh_gets_a_collider_with_a_mask_and_loses_it_without() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    process_loaded(&mut app, root, container);
    assert_eq!(collider_of::<CtCollider>(&mut app, PRIMITIVE), None);

    write_masks(&mut app, root, container, Some(PHYSICS), None);
    assert_eq!(
        collider_of::<CtCollider>(&mut app, PRIMITIVE),
        Some((PHYSICS, 1))
    );

    write_masks(&mut app, root, container, Some(0), None);
    assert_eq!(collider_of::<CtCollider>(&mut app, PRIMITIVE), None);

    write_masks(&mut app, root, container, None, None);
    assert_eq!(collider_of::<CtCollider>(&mut app, PRIMITIVE), None);
    assert!(model_kept(&app, root, container));
}

#[test]
fn a_collider_mesh_masked_off_at_load_collides_once_its_mask_allows() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "floor_collider");
    let primitive = node(&mut app, PRIMITIVE);
    let mesh = app.world().get::<Mesh3d>(primitive).unwrap().id();
    set_container_masks(&mut app, container, None, Some(0));
    process_loaded(&mut app, root, container);
    assert_eq!(collider_of::<CtCollider>(&mut app, PRIMITIVE), None);
    // a collider mesh is not drawn, so its node no longer names the mesh
    assert!(app.world().get::<Mesh3d>(primitive).is_none());

    write_masks(&mut app, root, container, None, None);

    let collider = app.world().get::<MeshCollider<CtCollider>>(primitive);
    let collider = collider.expect("a collider");
    assert_eq!(collider.collision_mask, PHYSICS | POINTER);
    assert_eq!(collider.mesh_name.as_deref(), Some("floor_collider"));
    let MeshColliderShape::Shape(_, shape_mesh) = &collider.shape else {
        panic!("a glTF node's collider has its mesh's shape");
    };
    assert_eq!(shape_mesh.id(), mesh);
    assert!(app.world().get::<Mesh3d>(primitive).is_none());
    assert!(model_kept(&app, root, container));
}

#[test]
fn a_trigger_follows_the_mask_of_invisible_meshes() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "zone_trigger");
    set_container_masks(&mut app, container, None, Some(512));
    process_loaded(&mut app, root, container);
    assert_eq!(
        collider_of::<CtTrigger>(&mut app, PRIMITIVE),
        Some((512, 1))
    );

    write_masks(&mut app, root, container, None, Some(256));
    assert_eq!(
        collider_of::<CtTrigger>(&mut app, PRIMITIVE),
        Some((256, 1))
    );
    assert_eq!(collider_of::<CtCollider>(&mut app, PRIMITIVE), None);

    // with a mask for visible meshes it is a collider too, which counts first
    write_masks(&mut app, root, container, Some(PHYSICS), Some(256));
    assert_eq!(
        collider_of::<CtCollider>(&mut app, PRIMITIVE),
        Some((256, 1))
    );
    assert_eq!(
        collider_of::<CtTrigger>(&mut app, PRIMITIVE),
        Some((256, 2))
    );

    write_masks(&mut app, root, container, None, Some(0));
    assert_eq!(collider_of::<CtCollider>(&mut app, PRIMITIVE), None);
    assert_eq!(collider_of::<CtTrigger>(&mut app, PRIMITIVE), None);
    assert!(model_kept(&app, root, container));
}

#[test]
fn a_mask_in_the_extras_still_beats_a_changed_container_mask() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "floor_collider");
    set_container_masks(&mut app, container, None, Some(512));
    give_extras(&mut app, "floor_collider", r#"{"dcl_collider_mask":256}"#);
    process_loaded(&mut app, root, container);

    write_masks(&mut app, root, container, None, Some(1024));

    assert_eq!(
        collider_of::<CtCollider>(&mut app, PRIMITIVE),
        Some((256, 1))
    );
    assert!(model_kept(&app, root, container));
}

/// The colliders of the two primitives of one collider node, which share its name and count up,
/// on a model loaded under the mask `loaded` for invisible meshes and then, with one, written
/// the mask `written`. The second primitive has a mask in its extras, so the mask 0 leaves it
/// the only collider.
fn hull_colliders(loaded: u32, written: Option<u32>) -> [Option<(u32, u32)>; 2] {
    let mut app = written_app();
    let (root, container) = spawn_written_nodes(&mut app, &["hull_collider", "a", "b"]);
    give_extras(&mut app, "b", r#"{"dcl_collider_mask":256}"#);
    set_container_masks(&mut app, container, None, Some(loaded));
    process_loaded(&mut app, root, container);
    if let Some(written) = written {
        write_masks(&mut app, root, container, None, Some(written));
        assert!(model_kept(&app, root, container));
    }
    ["a", "b"].map(|name| collider_of::<CtCollider>(&mut app, name))
}

#[test]
fn changed_masks_hand_out_the_collider_indices_of_a_first_load() {
    assert_eq!(hull_colliders(0, None), [None, Some((256, 1))]);

    let first_load = hull_colliders(512, None);
    let mut indices = first_load.map(|collider| collider.expect("a collider").1);
    indices.sort();
    assert_eq!(indices, [1, 2]);
    assert_eq!(hull_colliders(0, Some(512)), first_load);
    assert_eq!(hull_colliders(512, Some(0)), hull_colliders(0, None));
}

#[test]
fn a_node_linked_in_the_tick_its_masks_change_is_linked_with_its_new_collider() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    set_container_masks(&mut app, container, Some(POINTER), None);
    process_loaded(&mut app, root, container);
    let primitive = node(&mut app, PRIMITIVE);

    // a scene entity links the node (`GltfNode`) in the tick the scene writes the masks
    let linked = app
        .world_mut()
        .spawn((
            SceneEntity {
                root,
                scene_id: SceneId(root),
                id: SceneEntityId {
                    id: 513,
                    generation: 0,
                },
            },
            GltfNodeRequest(format!("rock/{PRIMITIVE}")),
            ChildOf(container),
        ))
        .id();
    write_masks(&mut app, root, container, Some(POINTER | PHYSICS), None);
    app.update();

    assert!(model_kept(&app, root, container));
    let link = app.world().get::<RendererNodeLink>(primitive);
    assert_eq!(link.map(|link| link.0), Some(linked));
    // the scene entity has the node's collider, under the new masks, and the node none
    let masks = |world: &mut World| {
        let mut colliders = world.query::<(Entity, &MeshCollider<CtCollider>)>();
        let colliders = colliders.iter(world);
        colliders
            .map(|(entity, collider)| (entity, collider.collision_mask))
            .collect::<Vec<_>>()
    };
    assert_eq!(masks(app.world_mut()), [(linked, POINTER | PHYSICS)]);
    let hidden = app.world().get::<HiddenCollider<CtCollider>>(primitive);
    assert_eq!(
        hidden.map(|hidden| hidden.0.collision_mask),
        Some(POINTER | PHYSICS)
    );
}

/// The container's masks are written where the model cannot follow them: it is loaded again,
/// and the model still shown keeps the collider it has.
fn assert_loaded_again(
    app: &mut App,
    root: Entity,
    container: Entity,
    collider: Option<(u32, u32)>,
) {
    assert!(loads_again(app, root, container));
    assert_eq!(collider_of::<CtCollider>(app, PRIMITIVE), collider);
}

#[test]
fn another_file_with_other_masks_is_loaded() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    set_container_masks(&mut app, container, Some(POINTER), None);
    process_loaded(&mut app, root, container);

    let mut definition = app.world_mut().get_mut::<GltfDefinition>(container);
    definition.as_mut().unwrap().0.src = "another.glb".to_owned();
    write_masks(&mut app, root, container, Some(PHYSICS), None);

    assert_loaded_again(&mut app, root, container, Some((POINTER, 1)));
}

#[test]
fn masks_changed_while_the_model_is_processed_load_it_again() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    one_node_per_frame(&mut app);
    process_loaded(&mut app, root, container);
    assert!(!is_processed(&app, container));
    assert!(app.world().get::<GltfProcessing>(container).is_some());

    write_masks(&mut app, root, container, Some(PHYSICS), None);

    assert!(loads_again(&app, root, container));
    // the model that was being processed is gone, not shown half made
    assert!(!has_node(&mut app, PRIMITIVE));
}

#[test]
fn masks_changed_while_a_replacement_loads_restart_its_load() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    set_container_masks(&mut app, container, Some(POINTER), None);
    process_loaded(&mut app, root, container);
    // as `update_gltf` leaves a container whose next model loads: the old one shown, the
    // container unprocessed
    app.world_mut()
        .entity_mut(container)
        .remove::<(GltfLoaded, GltfProcessed)>();

    write_masks(&mut app, root, container, Some(PHYSICS), None);

    assert_loaded_again(&mut app, root, container, Some((POINTER, 1)));
}

#[test]
fn masks_changed_on_a_model_with_a_linked_node_load_it_again() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "rock");
    set_container_masks(&mut app, container, Some(POINTER), None);
    process_loaded(&mut app, root, container);
    // a scene entity linked to the node (`GltfNode`) has its collider from then on
    let primitive = node(&mut app, PRIMITIVE);
    let scene_entity = app.world_mut().spawn_empty().id();
    app.world_mut()
        .entity_mut(primitive)
        .insert(RendererNodeLink(scene_entity));

    write_masks(&mut app, root, container, Some(PHYSICS), None);

    assert_loaded_again(&mut app, root, container, Some((POINTER, 1)));
}

#[test]
fn a_stand_ins_part_does_not_follow_its_masks() {
    let mut app = written_app();
    let (root, container) = spawn_written(&mut app, "floor_collider");
    app.world_mut()
        .entity_mut(container)
        .insert(GltfPart::Colliders);
    process_loaded(&mut app, root, container);
    assert_eq!(
        collider_of::<CtCollider>(&mut app, PRIMITIVE),
        Some((PHYSICS | POINTER, 1))
    );

    write_masks(&mut app, root, container, None, Some(512));

    assert_loaded_again(&mut app, root, container, Some((PHYSICS | POINTER, 1)));
}
