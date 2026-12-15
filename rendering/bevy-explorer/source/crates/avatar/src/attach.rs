use std::marker::PhantomData;

use alloy_core::primitives::Address;
use bevy::{
    app::{HierarchyPropagatePlugin, Propagate},
    ecs::{entity::Entities, system::SystemParam},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::mesh::MeshTag,
};

use common::{
    sets::SceneSets,
    structs::{AttachPoints, PrimaryUser},
    util::TryPushChildrenEx,
};
use comms::global_crdt::{CrdtContexts, ForeignPlayer, GlobalCrdtState};
use dcl_component::{
    proto_components::sdk::components::{AvatarAnchorPointType, PbAvatarAttach},
    SceneComponentId,
};
use dcl_types::interface::ComponentPosition;
use scene_material::{SceneMaterial, SCENE_MATERIAL_NO_DITHERING_MESH_TAG};
use scene_runner::{
    renderer_context::RendererSceneContext,
    update_world::{
        mesh_collider::DisableCollisions,
        transform_and_parent::{AvatarAttachStage, ParentPositionSync},
        visibility::VisibilityComponent,
        AddCrdtInterfaceExt,
    },
    SceneEntity,
};

use crate::AvatarShape;

/// `AvatarAttach` without rendering: registers the component and keeps attached entities on
/// their player's anchors. `AvatarCorePlugin` adds it; [`AttachTargets`] says how a player and
/// its anchors are found.
pub struct AttachCorePlugin;

impl Plugin for AttachCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbAvatarAttach, AvatarAttachment>(
            SceneComponentId::AVATAR_ATTACHMENT,
            ComponentPosition::Any,
        );
        app.init_resource::<AttachTargets>();
        app.add_systems(Update, update_attached.in_set(SceneSets::PostLoop));
    }
}

/// `AvatarAttach` on drawn avatars: targets are avatar bodies, and the local player's attached
/// items are not dithered.
pub struct AttachPlugin;

impl Plugin for AttachPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(AttachTargets::Avatars);
        app.add_systems(
            Update,
            undither_materials_on_attached_items.in_set(SceneSets::PostLoop),
        );
        app.add_plugins(HierarchyPropagatePlugin::<AttachedToPlayer>::default());
    }
}

/// How an `AvatarAttach` finds its player and that player's anchors.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttachTargets {
    /// Drawn avatars: `avatarId` names an `AvatarShape`, none names the local player, and the
    /// anchors are the body's bones.
    Avatars,
    /// No avatar bodies (the headless engine): `avatarId` is the address of a remote player in
    /// the scene's crdt context, none follows nobody, and the anchors are stand-ins made under
    /// the player's root once something attaches to it.
    #[default]
    Players,
}

#[derive(Component, Clone, PartialEq)]
pub struct AttachedToPlayer {
    pub is_primary: bool,
}

#[derive(Component, Debug)]
pub struct AvatarAttachment(pub PbAvatarAttach);

impl From<PbAvatarAttach> for AvatarAttachment {
    fn from(value: PbAvatarAttach) -> Self {
        Self(value)
    }
}

/// A player an attachment follows.
struct Target<'a> {
    player: Entity,
    /// `None`: a player without a body that has no anchors yet.
    points: Option<&'a AttachPoints>,
    is_primary: bool,
}

/// Finds attachment targets the way [`AttachTargets`] says.
#[derive(SystemParam)]
struct Targets<'w, 's> {
    mode: Res<'w, AttachTargets>,
    primary_user: Query<'w, 's, (Entity, &'static AttachPoints), With<PrimaryUser>>,
    avatars: Query<
        'w,
        's,
        (
            Entity,
            &'static AttachPoints,
            &'static AvatarShape,
            Has<PrimaryUser>,
        ),
    >,
    players: Query<
        'w,
        's,
        (
            Entity,
            &'static ForeignPlayer,
            Option<&'static AttachPoints>,
        ),
    >,
    scenes: Query<'w, 's, &'static RendererSceneContext>,
    crdt_contexts: Res<'w, CrdtContexts>,
    contexts: Query<'w, 's, &'static GlobalCrdtState>,
    changed_avatars: Query<'w, 's, (), Or<(Added<AttachPoints>, Changed<AvatarShape>)>>,
    new_players: Query<'w, 's, &'static ForeignPlayer, Added<ForeignPlayer>>,
}

/// What appeared this frame that an attachment still waiting for its target may follow.
enum Arrivals {
    None,
    /// An avatar body appeared or changed.
    Avatars,
    /// Players joined these crdt contexts.
    Players(HashSet<Entity>),
}

impl Targets<'_, '_> {
    fn arrivals(&self) -> Arrivals {
        match *self.mode {
            AttachTargets::Avatars if !self.changed_avatars.is_empty() => Arrivals::Avatars,
            AttachTargets::Players if !self.new_players.is_empty() => Arrivals::Players(
                self.new_players
                    .iter()
                    .map(|player| player.context)
                    .collect(),
            ),
            _ => Arrivals::None,
        }
    }

    /// Whether `arrivals` may hold the target of an attachment in `scene`.
    fn may_have_arrived(&self, arrivals: &Arrivals, scene: Option<&SceneEntity>) -> bool {
        match arrivals {
            Arrivals::None => false,
            Arrivals::Avatars => true,
            Arrivals::Players(contexts) => scene
                .and_then(|scene| {
                    self.scenes
                        .get(scene.root)
                        .ok()
                        .and_then(|s| self.crdt_contexts.try_for_scene_hash(&s.hash))
                })
                .is_some_and(|context| contexts.contains(&context)),
        }
    }

    /// `report`: log a miss, for an attachment that just changed.
    fn find(
        &self,
        attach: &PbAvatarAttach,
        scene: Option<&SceneEntity>,
        report: bool,
    ) -> Option<Target<'_>> {
        match (*self.mode, attach.avatar_id.as_deref()) {
            (AttachTargets::Avatars, None) => {
                let Ok((player, points)) = self.primary_user.single() else {
                    warn!("no primary user");
                    return None;
                };
                Some(Target {
                    player,
                    points: Some(points),
                    is_primary: true,
                })
            }
            (AttachTargets::Avatars, Some(id)) => {
                let id = id.to_lowercase();
                let found = self
                    .avatars
                    .iter()
                    .find(|(_, _, avatar_shape, _)| avatar_shape.0.id.to_lowercase() == id);
                if found.is_none() && report {
                    warn!("avatar shape id {:?} not found", id);
                    warn!(
                        "available avatar shapes: {:?}",
                        self.avatars
                            .iter()
                            .map(|(_, _, avatar_shape, _)| &avatar_shape.0.id)
                            .collect::<Vec<_>>()
                    );
                }
                found.map(|(player, points, _, is_primary)| Target {
                    player,
                    points: Some(points),
                    is_primary,
                })
            }
            (AttachTargets::Players, None) => None,
            (AttachTargets::Players, Some(id)) => {
                let found = id.parse::<Address>().ok().zip(scene.and_then(|scene| {
                    self.scenes
                        .get(scene.root)
                        .ok()
                        .and_then(|s| self.crdt_contexts.try_for_scene_hash(&s.hash))
                }));
                let found = found.and_then(|(address, context)| {
                    let player = self.contexts.get(context).ok()?.player(&address)?;
                    self.players.get(player).ok()
                });
                if found.is_none() && report {
                    debug!("AvatarAttach target {id:?} not found");
                }
                found.map(|(player, _, points)| Target {
                    player,
                    points,
                    is_primary: false,
                })
            }
        }
    }
}

fn update_attached(
    mut commands: Commands,
    attachments: Query<(
        Entity,
        Ref<AvatarAttachment>,
        Option<&SceneEntity>,
        Option<&ParentPositionSync<AvatarAttachStage>>,
    )>,
    mut removed_attachments: RemovedComponents<AvatarAttachment>,
    visibility_component: Query<&VisibilityComponent>,
    targets: Targets,
    entities: &Entities,
) {
    for removed in removed_attachments.read() {
        unsync(&mut commands, removed, &visibility_component);
    }

    let arrivals = targets.arrivals();
    // stand-in anchors, made for a player only once something attaches to them
    let mut new_points = HashMap::<Entity, AttachPoints>::default();
    for (ent, attach, scene, current_sync) in attachments.iter() {
        // the anchors despawn with their player
        let target_gone = current_sync.is_some_and(|sync| !entities.contains(sync.sync_to));
        if !attach.is_changed()
            && !target_gone
            && (current_sync.is_some() || !targets.may_have_arrived(&arrivals, scene))
        {
            continue;
        }
        let Some(target) = targets.find(&attach.0, scene, attach.is_changed()) else {
            if current_sync.is_some() {
                unsync(&mut commands, ent, &visibility_component);
            }
            continue;
        };

        let anchor = attach.0.anchor_point_id();
        let sync_entity = match target.points {
            Some(points) => anchor_entity(points, anchor),
            None => anchor_entity(
                new_points
                    .entry(target.player)
                    .or_insert_with(|| AttachPoints::new_without_body(&mut commands)),
                anchor,
            ),
        };
        commands.entity(ent).try_insert((
            ParentPositionSync::<AvatarAttachStage>::new_with_scene_writeback(
                sync_entity,
                target.player,
            ),
            DisableCollisions,
            // `unsync` removes it, which takes the marker off the entity and its children
            Propagate(AttachedToPlayer {
                is_primary: target.is_primary,
            }),
        ));
        debug!("syncing {ent:?} to {sync_entity:?}");
    }

    for (player, points) in new_points {
        commands
            .entity(player)
            .try_push_children(&points.entities())
            .try_insert(points);
    }
}

/// Stops `entity` following a player.
fn unsync(
    commands: &mut Commands,
    entity: Entity,
    visibility_component: &Query<&VisibilityComponent>,
) {
    if let Ok(mut commands) = commands.get_entity(entity) {
        commands.remove::<(
            ParentPositionSync<AvatarAttachStage>,
            DisableCollisions,
            Propagate<AttachedToPlayer>,
        )>();

        //restore visiblity after it got overwritten by the attach-parent
        let required_visibility = match visibility_component.get(entity) {
            Ok(component) => match component.is_visible() {
                true => Visibility::Visible,
                false => Visibility::Hidden,
            },
            Err(_) => Visibility::Inherited,
        };

        commands.try_insert(required_visibility);
    }
}

fn anchor_entity(attach_points: &AttachPoints, anchor: AvatarAnchorPointType) -> Entity {
    match anchor {
        AvatarAnchorPointType::AaptPosition => attach_points.position,
        AvatarAnchorPointType::AaptNameTag => attach_points.nametag,
        AvatarAnchorPointType::AaptHead => attach_points.head,
        AvatarAnchorPointType::AaptNeck => attach_points.neck,
        AvatarAnchorPointType::AaptSpine => attach_points.spine,
        AvatarAnchorPointType::AaptSpine1 => attach_points.spine_1,
        AvatarAnchorPointType::AaptSpine2 => attach_points.spine_2,
        AvatarAnchorPointType::AaptHip => attach_points.hip,
        AvatarAnchorPointType::AaptLeftShoulder => attach_points.left_shoulder,
        AvatarAnchorPointType::AaptLeftArm => attach_points.left_arm,
        AvatarAnchorPointType::AaptLeftForearm => attach_points.left_forearm,
        AvatarAnchorPointType::AaptLeftHand => attach_points.left_hand,
        AvatarAnchorPointType::AaptLeftHandIndex => attach_points.left_hand_index,
        AvatarAnchorPointType::AaptRightShoulder => attach_points.right_shoulder,
        AvatarAnchorPointType::AaptRightArm => attach_points.righ_arm,
        AvatarAnchorPointType::AaptRightForearm => attach_points.right_forearm,
        AvatarAnchorPointType::AaptRightHand => attach_points.right_hand,
        AvatarAnchorPointType::AaptRightHandIndex => attach_points.right_hand_index,
        AvatarAnchorPointType::AaptLeftUpLeg => attach_points.left_thigh,
        AvatarAnchorPointType::AaptLeftLeg => attach_points.left_shin,
        AvatarAnchorPointType::AaptLeftFoot => attach_points.left_foot,
        AvatarAnchorPointType::AaptLeftToeBase => attach_points.left_toe_base,
        AvatarAnchorPointType::AaptRightUpLeg => attach_points.right_thigh,
        AvatarAnchorPointType::AaptRightLeg => attach_points.right_shin,
        AvatarAnchorPointType::AaptRightFoot => attach_points.right_foot,
        AvatarAnchorPointType::AaptRightToeBase => attach_points.right_toe_base,
    }
}

#[derive(Component)]
struct DitheredMaterial<M: Asset> {
    previous_mesh_tag: u32,
    _phantom_data: PhantomData<M>,
}

fn undither_materials_on_attached_items(
    mut commands: Commands,
    mut new: Query<
        (Entity, &mut MeshTag, &AttachedToPlayer),
        (
            With<MeshMaterial3d<SceneMaterial>>,
            Without<DitheredMaterial<SceneMaterial>>,
        ),
    >,
    mut old: Query<
        (Entity, &mut MeshTag, &DitheredMaterial<SceneMaterial>),
        (
            With<MeshMaterial3d<SceneMaterial>>,
            Without<AttachedToPlayer>,
        ),
    >,
) {
    for (ent, mut mesh_tag, attached) in new.iter_mut() {
        commands
            .entity(ent)
            .try_insert(DitheredMaterial::<SceneMaterial> {
                previous_mesh_tag: mesh_tag.0,
                _phantom_data: PhantomData,
            });

        if attached.is_primary {
            mesh_tag.0 |= SCENE_MATERIAL_NO_DITHERING_MESH_TAG;
        }
    }

    for (ent, mut mesh_tag, dithered) in old.iter_mut() {
        mesh_tag.0 = dithered.previous_mesh_tag;
        commands
            .entity(ent)
            .try_remove::<DitheredMaterial<SceneMaterial>>();
    }
}

#[cfg(test)]
mod tests {
    use common::{
        rpc::RpcCallEvent,
        structs::{CurrentRealm, NoRenderApp, PreviewMode},
    };
    use comms::{
        chat_reaction::ChatReactionEvent,
        global_crdt::{
            CrdtContexts, GlobalCrdtPlugin, GlobalCrdtState, PlayerMessage, PlayerUpdate,
        },
        scene_messages::SceneMessageTraffic,
        SceneRoomConnection, ServerSceneRooms, Transport, TransportType,
    };
    use dcl_component::ComponentNameRegistry;
    use dcl_types::SceneId;
    use scene_runner::{
        renderer_context::RendererSceneContext,
        update_world::{
            transform_and_parent::parent_position_sync, CrdtExtractors, TrackComponents,
        },
        SceneLoopSchedule,
    };
    use system_bridge::SystemApi;

    use std::f32::consts::PI;

    use super::*;

    const ADDRESS: &str = "0x00000000000000000000000000000000000000aa";
    const OTHER_ADDRESS: &str = "0x00000000000000000000000000000000000000bb";
    const SCENE_HASH: &str = "scene";

    /// The headless engine's attach: the real plugin over comms' players.
    fn server_app() -> App {
        let mut app = App::new();
        app.insert_resource(NoRenderApp)
            .init_resource::<Time>()
            .init_resource::<CurrentRealm>()
            .init_resource::<PreviewMode>()
            .init_resource::<SceneRoomConnection>()
            .init_resource::<ServerSceneRooms>()
            .init_resource::<SceneMessageTraffic>()
            .init_resource::<CrdtExtractors>()
            .init_resource::<ComponentNameRegistry>()
            .init_resource::<SceneLoopSchedule>()
            .init_resource::<TrackComponents>()
            .add_event::<RpcCallEvent>()
            .add_event::<ChatReactionEvent>()
            .add_event::<SystemApi>()
            .add_plugins(GlobalCrdtPlugin)
            .add_plugins(AttachCorePlugin)
            .add_systems(PostUpdate, parent_position_sync::<AvatarAttachStage>);
        let root = app.world_mut().spawn(Transform::default()).id();
        app.world_mut()
            .entity_mut(root)
            .insert(RendererSceneContext::new(
                SceneId(root),
                SCENE_HASH.to_owned(),
                String::new(),
                false,
                0,
                String::new(),
                IVec2::ZERO,
                default(),
                Vec::new(),
                default(),
                Vec::new(),
                root,
                0.,
                false,
                "",
                false,
                false,
            ));
        app
    }

    fn scene_root(app: &mut App) -> Entity {
        app.world_mut()
            .query_filtered::<Entity, With<RendererSceneContext>>()
            .single(app.world())
            .unwrap()
    }

    /// A transport into `context`; despawning it is the player leaving.
    fn spawn_transport(app: &mut App, context: Entity) -> Entity {
        let (sender, _) = tokio::sync::mpsc::channel(1);
        app.world_mut()
            .spawn(Transport {
                transport_type: TransportType::Pulse,
                sender,
                control: None,
                context,
            })
            .id()
    }

    /// `ADDRESS` joins `context` through comms and stands at `at`.
    fn join_in(app: &mut App, context: Entity, at: Vec3) -> (Entity, Entity) {
        let transport = spawn_transport(app, context);
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                PlayerUpdate {
                    transport_id: transport,
                    address: ADDRESS.parse().unwrap(),
                    message: PlayerMessage::Joined,
                }
                .into(),
            )
            .unwrap();
        app.update();
        let player = app
            .world_mut()
            .query::<(Entity, &ForeignPlayer)>()
            .iter(app.world())
            .find(|(_, player)| player.context == context)
            .unwrap()
            .0;
        move_player(app, player, at);
        (player, transport)
    }

    fn join(app: &mut App, at: Vec3) -> (Entity, Entity) {
        let shared = app.world().resource::<CrdtContexts>().shared();
        join_in(app, shared, at)
    }

    fn spawn_attached(
        app: &mut App,
        avatar_id: Option<&str>,
        anchor: AvatarAnchorPointType,
    ) -> Entity {
        let root = scene_root(app);
        app.world_mut()
            .spawn((
                ChildOf(root),
                SceneEntity {
                    root,
                    scene_id: SceneId(root),
                    id: dcl_component::SceneEntityId::new(512, 0),
                },
                Transform::default(),
                Visibility::default(),
                AvatarAttachment(PbAvatarAttach {
                    avatar_id: avatar_id.map(str::to_owned),
                    anchor_point_id: anchor as i32,
                }),
            ))
            .id()
    }

    fn set_avatar_id(app: &mut App, attached: Entity, avatar_id: Option<&str>) {
        app.world_mut()
            .get_mut::<AvatarAttachment>(attached)
            .unwrap()
            .0
            .avatar_id = avatar_id.map(str::to_owned);
    }

    fn move_player(app: &mut App, player: Entity, to: Vec3) {
        app.world_mut()
            .get_mut::<Transform>(player)
            .unwrap()
            .translation = to;
    }

    fn translation(app: &App, entity: Entity) -> Vec3 {
        app.world().get::<Transform>(entity).unwrap().translation
    }

    fn is_synced(app: &App, entity: Entity) -> bool {
        app.world()
            .get::<ParentPositionSync<AvatarAttachStage>>(entity)
            .is_some()
    }

    /// The client's attach: the same core with the drawn-avatar plugin.
    fn client_app() -> App {
        let mut app = server_app();
        app.add_plugins(AttachPlugin);
        app
    }

    /// An avatar body at `at`, with its bone anchors raised to a standing avatar's heights.
    fn spawn_avatar(app: &mut App, id: &str, at: Vec3) -> Entity {
        spawn_avatar_with(
            app,
            id,
            Transform::from_translation(at),
            AttachPoints::new_without_body,
        )
    }

    fn spawn_avatar_with(
        app: &mut App,
        id: &str,
        root: Transform,
        points: fn(&mut Commands) -> AttachPoints,
    ) -> Entity {
        let world = app.world_mut();
        let points = points(&mut world.commands());
        world.flush();
        let children = points.entities();
        world
            .spawn((
                root,
                Visibility::default(),
                AvatarShape(
                    dcl_component::proto_components::sdk::components::PbAvatarShape {
                        id: id.to_owned(),
                        ..Default::default()
                    },
                ),
                points,
            ))
            .add_children(&children)
            .id()
    }

    #[test]
    fn on_the_client_an_attachment_follows_the_avatar_named_by_its_avatar_id() {
        let mut app = client_app();
        // a remote player with that address is not what the client follows: its avatar body is
        join(&mut app, Vec3::new(9.0, 0.0, 9.0));
        spawn_avatar(&mut app, ADDRESS, Vec3::new(2.0, 0.0, 3.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptHead);

        app.update();
        app.update();
        assert_eq!(translation(&app, attached), Vec3::new(2.0, 1.65, 3.0));
        assert!(app
            .world()
            .get::<AttachedToPlayer>(attached)
            .is_some_and(|a| !a.is_primary));
    }

    #[test]
    fn on_the_client_an_attachment_without_an_avatar_id_follows_the_local_player() {
        let mut app = client_app();
        let local = spawn_avatar(&mut app, "local", Vec3::new(4.0, 0.0, 1.0));
        app.world_mut()
            .entity_mut(local)
            .insert(PrimaryUser::default());
        let attached = spawn_attached(&mut app, None, AvatarAnchorPointType::AaptPosition);

        app.update();
        app.update();
        assert_eq!(translation(&app, attached), Vec3::new(4.0, 0.0, 1.0));
        assert!(app
            .world()
            .get::<AttachedToPlayer>(attached)
            .is_some_and(|a| a.is_primary));
    }

    #[test]
    fn on_the_client_detaching_takes_the_attached_marker_off_the_entity_and_its_children() {
        let mut app = client_app();
        let local = spawn_avatar(&mut app, "local", Vec3::ZERO);
        app.world_mut()
            .entity_mut(local)
            .insert(PrimaryUser::default());
        let attached = spawn_attached(&mut app, None, AvatarAnchorPointType::AaptPosition);
        let child = app.world_mut().spawn(ChildOf(attached)).id();
        app.update();
        app.update();
        assert!(app.world().get::<AttachedToPlayer>(attached).is_some());
        assert!(app.world().get::<AttachedToPlayer>(child).is_some());

        app.world_mut()
            .entity_mut(attached)
            .remove::<AvatarAttachment>();
        app.update();
        app.update();

        assert!(app.world().get::<AttachedToPlayer>(attached).is_none());
        assert!(app.world().get::<AttachedToPlayer>(child).is_none());
    }

    #[test]
    fn an_attached_entity_follows_the_player_named_by_its_avatar_id() {
        let mut app = server_app();
        let (player, _) = join(&mut app, Vec3::new(10.0, 0.0, 5.0));
        let attached = spawn_attached(
            &mut app,
            Some(&ADDRESS.to_uppercase().replace("0X", "0x")),
            AvatarAnchorPointType::AaptPosition,
        );

        app.update();
        assert_eq!(translation(&app, attached), Vec3::new(10.0, 0.0, 5.0));
        assert!(app.world().get::<DisableCollisions>(attached).is_some());

        move_player(&mut app, player, Vec3::new(20.0, 1.0, 5.0));
        app.update();
        assert_eq!(translation(&app, attached), Vec3::new(20.0, 1.0, 5.0));
    }

    #[test]
    fn a_player_gets_anchors_only_once_something_attaches_to_them() {
        let mut app = server_app();
        let (player, _) = join(&mut app, Vec3::ZERO);
        app.update();
        assert!(app.world().get::<AttachPoints>(player).is_none());

        spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptHead);
        spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptPosition);
        app.update();
        assert!(app.world().get::<AttachPoints>(player).is_some());
        assert_eq!(app.world().get::<Children>(player).unwrap().len(), 26);
    }

    #[test]
    fn a_bone_anchor_turns_an_attachment_like_a_client_bone_anchor_at_rest() {
        let turned = Quat::from_rotation_y(0.7);
        // the client's anchors at rest, before they are parented to the skeleton's bones
        let mut client = client_app();
        let local = spawn_avatar_with(
            &mut client,
            "local",
            Transform::from_rotation(turned),
            AttachPoints::new,
        );
        client
            .world_mut()
            .entity_mut(local)
            .insert(PrimaryUser::default());
        let on_client = spawn_attached(&mut client, None, AvatarAnchorPointType::AaptRightHand);
        client.update();
        client.update();

        let mut server = server_app();
        let (player, _) = join(&mut server, Vec3::ZERO);
        server
            .world_mut()
            .get_mut::<Transform>(player)
            .unwrap()
            .rotation = turned;
        let on_server = spawn_attached(
            &mut server,
            Some(ADDRESS),
            AvatarAnchorPointType::AaptRightHand,
        );
        server.update();

        let rotation = |app: &App, entity| app.world().get::<Transform>(entity).unwrap().rotation;
        let on_client = rotation(&client, on_client);
        assert!(on_client.abs_diff_eq(turned * Quat::from_rotation_y(PI), 1e-5));
        assert!(rotation(&server, on_server).abs_diff_eq(on_client, 1e-5));
    }

    #[test]
    fn anchors_without_a_body_are_the_client_anchors_with_only_the_bones_raised() {
        let mut world = World::new();
        let client = AttachPoints::new(&mut world.commands());
        let server = AttachPoints::new_without_body(&mut world.commands());
        world.flush();
        let transform = |entity| *world.get::<Transform>(entity).unwrap();

        assert_eq!(transform(server.position), transform(client.position));
        assert_eq!(transform(server.nametag), transform(client.nametag));
        for (client, server) in client.entities().into_iter().zip(server.entities()).skip(2) {
            assert_eq!(transform(server).rotation, transform(client).rotation);
            assert_eq!(transform(server).translation.xz(), Vec2::ZERO);
        }
        assert_eq!(transform(server.head).translation, Vec3::Y * 1.65);
    }

    #[test]
    fn an_attachment_made_before_its_player_arrives_follows_the_player_once_it_does() {
        let mut app = server_app();
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptHead);
        app.update();
        assert!(!is_synced(&app, attached));

        join(&mut app, Vec3::new(3.0, 0.0, 4.0));
        app.update();
        assert_eq!(translation(&app, attached), Vec3::new(3.0, 1.65, 4.0));
    }

    #[test]
    fn a_player_in_another_rooms_context_is_not_followed() {
        let mut app = server_app();
        // the scene has a room context of its own; the player is in the shared one
        let room = app
            .world_mut()
            .spawn(GlobalCrdtState::new(Some("room".to_owned())))
            .id();
        app.world_mut()
            .resource_mut::<CrdtContexts>()
            .0
            .insert(SCENE_HASH.to_owned(), room);
        join(&mut app, Vec3::new(3.0, 0.0, 4.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptPosition);

        app.update();
        assert!(!is_synced(&app, attached));
        assert_eq!(translation(&app, attached), Vec3::ZERO);

        join_in(&mut app, room, Vec3::new(6.0, 0.0, 2.0));
        app.update();
        assert_eq!(translation(&app, attached), Vec3::new(6.0, 0.0, 2.0));
    }

    #[test]
    fn an_attachment_outside_a_loaded_scene_follows_nobody() {
        let mut app = server_app();
        join(&mut app, Vec3::new(3.0, 0.0, 4.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptPosition);
        let root = scene_root(&mut app);
        app.world_mut()
            .entity_mut(root)
            .remove::<RendererSceneContext>();

        app.update();
        assert!(!is_synced(&app, attached));
    }

    #[test]
    fn an_attachment_without_an_avatar_id_follows_nobody_on_the_server() {
        let mut app = server_app();
        join(&mut app, Vec3::new(8.0, 0.0, 8.0));
        app.world_mut()
            .spawn((PrimaryUser::default(), Transform::default()));
        let attached = spawn_attached(&mut app, None, AvatarAnchorPointType::AaptPosition);

        app.update();
        assert!(!is_synced(&app, attached));
        assert_eq!(translation(&app, attached), Vec3::ZERO);
    }

    #[test]
    fn clearing_the_avatar_id_stops_the_following() {
        let mut app = server_app();
        let (player, _) = join(&mut app, Vec3::new(1.0, 0.0, 1.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptPosition);
        app.update();
        assert!(is_synced(&app, attached));

        set_avatar_id(&mut app, attached, None);
        move_player(&mut app, player, Vec3::new(9.0, 0.0, 9.0));
        app.update();

        assert!(!is_synced(&app, attached));
        assert!(app.world().get::<DisableCollisions>(attached).is_none());
        assert_eq!(translation(&app, attached), Vec3::new(1.0, 0.0, 1.0));
    }

    #[test]
    fn naming_an_absent_player_stops_following_the_previous_one() {
        let mut app = server_app();
        let (player, _) = join(&mut app, Vec3::new(1.0, 0.0, 1.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptPosition);
        app.update();
        assert!(is_synced(&app, attached));

        set_avatar_id(&mut app, attached, Some(OTHER_ADDRESS));
        move_player(&mut app, player, Vec3::new(9.0, 0.0, 9.0));
        app.update();

        assert!(!is_synced(&app, attached));
        assert!(app.world().get::<DisableCollisions>(attached).is_none());
        assert_eq!(translation(&app, attached), Vec3::new(1.0, 0.0, 1.0));
    }

    #[test]
    fn a_player_leaving_stops_the_following() {
        let mut app = server_app();
        let (player, transport) = join(&mut app, Vec3::new(1.0, 0.0, 1.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptHead);
        app.update();
        assert!(is_synced(&app, attached));

        app.world_mut().despawn(transport);
        app.update();
        assert!(app.world().get_entity(player).is_err(), "the player left");
        app.update();

        assert!(!is_synced(&app, attached));
        assert!(app.world().get::<DisableCollisions>(attached).is_none());
        assert_eq!(translation(&app, attached), Vec3::new(1.0, 1.65, 1.0));
    }

    #[test]
    fn removing_the_attachment_stops_the_following() {
        let mut app = server_app();
        let (player, _) = join(&mut app, Vec3::new(1.0, 0.0, 1.0));
        let attached = spawn_attached(&mut app, Some(ADDRESS), AvatarAnchorPointType::AaptPosition);
        app.update();

        app.world_mut()
            .entity_mut(attached)
            .remove::<AvatarAttachment>();
        move_player(&mut app, player, Vec3::new(9.0, 0.0, 9.0));
        app.update();

        assert!(app.world().get::<DisableCollisions>(attached).is_none());
        assert_eq!(translation(&app, attached), Vec3::new(1.0, 0.0, 1.0));
    }
}
