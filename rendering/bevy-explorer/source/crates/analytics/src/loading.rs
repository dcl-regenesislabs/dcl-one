//! The loading screen as mobile reports it (`loading_screen.gd`, `explorer.gd`): "Screen Viewed"
//! LOADING_START when it shows, LOADING_END when it hides, LOADING_TIMEOUT once it has been up
//! for [`LOADING_TIMEOUT_SECS`]. Shown by the screen's own rule (`system_ui/oow.rs`): a signed-in
//! player out of world and not held for a lobby. How it ended comes from the system that lets the
//! player back in (`LoadingEvent::Returned`, restricted_actions' `handle_out_of_world`).

use bevy::prelude::*;
use common::{
    partition::vec3_to_parcel,
    runtime_analytics::{LoadingEvent, LoadingOrigin, RealmLoadResult},
    structs::{OutOfWorld, PrimaryUser, ReturnedToWorld, WorldHold},
};
use wallet::Wallet;

use crate::{
    data_definition::{SegmentEvent, SegmentEventScreenViewed},
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};

pub const LOADING_TIMEOUT_SECS: f32 = 90.0;

#[derive(Default)]
pub struct LoadingScreen {
    /// The showing under way: for how long, whether it already timed out.
    open: Option<(f32, bool)>,
    /// The realm the last showing loaded; none before the first.
    realm: Option<String>,
    /// How the player was last let back in, until the screen's hiding reports it.
    returned: Option<ReturnedToWorld>,
    first_arrival: bool,
    travel: Option<LoadingOrigin>,
    // A realm request can still be refused while a different landing is finishing.
    pending_realm: Option<(u64, LoadingOrigin)>,
    newly_started: bool,
}

impl LoadingScreen {
    fn start_travel(&mut self, origin: LoadingOrigin) {
        if self
            .travel
            .is_none_or(|old| old.player != origin.player || origin.started < old.started)
        {
            self.travel = Some(origin);
        }
        self.newly_started = true;
    }

    fn travel_event(&mut self, event: LoadingEvent) -> Option<SegmentEvent> {
        match event {
            LoadingEvent::ParcelRequested(origin) => self.start_travel(origin),
            LoadingEvent::RealmRequested { id, origin, held } => {
                self.pending_realm = origin.filter(|_| !held).map(|origin| {
                    let earliest = self
                        .pending_realm
                        .filter(|(_, pending)| pending.player == origin.player)
                        .map_or(origin, |(_, pending)| pending);
                    (id, earliest)
                });
            }
            LoadingEvent::RealmResolved { id, result } => {
                if self.pending_realm.is_some_and(|(pending, _)| pending == id) {
                    let (_, origin) = self.pending_realm.take().unwrap();
                    match result {
                        RealmLoadResult::Applied => self.start_travel(origin),
                        RealmLoadResult::Failed => {
                            return Some(SegmentEvent::LoadingError {
                                kind: "teleportation",
                                reason: "realm_change_failed",
                            })
                        }
                        RealmLoadResult::Refused => {}
                    }
                }
            }
            LoadingEvent::Returned {
                player,
                destination,
                at,
                outcome,
                inspected,
            } => {
                if let Some((_, pending)) = self.pending_realm.as_mut() {
                    if pending.player == player {
                        pending.source = destination;
                    }
                }
                if self.travel.is_some_and(|origin| origin.player == player) {
                    let origin = self.travel.take().unwrap();
                    if outcome == ReturnedToWorld::SceneReady && !inspected {
                        return Some(SegmentEvent::TeleportFinished {
                            source: origin.source,
                            destination,
                            elapsed: at.saturating_duration_since(origin.started),
                        });
                    }
                }
            }
        }
        None
    }

    fn observe_player(&mut self, player: Option<Entity>, out_of_world: bool, enabled: bool) {
        let just_started = std::mem::take(&mut self.newly_started);
        // Realm application precedes entering OutOfWorld. Give a new movement until the
        // next observation, then discard a landing that ended without returning normally.
        if !enabled
            || self.travel.is_some_and(|origin| {
                Some(origin.player) != player || (!out_of_world && !just_started)
            })
        {
            self.travel = None;
        }
        if !enabled
            || self
                .pending_realm
                .is_some_and(|(_, origin)| Some(origin.player) != player)
        {
            self.pending_realm = None;
        }
    }

    /// A frame of `dt` seconds. `when` is mobile's: the first load of the run, a load into
    /// another realm, a move within it.
    pub fn tick(
        &mut self,
        visible: bool,
        returned: Option<ReturnedToWorld>,
        realm: &str,
        position: &str,
        dt: f32,
    ) -> Vec<SegmentEventScreenViewed> {
        if returned.is_some() {
            self.returned = returned;
        }
        let mut out = Vec::new();
        match (&mut self.open, visible) {
            (None, true) => {
                let when = match self.realm.as_deref() {
                    None => "on_explorer_ready",
                    Some(last) if last != realm => "on_changerealm",
                    Some(_) => "on_moveto",
                };
                self.realm = Some(realm.to_owned());
                out.push(SegmentEventScreenViewed::new(
                    "LOADING_START",
                    serde_json::json!({ "position": position, "realm": realm, "when": when }),
                ));
                self.open = Some((0.0, false));
            }
            (Some((elapsed, timed_out)), true) => {
                *elapsed += dt;
                if !*timed_out && *elapsed >= LOADING_TIMEOUT_SECS {
                    *timed_out = true;
                    out.push(SegmentEventScreenViewed::new(
                        "LOADING_TIMEOUT",
                        serde_json::json!({
                            "timeout_reason": "max_time",
                            "total_elapsed_seconds": LOADING_TIMEOUT_SECS as u32,
                        }),
                    ));
                }
            }
            (Some(_), false) => {
                self.open = None;
                let mut end = serde_json::json!({ "position": position, "status": "Success" });
                let error = match self.returned.take() {
                    Some(ReturnedToWorld::SceneBroken) => Some("scene_broken"),
                    Some(ReturnedToWorld::SceneLoadFailed) => Some("scene_load_failed"),
                    Some(ReturnedToWorld::SceneReady) | None => None,
                };
                if let Some(error) = error {
                    end["status"] = "Failed".into();
                    end["error"] = error.into();
                }
                out.push(SegmentEventScreenViewed::new("LOADING_END", end));
            }
            (None, false) => {}
        }
        out
    }
}

pub fn report_loading_screen(
    player: Query<(Entity, &Transform, Has<OutOfWorld>), With<PrimaryUser>>,
    wallet: Option<Res<Wallet>>,
    world_hold: Option<Res<WorldHold>>,
    time: Res<Time>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    mut loading: EventReader<LoadingEvent>,
    mut screen: Local<LoadingScreen>,
) {
    let signed_in = wallet.as_ref().is_some_and(|w| w.address().is_some());
    let (player, position, oow) = match player.single() {
        Ok((player, transform, oow)) => {
            let parcel = vec3_to_parcel(transform.translation);
            (Some(player), format!("{},{}", parcel.x, parcel.y), oow)
        }
        Err(_) => (None, "no-position".to_owned(), false),
    };
    let active = signed_in && world_hold.is_none();
    let visible = active && oow;
    let mut outcome = None;
    let mut completed = Vec::new();
    for event in loading.read().copied() {
        if let LoadingEvent::Returned {
            outcome: returned, ..
        } = event
        {
            outcome = Some(returned);
            if signed_in {
                completed.extend(arrival_events(&mut screen.first_arrival, returned));
            }
        }
        if active {
            if let Some(event) = screen.travel_event(event) {
                completed.push(event);
            }
        }
    }
    screen.observe_player(player, oow, active);
    for event in screen.tick(
        visible,
        outcome,
        &config.common().realm,
        &position,
        time.delta_secs(),
    ) {
        metrics.add_event(SegmentEvent::ScreenViewed(event), config.common());
    }
    for event in completed {
        metrics.add_event(event, config.common());
    }
}

fn arrival_events(first_arrival: &mut bool, outcome: ReturnedToWorld) -> Vec<SegmentEvent> {
    let first = !std::mem::replace(first_arrival, true);
    let reason = match outcome {
        ReturnedToWorld::SceneReady => None,
        ReturnedToWorld::SceneBroken => Some("scene_broken"),
        ReturnedToWorld::SceneLoadFailed => Some("scene_load_failed"),
    };
    let mut events = Vec::new();
    if first {
        events.push(SegmentEvent::InitialLoading {
            state: "world_entry",
            result: Some(if reason.is_none() {
                "success"
            } else {
                "failure"
            }),
        });
    }
    if let Some(reason) = reason {
        events.push(SegmentEvent::LoadingError {
            kind: if first { "start-up" } else { "teleportation" },
            reason,
        });
    }
    events
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::platform::time::Instant;

    use super::*;

    fn assert_teleport(event: Option<SegmentEvent>, at_source: IVec2, at_dest: IVec2, ms: u64) {
        assert!(matches!(
            event,
            Some(SegmentEvent::TeleportFinished { source, destination, elapsed })
                if source == at_source && destination == at_dest && elapsed == Duration::from_millis(ms)
        ));
    }

    #[test]
    fn overlapping_requests_keep_the_first_source_until_the_actual_placement() {
        let mut screen = LoadingScreen::default();
        let player = Entity::PLACEHOLDER;
        let start = Instant::now();
        let origin = |source, ms| LoadingOrigin {
            player,
            source,
            started: start + Duration::from_millis(ms),
        };
        let arrived = |ms| LoadingEvent::Returned {
            player,
            destination: IVec2::new(4, -2),
            at: start + Duration::from_millis(ms),
            outcome: ReturnedToWorld::SceneReady,
            inspected: false,
        };
        screen.travel_event(LoadingEvent::RealmRequested {
            id: 1,
            origin: Some(origin(IVec2::ZERO, 0)),
            held: false,
        });
        screen.travel_event(LoadingEvent::RealmRequested {
            id: 2,
            origin: Some(origin(IVec2::X, 10)),
            held: false,
        });
        screen.travel_event(LoadingEvent::RealmResolved {
            id: 1,
            result: RealmLoadResult::Refused,
        });
        screen.travel_event(LoadingEvent::RealmResolved {
            id: 2,
            result: RealmLoadResult::Applied,
        });
        screen.travel_event(LoadingEvent::ParcelRequested(origin(IVec2::Y, 20)));
        assert_teleport(
            screen.travel_event(arrived(50)),
            IVec2::ZERO,
            IVec2::new(4, -2),
            50,
        );
        assert!(screen.travel_event(arrived(50)).is_none());

        // A release can be followed by a new teleport before Update reads either event.
        screen.travel_event(LoadingEvent::ParcelRequested(origin(IVec2::new(4, -2), 51)));
        assert_teleport(
            screen.travel_event(arrived(85)),
            IVec2::new(4, -2),
            IVec2::new(4, -2),
            34,
        );
    }

    #[test]
    fn startup_refusals_and_missing_releases_cannot_supply_a_stale_teleport_start() {
        let mut screen = LoadingScreen::default();
        let player = Entity::PLACEHOLDER;
        let origin = LoadingOrigin::now(player, Vec3::ZERO);
        let resolved = |id, result| LoadingEvent::RealmResolved { id, result };
        let requested = |id, held| LoadingEvent::RealmRequested {
            id,
            origin: Some(origin),
            held,
        };
        screen.travel_event(requested(1, true));
        assert!(screen
            .travel_event(resolved(1, RealmLoadResult::Applied))
            .is_none());
        assert!(screen.travel.is_none());
        screen.travel_event(requested(2, false));
        assert!(screen
            .travel_event(resolved(2, RealmLoadResult::Refused))
            .is_none());
        screen.travel_event(requested(3, false));
        assert!(matches!(
            screen.travel_event(resolved(3, RealmLoadResult::Failed)),
            Some(SegmentEvent::LoadingError {
                kind: "teleportation",
                reason: "realm_change_failed"
            })
        ));
        assert!(screen.travel.is_none());

        screen.travel_event(LoadingEvent::ParcelRequested(origin));
        screen.observe_player(Some(player), false, true);
        assert!(
            screen.travel.is_some(),
            "a realm can enter OutOfWorld next frame"
        );
        screen.observe_player(Some(player), true, true);
        screen.observe_player(Some(player), false, true);
        assert!(screen.travel.is_none());
        assert!(screen
            .travel_event(LoadingEvent::returned(
                player,
                Vec3::X,
                ReturnedToWorld::SceneReady,
                false
            ))
            .is_none());
        screen.travel_event(LoadingEvent::ParcelRequested(origin));
        assert!(screen
            .travel_event(LoadingEvent::returned(
                player,
                Vec3::X,
                ReturnedToWorld::SceneLoadFailed,
                false
            ))
            .is_none());
        assert!(screen.travel.is_none());
    }

    #[test]
    fn each_terminal_arrival_has_one_outcome_and_startup_is_reported_once() {
        let mut first_arrival = false;
        let events = |arrival: &mut bool, result| {
            arrival_events(arrival, result)
                .iter()
                .filter_map(SegmentEvent::name_and_properties)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            events(&mut first_arrival, ReturnedToWorld::SceneLoadFailed),
            [
                (
                    "initial_loading".into(),
                    serde_json::json!({ "state": "world_entry", "result": "failure" })
                ),
                (
                    "loading_error".into(),
                    serde_json::json!({ "type": "start-up", "message": "scene_load_failed" })
                ),
            ]
        );
        assert!(events(&mut first_arrival, ReturnedToWorld::SceneReady).is_empty());
        assert_eq!(
            events(&mut first_arrival, ReturnedToWorld::SceneBroken),
            [(
                "loading_error".into(),
                serde_json::json!({ "type": "teleportation", "message": "scene_broken" })
            )]
        );
    }

    // keys sorted: serde_json's `preserve_order` is unified in by deno_core in the full
    // workspace build, so the raw string's key order depends on what else is being built
    fn names(events: &[SegmentEventScreenViewed]) -> Vec<String> {
        events
            .iter()
            .map(|e| {
                let props: std::collections::BTreeMap<String, serde_json::Value> =
                    serde_json::from_str(e.extra_properties.as_deref().unwrap_or("{}")).unwrap();
                format!(
                    "{} {}",
                    e.screen_name,
                    serde_json::to_string(&props).unwrap()
                )
            })
            .collect()
    }

    // Mobile's `when`: the first load of the run, then by realm; a timeout fires once and the
    // showing still ends; a scene the player is let into regardless ends it as failed.
    #[test]
    fn start_end_and_timeout_as_mobile_reports_them() {
        use ReturnedToWorld::*;
        let mut screen = LoadingScreen::default();
        assert!(screen.tick(false, None, "main", "0,0", 0.1).is_empty());
        assert_eq!(
            names(&screen.tick(true, None, "main", "1,2", 0.1)),
            [r#"LOADING_START {"position":"1,2","realm":"main","when":"on_explorer_ready"}"#]
        );
        assert!(screen.tick(true, None, "main", "1,2", 1.0).is_empty());
        // the outcome lands the frame the player is released, the hiding follows
        assert!(screen
            .tick(true, Some(SceneReady), "main", "1,2", 0.1)
            .is_empty());
        assert_eq!(
            names(&screen.tick(false, None, "main", "1,2", 0.1)),
            [r#"LOADING_END {"position":"1,2","status":"Success"}"#]
        );

        assert_eq!(
            names(&screen.tick(true, None, "main", "50,60", 0.1)),
            [r#"LOADING_START {"position":"50,60","realm":"main","when":"on_moveto"}"#]
        );
        assert_eq!(
            names(&screen.tick(true, None, "main", "50,60", LOADING_TIMEOUT_SECS)),
            [r#"LOADING_TIMEOUT {"timeout_reason":"max_time","total_elapsed_seconds":90}"#]
        );
        assert!(screen.tick(true, None, "main", "50,60", 100.0).is_empty());
        assert_eq!(
            names(&screen.tick(false, Some(SceneBroken), "main", "50,60", 0.1)),
            [r#"LOADING_END {"error":"scene_broken","position":"50,60","status":"Failed"}"#]
        );

        assert_eq!(
            names(&screen.tick(true, None, "world.dcl.eth", "0,0", 0.1)),
            [r#"LOADING_START {"position":"0,0","realm":"world.dcl.eth","when":"on_changerealm"}"#]
        );
        assert_eq!(
            names(&screen.tick(false, Some(SceneLoadFailed), "world.dcl.eth", "0,0", 0.1)),
            [r#"LOADING_END {"error":"scene_load_failed","position":"0,0","status":"Failed"}"#]
        );
    }
}
