//! The Max Avatars cap: of the other players around the local one, only the nearest ones show.
//!
//! A remote player past the cap carries [`BeyondMaxAvatars`], which the player's visibility reads
//! as one more reason to hide (`scene_runner`'s `manage_foreign_player_visibility`, beside a block
//! or ban, a scene's modifier area and a missing Pulse transport). The player entity itself is
//! hidden, so everything hung from it goes: the body, an emote's props, the nametag, reactions.
//!
//! Scene avatars (an `AvatarShape` entity) are not counted and never capped. They are the scene's
//! content, like its models; the setting limits the crowd of other players.
//!
//! The local player takes the first slot, so `n` shows the player and the `n - 1` nearest others.
//! A player takes a slot unless something else hides them (see
//! `ForeignPlayer::is_shown_apart_from_cap`): a blocked player never pushes one who shows out of
//! the cap. The cap's own hide does not change the count, so it cannot feed back into it.

use bevy::prelude::*;
use common::{
    sets::SceneSets,
    structs::{AppConfig, BeyondMaxAvatars, PlayerModifiers, PrimaryUser},
};
use comms::{global_crdt::ForeignPlayer, BlockedOrBanned, Transport};
use scene_runner::update_world::avatar_modifier_area::{
    manage_foreign_player_visibility, update_avatar_modifier_area,
};

use crate::debug_avatars::DemoAvatar;

pub struct MaxAvatarsPlugin;

impl Plugin for MaxAvatarsPlugin {
    fn build(&self, app: &mut App) {
        // after the modifier areas have said who they hide and before the visibility system that
        // reads the marker, so a player is capped the frame the cap decides, on the same count
        app.add_systems(
            Update,
            cap_avatars
                .after(update_avatar_modifier_area)
                .before(manage_foreign_player_visibility)
                .in_set(SceneSets::PostLoop),
        );
    }
}

/// The squared distance beyond which an avatar is capped: that of the `cap`-th nearest of
/// `distances`, counting from zero (the local player's own slot is the nearest, at zero). Nothing
/// is capped while no more than `cap` avatars take a slot. Reorders `distances`.
fn cutoff(distances: &mut [f32], cap: usize) -> f32 {
    if distances.len() > cap {
        *distances
            .select_nth_unstable_by(cap, |a, b| {
                a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Less)
            })
            .1
    } else {
        f32::MAX
    }
}

fn cap_avatars(
    mut commands: Commands,
    config: Res<AppConfig>,
    primary: Query<&GlobalTransform, With<PrimaryUser>>,
    players: Query<(
        Entity,
        &GlobalTransform,
        &ForeignPlayer,
        &PlayerModifiers,
        Has<BlockedOrBanned>,
        Has<BeyondMaxAvatars>,
    )>,
    mut demos: Query<(&GlobalTransform, &mut Visibility), With<DemoAvatar>>,
    transports: Query<&Transport>,
) {
    let Ok(origin) = primary.single().map(GlobalTransform::translation) else {
        return;
    };
    let distance = |at: &GlobalTransform| (at.translation() - origin).length_squared();

    // the local player's slot, then each other player who is not hidden for another reason, then
    // the preview's demo avatars, which stand in for players
    let mut slots = vec![0.0];
    slots.extend(
        players
            .iter()
            .filter(|(_, _, player, modifiers, moderated, _)| {
                player.is_shown_apart_from_cap(*moderated, modifiers, &transports)
            })
            .map(|(_, at, ..)| distance(at)),
    );
    slots.extend(demos.iter().map(|(at, _)| distance(at)));
    let cutoff = cutoff(&mut slots, config.avatar_cap());

    for (entity, at, _, _, _, marked) in &players {
        let capped = distance(at) >= cutoff;
        // untouched when unchanged, so nothing downstream sees a change it did not get
        if capped != marked {
            let mut entity = commands.entity(entity);
            if capped {
                entity.try_insert(BeyondMaxAvatars);
            } else {
                entity.try_remove::<BeyondMaxAvatars>();
            }
        }
    }
    // a demo avatar has no player visibility system above it: the cap hides it directly, with no
    // marker, which only that system reads
    for (at, mut visibility) in &mut demos {
        let capped = distance(at) >= cutoff;
        visibility.set_if_neq(if capped {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capped_beyond(distances: &[f32], cap: usize) -> Vec<f32> {
        let mut slots = distances.to_vec();
        let cutoff = cutoff(&mut slots, cap);
        let mut capped: Vec<f32> = distances.iter().copied().filter(|d| *d >= cutoff).collect();
        capped.sort_by(f32::total_cmp);
        capped
    }

    #[test]
    fn nothing_is_capped_while_the_slots_are_not_more_than_the_cap() {
        assert!(capped_beyond(&[0.0, 4.0, 9.0], 3).is_empty());
        assert!(capped_beyond(&[0.0, 4.0, 9.0], 20).is_empty());
        assert!(capped_beyond(&[0.0, 4.0, 9.0], usize::MAX).is_empty());
    }

    #[test]
    fn the_nearest_cap_slots_stay_and_the_player_holds_the_first() {
        // the player (0), then the others by distance
        assert_eq!(capped_beyond(&[0.0, 9.0, 4.0, 16.0], 2), vec![9.0, 16.0]);
        assert_eq!(
            capped_beyond(&[0.0, 9.0, 4.0, 16.0], 1),
            vec![4.0, 9.0, 16.0]
        );
    }

    #[test]
    fn avatars_as_far_as_the_cutoff_are_capped_with_it() {
        assert_eq!(capped_beyond(&[0.0, 4.0, 4.0, 9.0], 2), vec![4.0, 4.0, 9.0]);
    }

    fn app(cap: usize) -> App {
        let mut app = App::new();
        app.insert_resource(AppConfig {
            max_avatars: cap,
            ..default()
        })
        .add_systems(Update, cap_avatars);
        app.world_mut()
            .spawn((PrimaryUser::default(), GlobalTransform::default()));
        app
    }

    fn demo(app: &mut App, at: f32) -> Entity {
        app.world_mut()
            .spawn((
                DemoAvatar,
                GlobalTransform::from_xyz(at, 0.0, 0.0),
                Visibility::Inherited,
            ))
            .id()
    }

    /// whether the cap hides a demo avatar
    fn capped(app: &App, entity: Entity) -> bool {
        app.world().get::<Visibility>(entity) == Some(&Visibility::Hidden)
    }

    #[test]
    fn demo_avatars_beyond_the_cap_are_hidden_and_come_back_with_it() {
        let mut app = app(3);
        let near = demo(&mut app, 1.0);
        let middle = demo(&mut app, 2.0);
        let far = demo(&mut app, 3.0);
        app.update();

        // the player and the two nearest
        assert!(!capped(&app, near) && !capped(&app, middle));
        assert!(capped(&app, far));

        // a nearer avatar takes the slot of the one that was shown last
        let nearest = demo(&mut app, 0.5);
        app.update();
        assert!(!capped(&app, nearest) && !capped(&app, near));
        assert!(capped(&app, middle) && capped(&app, far));

        // and a cap that lifts shows them all
        app.world_mut().resource_mut::<AppConfig>().max_avatars = 20;
        app.update();
        for avatar in [nearest, near, middle, far] {
            assert!(!capped(&app, avatar));
        }
    }

    mod remote_players {
        use alloy_core::primitives::Address;
        use common::{
            rpc::RpcCallEvent,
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
        use system_bridge::SystemApi;

        use super::*;

        /// An app with the local player at the origin, the cap at `cap`, and comms' own player
        /// bookkeeping, so remote players join as they do on the wire: through a Pulse transport.
        struct Crowd {
            app: App,
            sender: tokio::sync::mpsc::UnboundedSender<NetworkUpdate>,
            pulse: Entity,
            livekit: Entity,
        }

        impl Crowd {
            fn new(cap: usize) -> Self {
                let mut app = App::new();
                app.insert_resource(NoRenderApp)
                    .init_resource::<Time>()
                    .init_resource::<CurrentRealm>()
                    .init_resource::<PreviewMode>()
                    .init_resource::<SceneRoomConnection>()
                    .init_resource::<ServerSceneRooms>()
                    .init_resource::<SceneMessageTraffic>()
                    .insert_resource(AppConfig {
                        max_avatars: cap,
                        ..default()
                    })
                    .add_event::<RpcCallEvent>()
                    .add_event::<ChatReactionEvent>()
                    .add_event::<SystemApi>()
                    .add_plugins(GlobalCrdtPlugin)
                    .add_systems(Update, cap_avatars);
                app.world_mut()
                    .spawn((PrimaryUser::default(), GlobalTransform::default()));
                let context = app.world().resource::<CrdtContexts>().shared();
                let sender = app
                    .world()
                    .get::<GlobalCrdtState>(context)
                    .unwrap()
                    .get_sender();
                let mut transport = |transport_type| {
                    let (sender, _) = tokio::sync::mpsc::channel(1);
                    app.world_mut()
                        .spawn(Transport {
                            transport_type,
                            sender,
                            control: None,
                            context,
                        })
                        .id()
                };
                let pulse = transport(TransportType::Pulse);
                let livekit = transport(TransportType::Livekit);
                Self {
                    app,
                    sender,
                    pulse,
                    livekit,
                }
            }

            fn send(&self, transport_id: Entity, address: u8, message: PlayerMessage) {
                self.sender
                    .send(
                        PlayerUpdate {
                            transport_id,
                            address: Address::repeat_byte(address),
                            message,
                        }
                        .into(),
                    )
                    .unwrap();
            }

            /// A remote player `at` metres from the local one, on the Pulse transport.
            fn join(&mut self, address: u8, at: f32) -> Entity {
                self.send(self.pulse, address, PlayerMessage::Joined);
                self.app.update();
                let player = self
                    .app
                    .world_mut()
                    .query::<(Entity, &ForeignPlayer)>()
                    .iter(self.app.world())
                    .find(|(_, player)| player.address == Address::repeat_byte(address))
                    .map(|(entity, _)| entity)
                    .expect("the player joined");
                // what the avatar systems give a remote player, and where it stands
                self.app.world_mut().entity_mut(player).insert((
                    PlayerModifiers::default(),
                    GlobalTransform::from_xyz(at, 0.0, 0.0),
                ));
                player
            }

            fn capped(&mut self, player: Entity) -> bool {
                self.app.update();
                self.app.world().get::<BeyondMaxAvatars>(player).is_some()
            }
        }

        #[test]
        fn the_nearest_remote_players_stay_and_the_rest_are_capped_and_come_back() {
            // the local player and the two nearest
            let mut crowd = Crowd::new(3);
            let players: Vec<_> = (1..=4).map(|i| crowd.join(i, i as f32)).collect();
            let capped: Vec<_> = players.iter().map(|p| crowd.capped(*p)).collect();
            assert_eq!(capped, [false, false, true, true]);

            // a cap that lifts brings them back
            crowd
                .app
                .world_mut()
                .resource_mut::<AppConfig>()
                .max_avatars = 20;
            assert!(players.iter().all(|p| !crowd.capped(*p)));
        }

        #[test]
        fn a_player_hidden_for_another_reason_takes_no_slot() {
            let mut crowd = Crowd::new(3);
            let players: Vec<_> = (1..=4).map(|i| crowd.join(i, i as f32)).collect();

            // the nearest is blocked: the next two take the slots
            crowd
                .app
                .world_mut()
                .entity_mut(players[0])
                .insert(BlockedOrBanned);
            let capped: Vec<_> = players.iter().map(|p| crowd.capped(*p)).collect();
            assert_eq!(capped, [false, false, false, true]);

            // and so is one a scene's area hides
            crowd
                .app
                .world_mut()
                .get_mut::<PlayerModifiers>(players[1])
                .unwrap()
                .hide = true;
            let capped: Vec<_> = players.iter().map(|p| crowd.capped(*p)).collect();
            assert_eq!(capped, [false, false, false, false]);
        }

        #[test]
        fn a_player_that_has_left_pulse_takes_no_slot() {
            // the player and one other: the nearest of three takes the slot
            let mut crowd = Crowd::new(2);
            let players: Vec<_> = (1..=3).map(|i| crowd.join(i, i as f32)).collect();
            let capped: Vec<_> = players.iter().map(|p| crowd.capped(*p)).collect();
            assert_eq!(capped, [false, true, true]);

            // the nearest also sits on another transport, so it stays a player but has no Pulse
            // presence: it is hidden, and its slot goes to the next
            crowd.send(crowd.livekit, 1, PlayerMessage::Joined);
            crowd
                .sender
                .send(NetworkUpdate::PlayerLeft {
                    transport_id: crowd.pulse,
                    address: Address::repeat_byte(1),
                })
                .unwrap();
            let capped: Vec<_> = players.iter().map(|p| crowd.capped(*p)).collect();
            assert_eq!(capped, [false, false, true]);
        }
    }
}
