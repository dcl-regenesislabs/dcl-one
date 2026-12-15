use std::collections::BTreeMap;

use alloy_core::primitives::Address;
use bevy::transform::TransformPlugin;
use bevy::{
    platform::collections::{HashMap, HashSet},
    prelude::*,
};
use common::{
    rpc::RpcCallEvent,
    structs::{CurrentRealm, NoRenderApp, PreviewMode, PrimaryCamera, PrimaryUser},
};
use comms::{
    chat_reaction::ChatReactionEvent,
    global_crdt::{
        CrdtContexts, ForeignPlayer, GlobalCrdtPlugin, GlobalCrdtState, NetworkUpdate,
        PlayerMessage, PlayerUpdate,
    },
    scene_messages::SceneMessageTraffic,
    SceneRoomConnection, ServerSceneRooms, Transport, TransportType,
};
use dcl_component::{
    transform_and_parent::DclTransformAndParent, DclReader, DclWriter, SceneComponentId,
    SceneCrdtTimestamp, SceneEntityId,
};
use dcl_types::{
    crdt::lww::CrdtLWWState,
    interface::{CrdtStore, CrdtType},
    SceneId,
};
use itertools::Itertools;
use system_bridge::SystemApi;

use crate::{
    process_scene_entity_lifecycle,
    renderer_context::RendererSceneContext,
    update_world::{
        transform_and_parent::{
            process_transform_and_parent_updates, ForeignPlayerProxy, TransformAndParentPlugin,
        },
        CrdtExtractors, CrdtStateComponent,
    },
    DeletedSceneEntities, SceneEntity, SceneLoopLabel, SceneLoopSchedule,
};

fn init_test_app() -> App {
    test_logging::init();
    let mut app = App::new();
    let root = app.world_mut().spawn(Visibility::default()).id();
    let scene_id = SceneId(root);
    let context = RendererSceneContext::new(
        scene_id,
        "hash".to_owned(),
        "storage_root".to_owned(),
        false,
        0,
        "title".to_owned(),
        IVec2::ZERO,
        HashSet::from_iter([IVec2::ZERO]),
        vec![],
        Default::default(),
        vec![],
        root,
        0.0,
        false,
        "sdk_version",
        false,
        false,
    );
    app.world_mut().entity_mut(root).insert((
        context,
        DeletedSceneEntities::default(),
        SceneEntity {
            root,
            scene_id,
            id: SceneEntityId::ROOT,
        },
    ));
    app.world_mut()
        .spawn((PrimaryUser::default(), PrimaryCamera::default()));
    app
}

// check output vs file
#[cfg(not(feature = "gen-tests"))]
macro_rules! assert_output_eq {
    ($result:ident, $path:expr) => {
        assert_eq!(
            $result.replace("\r", ""),
            include_str!($path).replace("\r", "")
        )
    };
}

// write output to file
#[cfg(feature = "gen-tests")]
fn write_expected(expected: String, filename: &str) {
    use std::{fs::File, io::Write, path::PathBuf};

    let mut path = PathBuf::from(file!());
    path.pop();
    path.push(filename);
    let mut f = File::create(path.clone()).unwrap();
    f.write_all(expected.as_bytes()).unwrap();
}

macro_rules! check_or_write {
    ($testdata:ident, $filename:expr) => {
        #[cfg(feature = "gen-tests")]
        write_expected($testdata, $filename);
        #[cfg(not(feature = "gen-tests"))]
        assert_output_eq!($testdata, $filename);
    };
}

fn make_graph(app: &mut App) -> String {
    let mut scene_query = app
        .world_mut()
        .query_filtered::<Entity, With<RendererSceneContext>>();
    assert_eq!(scene_query.iter(app.world()).len(), 1);
    let root = scene_query.iter(app.world()).next().unwrap();

    let mut scene_entity_query = app.world_mut().query::<(&SceneEntity, Option<&Children>)>();
    let mut graph_nodes = HashMap::new();
    let mut graph = petgraph::Graph::<_, ()>::new();
    let mut to_check = vec![root];

    while let Some(ent) = to_check.pop() {
        debug!("current: {ent:?}, to_check: {to_check:?}");
        let Ok((scene_entity, maybe_children)) = scene_entity_query.get(app.world(), ent) else {
            panic!()
        };
        assert_eq!(scene_entity.root, root);

        let graph_node = *graph_nodes
            .entry(ent)
            .or_insert_with(|| graph.add_node(scene_entity.id.to_string()));

        if let Some(children) = maybe_children {
            let sorted_children_with_scene_id: BTreeMap<_, _> = children
                .iter()
                .filter_map(|c| {
                    scene_entity_query
                        .get(app.world(), c)
                        .ok()
                        .map(|q| (q.0.id, c))
                })
                .collect();

            to_check.extend(sorted_children_with_scene_id.values().copied());
            for (child_id, child_ent) in sorted_children_with_scene_id.into_iter() {
                debug!(
                    "child of {:?}/{} -> {:?}/{}",
                    ent, scene_entity.id, child_ent, child_id
                );
                let child_graph_node = *graph_nodes
                    .entry(child_ent)
                    .or_insert_with(|| graph.add_node(child_id.to_string()));
                graph.add_edge(graph_node, child_graph_node, ());
            }
        }
    }

    let dot = petgraph::dot::Dot::with_config(&graph, &[petgraph::dot::Config::EdgeNoLabel]);
    format!("{:?}", dot)
}

fn make_reparent_buffer(parent: u16) -> Vec<u8> {
    let parent = SceneEntityId {
        id: parent,
        generation: 0,
    };
    let mut buf = Vec::new();
    DclWriter::new(&mut buf).write(&DclTransformAndParent {
        parent,
        ..Default::default()
    });
    buf
}

#[test]
fn cyclic_recovery() {
    let states = [(603, 601), (601, 602), (602, 603), (603, 0)]
        .into_iter()
        .enumerate()
        .map(|(timestamp, (ent, par))| {
            (
                SceneEntityId {
                    id: ent,
                    generation: 0,
                },
                SceneCrdtTimestamp(timestamp as u32),
                make_reparent_buffer(par),
            )
        });

    for messages in states.permutations(4) {
        // create new app instance
        let mut app = init_test_app();
        // add lww state
        let scene_entity = app
            .world_mut()
            .query_filtered::<Entity, With<RendererSceneContext>>()
            .single(app.world_mut())
            .unwrap();
        app.world_mut()
            .entity_mut(scene_entity)
            .insert(CrdtStateComponent::<CrdtLWWState, DclTransformAndParent>::default());

        let mut crdt_store = CrdtStore::default();

        for (dcl_entity, timestamp, data) in messages.iter().take(4) {
            let (mut scene_context, mut crdt_state) = app
                .world_mut()
                .query::<(
                    &mut RendererSceneContext,
                    &mut CrdtStateComponent<CrdtLWWState, DclTransformAndParent>,
                )>()
                .single_mut(app.world_mut())
                .unwrap();

            // initialize the scene entity
            if scene_context.bevy_entity(*dcl_entity).is_none() {
                scene_context.nascent.insert(*dcl_entity);
            }

            // add next message
            let reader = &mut DclReader::new(data);
            crdt_store.try_update(
                SceneComponentId::TRANSFORM,
                CrdtType::LWW_ENT,
                *dcl_entity,
                *timestamp,
                Some(reader),
            );
            // pull updates
            *crdt_state = CrdtStateComponent::new(
                crdt_store
                    .take_updates()
                    .lww
                    .get(&SceneComponentId::TRANSFORM)
                    .cloned()
                    .unwrap_or_default(),
            );

            // run systems
            Schedule::new(SceneLoopLabel)
                .add_systems(
                    (
                        process_scene_entity_lifecycle,
                        process_transform_and_parent_updates,
                    )
                        .chain(),
                )
                .run(app.world_mut());
        }
        let graph = make_graph(&mut app);
        check_or_write!(graph, "expected/cyclic_recovery.dot");
    }
}

/// One scene tick: writes each `(entity, parent)` as a transform, then runs the lifecycle and
/// parenting systems.
fn set_parents(app: &mut App, store: &mut CrdtStore, tick: u32, parents: &[(u16, u16)]) {
    let (scene, mut context) = app
        .world_mut()
        .query::<(Entity, &mut RendererSceneContext)>()
        .single_mut(app.world_mut())
        .unwrap();
    for &(id, parent) in parents {
        let entity = SceneEntityId { id, generation: 0 };
        if context.bevy_entity(entity).is_none() {
            context.nascent.insert(entity);
        }
        store.try_update(
            SceneComponentId::TRANSFORM,
            CrdtType::LWW_ENT,
            entity,
            SceneCrdtTimestamp(tick),
            Some(&mut DclReader::new(&make_reparent_buffer(parent))),
        );
    }
    let updates = store
        .take_updates()
        .lww
        .get(&SceneComponentId::TRANSFORM)
        .cloned()
        .unwrap_or_default();
    app.world_mut()
        .entity_mut(scene)
        .insert(CrdtStateComponent::<CrdtLWWState, DclTransformAndParent>::new(updates));
    Schedule::new(SceneLoopLabel)
        .add_systems(
            (
                process_scene_entity_lifecycle,
                process_transform_and_parent_updates,
            )
                .chain(),
        )
        .run(app.world_mut());
}

/// The scene id of the parent of every scene entity below the root.
fn parents(app: &mut App) -> BTreeMap<u16, u16> {
    let world = app.world_mut();
    let mut entities = world.query::<(&SceneEntity, &ChildOf)>();
    entities
        .iter(world)
        .filter_map(|(entity, parent)| {
            let parent = world.get::<SceneEntity>(parent.parent())?;
            Some((entity.id.id, parent.id.id))
        })
        .collect()
}

#[test]
fn flat_hierarchy() {
    let mut app = init_test_app();
    let cubes = (512..528).map(|id| (id, 0)).collect::<Vec<_>>();
    set_parents(&mut app, &mut CrdtStore::default(), 0, &cubes);
    assert_eq!(parents(&mut app), BTreeMap::from_iter(cubes));
}

#[test]
fn reparenting() {
    let mut app = init_test_app();
    let mut store = CrdtStore::default();
    let mut chain = [
        (512, 0),
        (513, 512),
        (514, 513),
        (515, 514),
        (516, 515),
        (517, 516),
    ];
    set_parents(&mut app, &mut store, 0, &chain);
    assert_eq!(parents(&mut app), BTreeMap::from(chain));

    chain[2] = (514, 0);
    set_parents(&mut app, &mut store, 1, &chain[2..3]);
    assert_eq!(parents(&mut app), BTreeMap::from(chain));
}

#[test]
fn late_entities() {
    let mut app = init_test_app();
    let mut store = CrdtStore::default();
    // a parent the scene has not sent yet is created below the root
    set_parents(
        &mut app,
        &mut store,
        0,
        &[(515, 514), (516, 515), (517, 516)],
    );
    assert_eq!(
        parents(&mut app),
        BTreeMap::from([(514, 0), (515, 514), (516, 515), (517, 516)])
    );

    set_parents(&mut app, &mut store, 1, &[(514, 513)]);
    assert_eq!(
        parents(&mut app),
        BTreeMap::from([(513, 0), (514, 513), (515, 514), (516, 515), (517, 516)])
    );

    set_parents(&mut app, &mut store, 2, &[(513, 512), (512, 0)]);
    assert_eq!(
        parents(&mut app),
        BTreeMap::from([
            (512, 0),
            (513, 512),
            (514, 513),
            (515, 514),
            (516, 515),
            (517, 516)
        ])
    );
}

#[test]
fn lifecycle_cleans_dead_entities_from_crdt_store() {
    let mut world = World::new();

    let dead = SceneEntityId::new(600, 0);
    let live = SceneEntityId::new(601, 0);

    let mut context = RendererSceneContext::new(
        dcl_types::SceneId::DUMMY,
        "hash".to_owned(),
        "storage_root".to_owned(),
        false,
        0,
        "title".to_owned(),
        IVec2::ZERO,
        HashSet::from_iter([IVec2::ZERO]),
        vec![],
        Default::default(),
        vec![],
        Entity::PLACEHOLDER,
        0.0,
        false,
        "sdk_version",
        false,
        false,
    );
    for id in [dead, live] {
        context.crdt_store.force_update(
            SceneComponentId::TRANSFORM,
            CrdtType::LWW_ENT,
            id,
            Some(&mut DclReader::new(&make_reparent_buffer(0))),
        );
        // grow-only entries are kept per entity too
        for sequence in 0..2u8 {
            context.crdt_store.force_update(
                SceneComponentId::POINTER_RESULT,
                CrdtType::GO_ENT,
                id,
                Some(&mut DclReader::new(&[1, 2, sequence])),
            );
        }
    }
    context.death_row.insert(dead);
    world.spawn((context, DeletedSceneEntities::default()));

    Schedule::new(SceneLoopLabel)
        .add_systems(process_scene_entity_lifecycle)
        .run(&mut world);

    let context = world
        .query::<&RendererSceneContext>()
        .single(&world)
        .unwrap();
    let lww = context
        .crdt_store
        .lww
        .get(&SceneComponentId::TRANSFORM)
        .unwrap();
    assert!(!lww.last_write.contains_key(&dead));
    assert!(!lww.updates.contains(&dead));
    assert!(lww.last_write.contains_key(&live));

    let go = context
        .crdt_store
        .go
        .get(&SceneComponentId::POINTER_RESULT)
        .unwrap();
    assert!(!go.0.contains_key(&dead));
    assert_eq!(go.0.get(&live).map(|entries| entries.len()), Some(2));
}

#[test]
fn test_scene_ray() {
    fn ray_code(mut position: Vec3, mut ray: Vec3) -> Vec<(IVec2, f32)> {
        let mut results = Vec::default();

        let mut distance = 0.0;

        if ray.length() == 0.0 {
            return results;
        }

        if ray.length() > 1000.0 {
            ray = ray.normalize() * 1000.0;
        }

        const EPS: f32 = 0.01;
        let offset: Vec3 = Vec3::new(ray.x.signum() * EPS, ray.y.signum() * EPS, 0.0);

        loop {
            let adj_position = position + offset;

            results.push((
                (adj_position / 16.0).floor().truncate().as_ivec2(),
                distance,
            ));

            let x_dist = if ray.x < 0.0 {
                (((adj_position.x / 16.0).floor() * 16.0) - position.x) / ray.x
            } else if ray.x > 0.0 {
                (((adj_position.x / 16.0).ceil() * 16.0) - position.x) / ray.x
            } else {
                999.0
            };
            let y_dist = if ray.y < 0.0 {
                (((adj_position.y / 16.0).floor() * 16.0) - position.y) / ray.y
            } else if ray.y > 0.0 {
                (((adj_position.y / 16.0).ceil() * 16.0) - position.y) / ray.y
            } else {
                999.0
            };
            println!("pos: {position}, ray: {ray}, x:{x_dist} / y:{y_dist}");

            let step_fraction = x_dist.min(y_dist);
            if step_fraction > 1.0 {
                return results;
            }

            let step = ray * step_fraction;
            position += step;
            distance += step.length();
            ray -= step;
            println!("step: {step}, dist: {distance}");
        }
    }

    assert_eq!(ray_code(Vec3::ONE, Vec3::ONE), vec![(IVec2::ZERO, 0.0)]);
    assert_eq!(
        ray_code(Vec3::splat(17.0), Vec3::ONE),
        vec![(IVec2::ONE, 0.0)]
    );
    assert_eq!(
        ray_code(Vec3::splat(-17.0), -Vec3::ONE),
        vec![(IVec2::splat(-2), 0.0)]
    );

    let results = ray_code(Vec3::splat(15.0), Vec3::new(2.0, 2.0, 0.0));
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, IVec2::splat(0));
    assert_eq!(results[1].0, IVec2::splat(1));
    assert_eq!(results[0].1, 0.0);
    assert!((results[1].1 - 2f32.sqrt()).abs() < 0.01);

    let results = ray_code(Vec3::splat(15.0), Vec3::new(2.0, 4.0, 0.0));
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].0, IVec2::splat(0));
    assert_eq!(results[1].0, IVec2::new(0, 1));
    assert_eq!(results[2].0, IVec2::splat(1));
    assert_eq!(results[0].1, 0.0);
    assert!((results[1].1 - f32::sqrt(1.0 + 0.5 * 0.5)).abs() < 0.01);
    assert!((results[2].1 - 2.0 * f32::sqrt(1.0 + 0.5 * 0.5)).abs() < 0.01);

    let results = ray_code(Vec3::splat(-15.0), -Vec3::new(2.0, 2.0, 0.0));
    println!("results: {results:?}");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, IVec2::splat(-1));
    assert_eq!(results[1].0, IVec2::splat(-2));
    assert_eq!(results[0].1, 0.0);
    assert!((results[1].1 - 2f32.sqrt()).abs() < 0.01);

    let results = ray_code(Vec3::splat(-15.0), -Vec3::new(2.0, 4.0, 0.0));
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].0, IVec2::splat(-1));
    assert_eq!(results[1].0, IVec2::new(-1, -2));
    assert_eq!(results[2].0, IVec2::splat(-2));
    assert_eq!(results[0].1, 0.0);
    assert!((results[1].1 - f32::sqrt(1.0 + 0.5 * 0.5)).abs() < 0.01);
    assert!((results[2].1 - 2.0 * f32::sqrt(1.0 + 0.5 * 0.5)).abs() < 0.01);

    let results = ray_code(Vec3::splat(-8.0), Vec3::new(8.0, -8.0, 0.0));
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, IVec2::splat(-1));
    assert_eq!(results[1].0, IVec2::new(0, -2));
    assert_eq!(results[0].1, 0.0);
    assert!((results[1].1 - f32::sqrt(8.0 * 8.0 * 2.0)).abs() < 0.01);
}

/// A client with real comms: `join` brings a player in over a transport in `context`.
fn app_with_comms() -> App {
    let mut app = init_test_app();
    app.add_plugins(TransformPlugin)
        .insert_resource(NoRenderApp)
        .init_resource::<Time>()
        .init_resource::<CurrentRealm>()
        .init_resource::<PreviewMode>()
        .init_resource::<SceneRoomConnection>()
        .init_resource::<ServerSceneRooms>()
        .init_resource::<SceneMessageTraffic>()
        .add_event::<RpcCallEvent>()
        .add_event::<ChatReactionEvent>()
        .add_event::<SystemApi>()
        .init_resource::<SceneLoopSchedule>()
        .init_resource::<CrdtExtractors>()
        .add_plugins((GlobalCrdtPlugin, TransformAndParentPlugin));
    let root = scene_root(&mut app);
    app.world_mut()
        .entity_mut(root)
        .insert(Transform::default());
    app
}

fn scene_root(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<RendererSceneContext>>()
        .single(app.world())
        .unwrap()
}

/// A player joins over a new transport in `context`; returns the player's transport,
/// entity and scene id.
fn join(app: &mut App, context: Entity, address_byte: u8) -> (Entity, Entity, SceneEntityId) {
    let (sender, _) = tokio::sync::mpsc::channel(1);
    let transport = app
        .world_mut()
        .spawn(Transport {
            transport_type: TransportType::Livekit,
            sender,
            control: None,
            context,
        })
        .id();
    let address = Address::repeat_byte(address_byte);
    context_sender(app, context)
        .send(
            PlayerUpdate {
                transport_id: transport,
                address,
                message: PlayerMessage::Joined,
            }
            .into(),
        )
        .unwrap();
    app.update();
    let (player, id) = app
        .world_mut()
        .query::<(Entity, &ForeignPlayer)>()
        .iter(app.world())
        .find(|(_, player)| player.address == address)
        .map(|(entity, player)| (entity, player.scene_id))
        .unwrap();
    (transport, player, id)
}

fn context_sender(app: &App, context: Entity) -> tokio::sync::mpsc::UnboundedSender<NetworkUpdate> {
    app.world()
        .get::<GlobalCrdtState>(context)
        .unwrap()
        .get_sender()
}

fn leave(app: &mut App, context: Entity, transport: Entity, player: Entity) {
    let address = app.world().get::<ForeignPlayer>(player).unwrap().address;
    context_sender(app, context)
        .send(NetworkUpdate::PlayerLeft {
            transport_id: transport,
            address,
        })
        .unwrap();
    app.update();
    assert!(app.world().get_entity(player).is_err());
}

fn move_player(app: &mut App, player: Entity, translation: Vec3) {
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = translation;
}

/// The scene reports `id` dead, as it does once the player's departure reaches it.
fn scene_deletes(app: &mut App, id: SceneEntityId) {
    let root = scene_root(app);
    app.world_mut()
        .get_mut::<RendererSceneContext>(root)
        .unwrap()
        .death_row
        .insert(id);
    Schedule::new(SceneLoopLabel)
        .add_systems(process_scene_entity_lifecycle)
        .run(app.world_mut());
}

/// The scene creates `id`; returns its entity.
fn scene_spawns(app: &mut App, id: SceneEntityId) -> Entity {
    let root = scene_root(app);
    app.world_mut()
        .get_mut::<RendererSceneContext>(root)
        .unwrap()
        .nascent
        .insert(id);
    Schedule::new(SceneLoopLabel)
        .add_systems(process_scene_entity_lifecycle)
        .run(app.world_mut());
    app.world()
        .get::<RendererSceneContext>(root)
        .unwrap()
        .bevy_entity(id)
        .unwrap()
}

/// Adds a box (512) to the scene, parented to the scene id `parent_of_box`.
fn add_box_on(app: &mut App, parent_of_box: SceneEntityId) -> Entity {
    let root = scene_root(app);
    let mut store = CrdtStore::default();
    let box_id = SceneEntityId::new(512, 0);
    app.world_mut()
        .get_mut::<RendererSceneContext>(root)
        .unwrap()
        .nascent
        .insert(box_id);
    let mut buf = Vec::new();
    DclWriter::new(&mut buf).write(&DclTransformAndParent {
        parent: parent_of_box,
        translation: dcl_component::transform_and_parent::DclTranslation([0.0, 2.0, 0.0]),
        ..Default::default()
    });
    store.try_update(
        SceneComponentId::TRANSFORM,
        CrdtType::LWW_ENT,
        box_id,
        SceneCrdtTimestamp(0),
        Some(&mut DclReader::new(&buf)),
    );
    let updates = store
        .take_updates()
        .lww
        .get(&SceneComponentId::TRANSFORM)
        .cloned()
        .unwrap_or_default();
    app.world_mut()
        .entity_mut(root)
        .insert(CrdtStateComponent::<CrdtLWWState, DclTransformAndParent>::new(updates));
    Schedule::new(SceneLoopLabel)
        .add_systems(
            (
                process_scene_entity_lifecycle,
                process_transform_and_parent_updates,
            )
                .chain(),
        )
        .run(app.world_mut());

    app.world_mut()
        .query::<(Entity, &SceneEntity)>()
        .iter(app.world())
        .find(|(_, e)| e.id == box_id)
        .unwrap()
        .0
}

fn the_proxy(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<ForeignPlayerProxy>>()
        .single(app.world())
        .unwrap()
}

fn box_translation(app: &App, box_entity: Entity) -> Vec3 {
    app.world()
        .get::<GlobalTransform>(box_entity)
        .unwrap()
        .translation()
}

#[test]
fn a_child_of_another_player_follows_that_player() {
    let mut app = app_with_comms();
    let context = app.world().resource::<CrdtContexts>().shared();
    let (transport, player, player_id) = join(&mut app, context, 0x11);
    let box_entity = add_box_on(&mut app, player_id);

    move_player(&mut app, player, Vec3::new(10.0, 0.0, -5.0));
    app.update();
    app.update();
    assert!(box_translation(&app, box_entity).abs_diff_eq(Vec3::new(10.0, 2.0, -5.0), 1e-4));

    move_player(&mut app, player, Vec3::new(-3.0, 1.0, 7.0));
    app.update();
    assert!(box_translation(&app, box_entity).abs_diff_eq(Vec3::new(-3.0, 3.0, 7.0), 1e-4));

    // what follows a player takes their visibility on this client
    let proxy = the_proxy(&mut app);
    for (player_visibility, proxy_visibility) in [
        (InheritedVisibility::VISIBLE, Visibility::Visible),
        (InheritedVisibility::HIDDEN, Visibility::Hidden),
    ] {
        app.world_mut().entity_mut(player).insert(player_visibility);
        app.update();
        assert_eq!(
            app.world().get::<Visibility>(proxy),
            Some(&proxy_visibility)
        );
    }

    // the player leaves and the scene deletes their id: the proxy goes, the box stays put
    // at the scene root
    leave(&mut app, context, transport, player);
    scene_deletes(&mut app, player_id);
    app.update();
    assert!(app.world().get_entity(proxy).is_err());
    let root = scene_root(&mut app);
    assert_eq!(
        app.world().get::<ChildOf>(box_entity).map(ChildOf::parent),
        Some(root)
    );
    assert!(box_translation(&app, box_entity).abs_diff_eq(Vec3::new(0.0, 2.0, 0.0), 1e-4));

    // they come back on the same id, next generation, and the scene parents the box again
    let (_, player, rejoined_id) = join(&mut app, context, 0x11);
    assert_eq!(rejoined_id.id, player_id.id);
    assert_eq!(rejoined_id.generation, player_id.generation + 1);
    let box_entity = add_box_on(&mut app, rejoined_id);
    move_player(&mut app, player, Vec3::new(4.0, 0.0, 4.0));
    app.update();
    app.update();
    assert!(box_translation(&app, box_entity).abs_diff_eq(Vec3::new(4.0, 2.0, 4.0), 1e-4));
}

#[test]
fn a_child_of_another_player_ignores_other_generations_and_contexts() {
    let mut app = app_with_comms();
    let shared = app.world().resource::<CrdtContexts>().shared();
    let (transport, player, player_id) = join(&mut app, shared, 0x11);
    // the same id in another room's context
    let other_context = app.world_mut().spawn(GlobalCrdtState::new(None)).id();
    let (_, other, other_id) = join(&mut app, other_context, 0x22);
    assert_eq!(other_id, player_id);
    // the box is on a later generation of the player's id
    let box_entity = add_box_on(
        &mut app,
        SceneEntityId::new(player_id.id, player_id.generation + 1),
    );
    move_player(&mut app, player, Vec3::new(10.0, 0.0, -5.0));
    move_player(&mut app, other, Vec3::new(10.0, 0.0, -5.0));

    app.update();
    app.update();
    assert!(box_translation(&app, box_entity).abs_diff_eq(Vec3::new(0.0, 2.0, 0.0), 1e-4));

    // the player on that generation arrives after the box was parented to it
    leave(&mut app, shared, transport, player);
    scene_deletes(&mut app, player_id);
    let (_, later, later_id) = join(&mut app, shared, 0x33);
    assert_eq!(
        later_id,
        SceneEntityId::new(player_id.id, player_id.generation + 1)
    );
    move_player(&mut app, later, Vec3::new(-6.0, 0.0, 3.0));
    app.update();
    app.update();
    assert!(box_translation(&app, box_entity).abs_diff_eq(Vec3::new(-6.0, 2.0, 3.0), 1e-4));
}

#[test]
fn a_player_proxy_without_children_follows_that_player() {
    let mut app = app_with_comms();
    let context = app.world().resource::<CrdtContexts>().shared();
    let (_, player, player_id) = join(&mut app, context, 0x11);
    let proxy = scene_spawns(&mut app, player_id);
    assert!(app.world().get::<Children>(proxy).is_none());

    move_player(&mut app, player, Vec3::new(10.0, 0.0, -5.0));
    app.update();
    app.update();
    assert_eq!(
        app.world().get::<Transform>(proxy).unwrap().translation,
        Vec3::new(10.0, 0.0, -5.0)
    );
}

#[test]
fn a_player_proxy_is_written_only_when_its_player_changes() {
    let mut app = app_with_comms();
    let context = app.world().resource::<CrdtContexts>().shared();
    let (_, player, player_id) = join(&mut app, context, 0x11);
    let proxy = scene_spawns(&mut app, player_id);
    app.world_mut()
        .entity_mut(player)
        .insert(InheritedVisibility::HIDDEN);
    move_player(&mut app, player, Vec3::new(10.0, 0.0, -5.0));
    app.update();
    app.update();
    assert_eq!(
        app.world().get::<Visibility>(proxy),
        Some(&Visibility::Hidden)
    );
    let last_changed = |app: &App| {
        let proxy = app.world().entity(proxy);
        (
            proxy.get_ref::<Transform>().unwrap().last_changed(),
            proxy.get_ref::<Visibility>().unwrap().last_changed(),
        )
    };

    let settled = last_changed(&app);
    app.update();
    assert_eq!(last_changed(&app), settled);

    move_player(&mut app, player, Vec3::new(-3.0, 1.0, 7.0));
    app.update();
    let (moved, _) = last_changed(&app);
    assert_ne!(moved, settled.0);
}
