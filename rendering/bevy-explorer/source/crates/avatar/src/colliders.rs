use bevy::{app::PropagateSet, platform::collections::HashMap, prelude::*};
use common::{
    dynamics::{PLAYER_COLLIDER_HEIGHT, PLAYER_COLLIDER_RADIUS},
    inputs::CommonInputAction,
    rpc::{RpcCall, RpcCallEvent, RpcEventSender},
    sets::SceneSets,
    structs::{server_mode, PlayerModifiers, PointerTargetType, PrimaryCamera, PrimaryUser},
};
use comms::{
    global_crdt::{CrdtContexts, ForeignPlayer},
    BlockedOrBanned, Transport,
};
use dcl_component::{proto_components::sdk::components::ColliderLayer, SceneEntityId};
use input_manager::{InputManager, InputPriority};
use rapier3d_f64::{
    na::Isometry,
    prelude::{ColliderBuilder, Group, InteractionGroups, SharedShape},
};
use scene_material::highlight::Highlight;
use scene_runner::{
    update_scene::pointer_results::{AvatarColliderSet, PointerTarget},
    update_world::mesh_collider::ColliderId,
};
use serde_json::json;
use system_bridge::{AvatarModifierState, SystemApi};

use crate::hover_glow::{apply_hover_glow, set_glow_target, HoverGlow};

/// Keeps each crdt context's `AvatarColliderSet` on its players, for trigger areas and pointer
/// picking. Render-free: the headless engine adds it through `AvatarCorePlugin`.
pub(crate) struct AvatarColliderCorePlugin;

impl Plugin for AvatarColliderCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, update_avatar_colliders.in_set(SceneSets::PostInit));
    }
}

/// The client-only part: hover glow, player clicks and avatar modifier requests.
pub struct AvatarColliderPlugin;

impl Plugin for AvatarColliderPlugin {
    fn build(&self, app: &mut App) {
        app.init_state::<AvatarHighlighted>();
        app.init_resource::<PlayerClickedSenders>();

        app.add_systems(
            Update,
            (
                (
                    clean_player_clicked_senders,
                    collect_player_clicked_senders.run_if(on_event::<RpcCallEvent>),
                    update_avatar_collider_actions.in_set(SceneSets::Input),
                    send_message_to_scene.run_if(in_state(AvatarHighlighted(true))),
                )
                    .chain(),
                apply_hover_glow
                    .in_set(SceneSets::PostLoop)
                    .before(PropagateSet::<Highlight>::default()),
                handle_avatar_modifier_requests,
            ),
        );
    }
}

fn update_avatar_colliders(
    mut sets: Query<(Entity, &mut AvatarColliderSet)>,
    contexts: Res<CrdtContexts>,
    // A player hidden by moderation keeps its collider, so trigger areas still see it and a scene
    // can't tell who is blocked; `update_pointer_target` alone passes through it.
    foreign_players: Query<(Entity, &ForeignPlayer, &GlobalTransform)>,
    primary_player: Query<(Entity, &GlobalTransform), With<PrimaryUser>>,
    transports: Query<&Transport>,
) {
    let mut players = players_by_context(
        foreign_players
            .iter()
            .filter(|(_, player, _)| player.has_pulse_transport(&transports)),
        primary_player.single().ok(),
        contexts.shared(),
        server_mode(),
    );
    for (context, mut set) in &mut sets {
        sync_avatar_colliders(&mut set, players.remove(&context).unwrap_or_default());
    }
}

type PlayerPositions<'a> = HashMap<SceneEntityId, (Entity, &'a GlobalTransform)>;

/// The players each crdt context's colliders hold, by the scene entity id that context gave them.
/// The primary user is in the shared context, unless `server`: a server's primary user is a
/// placeholder standing at its scene, which must not enter trigger areas.
fn players_by_context<'a>(
    remote: impl Iterator<Item = (Entity, &'a ForeignPlayer, &'a GlobalTransform)>,
    primary: Option<(Entity, &'a GlobalTransform)>,
    shared: Entity,
    server: bool,
) -> HashMap<Entity, PlayerPositions<'a>> {
    let mut players = HashMap::<Entity, PlayerPositions>::new();
    for (entity, player, transform) in remote {
        players
            .entry(player.context)
            .or_default()
            .insert(player.scene_id, (entity, transform));
    }
    if let Some((entity, transform)) = primary.filter(|_| !server) {
        players
            .entry(shared)
            .or_default()
            .insert(SceneEntityId::PLAYER, (entity, transform));
    }
    players
}

/// Makes `colliders` hold exactly `positions`; an id now held by another entity gets a new collider.
fn sync_avatar_colliders(colliders: &mut AvatarColliderSet, positions: PlayerPositions) {
    let remove = colliders
        .collider_data
        .iter()
        .filter(|id| {
            positions
                .get(&id.entity)
                .is_none_or(|(ent, _)| colliders.lookup.get(*id) != Some(ent))
        })
        .cloned()
        .collect::<Vec<_>>();
    for id in remove {
        colliders.collider_data.remove_collider(&id);
        colliders.lookup.remove(&id);
    }

    for (id, (ent, transform)) in positions {
        let id = ColliderId {
            entity: id,
            name: None,
            index: 0,
        };
        if colliders.lookup.contains_key(&id) {
            let transform = transform.mul_transform(Transform::from_translation(
                PLAYER_COLLIDER_HEIGHT * 0.5 * Vec3::Y,
            ));
            colliders
                .collider_data
                .update_collider_transform(&id, &transform);
        } else {
            let collision_layers = if id.entity == SceneEntityId::PLAYER {
                ColliderLayer::ClPlayer as u32 | ColliderLayer::ClMainPlayer as u32
            } else {
                ColliderLayer::ClPlayer as u32
            };

            // collider didn't exist, make a new one
            let collider = ColliderBuilder::new(SharedShape::capsule_y(
                (PLAYER_COLLIDER_HEIGHT * 0.5 - PLAYER_COLLIDER_RADIUS) as f64,
                PLAYER_COLLIDER_RADIUS as f64,
            ))
            .position(Isometry::from_parts(
                (transform.translation() + PLAYER_COLLIDER_HEIGHT * 0.5 * Vec3::Y)
                    .as_dvec3()
                    .into(),
                Default::default(),
            ))
            .collision_groups(InteractionGroups {
                memberships: Group::from_bits_truncate(collision_layers),
                filter: Group::from_bits_truncate(collision_layers),
                test_mode: rapier3d_f64::prelude::InteractionTestMode::And,
            })
            .build();
            colliders
                .collider_data
                .set_collider(&id, collider, Some(ent));
            colliders.lookup.insert(id, ent);
        }
    }
}

#[derive(Default, Resource, Deref, DerefMut)]
struct PlayerClickedSenders(Vec<RpcEventSender>);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, States)]
struct AvatarHighlighted(bool);

fn clean_player_clicked_senders(mut senders: ResMut<PlayerClickedSenders>) {
    senders.retain(|s| !s.is_closed());
}

fn collect_player_clicked_senders(
    mut senders: ResMut<PlayerClickedSenders>,
    mut subscribe_events: EventReader<RpcCallEvent>,
) {
    // gather any event receivers
    for sender in subscribe_events.read().filter_map(|ev| match &ev.call {
        RpcCall::SubscribePlayerClicked { sender } => Some(sender),
        _ => None,
    }) {
        senders.push(sender.clone());
    }
}

fn update_avatar_collider_actions(
    mut commands: Commands,
    pointer_target: Res<PointerTarget>,
    profiles: Query<&PlayerModifiers, With<ForeignPlayer>>,
    mut glows: Query<&mut HoverGlow>,
    mut previous_target: Local<Option<Entity>>,
) {
    if previous_target.as_ref() != pointer_target.0.as_ref().map(|target| &target.container) {
        debug!(
            "Pointer target changed from {:?} to {:?}",
            previous_target.as_ref(),
            pointer_target.0.as_ref().map(|target| &target.container)
        );
        let maybe_old_target = previous_target.take();
        *previous_target = pointer_target.0.as_ref().map(|target| target.container);

        if let Some(old_target) = maybe_old_target {
            debug!("Fading out the glow of {}", old_target);
            set_glow_target(&mut commands, &mut glows, old_target, 0.0);
        }

        if let Some(target) = pointer_target.0.as_ref() {
            if target.ty == PointerTargetType::Avatar {
                let Ok(modifiers) = profiles.get(target.container) else {
                    return;
                };

                // check modifier
                if modifiers.hide_profile {
                    return;
                }

                // hilight meshes of target container
                debug!("Highlighting avatar {}", target.container);
                commands.set_state(AvatarHighlighted(true));
                set_glow_target(&mut commands, &mut glows, target.container, 1.0);
                return;
            }
        }

        commands.set_state(AvatarHighlighted(false));
    }
}

fn send_message_to_scene(
    pointer_target: Res<PointerTarget>,
    profiles: Query<&ForeignPlayer>,
    camera: Single<(&Camera, &GlobalTransform), With<PrimaryCamera>>,
    senders: Res<PlayerClickedSenders>,
    input_manager: InputManager,
) {
    let Some(target) = pointer_target.0.as_ref() else {
        return;
    };

    let Ok(player) = profiles.get(target.container) else {
        return;
    };

    if input_manager.just_down(CommonInputAction::IaPointer, InputPriority::Scene) {
        let camera_position = camera.1.translation();
        let direction = (target.position.unwrap() - camera_position).normalize();

        // send event
        let event = json!({
            "userId": format!("{:#x}", player.address),
            "ray": {
                "origin": { "x": camera_position.x, "y": camera_position.y, "z": -camera_position.z },
                "direction": { "x": direction.x, "y": direction.y, "z": -direction.z },
                "distance": target.distance.0
            }
        }).to_string();
        for sender in senders.iter() {
            let _ = sender.send(event.clone());
        }
    }
}

fn handle_avatar_modifier_requests(
    mut events: EventReader<SystemApi>,
    // Pulse presence is available before the modifier-area system initializes the player.
    players: Query<(
        &ForeignPlayer,
        Option<&PlayerModifiers>,
        Has<BlockedOrBanned>,
    )>,
    transports: Query<&Transport>,
) {
    for ev in events.read() {
        if let SystemApi::GetAvatarModifiers(sender) = ev {
            let response: Vec<AvatarModifierState> = players
                .iter()
                .filter_map(|(player, modifiers, moderated)| {
                    let hide_avatar = modifiers.is_some_and(|modifiers| modifiers.hide);
                    let hide_profile = modifiers.is_some_and(|modifiers| modifiers.hide_profile);
                    let pulse_absent = !player.has_pulse_transport(&transports);
                    (hide_avatar || hide_profile || pulse_absent || moderated).then(|| {
                        AvatarModifierState {
                            user_id: format!("{:#x}", player.address),
                            hide_avatar,
                            hide_profile,
                            pulse_absent,
                            moderated,
                        }
                    })
                })
                .collect();
            sender.send(response);
        }
    }
}

#[cfg(test)]
mod tests {
    use alloy_core::primitives::Address;
    use common::{
        rpc::RpcResultSender,
        structs::{CurrentRealm, NoRenderApp, PreviewMode},
    };
    use comms::{
        chat_reaction::ChatReactionEvent,
        global_crdt::{
            CrdtContexts, GlobalCrdtPlugin, GlobalCrdtState, NetworkUpdate, PlayerMessage,
            PlayerUpdate,
        },
        scene_messages::SceneMessageTraffic,
        SceneRoomConnection, ServerSceneRooms, TransportType,
    };
    use scene_runner::update_scene::pointer_results::AvatarColliderSetsPlugin;

    use super::*;

    /// An app with the shared crdt context running the collider and modifier systems.
    fn app() -> App {
        let mut app = App::new();
        app.insert_resource(NoRenderApp)
            .init_resource::<Time>()
            .init_resource::<CurrentRealm>()
            .init_resource::<PreviewMode>()
            .init_resource::<SceneRoomConnection>()
            .init_resource::<ServerSceneRooms>()
            .init_resource::<SceneMessageTraffic>()
            .add_event::<RpcCallEvent>()
            .add_event::<ChatReactionEvent>()
            .add_event::<SystemApi>()
            .add_plugins((GlobalCrdtPlugin, AvatarColliderSetsPlugin))
            .add_systems(
                PostUpdate,
                (update_avatar_colliders, handle_avatar_modifier_requests),
            );
        app
    }

    fn spawn_transport(app: &mut App, context: Entity, transport_type: TransportType) -> Entity {
        let (sender, _) = tokio::sync::mpsc::channel(1);
        app.world_mut()
            .spawn(Transport {
                transport_type,
                sender,
                control: None,
                context,
            })
            .id()
    }

    /// Sends `address` joining through `transport` to `context`; it shows up on the next update.
    fn join(app: &App, context: Entity, transport: Entity, address: Address) {
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                PlayerUpdate {
                    transport_id: transport,
                    address,
                    message: PlayerMessage::Joined,
                }
                .into(),
            )
            .unwrap();
    }

    /// The foreign player of `address`, placed at `transform`.
    fn place(app: &mut App, address: Address, transform: GlobalTransform) -> Entity {
        let player = app
            .world_mut()
            .query::<(Entity, &ForeignPlayer)>()
            .iter(app.world())
            .find(|(_, player)| player.address == address)
            .unwrap()
            .0;
        app.world_mut().entity_mut(player).insert(transform);
        player
    }

    #[test]
    fn pulse_departure_leaves_picking_and_moderation_is_reported() {
        let mut app = app();
        let context = app.world().resource::<CrdtContexts>().shared();
        let room = spawn_transport(&mut app, context, TransportType::Livekit);
        let pulse = spawn_transport(&mut app, context, TransportType::Pulse);
        let address = "0x1111111111111111111111111111111111111111"
            .parse()
            .unwrap();
        join(&app, context, room, address);
        join(&app, context, pulse, address);
        app.update();
        let player = place(&mut app, address, GlobalTransform::IDENTITY);

        let check = |app: &mut App, pulse_present: bool| {
            let (reply, mut response) = RpcResultSender::channel();
            app.world_mut()
                .send_event(SystemApi::GetAvatarModifiers(reply));
            app.update();
            let hit = app
                .world_mut()
                .get_mut::<AvatarColliderSet>(context)
                .and_then(|mut avatars| {
                    avatars.collider_data.cast_ray_nearest(
                        Vec3::new(0.0, PLAYER_COLLIDER_HEIGHT * 0.5, -3.0),
                        Vec3::Z,
                        6.0,
                        u32::MAX,
                        true,
                        false,
                        None,
                    )
                });
            assert_eq!(hit.is_some(), pulse_present);
            let modifiers = response.try_recv().unwrap();
            if pulse_present {
                assert!(modifiers.is_empty());
            } else {
                let [state] = modifiers.as_slice() else {
                    panic!("expected one absent peer, got {modifiers:?}")
                };
                assert_eq!(state.user_id, format!("{address:#x}"));
                assert!(state.pulse_absent);
            }
        };
        check(&mut app, true);

        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(NetworkUpdate::PlayerLeft {
                transport_id: pulse,
                address,
            })
            .unwrap();
        check(&mut app, false);
        let retained = app.world().get::<ForeignPlayer>(player).unwrap();
        assert!(retained.transports.contains(&room));

        join(&app, context, pulse, address);
        check(&mut app, true);

        // Blocked either way, or banned from the scene: reported moderated, and its collider stays
        // for trigger areas (the pointer passing through it is `scene_runner`'s test).
        app.world_mut().entity_mut(player).insert(BlockedOrBanned);
        let (reply, mut response) = RpcResultSender::channel();
        app.world_mut()
            .send_event(SystemApi::GetAvatarModifiers(reply));
        app.update();
        let triggers_see_it = app
            .world_mut()
            .get_mut::<AvatarColliderSet>(context)
            .and_then(|mut avatars| {
                avatars.collider_data.cast_ray_nearest(
                    Vec3::new(0.0, PLAYER_COLLIDER_HEIGHT * 0.5, -3.0),
                    Vec3::Z,
                    6.0,
                    u32::MAX,
                    true,
                    false,
                    None,
                )
            })
            .is_some();
        assert!(triggers_see_it);
        let modifiers = response.try_recv().unwrap();
        let [state] = modifiers.as_slice() else {
            panic!("expected one moderated player, got {modifiers:?}")
        };
        assert!(state.moderated && !state.hide_avatar && !state.pulse_absent);

        app.world_mut()
            .entity_mut(player)
            .remove::<BlockedOrBanned>();
        check(&mut app, true);
    }

    /// Two scene rooms of one server: each context gives its first player the same scene entity
    /// id, and each player gets a collider in its own context's set.
    #[test]
    fn players_of_two_crdt_contexts_with_the_same_id_each_get_a_collider() {
        let mut app = app();
        let room_a = app.world().resource::<CrdtContexts>().shared();
        let room_b = app
            .world_mut()
            .spawn(GlobalCrdtState::new(Some("scene-b".to_owned())))
            .id();
        app.world_mut()
            .resource_mut::<CrdtContexts>()
            .0
            .insert("scene-b".to_owned(), room_b);
        let a = "0x3333333333333333333333333333333333333333"
            .parse()
            .unwrap();
        let b = "0x4444444444444444444444444444444444444444"
            .parse()
            .unwrap();
        let pulse_a = spawn_transport(&mut app, room_a, TransportType::Pulse);
        let pulse_b = spawn_transport(&mut app, room_b, TransportType::Pulse);
        join(&app, room_a, pulse_a, a);
        join(&app, room_b, pulse_b, b);
        app.update();
        let player_a = place(&mut app, a, GlobalTransform::IDENTITY);
        let player_b = place(&mut app, b, GlobalTransform::IDENTITY);
        app.update();

        let id = app.world().get::<ForeignPlayer>(player_a).unwrap().scene_id;
        assert_eq!(
            app.world().get::<ForeignPlayer>(player_b).unwrap().scene_id,
            id
        );
        let collider = ColliderId::new(id, None, 0);
        let set = |room| app.world().get::<AvatarColliderSet>(room).unwrap();
        assert_eq!(set(room_a).lookup.get(&collider), Some(&player_a));
        assert_eq!(set(room_b).lookup.get(&collider), Some(&player_b));
    }

    /// The set lives on its context, so reaping a scene room's context leaves no collider of its
    /// players anywhere.
    #[test]
    fn a_reaped_crdt_context_takes_its_player_colliders_with_it() {
        let mut app = app();
        let shared = app.world().resource::<CrdtContexts>().shared();
        let room = app
            .world_mut()
            .spawn(GlobalCrdtState::new(Some("scene".to_owned())))
            .id();
        app.world_mut()
            .resource_mut::<CrdtContexts>()
            .0
            .insert("scene".to_owned(), room);
        let address = "0x5555555555555555555555555555555555555555"
            .parse()
            .unwrap();
        let pulse = spawn_transport(&mut app, room, TransportType::Pulse);
        join(&app, room, pulse, address);
        app.update();
        let player = place(&mut app, address, GlobalTransform::IDENTITY);
        app.update();
        let holds = |app: &mut App| {
            app.world_mut()
                .query::<&AvatarColliderSet>()
                .iter(app.world())
                .filter(|set| set.lookup.values().any(|e| *e == player))
                .count()
        };
        assert_eq!(holds(&mut app), 1);

        // as `reap_scene_contexts` does
        app.world_mut()
            .resource_mut::<CrdtContexts>()
            .0
            .remove("scene");
        app.world_mut().despawn(room);
        app.update();

        assert_eq!(holds(&mut app), 0);
        let sets = app
            .world_mut()
            .query::<Entity>()
            .iter(app.world())
            .filter(|e| app.world().get::<AvatarColliderSet>(*e).is_some())
            .collect::<Vec<_>>();
        assert_eq!(sets, vec![shared]);
    }

    /// A scene entity id now held by another player gets a collider pointing at that player.
    #[test]
    fn an_id_taken_over_by_another_player_points_at_the_new_player() {
        let mut world = World::new();
        let old = world.spawn_empty().id();
        let new = world.spawn_empty().id();
        let id = SceneEntityId {
            id: 32,
            generation: 0,
        };
        let mut set = AvatarColliderSet::default();
        let transform = GlobalTransform::IDENTITY;
        sync_avatar_colliders(&mut set, [(id, (old, &transform))].into_iter().collect());

        sync_avatar_colliders(&mut set, [(id, (new, &transform))].into_iter().collect());

        assert_eq!(set.lookup.get(&ColliderId::new(id, None, 0)), Some(&new));
    }

    /// A server's primary user is a placeholder, so only a client's gets a collider.
    #[test]
    fn only_a_clients_primary_user_is_one_of_the_players() {
        let mut app = app();
        let shared = app.world().resource::<CrdtContexts>().shared();
        let pulse = spawn_transport(&mut app, shared, TransportType::Pulse);
        let address = "0x2222222222222222222222222222222222222222"
            .parse()
            .unwrap();
        join(&app, shared, pulse, address);
        app.update();
        let remote = place(&mut app, address, GlobalTransform::IDENTITY);
        let primary = app
            .world_mut()
            .spawn((PrimaryUser::default(), GlobalTransform::IDENTITY))
            .id();

        let mut remotes = app
            .world_mut()
            .query::<(Entity, &ForeignPlayer, &GlobalTransform)>();
        let world = app.world();
        let remotes = remotes.iter(world).collect::<Vec<_>>();
        let primary_transform = world.get::<GlobalTransform>(primary).unwrap();
        let players = |server| {
            let mut players = players_by_context(
                remotes.iter().copied(),
                Some((primary, primary_transform)),
                shared,
                server,
            )
            .remove(&shared)
            .unwrap()
            .into_values()
            .map(|(entity, _)| entity)
            .collect::<Vec<_>>();
            players.sort();
            players
        };
        let mut client = vec![remote, primary];
        client.sort();
        assert_eq!(players(false), client);
        assert_eq!(players(true), vec![remote]);
    }
}
