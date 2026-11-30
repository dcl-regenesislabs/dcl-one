//! One answer for the whole client: is this user banned or blocked?
//!
//! A facade over the crates that produce each fact. Social blocks live in the social client,
//! the local user's scene admission and the scene room's ban and admin lists in comms, and the
//! platform ban in `common::platform_ban`, which this crate checks and writes. [`BanBlock`] reads them all as one
//! system parameter. There are no events of its own: every fact it answers from is a resource
//! or a component.

#![forbid(unsafe_code)]

mod ban_stream;
mod debug;
mod platform_ban;

use alloy_core::primitives::Address;
use bevy::{
    app::{App, Plugin, Update},
    ecs::{
        entity::Entity,
        query::Has,
        system::{Commands, Query, Res, SystemParam},
    },
    platform::collections::HashSet,
};
use comms::{global_crdt::ForeignPlayer, BlockedOrBanned, InRefusedScene};
use serde::Serialize;
use social::SocialClient;
use wallet::Wallet;

pub use common::platform_ban::{
    PlatformBanInfo, PlatformBanSource, PlatformBanState, PlatformBanStatus,
};
pub use comms::{AdmissionView, BanScope, SceneAdmission, SceneRoomModeration};

pub struct BanBlockPlugin;

impl Plugin for BanBlockPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(platform_ban::PlatformBanPlugin);
        app.add_plugins(ban_stream::PlatformBanStreamPlugin);
        app.add_plugins(debug::BanBlockDebugPlugin);
        app.add_systems(Update, mark_hidden_players);
    }
}

/// True when the local user must not see `addr`: either side blocked the other, or the
/// connected scene room bans them. Unknown blocks and a room that is down hide no one.
fn hides_player(blocks: &Blocks, room: &SceneRoomView, addr: Address) -> bool {
    blocks.is_blocked_either_way(addr) || room.is_addr_banned_in_scene(addr)
}

/// Keeps [`BlockedOrBanned`] on exactly the remote players [`hides_player`] answers for and
/// those standing in a scene that refuses the local user ([`InRefusedScene`], which the scene
/// runner keeps), so they disappear on a block or ban and come back when it is lifted.
fn mark_hidden_players(
    mut commands: Commands,
    ban_block: BanBlock,
    players: Query<(
        Entity,
        &ForeignPlayer,
        Has<InRefusedScene>,
        Has<BlockedOrBanned>,
    )>,
) {
    let blocks = ban_block.blocks();
    let room = ban_block.scene_room();
    for (entity, player, in_refused_scene, hidden) in &players {
        let hide = in_refused_scene || hides_player(&blocks, &room, player.address);
        match (hide, hidden) {
            (true, false) => {
                commands.entity(entity).try_insert(BlockedOrBanned);
            }
            (false, true) => {
                commands.entity(entity).try_remove::<BlockedOrBanned>();
            }
            _ => (),
        }
    }
}

/// The read side. Take it as a system parameter: `fn my_system(ban_block: BanBlock)`.
#[derive(SystemParam)]
pub struct BanBlock<'w, 's> {
    social: Option<Res<'w, SocialClient>>,
    wallet: Res<'w, Wallet>,
    platform_ban: Res<'w, PlatformBanStatus>,
    admission: Res<'w, SceneAdmission>,
    #[cfg(feature = "livekit")]
    recovery: Query<
        'w,
        's,
        (
            &'static comms::SceneRoom,
            &'static comms::room_connection::RoomRecovery,
        ),
    >,
    #[cfg(feature = "livekit")]
    room: Query<
        'w,
        's,
        (
            &'static comms::SceneRoom,
            &'static SceneRoomModeration,
            comms::room_connection::RoomStatus,
        ),
    >,
    #[cfg(not(feature = "livekit"))]
    _no_room: std::marker::PhantomData<&'s ()>,
}

/// What the connected scene room says about other players, borrowed from comms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneRoomView<'a> {
    NotConnected,
    Connected {
        scene_id: &'a str,
        moderation: &'a SceneRoomModeration,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminPermissionsStatus {
    Admin,
    NotAdmin,
    NotLoadedYet,
}

impl SceneRoomView<'_> {
    /// True only for a connected room that lists `addr`; a room that is down answers false.
    pub fn is_addr_banned_in_scene(&self, addr: Address) -> bool {
        matches!(self, SceneRoomView::Connected { moderation, .. } if moderation.is_banned(addr))
    }

    pub fn admin_permissions_for_addr(&self, addr: Address) -> AdminPermissionsStatus {
        match self {
            SceneRoomView::NotConnected => AdminPermissionsStatus::NotLoadedYet,
            SceneRoomView::Connected { moderation, .. } if moderation.is_admin(addr) => {
                AdminPermissionsStatus::Admin
            }
            SceneRoomView::Connected { .. } => AdminPermissionsStatus::NotAdmin,
        }
    }
}

/// The local user's social blocks, borrowed from the social client. The sets exist only once a
/// snapshot has been received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocks<'a> {
    Unavailable {
        reason: BlocksUnavailableReason,
    },
    Live {
        /// Addresses the local user has blocked.
        blocked: &'a HashSet<Address>,
        /// Addresses that have blocked the local user.
        blocked_by: &'a HashSet<Address>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlocksUnavailableReason {
    SocialFeatureOff,
    NotSignedIn,
    SocialNotConnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockDirection {
    None,
    LocalUserBlockedThem,
    TheyBlockedLocalUser,
    Mutual,
}

impl<'a> Blocks<'a> {
    /// `Live` with the sets as they are once the client has had a snapshot, whether or not it
    /// is still connected; `Unavailable` before that.
    pub fn from_client(
        has_snapshot: bool,
        blocked: &'a HashSet<Address>,
        blocked_by: &'a HashSet<Address>,
    ) -> Self {
        if has_snapshot {
            Blocks::Live {
                blocked,
                blocked_by,
            }
        } else {
            Blocks::Unavailable {
                reason: BlocksUnavailableReason::SocialNotConnected,
            }
        }
    }

    /// True when either side blocked the other; `Unavailable` answers false.
    pub fn is_blocked_either_way(&self, addr: Address) -> bool {
        self.block_direction(addr) != BlockDirection::None
    }

    pub fn block_direction(&self, addr: Address) -> BlockDirection {
        let Blocks::Live {
            blocked,
            blocked_by,
        } = self
        else {
            return BlockDirection::None;
        };
        match (blocked.contains(&addr), blocked_by.contains(&addr)) {
            (true, true) => BlockDirection::Mutual,
            (true, false) => BlockDirection::LocalUserBlockedThem,
            (false, true) => BlockDirection::TheyBlockedLocalUser,
            (false, false) => BlockDirection::None,
        }
    }
}

impl BanBlock<'_, '_> {
    pub fn blocks(&self) -> Blocks<'_> {
        if !social::SOCIAL_FEATURE {
            return Blocks::Unavailable {
                reason: BlocksUnavailableReason::SocialFeatureOff,
            };
        }
        let Some(social) = self.social.as_deref() else {
            return Blocks::Unavailable {
                reason: BlocksUnavailableReason::SocialNotConnected,
            };
        };
        match social.0.as_ref() {
            None if self.wallet.address().is_none() => Blocks::Unavailable {
                reason: BlocksUnavailableReason::NotSignedIn,
            },
            None => Blocks::Unavailable {
                reason: BlocksUnavailableReason::SocialNotConnected,
            },
            Some(client) => {
                Blocks::from_client(client.has_snapshot, &client.blocked, &client.blocked_by)
            }
        }
    }

    pub fn is_blocked_either_way(&self, addr: Address) -> bool {
        self.blocks().is_blocked_either_way(addr)
    }

    pub fn block_direction(&self, addr: Address) -> BlockDirection {
        self.blocks().block_direction(addr)
    }

    pub fn platform_ban(&self) -> &PlatformBanState {
        self.platform_ban.state()
    }

    /// `Some` only while a ban is known.
    pub fn platform_ban_source(&self) -> Option<PlatformBanSource> {
        self.platform_ban.source()
    }

    /// `Some` only for a checked ban; unknown and failed answer `None`.
    pub fn platform_ban_of_local_user(&self) -> Option<&PlatformBanInfo> {
        self.platform_ban.ban()
    }

    /// The local user's admission to the current scene's room.
    pub fn scene_admission(&self) -> &SceneAdmission {
        &self.admission
    }

    pub(crate) fn scene_retry_due(&self, scene_id: &str, checkpoint: f64) -> f64 {
        #[cfg(feature = "livekit")]
        if let Some((_, recovery)) = self.recovery.iter().find(|(room, _)| room.0 == scene_id) {
            return recovery.retry.due;
        }
        #[cfg(not(feature = "livekit"))]
        let _ = scene_id;
        checkpoint
    }

    /// The scene room's lists while it is connected; a reconnecting or absent room is
    /// `NotConnected`.
    pub fn scene_room(&self) -> SceneRoomView<'_> {
        #[cfg(feature = "livekit")]
        if let Ok((scene, moderation, status)) = self.room.single() {
            if status.state() == comms::room_connection::RoomState::Connected {
                return SceneRoomView::Connected {
                    scene_id: &scene.0,
                    moderation,
                };
            }
        }
        SceneRoomView::NotConnected
    }

    pub fn is_addr_banned_in_scene(&self, addr: Address) -> bool {
        self.scene_room().is_addr_banned_in_scene(addr)
    }

    pub fn admin_permissions_for_addr(&self, addr: Address) -> AdminPermissionsStatus {
        self.scene_room().admin_permissions_for_addr(addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::util::AsH160;

    fn address(n: u8) -> Address {
        Address::from_slice(&[n; 20])
    }

    #[test]
    fn a_pair_is_blocked_when_either_side_blocked_the_other() {
        let blocked = HashSet::from_iter([address(1), address(3)]);
        let blocked_by = HashSet::from_iter([address(2), address(3)]);
        let blocks = Blocks::from_client(true, &blocked, &blocked_by);
        assert!(blocks.is_blocked_either_way(address(1)));
        assert!(blocks.is_blocked_either_way(address(2)));
        assert!(!blocks.is_blocked_either_way(address(4)));
        assert_eq!(
            blocks.block_direction(address(1)),
            BlockDirection::LocalUserBlockedThem
        );
        assert_eq!(
            blocks.block_direction(address(2)),
            BlockDirection::TheyBlockedLocalUser
        );
        assert_eq!(blocks.block_direction(address(3)), BlockDirection::Mutual);
        assert_eq!(blocks.block_direction(address(4)), BlockDirection::None);
    }

    #[test]
    fn an_uninitialised_client_has_no_sets() {
        let blocked = HashSet::from_iter([address(1)]);
        let blocks = Blocks::from_client(false, &blocked, &blocked);
        assert_eq!(
            blocks,
            Blocks::Unavailable {
                reason: BlocksUnavailableReason::SocialNotConnected
            }
        );
        assert!(!blocks.is_blocked_either_way(address(1)));
        assert_eq!(blocks.block_direction(address(1)), BlockDirection::None);
    }

    #[test]
    fn a_room_answers_only_while_connected() {
        let banned = HashSet::from_iter([address(1)]);
        let admins = HashSet::from_iter([address(2)]);
        let moderation = SceneRoomModeration {
            banned_addresses: banned,
            scene_admins: admins,
        };
        let connected = SceneRoomView::Connected {
            scene_id: "scene",
            moderation: &moderation,
        };
        assert!(connected.is_addr_banned_in_scene(address(1)));
        assert!(!connected.is_addr_banned_in_scene(address(2)));
        assert_eq!(
            connected.admin_permissions_for_addr(address(2)),
            AdminPermissionsStatus::Admin
        );
        assert_eq!(
            connected.admin_permissions_for_addr(address(1)),
            AdminPermissionsStatus::NotAdmin
        );
        let down = SceneRoomView::NotConnected;
        assert!(!down.is_addr_banned_in_scene(address(1)));
        assert_eq!(
            down.admin_permissions_for_addr(address(2)),
            AdminPermissionsStatus::NotLoadedYet
        );
    }

    #[cfg(feature = "livekit")]
    #[test]
    fn suspended_or_denied_rooms_do_not_expose_live_moderation() {
        use bevy::{ecs::system::RunSystemOnce, prelude::*};
        use comms::room_connection::{ConnectionHealth, FailureKind, RoomRecovery, RoomSuspended};
        let mut world = World::new();
        world.init_resource::<Wallet>();
        world.init_resource::<PlatformBanStatus>();
        world.init_resource::<SceneAdmission>();
        let health = ConnectionHealth::default();
        health.connected();
        let room = world
            .spawn((
                comms::SceneRoom("scene".into()),
                SceneRoomModeration {
                    scene_admins: HashSet::from_iter([address(1)]),
                    ..Default::default()
                },
                RoomRecovery::default(),
                health,
            ))
            .id();
        let read = |ban_block: BanBlock| ban_block.admin_permissions_for_addr(address(1));
        assert_eq!(
            world.run_system_once(read).unwrap(),
            AdminPermissionsStatus::Admin
        );
        world.entity_mut(room).insert(RoomSuspended);
        assert_eq!(
            world.run_system_once(read).unwrap(),
            AdminPermissionsStatus::NotLoadedYet
        );
        world.entity_mut(room).remove::<RoomSuspended>();
        world.get_mut::<RoomRecovery>(room).unwrap().failure = Some(FailureKind::Denied);
        assert_eq!(
            world.run_system_once(read).unwrap(),
            AdminPermissionsStatus::NotLoadedYet
        );
        world.get_mut::<RoomRecovery>(room).unwrap().reset();
        assert_eq!(
            world.run_system_once(read).unwrap(),
            AdminPermissionsStatus::Admin
        );
    }

    #[test]
    fn a_player_is_hidden_when_blocked_either_way_or_banned_from_the_scene() {
        let blocked = HashSet::from_iter([address(1)]);
        let blocked_by = HashSet::from_iter([address(2)]);
        let blocks = Blocks::from_client(true, &blocked, &blocked_by);
        let banned = HashSet::from_iter([address(3)]);
        let admins = HashSet::new();
        let moderation = SceneRoomModeration {
            banned_addresses: banned,
            scene_admins: admins,
        };
        let room = SceneRoomView::Connected {
            scene_id: "scene",
            moderation: &moderation,
        };
        assert!(hides_player(&blocks, &room, address(1)));
        assert!(hides_player(&blocks, &room, address(2)));
        assert!(hides_player(&blocks, &room, address(3)));
        assert!(!hides_player(&blocks, &room, address(4)));
    }

    #[test]
    fn unknown_blocks_and_a_room_that_is_down_hide_no_one() {
        let set = HashSet::from_iter([address(1)]);
        let unknown = Blocks::from_client(false, &set, &set);
        assert!(!hides_player(
            &unknown,
            &SceneRoomView::NotConnected,
            address(1)
        ));
        // a lifted block shows the player again
        let none = HashSet::new();
        let lifted = Blocks::from_client(true, &none, &none);
        assert!(!hides_player(
            &lifted,
            &SceneRoomView::NotConnected,
            address(1)
        ));
    }

    #[test]
    fn addresses_compare_without_case() {
        let upper = "0xABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCD"
            .as_h160()
            .unwrap();
        let lower = "0xabcdefabcdefabcdefabcdefabcdefabcdefabcd"
            .as_h160()
            .unwrap();
        let blocked = HashSet::from_iter([upper]);
        let none = HashSet::new();
        let blocks = Blocks::from_client(true, &blocked, &none);
        assert!(blocks.is_blocked_either_way(lower));
        assert_eq!(format!("{lower:#x}"), format!("{upper:#x}"));
    }
}
