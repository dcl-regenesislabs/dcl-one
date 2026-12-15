use std::marker::PhantomData;

use bevy::{
    ecs::system::SystemParam,
    platform::{
        collections::{hash_map::Entry, HashMap, HashSet},
        hash::FixedHasher,
    },
    prelude::*,
    render::camera::CameraUpdateSystem,
    transform::plugins::propagate_transforms,
};
use common::{anim_last_system, sets::PostUpdateSets, util::ModifyComponentExt};
use dcl_types::{
    crdt::lww::CrdtLWWState,
    interface::{ComponentPosition, CrdtType},
};

use comms::global_crdt::{CrdtContexts, ForeignPlayer};

use crate::{
    initialize_scene::process_scene_lifecycle,
    primary_entities::PrimaryEntities,
    update_world::{
        gltf_container::GltfLinkSet, mesh_collider::DisableCollisions,
        visibility::VisibilityComponent,
    },
    DeletedSceneEntities, RendererSceneContext, SceneEntity, SceneLoopSchedule, TargetParent,
};
use common::sets::SceneLoopSets;
use dcl_component::{
    transform_and_parent::DclTransformAndParent, DclReader, DclWriter, FromDclReader,
    SceneComponentId, SceneEntityId,
};

use super::{AddCrdtInterfaceExt, CrdtStateComponent};

pub struct TransformAndParentPlugin;

impl Plugin for TransformAndParentPlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(
            PostUpdate,
            (
                PostUpdateSets::EarlyTransformPropagate,
                PostUpdateSets::EarlyBillboard,
                PostUpdateSets::ColliderUpdate,
                PostUpdateSets::PlayerUpdate,
                PostUpdateSets::PlayerHold,
                PostUpdateSets::CameraUpdate,
                PostUpdateSets::InverseKinematics,
                PostUpdateSets::SpringBones,
                PostUpdateSets::Nametag,
                PostUpdateSets::AttachSync,
                PostUpdateSets::Billboard,
                PostUpdateSets::CameraFit,
                PostUpdateSets::PostProcessing,
            )
                .chain()
                .after(GltfLinkSet)
                .after(anim_last_system!())
                .before(TransformSystem::TransformPropagate)
                .before(process_scene_lifecycle),
        );
        app.configure_sets(
            PostUpdate,
            PostUpdateSets::CameraFit.after(CameraUpdateSystem),
        );
        // the player's frame goes out once this frame's pose has propagated
        app.configure_sets(
            PostUpdate,
            PostUpdateSets::Broadcast.after(TransformSystem::TransformPropagate),
        );

        app.add_crdt_lww_interface::<DclTransformAndParent>(
            SceneComponentId::TRANSFORM,
            ComponentPosition::EntityOnly,
        );
        app.world_mut()
            .resource_mut::<SceneLoopSchedule>()
            .schedule
            .add_systems(process_transform_and_parent_updates.in_set(SceneLoopSets::UpdateWorld));
        app.add_systems(
            PostUpdate,
            (
                parent_position_sync::<AvatarAttachStage>,
                (
                    follow_foreign_players,
                    parent_position_sync::<SceneProxyStage>,
                )
                    .chain(),
            )
                .in_set(PostUpdateSets::AttachSync),
        );

        // the same propagation systems as bevy's `TransformPropagate`, so each of the two runs
        // walks only the trees changed since the other
        app.add_systems(
            PostUpdate,
            propagate_transforms.in_set(PostUpdateSets::EarlyTransformPropagate),
        );
    }
}

pub(crate) fn process_transform_and_parent_updates(
    mut commands: Commands,
    mut scenes: Query<(
        Entity,
        &mut RendererSceneContext,
        &mut CrdtStateComponent<CrdtLWWState, DclTransformAndParent>,
        &DeletedSceneEntities,
    )>,
    primaries: PrimaryEntities,
    mut scene_entities: Query<(&mut Transform, &mut TargetParent), With<SceneEntity>>,
    // mut restricted_actions: EventWriter<RpcCall>,
) {
    for (root, mut scene_context, mut updates, deleted_entities) in scenes.iter_mut() {
        // avoid triggering change detection when there is nothing to do
        if updates.last_write.is_empty() && deleted_entities.0.is_empty() {
            continue;
        }

        // remove crdt state for dead entities
        for deleted in &deleted_entities.0 {
            updates.last_write.remove(deleted);
        }

        for (scene_entity, entry) in std::mem::take(&mut updates.last_write) {
            // (formerly synced the return-crdt timestamp from the staged entry here;
            // redundant now that receive's sync_lww_timestamps_from + force_update's
            // current-timestamp bump keep it correct, and harmful for engine-initiated
            // writes whose staged timestamp is a fresh low value)

            let (transform, new_target_parent) = if entry.is_some {
                match DclTransformAndParent::from_reader(&mut DclReader::new(&entry.data)) {
                    Ok(dcl_tp) => {
                        debug!(
                            "[{:?}] {} ({:?}) -> {:?}",
                            scene_entity,
                            std::any::type_name::<DclTransformAndParent>(),
                            entry.timestamp,
                            dcl_tp
                        );

                        let new_target_parent = match scene_context.bevy_entity(dcl_tp.parent()) {
                            Some(parent) => parent,
                            None => {
                                if scene_context.is_dead(dcl_tp.parent()) {
                                    // parented to an already dead entity -> parent to root
                                    debug!("set child of dead id {}", dcl_tp.parent());
                                    root
                                } else {
                                    debug!("set child of missing id {}", dcl_tp.parent());
                                    // we are parented to something that doesn't yet exist, create it here
                                    scene_context.spawn_bevy_entity(
                                        &mut commands,
                                        root,
                                        dcl_tp.parent(),
                                        &primaries,
                                    )
                                }
                            }
                        };

                        (dcl_tp.to_bevy_transform(), new_target_parent)
                    }
                    Err(e) => {
                        warn!(
                            "failed to deserialize {} from buffer: {:?}",
                            std::any::type_name::<DclTransformAndParent>(),
                            e
                        );
                        continue;
                    }
                }
            } else {
                (Transform::default(), root)
            };

            match scene_entity {
                // another player's proxy follows that player, like the local one
                foreign if SceneEntityId::FOREIGN_PLAYER_RANGE.contains(&foreign.id) => {}
                SceneEntityId::PLAYER => {
                    // scenes just modify the player transform for fun, so we can't do this...

                    // restricted_actions.send(RpcCall::MovePlayer {
                    //     scene: root,
                    //     to: transform,
                    // });
                }
                // SceneEntityId::CAMERA => {
                // restricted_actions.send(RpcCall::MoveCamera {
                //     scene: root,
                //     to: transform.rotation,
                // });
                // }
                _ => {
                    // normal scene-space entity
                    let Some(entity) = scene_context.bevy_entity(scene_entity) else {
                        info!(
                            "skipping {} update for missing entity {:?}",
                            std::any::type_name::<DclTransformAndParent>(),
                            scene_entity
                        );
                        continue;
                    };

                    let Ok((mut target_transform, mut target_parent)) =
                        scene_entities.get_mut(entity)
                    else {
                        warn!("failed to find entity for transform update?!");
                        continue;
                    };
                    *target_transform = transform;
                    if new_target_parent != target_parent.0 {
                        // update the target
                        target_parent.0 = new_target_parent;
                        // mark the entity as needing hierarchy check
                        scene_context.unparented_entities.insert(entity);
                        // mark the scene so hierarchy checking is performed
                        scene_context.hierarchy_changed = true;
                    }
                }
            }
        }
    }

    for (root, mut scene, ..) in scenes.iter_mut() {
        if scene.hierarchy_changed {
            scene.hierarchy_changed = false;

            // hashmap for parent lookup to avoid reusing query
            let mut parents = HashMap::new();

            // entities that we know connect ultimately to the root
            let mut valid_entities: HashSet<_, FixedHasher> =
                HashSet::from_iter(std::iter::once(root));
            // entities that we know are part of a cycle (or lead to a cycle)
            let mut invalid_entities = HashSet::default();

            scene.unparented_entities.retain(|entity| {
                // entities in the current chain
                let mut checklist = HashSet::default();

                // walk until we reach a known valid/invalid entity or our starting point
                let mut pointer = *entity;
                while ![&valid_entities, &invalid_entities, &checklist]
                    .iter()
                    .any(|set| set.contains(&pointer))
                {
                    checklist.insert(pointer);
                    let parent = match parents.entry(pointer) {
                        Entry::Occupied(o) => o.into_mut(),
                        Entry::Vacant(v) => v.insert(
                            scene_entities
                                .get(pointer)
                                .map(|(_, target_parent)| target_parent.0)
                                .unwrap_or(root),
                        ),
                    };
                    pointer = *parent;
                }

                if valid_entities.contains(&pointer) {
                    debug!(
                        "{:?}: valid, setting parent to {:?}",
                        entity, parents[entity]
                    );
                    // this entity (and all checked entities) link to the root
                    // apply parenting
                    commands
                        .entity(*entity)
                        .try_insert(ChildOf(parents[entity]));
                    //  record validity of the chain
                    valid_entities.extend(checklist);
                    // remove from the unparented list
                    false
                } else {
                    debug!("{:?}: not valid, setting parent to {:?}", entity, root);
                    // this entity (and all checked entities) end in a cycle
                    // parent to the root
                    commands.entity(*entity).try_insert(ChildOf(root));
                    // mark as invalid
                    invalid_entities.extend(checklist);
                    // keep the entity in the unparented list to recheck at the next hierarchy update
                    true
                }
            });
        }
    }
}

// sync an entity's transform with a given target, without blowing the native
// hierarchy so we still catch it when we despawn the scene, etc.
// since this runs before global hierarchy update we calculate the full target
// transform by walking up the tree of local transforms. this will be slow so
// should only be used with shallow entities ... hands are not very shallow
// so TODO we might want to fully replace the hierarchy propagation at some point.
// also this will lag if the parent of the syncee is moving so they should
// be parented to the scene root generally.
#[derive(Component)]
pub struct ParentPositionSync<T: ParentPositionSyncStage> {
    pub sync_to: Entity,
    /// when set, the synced transform is also written back to the owning
    /// scene's crdt, relative to this entity (normally the attached player's
    /// root). unity semantics, which the sdk world-transform helpers build on:
    /// rotation is made relative to the target, translation is the unrotated
    /// world-axis delta from the target.
    pub translation_target: Option<Entity>,
    _p: PhantomData<fn() -> T>,
}

impl<T: ParentPositionSyncStage> ParentPositionSync<T> {
    pub fn new(sync_to: Entity) -> Self {
        Self {
            sync_to,
            translation_target: None,
            _p: Default::default(),
        }
    }

    pub fn new_with_scene_writeback(sync_to: Entity, translation_target: Entity) -> Self {
        Self {
            sync_to,
            translation_target: Some(translation_target),
            _p: Default::default(),
        }
    }
}

pub trait ParentPositionSyncStage: 'static {}

pub struct AvatarAttachStage;
impl ParentPositionSyncStage for AvatarAttachStage {}

pub struct SceneProxyStage;
impl ParentPositionSyncStage for SceneProxyStage {}

/// A scene entity standing for another player: its id is in
/// [`SceneEntityId::FOREIGN_PLAYER_RANGE`]. [`follow_foreign_players`] syncs it to that player.
#[derive(Component)]
pub(crate) struct ForeignPlayerProxy;

/// Sync each scene's proxy of another player to that player's entity, as the local player's
/// proxy is, once the proxy is spawned or its player arrives. A departed player's proxy is
/// despawned by the scene's entity lifecycle.
pub(crate) fn follow_foreign_players(
    mut commands: Commands,
    new_proxies: Query<(Entity, &SceneEntity), Added<ForeignPlayerProxy>>,
    waiting_proxies: Query<
        (Entity, &SceneEntity),
        (
            With<ForeignPlayerProxy>,
            Without<ParentPositionSync<SceneProxyStage>>,
        ),
    >,
    arrived: Query<(), Added<ForeignPlayer>>,
    players: Query<(Entity, &ForeignPlayer)>,
    scenes: Query<&RendererSceneContext>,
    contexts: Res<CrdtContexts>,
) {
    let to_resolve: Vec<(Entity, &SceneEntity)> = if arrived.is_empty() {
        new_proxies.iter().collect()
    } else {
        waiting_proxies.iter().collect()
    };
    if to_resolve.is_empty() {
        return;
    }
    let players = players
        .iter()
        .map(|(entity, player)| ((player.context, player.scene_id), entity))
        .collect::<HashMap<_, _>>();

    for (proxy, scene_entity) in to_resolve {
        // exact id, generation included, in the scene's own crdt context
        let Some(target) = scenes
            .get(scene_entity.root)
            .ok()
            .and_then(|scene| contexts.try_for_scene_hash(&scene.hash))
            .and_then(|context| players.get(&(context, scene_entity.id)).copied())
        else {
            continue;
        };
        commands.entity(proxy).try_insert((
            ParentPositionSync::<SceneProxyStage>::new(target),
            DisableCollisions,
        ));
    }
}

pub fn parent_position_sync<T: ParentPositionSyncStage>(
    mut commands: Commands,
    syncees: Query<(
        Entity,
        &ParentPositionSync<T>,
        &ChildOf,
        Option<&VisibilityComponent>,
        Option<&Visibility>,
        Option<&SceneEntity>,
    )>,
    globals: Query<&GlobalTransform>,
    gt_helper: TransformHelperPub,
    inherited_visibility: Query<&InheritedVisibility>,
    mut contexts: Query<&mut RendererSceneContext>,
    mut buf: Local<Vec<u8>>,
) {
    // many syncees share a target (one proxy per scene per player): compute each pose once
    let mut poses = HashMap::<Entity, Option<GlobalTransform>>::new();
    let mut pose = |entity: Entity| {
        *poses
            .entry(entity)
            .or_insert_with(|| gt_helper.compute_global_transform(entity, None).ok())
    };

    for (ent, sync, parent, maybe_explicit_visibility, maybe_visibility, maybe_scene_entity) in
        syncees.iter()
    {
        let Ok(parent_transform) = globals.get(parent.parent()) else {
            continue;
        };

        let Some(gt) = pose(sync.sync_to) else {
            continue;
        };

        let transform = gt.reparented_to(parent_transform);

        // write the synced transform back to the owning scene, so it can read
        // the anchor pose. the value is relative to the translation target
        // (the attached player's root), matching unity and the sdk
        // world-transform helpers which compose
        // `player transform * entity transform` for entities with
        // AvatarAttach: rotation is made relative to the target, but the
        // translation delta is deliberately NOT rotated into the target's
        // frame - that's what unity writes, and scenes in the wild correct
        // for exactly that. scale and the declared parent are passed through
        // unchanged, taken from the scene's own last write rather than the
        // bevy transform so the scene reads back exactly what it set.
        if let (Some(target), Some(scene_entity)) = (sync.translation_target, maybe_scene_entity) {
            if let (Some(target_gt), Ok(mut context)) =
                (pose(target), contexts.get_mut(scene_entity.root))
            {
                let (_, anchor_rotation, anchor_translation) = gt.to_scale_rotation_translation();
                let (_, target_rotation, target_translation) =
                    target_gt.to_scale_rotation_translation();

                let (parent_id, scale) = context
                    .crdt_store
                    .get(
                        SceneComponentId::TRANSFORM,
                        CrdtType::LWW_ENT,
                        scene_entity.id,
                    )
                    .and_then(|data| {
                        DclTransformAndParent::from_reader(&mut DclReader::new(data)).ok()
                    })
                    .map(|t| (t.parent, t.scale))
                    .unwrap_or((SceneEntityId::ROOT, Vec3::ONE));

                let dcl_transform = DclTransformAndParent::from_bevy_transform_and_parent(
                    &Transform {
                        translation: anchor_translation - target_translation,
                        rotation: target_rotation.inverse() * anchor_rotation,
                        scale,
                    },
                    parent_id,
                );

                buf.clear();
                DclWriter::new(&mut buf).write(&dcl_transform);
                context.crdt_store.update_if_different(
                    SceneComponentId::TRANSFORM,
                    CrdtType::LWW_ENT,
                    scene_entity.id,
                    Some(&mut DclReader::new(&buf)),
                );
            }
        }
        // write only on change: a write marks the component changed and sets off propagation
        if gt_helper
            .transform_query
            .get(ent)
            .is_ok_and(|current| transform.with_scale(current.scale) != *current)
        {
            commands
                .entity(ent)
                .modify_component(move |t: &mut Transform| *t = transform.with_scale(t.scale));
        }

        if maybe_explicit_visibility.is_some() {
            continue;
        }
        let Ok(target_visibility) = inherited_visibility.get(sync.sync_to) else {
            continue;
        };
        let override_visibility = match target_visibility.get() {
            true => Visibility::Visible,
            false => Visibility::Hidden,
        };
        if maybe_visibility.is_some_and(|v| *v != override_visibility) {
            commands
                .entity(ent)
                .modify_component(move |v: &mut Visibility| *v = override_visibility);
        }
    }
}

/// System parameter for computing up-to-date [`GlobalTransform`]s.
///
/// Computing an entity's [`GlobalTransform`] can be expensive so it is recommended
/// you use the [`GlobalTransform`] component stored on the entity, unless you need
/// a [`GlobalTransform`] that reflects the changes made to any [`Transform`]s since
/// the last time the transform propagation systems ran.
#[derive(SystemParam)]
pub struct TransformHelperPub<'w, 's> {
    pub parent_query: Query<'w, 's, &'static ChildOf>,
    pub transform_query: Query<'w, 's, &'static Transform>,
}

impl TransformHelperPub<'_, '_> {
    /// Computes the [`GlobalTransform`] of the given entity from the [`Transform`] component on it and its ancestors.
    pub fn compute_global_transform(
        &self,
        entity: Entity,
        up_to: Option<Entity>,
    ) -> Result<GlobalTransform, anyhow::Error> {
        if up_to == Some(entity) {
            return Ok(GlobalTransform::IDENTITY);
        }

        let transform = self.transform_query.get(entity)?;

        let mut global_transform = GlobalTransform::from(*transform);

        for entity in self.parent_query.iter_ancestors(entity) {
            if Some(entity) == up_to {
                return Ok(global_transform);
            }

            let transform = self.transform_query.get(entity)?;
            global_transform = *transform * global_transform;
        }

        Ok(global_transform)
    }

    pub fn compute_global_transform_with_overrides(
        &self,
        entity: Entity,
        up_to: Option<Entity>,
        overrides: &HashMap<Entity, Transform>,
    ) -> Result<GlobalTransform, anyhow::Error> {
        if up_to == Some(entity) {
            return Ok(GlobalTransform::IDENTITY);
        }

        let transform = overrides
            .get(&entity)
            .unwrap_or(self.transform_query.get(entity)?);

        let mut global_transform = GlobalTransform::from(*transform);

        for entity in self.parent_query.iter_ancestors(entity) {
            if Some(entity) == up_to {
                return Ok(global_transform);
            }

            let transform = overrides
                .get(&entity)
                .unwrap_or(self.transform_query.get(entity)?);
            global_transform = *transform * global_transform;
        }

        Ok(global_transform)
    }

    /// Composes the [`Transform`]s of the given entity and its ancestors, for values reported
    /// back to a scene. Rotation comes from the sanitised chain (what the [`GlobalTransform`]
    /// carries); scale and translation are measured on the raw chain, so a zero scale anywhere
    /// above reads back as the exact zero the scene or gltf wrote, on the axis it collapses,
    /// rather than the epsilon bevy substitutes.
    pub fn compute_relative_transform(
        &self,
        entity: Entity,
        up_to: Option<Entity>,
        overrides: Option<&HashMap<Entity, Transform>>,
        mut ancestors: Option<&mut Vec<Entity>>,
    ) -> Result<Transform, anyhow::Error> {
        let local = |entity: Entity| -> Result<Transform, anyhow::Error> {
            match overrides.and_then(|overrides| overrides.get(&entity)) {
                Some(transform) => Ok(*transform),
                None => Ok(*self.transform_query.get(entity)?),
            }
        };

        if up_to == Some(entity) {
            return Ok(Transform::IDENTITY);
        }

        let first = local(entity)?;
        let mut raw = first.compute_affine();
        let mut sanitised = GlobalTransform::from(first);

        for entity in self.parent_query.iter_ancestors(entity) {
            if Some(entity) == up_to {
                break;
            }

            let transform = local(entity)?;
            raw = transform.compute_affine() * raw;
            sanitised = transform * sanitised;
            if let Some(ancestors) = ancestors.as_deref_mut() {
                ancestors.push(entity);
            }
        }

        let mut transform = sanitised.compute_transform();
        let raw_scale = Vec3::new(
            raw.matrix3.x_axis.length(),
            raw.matrix3.y_axis.length(),
            raw.matrix3.z_axis.length(),
        );
        let raw_translation = Vec3::from(raw.translation);
        if raw_scale.is_finite() && raw_translation.is_finite() {
            transform.scale = raw_scale.copysign(transform.scale);
            transform.translation = raw_translation;
        }

        Ok(transform)
    }
}
