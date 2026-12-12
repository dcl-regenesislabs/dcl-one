//! What the player does once in world, for the funnel's "moved" and "playtime" questions:
//! "First Move In World" once per login, after a metre of grounded sideways movement, and
//! "time_spent_in_world" as the desktop client reports it (`time_spent` seconds, `realm_name`),
//! in chunks, so the sum per session is the playtime and a closed page loses at most one chunk.

use bevy::prelude::*;
use common::{
    dynamics::landed,
    structs::{AvatarDynamicState, EngineMovementControl, OutOfWorld, PrimaryUser},
};

use crate::{
    data_definition::{
        SegmentEvent, SegmentEventCommonExplorerFields, SegmentEventFirstMoveInWorld,
        SegmentEventTimeSpentInWorld,
    },
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};

pub const TIME_SPENT_CHUNK_SECS: f32 = 30.0;
pub const FIRST_MOVE_METRES: f32 = 1.0;

#[derive(Default)]
pub struct TimeSpent {
    secs: f32,
    common: Option<SegmentEventCommonExplorerFields>,
}

impl TimeSpent {
    /// A frame of `dt` seconds; `in_world` is false behind the loading screen. The chunk closes
    /// when it reaches [`TIME_SPENT_CHUNK_SECS`] or when the realm or the login changes.
    pub fn tick(
        &mut self,
        in_world: bool,
        common: &SegmentEventCommonExplorerFields,
        dt: f32,
    ) -> Option<(
        SegmentEventTimeSpentInWorld,
        SegmentEventCommonExplorerFields,
    )> {
        let changed = self.common.as_ref().is_some_and(|old| {
            old.realm != common.realm
                || old.dcl_eth_address != common.dcl_eth_address
                || old.dcl_is_guest != common.dcl_is_guest
                || old.session_id != common.session_id
        });
        let closed = if changed || self.secs >= TIME_SPENT_CHUNK_SECS {
            self.close()
        } else {
            None
        };
        if in_world && common.realm != "no-realm" && common.dcl_eth_address != "unauthenticated" {
            self.common.get_or_insert_with(|| common.clone());
            self.secs += dt;
        }
        closed
    }

    fn close(
        &mut self,
    ) -> Option<(
        SegmentEventTimeSpentInWorld,
        SegmentEventCommonExplorerFields,
    )> {
        let common = self.common.take()?;
        let time_spent = std::mem::take(&mut self.secs);
        (time_spent > 0.0).then(|| {
            let event = SegmentEventTimeSpentInWorld {
                time_spent,
                realm_name: common
                    .realm_name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| common.realm.clone()),
            };
            (event, common)
        })
    }
}

/// Grounded sideways distance per login: one frame of a landing resolved against a slope moves
/// the player centimetres, walking crosses [`FIRST_MOVE_METRES`] in under a second.
#[derive(Default)]
pub struct FirstMove {
    address: Option<String>,
    metres: f32,
    sent: bool,
}

impl FirstMove {
    pub fn tick(&mut self, address: &str, grounded_speed: f32, dt: f32) -> bool {
        if self.address.as_deref() != Some(address) {
            self.address = Some(address.to_owned());
            self.metres = 0.0;
            self.sent = false;
        }
        if self.sent || address == "unauthenticated" {
            return false;
        }
        self.metres += grounded_speed * dt;
        self.sent = self.metres >= FIRST_MOVE_METRES;
        self.sent
    }
}

/// The sideways speed that counts toward the first move: the avatar's while it stands in world
/// on the ground. `carried` is the engine moving the avatar for a scene (a timed `movePlayerTo`
/// holds `suppress_avatar_physics`); that velocity is the scene's, not a move of the player's.
fn grounded_speed(dynamics: &AvatarDynamicState, out_of_world: bool, carried: bool) -> f32 {
    if out_of_world || carried || !landed(dynamics.ground_height) {
        return 0.0;
    }
    dynamics.velocity.xz().length()
}

pub fn report_in_world(
    player: Query<(&AvatarDynamicState, Has<OutOfWorld>), With<PrimaryUser>>,
    movement_control: Res<EngineMovementControl>,
    time: Res<Time>,
    config: Option<Res<SegmentConfig>>,
    metrics: Option<ResMut<SegmentMetricsEvents>>,
    mut spent: Local<TimeSpent>,
    mut first_move: Local<FirstMove>,
) {
    let (Some(config), Some(mut metrics)) = (config, metrics) else {
        return;
    };
    let common = config.common();
    let player = player.single().ok();
    let in_world = player.is_some_and(|(_, oow)| !oow);
    let dt = time.delta_secs();

    if let Some((event, common_at_start)) = spent.tick(in_world, common, dt) {
        metrics.add_event(SegmentEvent::TimeSpentInWorld(event), &common_at_start);
    }

    let carried = movement_control.avatar_physics_suppressed();
    let grounded_speed = player.map_or(0.0, |(dynamics, out_of_world)| {
        grounded_speed(dynamics, out_of_world, carried)
    });
    if first_move.tick(&common.dcl_eth_address, grounded_speed, dt) {
        metrics.add_event(
            SegmentEvent::FirstMoveInWorld(SegmentEventFirstMoveInWorld {}),
            common,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What the warehouse sums: only time in world, closed per chunk and under the realm it was
    // spent in when the realm changes.
    #[test]
    fn time_spent_closes_per_chunk_and_on_realm_change() {
        let mut spent = TimeSpent::default();
        let mut common = SegmentEventCommonExplorerFields::new("s".into(), "1".into(), None, "dev");
        assert!(spent.tick(true, &common, 5.0).is_none());
        common.realm = "https://peer.decentraland.org/".into();
        common.realm_name = Some("main".into());
        common.dcl_eth_address = "0xa".into();
        common.dcl_is_guest = true;
        assert!(spent.tick(false, &common, 5.0).is_none());
        for _ in 0..30 {
            assert!(spent.tick(true, &common, 1.0).is_none());
        }
        let (chunk, context) = spent.tick(true, &common, 1.0).unwrap();
        assert_eq!(chunk.realm_name, "main");
        assert_eq!(chunk.time_spent, 30.0);
        assert_eq!(context.realm, "https://peer.decentraland.org/");

        spent.tick(true, &common, 2.5);
        common.realm = "world.dcl.eth".into();
        common.realm_name = None;
        common.dcl_eth_address = "0xb".into();
        common.dcl_is_guest = false;
        let (chunk, context) = spent.tick(true, &common, 1.0).unwrap();
        assert_eq!(chunk.realm_name, "main");
        assert_eq!(chunk.time_spent, 3.5);
        assert_eq!(context.realm, "https://peer.decentraland.org/");
        assert_eq!(context.dcl_eth_address, "0xa");
        assert!(context.dcl_is_guest);
        assert!(spent.tick(true, &common, 1.0).is_none());
    }

    // A landing resolved against a slope is one fast frame; walking is many.
    #[test]
    fn first_move_needs_a_metre_of_walking_per_login() {
        let mut first = FirstMove::default();
        assert!(!first.tick("unauthenticated", 2.0, 1.0));
        assert!(!first.tick("0xa", 12.0, 1.0 / 60.0));
        assert!(!first.tick("0xa", 2.0, 0.25));
        assert!(first.tick("0xa", 2.0, 0.25));
        assert!(!first.tick("0xa", 2.0, 1.0));
        assert!(first.tick("0xb", 2.0, 1.0));
    }

    // Only the player's own walking counts: not a fall, the loading screen, or a scene's timed
    // move, whose velocity the engine writes for the animation.
    #[test]
    fn only_the_players_own_grounded_speed_counts_toward_the_first_move() {
        let walking = AvatarDynamicState {
            velocity: Vec3::new(3.0, -1.0, 4.0),
            ..Default::default()
        };
        assert_eq!(grounded_speed(&walking, false, false), 5.0);
        assert_eq!(grounded_speed(&walking, true, false), 0.0);
        assert_eq!(grounded_speed(&walking, false, true), 0.0);

        let falling = AvatarDynamicState {
            ground_height: 3.0,
            ..walking
        };
        assert_eq!(grounded_speed(&falling, false, false), 0.0);
    }
}
