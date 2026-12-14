//! Checks the local user's platform ban against the comms gatekeeper's public
//! `GET /users/{address}/bans` and records the answer in `PlatformBanStatus`.

use alloy_core::primitives::Address;
use bevy::{
    app::{App, Plugin, PostUpdate, Update},
    ecs::{
        change_detection::DetectChanges,
        event::{Event, EventReader, EventWriter},
        schedule::{common_conditions::resource_changed, IntoScheduleConfigs},
        system::{Local, Res, ResMut},
    },
    log::{info, warn},
    tasks::{IoTaskPool, Task},
    time::Time,
};
use bevy_console::ConsoleCommand;
use common::{
    base_domain::{self, Service},
    platform_ban::{PlatformBanInfo, PlatformBanSource, PlatformBanStatus},
    rpc::RpcResultSender,
    structs::CurrentRealm,
    util::{TaskCompat, TaskExt},
};
use comms::access_status::{AccessScope, AccessStatus};
use console::DoAddConsoleCommand;
use serde::Deserialize;
use system_bridge::{PlatformBanNotice, SystemApi};
use wallet::Wallet;

use crate::{AdmissionView, BanScope, SceneAdmission};

/// Seconds between two checks of a wallet that has not changed.
pub const RECHECK_SECS: f64 = 300.0;
/// The least a server's `Retry-After` is honoured as.
pub const MIN_RETRY_SECS: f64 = 5.0;
const REQUEST_TIMEOUT_SECS: u64 = 10;

/// `GET /users/{address}/bans`: `{"data":{"isBanned":bool,"ban":{..}?,"matchedOn":"device"?}}`.
#[derive(Deserialize)]
struct BanStatusEnvelope {
    data: BanStatusBody,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BanStatusBody {
    is_banned: bool,
    #[serde(default)]
    ban: Option<PlatformBanInfo>,
    #[serde(default)]
    matched_on: Option<String>,
}

/// Decodes the ban-status body: `Ok(None)` when not banned, whatever else it carries; a ban
/// without its record is a ban whose record was withheld.
#[cfg(test)]
fn ban_from_json(body: &[u8]) -> Result<Option<PlatformBanInfo>, String> {
    let envelope: BanStatusEnvelope =
        serde_json::from_slice(body).map_err(|e| format!("bad ban status body: {e}"))?;
    Ok(ban_from_body(envelope.data))
}

fn ban_from_body(body: BanStatusBody) -> Option<PlatformBanInfo> {
    if !body.is_banned {
        return None;
    }
    Some(body.ban.unwrap_or_else(|| {
        PlatformBanInfo::withheld(body.matched_on.as_deref().unwrap_or("another match"))
    }))
}

/// The platform-scoped refusal the scene admission shows, as `(message, scene_id)`.
fn platform_refusal(admission: &SceneAdmission) -> Option<(&str, &str)> {
    match admission.view() {
        AdmissionView::Refused {
            scope: BanScope::Platform,
            message,
            scene_id,
        } => Some((message, scene_id)),
        _ => None,
    }
}

/// Records the endpoint's "not banned". While a platform refusal stands, keeps it as the ban and
/// clears its scene's denial from `AccessStatus`.
fn apply_not_banned(
    status: &mut PlatformBanStatus,
    admission: &SceneAdmission,
    access: &mut AccessStatus,
    now: f64,
) {
    let Some((message, scene_id)) = platform_refusal(admission) else {
        status.apply_platform_ban(None, PlatformBanSource::BanStatusEndpoint, now);
        return;
    };
    if status.source() != Some(PlatformBanSource::SceneAdmissionRefusal) {
        status.apply_platform_ban(
            Some(PlatformBanInfo::from_refusal(message)),
            PlatformBanSource::SceneAdmissionRefusal,
            now,
        );
    }
    access.remove_scope(&AccessScope::Scene(scene_id.to_owned()));
}

/// Records a platform-scoped admission refusal as the platform ban while none is known, and lifts
/// a ban learnt from a refusal once the admission is allowed.
fn cross_feed_admission_refusal(
    admission: Res<SceneAdmission>,
    mut status: ResMut<PlatformBanStatus>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    match admission.view() {
        AdmissionView::Refused {
            scope: BanScope::Platform,
            message,
            ..
        } if status.ban().is_none() => status.apply_platform_ban(
            Some(PlatformBanInfo::from_refusal(message)),
            PlatformBanSource::SceneAdmissionRefusal,
            now,
        ),
        AdmissionView::Allowed { .. }
            if status.source() == Some(PlatformBanSource::SceneAdmissionRefusal) =>
        {
            info!("[ban_block] the gatekeeper admitted the user: lifting the refusal's ban");
            status.apply_platform_ban(None, PlatformBanSource::SceneAdmissionRefusal, now);
        }
        _ => (),
    }
}

/// `/ban_block_refresh` asks for the platform ban to be checked again now.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/ban_block_refresh")]
struct BanBlockRefreshCommand;

/// A check was asked for.
#[derive(Event)]
struct PlatformBanRefreshRequested;

fn ban_block_refresh(
    mut input: ConsoleCommand<BanBlockRefreshCommand>,
    wallet: Res<Wallet>,
    mut refresh: EventWriter<PlatformBanRefreshRequested>,
) {
    if let Some(Ok(_)) = input.take() {
        if wallet.address().is_none() {
            input.reply_failed("not signed in");
            return;
        }
        refresh.write(PlatformBanRefreshRequested);
        input.reply_ok("platform ban check requested");
    }
}

pub(crate) struct PlatformBanPlugin;

impl Plugin for PlatformBanPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PlatformBanStatus::new())
            .add_event::<PlatformBanRefreshRequested>()
            .add_console_command::<BanBlockRefreshCommand, _>(ban_block_refresh)
            .add_systems(
                Update,
                check_platform_ban.run_if(|| !common::structs::server_mode()),
            )
            .add_systems(
                PostUpdate,
                // records this frame's refusal before `change_realm` runs
                cross_feed_admission_refusal
                    .run_if(resource_changed::<SceneAdmission>)
                    .before(ipfs::change_realm),
            );
    }
}

/// Why a check gave no answer, with the delay the server asked for before the next one.
#[derive(Debug, PartialEq)]
pub struct CheckFailure {
    pub error: String,
    pub retry_after_secs: Option<f64>,
}

/// The client ban-status requests are sent with.
struct BanCheckClient(reqwest::Client);

impl Default for BanCheckClient {
    fn default() -> Self {
        Self(
            platform::http_client_builder()
                .build()
                .expect("reqwest client"),
        )
    }
}

/// One ban-status request on its way, for the address it was sent for.
struct InFlightBanCheck {
    address: Address,
    task: Task<Result<Option<PlatformBanInfo>, CheckFailure>>,
}

/// When the platform ban was last checked and when it may be checked next, for one address.
#[derive(Default)]
struct BanCheckSchedule {
    address: Option<Address>,
    last_checked: Option<f64>,
    retry_after: Option<f64>,
    /// A trigger that arrived while a request was in flight.
    retrigger: bool,
    /// The `expires_at` of the known ban that a check was already started for once it passed.
    expiry_checked: Option<String>,
    in_flight: Option<InFlightBanCheck>,
    /// `CheckPlatformBan` callers no check has started for yet.
    waiting: Vec<RpcResultSender<PlatformBanNotice>>,
    /// The callers the request in flight answers: those that asked before it started.
    answering: Vec<RpcResultSender<PlatformBanNotice>>,
}

impl BanCheckSchedule {
    /// Takes the schedule to `address`, dropping everything about the previous one. True when
    /// the address changed.
    fn follow(&mut self, address: Option<Address>) -> bool {
        if self.address == address {
            return false;
        }
        *self = Self {
            address,
            ..Self::default()
        };
        true
    }

    /// Whether a check starts now: a trigger, the period or the server's delay elapsed, or
    /// `passed_expiry` (the known ban's passed `expires_at`) not yet checked. A kept trigger and a
    /// passed expiry wait out the server's delay; any check started after the expiry covers it.
    /// The check answers the callers that asked before it.
    fn starts(&mut self, now: f64, triggered: bool, passed_expiry: Option<&str>) -> bool {
        let kept = self.retry_after.is_none() && self.retrigger;
        let expiry_due = passed_expiry.is_some()
            && self.retry_after.is_none()
            && self.expiry_checked.as_deref() != passed_expiry;
        let start =
            triggered || kept || expiry_due || due(now, self.last_checked, self.retry_after);
        if start {
            self.last_checked = Some(now);
            self.retry_after = None;
            self.retrigger = false;
            self.answering.append(&mut self.waiting);
            if let Some(expiry) = passed_expiry {
                self.expiry_checked = Some(expiry.to_owned());
            }
        }
        start
    }

    /// Keeps `callers` for the next check to start and asks for one as a kept trigger, so a
    /// caller waits out the server's delay.
    fn ask(&mut self, callers: Vec<RpcResultSender<PlatformBanNotice>>) {
        self.retrigger |= !callers.is_empty();
        self.waiting.extend(callers);
    }

    fn answer(&mut self, notice: &PlatformBanNotice) {
        for caller in self.answering.drain(..) {
            caller.send(notice.clone());
        }
    }

    /// Records a failed check's delay, floored at `MIN_RETRY_SECS`.
    fn delay(&mut self, retry_after_secs: Option<f64>) {
        self.retry_after = retry_after_secs.map(|secs| secs.max(MIN_RETRY_SECS));
    }
}

/// Whether the known ban's `expires_at` has passed at `now`.
fn ban_expired(status: &PlatformBanStatus, now: web_time::SystemTime) -> bool {
    let Some(expires_at) = status.ban().and_then(|ban| ban.expires_at.as_deref()) else {
        return false;
    };
    let Ok(expires_at) = chrono::DateTime::parse_from_rfc3339(expires_at) else {
        return false;
    };
    let Ok(now) = now.duration_since(web_time::UNIX_EPOCH) else {
        return false;
    };
    expires_at.timestamp_millis() <= now.as_millis() as i64
}

/// Whether a check is due: never checked, the server's retry delay passed, or the recheck period
/// passed.
pub fn due(now: f64, last_checked: Option<f64>, retry_after: Option<f64>) -> bool {
    match (last_checked, retry_after) {
        (None, _) => true,
        (Some(last), Some(wait)) => now - last >= wait,
        (Some(last), None) => now - last >= RECHECK_SECS,
    }
}

/// Polls the one request in flight, dropping an answer for an address that is no longer the
/// wallet's, and starts the next one when a check is due or a known ban's expiry has passed. A
/// trigger that lands while a request is in flight starts another as soon as it completes. A
/// `CheckPlatformBan` asks for a check that waits out the server's delay, and is answered with
/// the status once a check started after it ends.
fn check_platform_ban(
    mut status: ResMut<PlatformBanStatus>,
    wallet: Res<Wallet>,
    realm: Option<Res<CurrentRealm>>,
    admission: Res<SceneAdmission>,
    mut access: ResMut<AccessStatus>,
    time: Res<Time>,
    mut refresh: EventReader<PlatformBanRefreshRequested>,
    mut requests: EventReader<SystemApi>,
    mut schedule: Local<BanCheckSchedule>,
    client: Local<BanCheckClient>,
) {
    let now = time.elapsed_secs_f64();
    if schedule.follow(wallet.address()) {
        status.reset_platform_ban();
    }
    let asked: Vec<_> = requests
        .read()
        .filter_map(|request| match request {
            SystemApi::CheckPlatformBan(caller) => Some(caller.clone()),
            _ => None,
        })
        .collect();
    let Some(address) = wallet.address() else {
        for caller in asked {
            caller.send(PlatformBanNotice::default());
        }
        return;
    };
    let refresh_requested = refresh.read().count() > 0;
    schedule.ask(asked);
    let triggered =
        refresh_requested || realm.is_some_and(|realm| realm.is_changed() && realm.connected);

    if let Some(in_flight) = schedule.in_flight.as_mut() {
        let Some(result) = in_flight.task.complete() else {
            schedule.retrigger |= triggered;
            return;
        };
        let for_address = in_flight.address;
        schedule.in_flight = None;
        if for_address == address {
            match result {
                Ok(None) => {
                    info!("[ban_block] platform ban check: not banned");
                    apply_not_banned(&mut status, &admission, &mut access, now);
                }
                Ok(ban) => {
                    info!("[ban_block] platform ban check: banned");
                    status.apply_platform_ban(ban, PlatformBanSource::BanStatusEndpoint, now);
                }
                Err(failure) => {
                    schedule.delay(failure.retry_after_secs);
                    warn!("[ban_block] platform ban check failed: {}", failure.error);
                    status.platform_ban_check_failed(failure.error, now);
                }
            }
            schedule.answer(&PlatformBanNotice::from(&*status));
        }
    }

    // read after the answer above: a lifted ban has no expiry to check
    let passed_expiry = status
        .ban()
        .and_then(|ban| ban.expires_at.clone())
        .filter(|_| ban_expired(&status, web_time::SystemTime::now()));
    if !schedule.starts(now, triggered, passed_expiry.as_deref()) {
        return;
    }
    let url = base_domain::url(
        Service::CommsGatekeeper,
        &format!("/users/{address:#x}/bans"),
    );
    let request = client
        .0
        .get(url)
        .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECS));
    schedule.in_flight = Some(InFlightBanCheck {
        address,
        task: IoTaskPool::get().spawn_compat(fetch_ban_status(request)),
    });
}

/// The decoded answer, or the failure with the server's `Retry-After` in seconds when it sent
/// one.
async fn fetch_ban_status(
    request: reqwest::RequestBuilder,
) -> Result<Option<PlatformBanInfo>, CheckFailure> {
    let failed = |error: String| CheckFailure {
        error,
        retry_after_secs: None,
    };
    let response = platform::TracedJsonResponse::send(request)
        .await
        .map_err(|e| failed(format!("request failed: {e}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::OK {
        return response
            .json::<BanStatusEnvelope>()
            .await
            .map(|envelope| ban_from_body(envelope.data))
            .map_err(|e| failed(format!("bad ban status body: {e}")));
    }
    let retry_after_secs = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(retry_after_secs);
    response.discard();
    Err(CheckFailure {
        error: format!("status {status}"),
        retry_after_secs,
    })
}

/// A `Retry-After` value as seconds from now, capped at the platform's longest honoured delay.
fn retry_after_secs(value: &str) -> Option<f64> {
    let since_epoch = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .ok()?;
    platform::http::parse_retry_after(value, std::time::UNIX_EPOCH + since_epoch)
        .map(|wait| wait.min(platform::http::MAX_RETRY_AFTER).as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::change_detection::Mut;
    use common::platform_ban::PlatformBanState;

    fn address(n: u8) -> Address {
        Address::from_slice(&[n; 20])
    }

    #[test]
    fn the_ban_status_body_decodes_as_served() {
        let banned = br#"{"data":{"isBanned":true,"ban":{"id":"b1","bannedAddress":"0xab","bannedBy":"0xcd","reason":"spam","customMessage":"go away","bannedAt":"2026-01-01T00:00:00.000Z","expiresAt":null,"liftedAt":null,"liftedBy":null,"createdAt":"2026-01-01T00:00:00.000Z"}}}"#;
        let ban = ban_from_json(banned).unwrap().unwrap();
        assert_eq!(ban.reason, "spam");
        assert_eq!(ban.matched_on, None);
        assert_eq!(ban.custom_message.as_deref(), Some("go away"));
        assert_eq!(ban.expires_at, None);
        assert_eq!(
            ban_from_json(br#"{"data":{"isBanned":false}}"#).unwrap(),
            None
        );
        assert_eq!(
            ban_from_json(br#"{"data":{"isBanned":false,"ban":{"reason":"stale"}}}"#).unwrap(),
            None
        );
        assert!(ban_from_json(b"not json").is_err());
    }

    #[test]
    fn a_device_matched_ban_is_a_ban_with_its_record_withheld() {
        let withheld = ban_from_json(br#"{"data":{"isBanned":true,"matchedOn":"device"}}"#)
            .unwrap()
            .unwrap();
        assert_eq!(withheld, PlatformBanInfo::withheld("device"));
        assert_eq!(withheld.matched_on.as_deref(), Some("device"));
        assert_eq!(withheld.reason, "");
        let unexplained = ban_from_json(br#"{"data":{"isBanned":true}}"#)
            .unwrap()
            .unwrap();
        assert_eq!(unexplained, PlatformBanInfo::withheld("another match"));
    }

    const PLATFORM_BANNED: &str = "Access denied, platform-banned user";

    #[test]
    fn an_answer_is_recorded_with_its_source() {
        let mut status = PlatformBanStatus::new();
        assert_eq!(status.ban(), None);
        status.apply_platform_ban(None, PlatformBanSource::BanStatusEndpoint, 1.0);
        assert_eq!(status.ban(), None);
        assert_eq!(status.source(), None);
        assert!(matches!(
            status.state(),
            PlatformBanState::Checked { ban: None, .. }
        ));
        let ban = PlatformBanInfo::from_refusal(PLATFORM_BANNED);
        status.apply_platform_ban(
            Some(ban.clone()),
            PlatformBanSource::SceneAdmissionRefusal,
            3.0,
        );
        assert_eq!(status.ban(), Some(&ban));
        assert_eq!(
            status.source(),
            Some(PlatformBanSource::SceneAdmissionRefusal)
        );
        status.reset_platform_ban();
        assert_eq!(status.state(), &PlatformBanState::Unknown);
        assert_eq!(status.source(), None);
    }

    #[test]
    fn a_passed_expiry_is_checked_once_after_the_server_delay() {
        const EXPIRY: Option<&str> = Some("2026-12-01T00:00:00.000Z");
        let mut schedule = BanCheckSchedule::default();
        schedule.follow(Some(address(1)));
        assert!(schedule.starts(0.0, false, None));

        // a failed check asks for 30 s; the expiry passes during the wait
        schedule.delay(Some(30.0));
        assert!(
            !schedule.starts(10.0, false, EXPIRY),
            "the server delay holds"
        );
        // the delay's own check covers the expiry
        assert!(schedule.starts(30.0, false, EXPIRY));
        assert!(!schedule.starts(31.0, false, EXPIRY), "no second check");
        assert!(!schedule.starts(200.0, false, EXPIRY));

        // a passed expiry with no delay starts one check at once
        let mut schedule = BanCheckSchedule::default();
        schedule.follow(Some(address(2)));
        assert!(schedule.starts(0.0, false, None));
        assert!(schedule.starts(1.0, false, EXPIRY));
        assert!(!schedule.starts(2.0, false, EXPIRY));
    }

    #[test]
    fn a_ban_is_expired_once_its_expiry_passes() {
        let at = |secs: u64| web_time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        // 2026-12-01T00:00:00Z
        let expiry = 1_796_083_200;
        let mut status = PlatformBanStatus::new();
        assert!(!ban_expired(&status, at(expiry)), "no ban");
        let ban = |expires_at: Option<&str>| PlatformBanInfo {
            expires_at: expires_at.map(str::to_owned),
            ..PlatformBanInfo::from_refusal("")
        };
        status.apply_platform_ban(
            Some(ban(Some("2026-12-01T00:00:00.000Z"))),
            PlatformBanSource::BanStatusEndpoint,
            1.0,
        );
        assert!(!ban_expired(&status, at(expiry - 1)));
        assert!(ban_expired(&status, at(expiry)));
        status.apply_platform_ban(Some(ban(None)), PlatformBanSource::BanStatusEndpoint, 2.0);
        assert!(!ban_expired(&status, at(expiry)), "a permanent ban");
        status.apply_platform_ban(
            Some(ban(Some("soon"))),
            PlatformBanSource::BanStatusEndpoint,
            3.0,
        );
        assert!(!ban_expired(&status, at(expiry)), "an unreadable expiry");
    }

    #[test]
    fn a_failed_check_fails_open_but_keeps_a_refusal() {
        let mut status = PlatformBanStatus::new();
        status.platform_ban_check_failed("status 500".into(), 1.0);
        assert_eq!(status.ban(), None);
        assert!(matches!(status.state(), PlatformBanState::Failed { .. }));

        let ban = PlatformBanInfo::from_refusal("banned");
        status.apply_platform_ban(
            Some(ban.clone()),
            PlatformBanSource::SceneAdmissionRefusal,
            3.0,
        );
        status.platform_ban_check_failed("status 500".into(), 4.0);
        assert_eq!(status.ban(), Some(&ban));
    }

    #[test]
    fn a_not_banned_keeps_a_standing_refusal_and_asks_the_gatekeeper_again() {
        let refusal = SceneAdmission::from_refusal(403, Some(PLATFORM_BANNED), false, "s");
        let scene = AccessScope::Scene("s".to_owned());
        let endpoint_ban = PlatformBanInfo {
            reason: "spam".into(),
            expires_at: Some("2026-12-01T00:00:00.000Z".into()),
            ..PlatformBanInfo::from_refusal("")
        };

        // an endpoint ban expires while its refusal stands: the refusal is the ban now
        let mut status = PlatformBanStatus::new();
        status.apply_platform_ban(
            Some(endpoint_ban),
            PlatformBanSource::BanStatusEndpoint,
            1.0,
        );
        let mut access = AccessStatus::default();
        access.set_denied(scene.clone());
        apply_not_banned(&mut status, &refusal, &mut access, 2.0);
        assert_eq!(
            status.source(),
            Some(PlatformBanSource::SceneAdmissionRefusal)
        );
        assert!(!access.is_denied(&scene), "the gatekeeper is asked again");

        // the refusal's ban is kept, and asked about again, on the next "not banned"
        access.set_denied(scene.clone());
        apply_not_banned(&mut status, &refusal, &mut access, 3.0);
        assert!(status.ban().is_some());
        assert!(!access.is_denied(&scene));

        // with no platform refusal standing, "not banned" lifts any ban
        for admission in [
            SceneAdmission::unknown(),
            SceneAdmission::allowed("s"),
            SceneAdmission::from_refusal(403, Some("User is banned from this scene"), false, "s"),
        ] {
            let mut status = PlatformBanStatus::new();
            status.apply_platform_ban(
                Some(PlatformBanInfo::from_refusal(PLATFORM_BANNED)),
                PlatformBanSource::SceneAdmissionRefusal,
                1.0,
            );
            let mut access = AccessStatus::default();
            access.set_denied(scene.clone());
            apply_not_banned(&mut status, &admission, &mut access, 2.0);
            assert_eq!(status.ban(), None, "{admission:?}");
            assert!(access.is_denied(&scene), "{admission:?}");
        }
    }

    #[test]
    fn an_expired_ban_ends_once_the_gatekeeper_admits_the_user() {
        let mut app = cross_feed_app();
        let refusal = SceneAdmission::from_refusal(403, Some(PLATFORM_BANNED), false, "s");
        app.world_mut()
            .resource_mut::<PlatformBanStatus>()
            .apply_platform_ban(
                Some(PlatformBanInfo {
                    reason: "spam".into(),
                    ..PlatformBanInfo::from_refusal("")
                }),
                PlatformBanSource::BanStatusEndpoint,
                1.0,
            );
        set_admission(&mut app, refusal.clone());

        // expiry, then "not banned": the refusal still stands, so the ban does
        let mut access = AccessStatus::default();
        app.world_mut()
            .resource_scope(|world, mut status: Mut<PlatformBanStatus>| {
                apply_not_banned(
                    &mut status,
                    world.resource::<SceneAdmission>(),
                    &mut access,
                    2.0,
                )
            });
        app.update();
        assert!(app.world().resource::<PlatformBanStatus>().ban().is_some());

        // the gatekeeper asked again refuses: the ban stands
        set_admission(&mut app, refusal);
        assert!(app.world().resource::<PlatformBanStatus>().ban().is_some());

        // it admits the user: the ban ends
        set_admission(&mut app, SceneAdmission::allowed("s"));
        assert_eq!(app.world().resource::<PlatformBanStatus>().ban(), None);
    }

    #[test]
    fn an_admission_lifts_only_a_ban_learnt_from_a_refusal() {
        let mut app = cross_feed_app();
        let record = PlatformBanInfo {
            reason: "spam".into(),
            ..PlatformBanInfo::from_refusal("")
        };
        app.world_mut()
            .resource_mut::<PlatformBanStatus>()
            .apply_platform_ban(
                Some(record.clone()),
                PlatformBanSource::BanStatusEndpoint,
                1.0,
            );
        set_admission(&mut app, SceneAdmission::allowed("s"));
        assert_eq!(
            app.world().resource::<PlatformBanStatus>().ban(),
            Some(&record)
        );
    }

    /// An app with the admission, the status and the clock, running the cross-feed.
    fn cross_feed_app() -> bevy::app::App {
        let mut app = bevy::app::App::new();
        app.init_resource::<Time>()
            .init_resource::<SceneAdmission>()
            .insert_resource(PlatformBanStatus::new())
            .add_systems(
                Update,
                cross_feed_admission_refusal.run_if(resource_changed::<SceneAdmission>),
            );
        app
    }

    fn set_admission(app: &mut bevy::app::App, admission: SceneAdmission) {
        use bevy::ecs::change_detection::DetectChangesMut;
        app.world_mut()
            .resource_mut::<SceneAdmission>()
            .set_if_neq(admission);
        app.update();
    }

    #[test]
    fn a_platform_refusal_marks_the_ban_while_none_is_known() {
        let mut app = cross_feed_app();
        app.update();
        assert_eq!(
            app.world().resource::<PlatformBanStatus>().state(),
            &PlatformBanState::Unknown
        );
        set_admission(
            &mut app,
            SceneAdmission::from_refusal(403, Some(PLATFORM_BANNED), false, "s"),
        );
        let status = app.world().resource::<PlatformBanStatus>();
        assert_eq!(
            status.ban().map(|b| b.reason.as_str()),
            Some(PLATFORM_BANNED)
        );
        assert_eq!(
            status.source(),
            Some(PlatformBanSource::SceneAdmissionRefusal)
        );
        // a scene change makes the admission unknown: the ban stands
        set_admission(&mut app, SceneAdmission::unknown());
        assert!(app.world().resource::<PlatformBanStatus>().ban().is_some());
        // a scene ban is not a platform ban
        let mut app = cross_feed_app();
        set_admission(
            &mut app,
            SceneAdmission::from_refusal(403, Some("User is banned from this scene"), false, "s"),
        );
        assert_eq!(
            app.world().resource::<PlatformBanStatus>().state(),
            &PlatformBanState::Unknown
        );
    }

    #[test]
    fn a_ban_the_endpoint_reported_is_not_replaced_by_a_refusal() {
        let mut app = cross_feed_app();
        let record = PlatformBanInfo {
            reason: "spam".into(),
            ..PlatformBanInfo::from_refusal("")
        };
        app.world_mut()
            .resource_mut::<PlatformBanStatus>()
            .apply_platform_ban(
                Some(record.clone()),
                PlatformBanSource::BanStatusEndpoint,
                1.0,
            );
        set_admission(
            &mut app,
            SceneAdmission::from_refusal(403, Some(PLATFORM_BANNED), false, "s"),
        );
        let status = app.world().resource::<PlatformBanStatus>();
        assert_eq!(status.ban(), Some(&record));
        assert_eq!(status.source(), Some(PlatformBanSource::BanStatusEndpoint));
    }

    #[test]
    fn a_caller_is_answered_by_a_check_started_after_it_asked() {
        let banned = PlatformBanNotice {
            banned: true,
            ..PlatformBanNotice::default()
        };
        let mut schedule = BanCheckSchedule::default();
        schedule.follow(Some(address(1)));
        let (first, mut first_answer) = RpcResultSender::channel();
        schedule.ask(vec![first]);
        assert!(schedule.starts(0.0, false, None));

        // asked during the request: its answer is not this caller's
        let (second, mut second_answer) = RpcResultSender::channel();
        schedule.ask(vec![second]);
        schedule.answer(&banned);
        assert_eq!(first_answer.try_recv().ok(), Some(banned));
        assert!(second_answer.try_recv().is_err());

        // the kept trigger's check answers it
        assert!(schedule.starts(1.0, false, None));
        schedule.answer(&PlatformBanNotice::default());
        assert_eq!(
            second_answer.try_recv().ok(),
            Some(PlatformBanNotice::default())
        );

        // another wallet drops the callers unanswered
        let (third, mut third_answer) = RpcResultSender::channel();
        schedule.ask(vec![third]);
        schedule.follow(Some(address(2)));
        assert_eq!(third_answer.poll_once(), Err(()));
    }

    #[test]
    fn a_caller_waits_out_the_server_delay() {
        let mut schedule = BanCheckSchedule::default();
        schedule.follow(Some(address(1)));
        assert!(schedule.starts(0.0, false, None));
        schedule.delay(Some(30.0));

        let (caller, mut answer) = RpcResultSender::channel();
        schedule.ask(vec![caller]);
        assert!(
            !schedule.starts(10.0, false, None),
            "the server delay holds"
        );
        schedule.answer(&PlatformBanNotice::default());
        assert!(answer.try_recv().is_err(), "no check started for it yet");

        assert!(schedule.starts(30.0, false, None));
        schedule.answer(&PlatformBanNotice::default());
        assert_eq!(answer.try_recv().ok(), Some(PlatformBanNotice::default()));
    }

    #[test]
    fn a_check_asked_for_with_nobody_signed_in_answers_not_banned() {
        let mut app = bevy::app::App::new();
        app.init_resource::<Time>()
            .init_resource::<Wallet>()
            .init_resource::<SceneAdmission>()
            .init_resource::<AccessStatus>()
            .insert_resource(PlatformBanStatus::new())
            .add_event::<SystemApi>()
            .add_event::<PlatformBanRefreshRequested>()
            .add_systems(Update, check_platform_ban);
        let (caller, mut answer) = RpcResultSender::channel();
        app.world_mut()
            .send_event(SystemApi::CheckPlatformBan(caller));
        app.update();
        assert_eq!(answer.try_recv().ok(), Some(PlatformBanNotice::default()));
    }

    #[test]
    fn a_check_is_due_at_first_then_on_the_period_or_the_retry_delay() {
        assert!(due(0.0, None, None));
        assert!(!due(10.0, Some(0.0), None));
        assert!(due(RECHECK_SECS, Some(0.0), None));
        assert!(!due(4.0, Some(0.0), Some(5.0)));
        assert!(due(5.0, Some(0.0), Some(5.0)));
        assert_eq!(retry_after_secs("7"), Some(7.0));
        assert_eq!(retry_after_secs("3600"), Some(60.0));
        assert_eq!(retry_after_secs("soon"), None);
    }

    #[test]
    fn the_schedule_follows_the_wallet_and_honours_triggers_and_delays() {
        let mut schedule = BanCheckSchedule::default();
        assert!(schedule.follow(Some(address(1))));
        assert!(
            schedule.starts(0.0, false, None),
            "a new address is checked at once"
        );
        assert!(!schedule.starts(1.0, false, None));
        assert!(schedule.starts(1.0, true, None), "a trigger starts a check");

        // a trigger during a request is kept for when the request completes
        schedule.retrigger = true;
        assert!(schedule.starts(2.0, false, None));
        assert!(!schedule.retrigger);
        assert!(!schedule.starts(3.0, false, None));

        // a server delay is floored and then honoured, by a kept trigger too
        schedule.delay(Some(0.0));
        schedule.retrigger = true;
        assert_eq!(schedule.retry_after, Some(MIN_RETRY_SECS));
        assert!(!schedule.starts(2.0 + MIN_RETRY_SECS - 1.0, false, None));
        assert!(schedule.retrigger);
        assert!(schedule.starts(2.0 + MIN_RETRY_SECS, false, None));
        assert!(!schedule.retrigger);

        // the same address is no change; another drops the schedule
        assert!(!schedule.follow(Some(address(1))));
        assert!(schedule.last_checked.is_some());
        assert!(schedule.follow(Some(address(2))));
        assert_eq!(schedule.last_checked, None);
        assert!(schedule.follow(None));
        assert_eq!(schedule.address, None);
    }
}
