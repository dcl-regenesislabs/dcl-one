use super::*;
use crate::update_world::trigger_area::CtTrigger;

#[test]
fn despawning_an_entity_keeps_the_collider_another_entity_has_taken_over() {
    let mut world = World::new();
    world.add_observer(on_collider_removed::<CtCollider>);
    let root = world.spawn(SceneColliderData::default()).id();
    let container = ContainerEntity {
        container: root,
        root,
        container_id: SceneEntityId::ROOT,
    };
    // a model's replacement registers its colliders under the same ids while the old one is
    // still shown
    let id = ColliderId::new(SceneEntityId::ROOT, Some("mesh".to_owned()), 0);
    let has_collider = || HasCollider::<CtCollider>(id.clone(), Default::default());
    let old = world.spawn((container, has_collider())).id();
    let new = world.spawn((container, has_collider())).id();
    let mut colliders = world.get_mut::<SceneColliderData>(root).unwrap();
    colliders.set_collider(&id, ColliderBuilder::ball(0.5).build(), Some(old));
    colliders.set_collider(&id, ColliderBuilder::ball(0.5).build(), Some(new));

    world.entity_mut(old).despawn();

    let colliders = world.get::<SceneColliderData>(root).unwrap();
    assert_eq!(colliders.get_collider_entity(&id), Some(new));
}

/// An app whose `update_colliders` for colliders and for triggers run in the order given, which
/// the engine leaves open, with a scene root.
fn app(triggers_first: bool) -> (App, Entity) {
    use std::sync::Arc;

    use bevy::{
        asset::io::memory::{Dir, MemoryAssetReader},
        gltf::{Gltf, GltfMesh, GltfNode},
    };
    use ipfs::{IpfsIo, IpfsResource};

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Mesh>()
        .init_asset::<Gltf>()
        .init_asset::<GltfMesh>()
        .init_asset::<GltfNode>()
        .init_resource::<ColliderShapes>()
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
        .add_observer(on_collider_removed::<CtCollider>)
        .add_observer(on_collider_removed::<CtTrigger>);
    if triggers_first {
        app.add_systems(
            Update,
            (
                update_colliders::<CtTrigger>,
                update_colliders::<CtCollider>,
            )
                .chain(),
        );
    } else {
        app.add_systems(
            Update,
            (
                update_colliders::<CtCollider>,
                update_colliders::<CtTrigger>,
            )
                .chain(),
        );
    }
    let root = app.world_mut().spawn(SceneColliderData::default()).id();
    (app, root)
}

/// A glTF node's collider or trigger: its index counts the colliders of the nodes before it.
fn node_collider<T: ColliderType>(name: Option<&str>, index: u32) -> MeshCollider<T> {
    MeshCollider {
        shape: MeshColliderShape::Sphere,
        collision_mask: ColliderLayer::ClPointer as u32,
        mesh_name: name.map(ToOwned::to_owned),
        index,
        _p: Default::default(),
    }
}

/// The entity the scene's collider data holds under `name` and `index`, and whether what it
/// holds there is a trigger.
fn held(app: &App, root: Entity, name: Option<&str>, index: u32) -> Option<(Entity, bool)> {
    let id = ColliderId::new(SceneEntityId::ROOT, name.map(ToOwned::to_owned), index);
    let colliders = app.world().get::<SceneColliderData>(root).unwrap();
    let is_trigger = colliders.get_collider(&id).map(Collider::is_sensor);
    assert_eq!(
        colliders.get_collider_entity(&id).is_some(),
        is_trigger.is_some()
    );
    colliders.get_collider_entity(&id).zip(is_trigger)
}

#[test]
fn a_collider_whose_index_changes_leaves_nothing_under_its_old_one() {
    let (mut app, root) = app(false);
    let name = Some("hull_collider");
    let container = ContainerEntity {
        container: root,
        root,
        container_id: SceneEntityId::ROOT,
    };
    let node = app
        .world_mut()
        .spawn((
            container,
            GlobalTransform::default(),
            node_collider::<CtCollider>(name, 1),
        ))
        .id();
    app.update();
    assert_eq!(held(&app, root, name, 1), Some((node, false)));

    // a node before it gets a collider: this one counts one further
    app.world_mut()
        .entity_mut(node)
        .insert(node_collider::<CtCollider>(name, 2));
    app.update();

    assert_eq!(held(&app, root, name, 1), None);
    assert_eq!(held(&app, root, name, 2), Some((node, false)));
}

#[test]
fn a_node_whose_collider_and_trigger_trade_indices_keeps_both() {
    for triggers_first in [false, true] {
        let (mut app, root) = app(triggers_first);
        let container = ContainerEntity {
            container: root,
            root,
            container_id: SceneEntityId::ROOT,
        };
        // a glTF `_trigger` node under a mask for visible meshes: a collider, then a trigger
        let both = (
            node_collider::<CtCollider>(None, 1),
            node_collider::<CtTrigger>(None, 2),
        );
        let node = app
            .world_mut()
            .spawn((container, GlobalTransform::default(), both.clone()))
            .id();
        // the second update is the tick after: nothing a removal left queued undoes the first
        let settle = |app: &mut App| {
            app.update();
            app.update();
            [1, 2].map(|index| held(app, root, None, index))
        };
        let order = if triggers_first {
            "triggers first"
        } else {
            "colliders first"
        };
        assert_eq!(
            settle(&mut app),
            [Some((node, false)), Some((node, true))],
            "{order}"
        );

        // the mask goes: the trigger alone, under the index the collider had
        app.world_mut()
            .entity_mut(node)
            .remove::<MeshCollider<CtCollider>>()
            .insert(node_collider::<CtTrigger>(None, 1));
        assert_eq!(settle(&mut app), [Some((node, true)), None], "{order}");

        // and comes back: the collider takes the index the trigger had
        app.world_mut().entity_mut(node).insert(both);
        assert_eq!(
            settle(&mut app),
            [Some((node, false)), Some((node, true))],
            "{order}"
        );
    }
}
