use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use bevy_console::ConsoleCommand;
use chrono::{DateTime, Utc};
use common::{
    rpc::RpcStreamSender,
    runtime_analytics::{AvatarLoadReport, RuntimeAnalytics},
    structs::{AppConfig, CurrentRealm, PreviewMode},
    util::{is_loopback_url, reqwest_client, TaskCompat, TaskExt},
};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use std::{collections::VecDeque, time::Duration};
use system_bridge::{AnalyticsEvent, SystemApi};
use uuid::Uuid;

use crate::data_definition::{
    build_segment_event_batch_item, SegmentEvent, SegmentEventCommonExplorerFields, UNAUTHENTICATED,
};
pub struct SegmentMetricPlugin;

impl Plugin for SegmentMetricPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(SegmentMetricTimer(Timer::new(
            Duration::from_secs(10),
            TimerMode::Repeating,
        )))
        .init_resource::<SegmentMetricsEvents>()
        .add_console_command::<AnalyticsDebug, _>(analytics_debug)
        .add_debug_section(DebugSection {
            title: "Analytics",
            query: "/debug_analytics",
            fields: &[
                ("Service", "service"),
                ("Environment", "environment"),
                ("Deployment", "deployment"),
                ("Terms accepted", "consent"),
                ("Events queued", "queued"),
                ("Pointer summaries pending", "pointerSummaries"),
                ("Batch in flight", "inFlight"),
                ("Rejected batches", "rejections"),
            ],
            actions: &[("Flush queued events", "/debug_analytics flush")],
            inputs: &[],
        })
        // Realm resolution and preview changes run in PostUpdate. Capture the next frame's
        // classification before the Update producers can enqueue an event.
        .add_systems(PreUpdate, mark_local_scene)
        .add_systems(
            Update,
            (subscribe_analytics_listeners, send_segment_metric_event).chain(),
        );
    }
}

#[derive(Resource)]
pub struct SegmentConfig {
    user_id: String,
    write_key: String,
    common: SegmentEventCommonExplorerFields,
    /// First avatar report written under the current identity. The player entity survives logout.
    pub(crate) first_avatar_report: usize,
    /// The run was asked for a scene being developed (a preview, the editor, a loopback realm):
    /// what `is_local_scene` means until the realm resolves and can say itself.
    boot_local: bool,
}

#[derive(Resource)]
pub struct SegmentMetricTimer(Timer);

/// Inspect the telemetry queue or request a send through the normal consent and retry checks.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_analytics")]
struct AnalyticsDebug {
    #[arg(value_parser = ["flush"])]
    action: Option<String>,
}

fn analytics_debug(
    mut cmd: ConsoleCommand<AnalyticsDebug>,
    events: Res<SegmentMetricsEvents>,
    config: Res<AppConfig>,
    segment: Res<SegmentConfig>,
    mut timer: ResMut<SegmentMetricTimer>,
) {
    let Some(Ok(args)) = cmd.take() else { return };
    if args.action.is_some() {
        if !config.terms_accepted() {
            cmd.reply_failed("Analytics requires accepted terms");
            return;
        }
        let duration = timer.0.duration();
        timer.0.set_elapsed(duration);
        cmd.reply_ok("Flush requested");
    } else {
        let common = segment.common();
        let deployment = common.deployment();
        let mut status = serde_json::json!({
            "service": "Segment", "consent": config.terms_accepted(), "queued": events.events.len(),
            "environment": common.environment, "deployment": deployment,
            "pointerSummaries": events.pointer_requests.iter().flatten().count(),
            "inFlight": events.in_flight.is_some(), "rejections": events.rejections
        });
        if deployment.is_none() {
            let reason = if common.dcl_dev_deployment {
                "The current scene is local or in preview."
            } else {
                "This launch is outside the standard hosted dcl.dev configuration."
            };
            status["unavailable"] = serde_json::json!({ "deployment": reason });
        }
        cmd.reply_ok(status.to_string());
    }
}

/// An event with the moment and the common fields it was queued with, what it carries when it
/// goes out later: behind the consent gate a queue can hold the whole sign-in, and a batch sent
/// after it must not stamp the pre-login screens with the wallet.
struct QueuedEvent {
    event: SegmentEvent,
    queued_at: DateTime<Utc>,
    message_id: String,
    common: SegmentEventCommonExplorerFields,
}

impl QueuedEvent {
    /// When it happened: the page's time for a page event (which can predate the engine), the
    /// queue time for the engine's own.
    fn happened_at(&self) -> DateTime<Utc> {
        match &self.event {
            SegmentEvent::Page { timestamp, .. } => DateTime::parse_from_rfc3339(timestamp)
                .map(|at| at.to_utc())
                .unwrap_or(self.queued_at),
            _ => self.queued_at,
        }
    }

    fn serialize(&self, user_id: &str) -> Option<String> {
        let item = match build_segment_event_batch_item(
            user_id.to_owned(),
            &self.common,
            &self.event,
            self.queued_at,
            self.message_id.clone(),
        ) {
            Ok(item) => item,
            Err(e) => {
                error!("Event not serializable: {e}");
                return None;
            }
        };
        let json = serde_json::to_string(&item).expect("Failed to serialize event body");
        if json.len() > SEGMENT_EVENT_SIZE_LIMIT_BYTES {
            error!("Event too large: {}", json.len());
            return None;
        }
        Some(json)
    }
}

struct PointerSummary {
    common: SegmentEventCommonExplorerFields,
    started: DateTime<Utc>,
    batches: u64,
    count: usize,
    failed_count: usize,
    elapsed: Duration,
}

impl PointerSummary {
    fn new(common: &SegmentEventCommonExplorerFields, started: DateTime<Utc>) -> Self {
        let mut common = common.clone();
        common.position = "no-position".into();
        Self {
            common,
            started,
            batches: 0,
            count: 0,
            failed_count: 0,
            elapsed: Duration::ZERO,
        }
    }

    fn same_scope(&self, common: &SegmentEventCommonExplorerFields) -> bool {
        self.common.session_id == common.session_id
            && self.common.dcl_eth_address == common.dcl_eth_address
            && self.common.dcl_is_guest == common.dcl_is_guest
            && self.common.realm == common.realm
            && self.common.realm_name == common.realm_name
            && self.common.is_local_scene == common.is_local_scene
    }

    fn into_event(self, slot: usize) -> QueuedEvent {
        QueuedEvent {
            event: SegmentEvent::PointerRequests {
                avatar_attachment: slot >= 2,
                success: slot % 2 == 1,
                batch_count: self.batches,
                count: self.count,
                failed_count: self.failed_count,
                duration_ms: u64::try_from(self.elapsed.as_millis() / u128::from(self.batches))
                    .unwrap_or(u64::MAX),
            },
            queued_at: self.started,
            message_id: Uuid::new_v4().to_string(),
            common: self.common,
        }
    }
}

/// The batch being sent, to go out again as it is (same messageIds) until it arrives, Segment
/// refuses it or all of it is older than the warehouse reads. A batch of only pointer summaries
/// never holds ordinary events back on retry.
struct InFlight {
    batch: Vec<String>,
    attempts: u32,
    diagnostic_only: bool,
    /// The latest moment in the batch: once it is past the horizon, nothing in the batch is young.
    newest: DateTime<Utc>,
    retry_at: DateTime<Utc>,
}

#[derive(Resource, Default)]
pub struct SegmentMetricsEvents {
    events: VecDeque<QueuedEvent>,
    // One slot per pointer request kind and outcome. They cannot displace ordinary events.
    pointer_requests: [Option<PointerSummary>; POINTER_SLOTS],
    pointer_collection_enabled: bool,
    last_pointer_send: Option<DateTime<Utc>>,
    in_flight: Option<InFlight>,
    overflow_logged: bool,
    /// Batches Segment refused, pacing the log: a wrong key refuses every one.
    rejections: u32,
    /// System scenes watching the engine's events as they are queued
    /// (`SystemApi::GetAnalyticsEventStream`).
    listeners: Vec<RpcStreamSender<AnalyticsEvent>>,
}

/// Events held while consent is pending or sends fail; past this the oldest go.
const MAX_QUEUED_EVENTS: usize = 2000;
const POINTER_SLOTS: usize = 4;
const POINTER_INTERVAL: chrono::Duration = chrono::Duration::seconds(30);
/// A failed send waits this before the next, twice as long each time, up to the maximum.
const RETRY_DELAY: chrono::Duration = chrono::Duration::seconds(10);
const MAX_RETRY_DELAY: chrono::Duration = chrono::Duration::minutes(10);
/// The warehouse reads two days back: an event held longer (the consent never given, a page
/// that never reached the engine) would land where no model looks.
const MAX_EVENT_AGE: chrono::Duration = chrono::Duration::hours(36);
/// A send that has not answered by then has hung (the web client has no timeout of its own);
/// its batch is retried like any failed one.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// Rejections per error line after the first.
const REJECTIONS_PER_LOG: u32 = 30;

struct AnalyticsLaunch {
    environment: &'static str,
    dcl_dev_deployment: bool,
}

fn analytics_launch(boot_local: bool) -> AnalyticsLaunch {
    let dev_build = DEV_BUILD;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let release_domain = (!cfg!(debug_assertions)).then(common::base_domain::get);
        resolved_launch(release_domain, false, dev_build, boot_local)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let host = page_host();
        resolved_launch(host.as_deref(), true, dev_build, boot_local)
    }
}

/// Classifies the analytics environment and whether the launch is eligible for the dcl.dev label.
/// The exact production host is `decentraland.org`. Subdomains, including the CDN and PR previews,
/// use `dev`. Native release builds use the resolved `--base-domain`, which defaults to
/// `decentraland.org`. Native debug builds use `dev`. The web engine uses the page's host
/// because one release serves every site. `BEVY_ANALYTICS_DEV=1` forces `dev`. Desktop CI sets it
/// for builds of refs other than main and tags. An event from a standard launch on the exact
/// `dcl.dev` host remains `dev` and is eligible for the label on web if the boot was non-local.
fn resolved_launch(
    host: Option<&str>,
    hosted_web: bool,
    dev_build: Option<&str>,
    boot_local: bool,
) -> AnalyticsLaunch {
    let (environment, dcl_dev_deployment) = match (dev_build == Some("1"), host) {
        (false, Some("decentraland.org")) => ("prod", false),
        (false, Some("dcl.dev")) if hosted_web && !boot_local => ("dev", true),
        _ => ("dev", false),
    };
    AnalyticsLaunch {
        environment,
        dcl_dev_deployment,
    }
}

/// The host of the page running the engine, from the engine worker's own location.
#[cfg(target_arch = "wasm32")]
fn page_host() -> Option<String> {
    let location = js_sys::Reflect::get(&js_sys::global(), &"location".into()).ok()?;
    js_sys::Reflect::get(&location, &"hostname".into())
        .ok()?
        .as_string()
}

const SHARED_WRITE_KEY: &str = "EAdAcIyGP6lIQAfpFF2BXpNzpj7XNWMm";
// One source for every environment; the data stack filters on `environment`
// (apps/bevy-explorer/README.md).
const WRITE_KEY: Option<&str> = option_env!("BEVY_SEGMENT_WRITE_KEY");
// `1` from CI for a desktop build of a ref other than main or a tag, so a QA build pointed at
// decentraland.org is not counted as prod.
const DEV_BUILD: Option<&str> = option_env!("BEVY_ANALYTICS_DEV");

fn write_key() -> &'static str {
    configured_key(WRITE_KEY)
}

/// The configured key, else the key the engine shared with the mobile client. Empty counts as
/// unset: CI exports an undefined variable as "".
fn configured_key(key: Option<&'static str>) -> &'static str {
    key.filter(|key| !key.is_empty())
        .unwrap_or(SHARED_WRITE_KEY)
}

// Browser ad blockers and DNS filters can block the default Segment host.
pub(crate) const SEGMENT_BATCH_URL: &str = "https://api.e.decentraland.org/v1/batch";
const SEGMENT_EVENT_SIZE_LIMIT_BYTES: usize = 32000;
const SEGMENT_BATCH_SIZE_LIMIT_BYTES: usize = 500000;

impl SegmentMetricsEvents {
    pub fn add_event(&mut self, event: SegmentEvent, common: &SegmentEventCommonExplorerFields) {
        if let SegmentEvent::Runtime(event) = &event {
            if self.collect_pointer_request(event, common, Utc::now()) {
                return;
            }
        }
        self.add_event_with_id(event, common, Uuid::new_v4().to_string());
    }

    pub(crate) fn update_pointer_scope(
        &mut self,
        common: Option<&SegmentEventCommonExplorerFields>,
    ) {
        self.pointer_collection_enabled = common.is_some();
        for pending in &mut self.pointer_requests {
            if pending
                .as_ref()
                .is_some_and(|summary| !common.is_some_and(|common| summary.same_scope(common)))
            {
                *pending = None;
            }
        }
    }

    fn collect_pointer_request(
        &mut self,
        event: &RuntimeAnalytics,
        common: &SegmentEventCommonExplorerFields,
        now: DateTime<Utc>,
    ) -> bool {
        let (kind, count, failed_count, elapsed, success) = match *event {
            RuntimeAnalytics::SceneEntitiesRetrieved {
                count,
                failed_count,
                elapsed,
                success,
            } => (0, count, failed_count, elapsed, success),
            RuntimeAnalytics::AvatarAttachmentRetrieved {
                count,
                failed_count,
                elapsed,
                success,
            } => (2, count, failed_count, elapsed, success),
            _ => return false,
        };
        if self.pointer_collection_enabled {
            let slot = &mut self.pointer_requests[kind + usize::from(success)];
            if slot.as_ref().is_some_and(|summary| {
                now - summary.started > MAX_EVENT_AGE || !summary.same_scope(common)
            }) {
                *slot = None;
            }
            let summary = slot.get_or_insert_with(|| PointerSummary::new(common, now));
            summary.batches = summary.batches.saturating_add(1);
            summary.count = summary.count.saturating_add(count);
            summary.failed_count = summary.failed_count.saturating_add(failed_count);
            summary.elapsed = summary.elapsed.saturating_add(elapsed);
        }
        true
    }

    /// Queue an event under the messageId its sender minted: the page's own events keep theirs
    /// across a hand-over it has to repeat.
    pub(crate) fn add_event_with_id(
        &mut self,
        event: SegmentEvent,
        common: &SegmentEventCommonExplorerFields,
        message_id: String,
    ) {
        if self.events.len() >= MAX_QUEUED_EVENTS {
            self.events.pop_front();
            if !self.overflow_logged {
                warn!("segment queue exceeded {MAX_QUEUED_EVENTS} events; dropping the oldest");
                self.overflow_logged = true;
            }
        }
        self.notify_listeners(&event);
        self.events.push_back(QueuedEvent {
            event,
            queued_at: Utc::now(),
            message_id,
            common: common.clone(),
        });
    }

    pub fn add_listener(&mut self, listener: RpcStreamSender<AnalyticsEvent>) {
        self.listeners.push(listener);
    }

    fn notify_listeners(&mut self, event: &SegmentEvent) {
        if self.listeners.is_empty() {
            return;
        }
        if let Some((event, properties)) = event.name_and_properties() {
            self.listeners.retain(|l| !l.is_closed());
            for listener in &self.listeners {
                let _ = listener.send(AnalyticsEvent {
                    event: event.clone(),
                    properties: properties.clone(),
                });
            }
        }
    }

    /// The next batch to send: the failed one again once its wait is over (nothing while it
    /// waits), else the oldest queued events that fit Segment's limit, each serialized with the
    /// fields it was queued with. One older than the warehouse looks back is dropped here, as
    /// late as it can be.
    pub(crate) fn next_batch(&mut self, user_id: &str, now: DateTime<Utc>) -> Vec<String> {
        if let Some(in_flight) = &self.in_flight {
            return if now >= in_flight.retry_at {
                in_flight.batch.clone()
            } else {
                Vec::new()
            };
        }
        let mut batch = Vec::new();
        let mut size = 0;
        let mut newest = DateTime::<Utc>::MIN_UTC;
        while let Some(queued) = self.events.front() {
            let happened_at = queued.happened_at();
            if now - happened_at > MAX_EVENT_AGE {
                self.events.pop_front();
                continue;
            }
            let Some(json) = queued.serialize(user_id) else {
                self.events.pop_front();
                continue;
            };
            if size + json.len() > SEGMENT_BATCH_SIZE_LIMIT_BYTES {
                break;
            }
            size += json.len();
            newest = newest.max(happened_at);
            batch.push(json);
            self.events.pop_front();
        }
        let diagnostic_only = batch.is_empty();
        // Give normal events first use of the payload. Keep the summaries for a later send
        // if there is not room for all their slots at the maximum allowed event size.
        if self.events.is_empty()
            && size + POINTER_SLOTS * SEGMENT_EVENT_SIZE_LIMIT_BYTES
                <= SEGMENT_BATCH_SIZE_LIMIT_BYTES
            && self
                .last_pointer_send
                .is_none_or(|last| now - last >= POINTER_INTERVAL)
        {
            for (slot, summary) in std::mem::take(&mut self.pointer_requests)
                .into_iter()
                .enumerate()
                .filter_map(|(slot, summary)| summary.map(|summary| (slot, summary)))
            {
                if now - summary.started > MAX_EVENT_AGE {
                    continue;
                }
                let queued = summary.into_event(slot);
                if let Some(json) = queued.serialize(user_id) {
                    newest = newest.max(queued.happened_at());
                    self.notify_listeners(&queued.event);
                    batch.push(json);
                    self.last_pointer_send = Some(now);
                }
            }
        }
        if !batch.is_empty() {
            self.in_flight = Some(InFlight {
                batch: batch.clone(),
                attempts: 0,
                diagnostic_only,
                newest,
                retry_at: now,
            });
        }
        batch
    }

    fn sent(&mut self) {
        self.in_flight = None;
    }

    /// Segment refused the batch: it would never get better, the next one goes out instead.
    fn send_rejected(&mut self) {
        self.in_flight = None;
        self.rejections += 1;
    }

    /// The send failed: the batch goes out again after a wait that doubles each time, while any
    /// of it is still young enough to be read.
    fn send_failed(&mut self, now: DateTime<Utc>) {
        let Some(in_flight) = self.in_flight.as_mut() else {
            return;
        };
        if in_flight.diagnostic_only {
            self.in_flight = None;
            return;
        }
        if now - in_flight.newest > MAX_EVENT_AGE {
            warn!(
                "dropping a segment batch of {} events after {} failed sends: older than the \
                 warehouse reads",
                in_flight.batch.len(),
                in_flight.attempts + 1
            );
            self.in_flight = None;
            return;
        }
        in_flight.attempts += 1;
        let doublings = (in_flight.attempts - 1).min(16);
        in_flight.retry_at = now + (RETRY_DELAY * (1 << doublings)).min(MAX_RETRY_DELAY);
    }
}

fn subscribe_analytics_listeners(
    mut requests: EventReader<SystemApi>,
    mut metrics: ResMut<SegmentMetricsEvents>,
) {
    for request in requests.read() {
        if let SystemApi::GetAnalyticsEventStream(sender) = request {
            metrics.add_listener(sender.clone());
        }
    }
}

impl SegmentConfig {
    pub fn new(
        user_id: String,
        session_id: String,
        version: String,
        campaign_anon_user_id: Option<String>,
        boot_local: bool,
    ) -> Self {
        let launch = analytics_launch(boot_local);
        let mut common = SegmentEventCommonExplorerFields::new(
            session_id,
            version,
            campaign_anon_user_id,
            launch.environment,
        );
        common.is_local_scene = boot_local;
        common.dcl_dev_deployment = launch.dcl_dev_deployment;
        Self {
            user_id,
            common,
            first_avatar_report: 0,
            write_key: write_key().into(),
            boot_local,
        }
    }

    pub fn common(&self) -> &SegmentEventCommonExplorerFields {
        &self.common
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(crate) fn write_key(&self) -> &str {
        &self.write_key
    }

    pub fn update_realm(&mut self, realm: String, name: Option<String>) {
        self.common.realm = realm;
        self.common.realm_name = name.map(|mut name| {
            if let Some((end, _)) = name.char_indices().nth(100) {
                name.truncate(end);
            }
            name
        });
    }

    fn update_avatar_scope(
        &mut self,
        address: &str,
        guest: bool,
        reports: &Events<AvatarLoadReport>,
    ) {
        if !self.common.dcl_eth_address.eq_ignore_ascii_case(address)
            || self.common.dcl_is_guest != guest
        {
            self.first_avatar_report = reports.oldest_event_count() + reports.len();
        }
    }

    pub fn update_identity(
        &mut self,
        dcl_eth_address: String,
        dcl_is_guest: bool,
        reports: &Events<AvatarLoadReport>,
    ) {
        self.update_avatar_scope(&dcl_eth_address, dcl_is_guest, reports);
        self.common.dcl_eth_address = dcl_eth_address;
        self.common.dcl_is_guest = dcl_is_guest;
    }

    /// The fields a client event goes out with: these, plus the wallet's chain read now. `None`
    /// when the node would refuse the event: no usable chain (a guest, before login, an expired
    /// delegation) or a wallet that is not the identity these fields name.
    pub(crate) fn client_event_common(
        &self,
        wallet: &wallet::Wallet,
    ) -> Option<SegmentEventCommonExplorerFields> {
        let address = format!("{:#x}", wallet.address()?);
        if !address.eq_ignore_ascii_case(&self.common.dcl_eth_address) {
            return None;
        }
        let auth_chain = login_auth_chain(wallet, Utc::now())?;
        let mut common = self.common.clone();
        common.auth_chain = Some(auth_chain);
        Some(common)
    }

    /// Signed out: what comes next is nobody's, as before the sign-in.
    pub fn reset_identity(&mut self, reports: &Events<AvatarLoadReport>) {
        self.update_avatar_scope(UNAUTHENTICATED, false, reports);
        self.common.reset_identity();
    }

    pub fn update_position(&mut self, position: String) {
        self.common.position = position;
    }
}

/// A client event held until there is a usable chain (`vertical_height_reached`, a pending
/// `move_to_parcel`) is tried again only after the wallet or [`SegmentConfig`] changes: only a
/// login, a new delegation or a new identity makes an unusable chain usable.
#[derive(Default)]
pub(crate) struct ChainRetry {
    unusable: bool,
}

impl ChainRetry {
    /// Every run, before anything returns early, so that no change is missed.
    pub(crate) fn observe(&mut self, wallet: Option<&Res<wallet::Wallet>>, config_changed: bool) {
        if config_changed || wallet.is_some_and(|wallet| wallet.is_changed()) {
            self.unusable = false;
        }
    }

    /// [`SegmentConfig::client_event_common`], or `None` while the last unusable chain stands.
    pub(crate) fn client_event_common(
        &mut self,
        config: &SegmentConfig,
        wallet: Option<&wallet::Wallet>,
    ) -> Option<SegmentEventCommonExplorerFields> {
        if self.unusable {
            return None;
        }
        let common = wallet.and_then(|wallet| config.client_event_common(wallet));
        self.unusable = common.is_none();
        common
    }
}

/// The wallet's `[SIGNER, ECDSA_EPHEMERAL]` chain as the JSON array the node verifies in
/// `context.auth_chain`; no key, only the public delegation. `None` for a guest (no delegation)
/// or a guest account (no wallet of its own), and once the delegation has expired.
fn login_auth_chain(wallet: &wallet::Wallet, now: DateTime<Utc>) -> Option<String> {
    if wallet.address().is_none() || wallet.is_any_guest() {
        return None;
    }
    let chain = serde_json::to_string(&wallet.auth_chain().ok()?).ok()?;
    (!chain_expired(&chain, now)).then_some(chain)
}

/// The ephemeral link's `Expiration:` is past; an unreadable one is left to the node.
fn chain_expired(chain: &str, now: DateTime<Utc>) -> bool {
    let Ok(serde_json::Value::Array(links)) = serde_json::from_str(chain) else {
        return false;
    };
    links
        .iter()
        .filter(|link| link["type"] == "ECDSA_EPHEMERAL")
        .filter_map(|link| link["payload"].as_str())
        .flat_map(str::lines)
        .filter_map(|line| line.strip_prefix("Expiration:"))
        .filter_map(|at| DateTime::parse_from_rfc3339(at.trim()).ok())
        .any(|at| at.to_utc() <= now)
}

/// A scene being developed: the sdk's or an editor's preview (`preview=true`, `--preview`), or a
/// local realm (a loopback address, a dev server listing its parcels in `about`); until the realm
/// resolves, what the run was asked for.
fn mark_local_scene(
    preview: Res<PreviewMode>,
    realm: Option<Res<CurrentRealm>>,
    mut config: ResMut<SegmentConfig>,
) {
    if !preview.is_changed() && !realm.as_ref().is_some_and(|realm| realm.is_changed()) {
        return;
    }
    // the resource exists from the start; its about url is empty until a realm resolves
    let local = preview.is_preview
        || match realm.filter(|realm| !realm.about_url.is_empty()) {
            Some(realm) => realm.is_local() || is_loopback_url(&realm.about_url),
            None => config.boot_local,
        };
    if config.common.is_local_scene != local {
        config.common.is_local_scene = local;
    }
}

fn send_segment_metric_event(
    time: Res<Time>,
    mut timer: ResMut<SegmentMetricTimer>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    config: Res<SegmentConfig>,
    app_config: Res<AppConfig>,
    mut send_task: Local<Option<Task<Result<(), SendError>>>>,
) {
    if !timer.0.tick(time.delta()).just_finished() {
        return;
    }
    let consent = app_config.terms_accepted();
    metrics.update_pointer_scope(consent.then_some(config.common()));
    let now = Utc::now();
    if let Some(mut t) = send_task.take() {
        match t.complete() {
            Some(Ok(_)) => metrics.sent(),
            Some(Err(SendError::Rejected { status, body })) => {
                metrics.send_rejected();
                // Segment's answer names the problem (a wrong key refuses every batch), once and
                // then now and again rather than every tick
                if metrics.rejections == 1 || metrics.rejections.is_multiple_of(REJECTIONS_PER_LOG)
                {
                    error!(
                        "segment rejected a batch with status {status} ({} rejected so far); \
                         dropping it: {body}",
                        metrics.rejections
                    );
                }
            }
            Some(Err(SendError::Transport(e))) => {
                error!("send_segment_metric_event task error: {e}");
                metrics.send_failed(now);
            }
            None => {
                *send_task = Some(t);
                return;
            }
        }
    }

    // nothing leaves before the user accepted the terms; events keep queuing meanwhile
    if !consent {
        return;
    }

    let batch = metrics.next_batch(config.user_id(), now);
    if batch.is_empty() {
        return;
    }
    let write_key = config.write_key.clone();
    *send_task = Some(
        IoTaskPool::get().spawn_compat(async move { send_segment_batch(&write_key, &batch).await }),
    );
}

pub(crate) fn batch_body(write_key: &str, events: &[String]) -> String {
    format!(
        "{{\"writeKey\":\"{}\",\"batch\":[{}]}}",
        write_key,
        events.join(",")
    )
}

/// Why a batch did not arrive: the transport failed (worth another send), or Segment refused it,
/// with the start of its answer: a bad key or body never gets better.
enum SendError {
    Transport(anyhow::Error),
    Rejected { status: u16, body: String },
}

/// A status worth another send: a timeout or a rate limit (408, 429) and anything that is not
/// Segment refusing the request itself (another 4xx).
fn is_transient(status: u16) -> bool {
    !(400..500).contains(&status) || matches!(status, 408 | 429)
}

async fn send_segment_batch(write_key: &str, events: &[String]) -> Result<(), SendError> {
    let json_body = batch_body(write_key, events);

    let response = reqwest_client()
        .post(SEGMENT_BATCH_URL)
        .header("Content-Type", "application/json")
        .body(json_body.clone())
        .timeout(SEND_TIMEOUT)
        .send()
        .await
        .map_err(|e| SendError::Transport(e.into()))?;

    let status = response.status();
    if status.is_success() {
        debug!("successfully sent segment event, status: {status}, payload  {json_body}");
        Ok(())
    } else if is_transient(status.as_u16()) {
        Err(SendError::Transport(anyhow::anyhow!(
            "Failed to send segment event: status {status}"
        )))
    } else {
        let body = response.text().await.unwrap_or_default();
        Err(SendError::Rejected {
            status: status.as_u16(),
            body: body.chars().take(300).collect(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::data_definition::{SegmentEventFirstMoveInWorld, SegmentEventTimeSpentInWorld};

    // A listening system scene sees the engine's events as they are queued, by their Segment
    // name, but not the page's own events coming back through `/track`.
    #[test]
    fn listeners_get_engine_events_only() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        let (sender, mut receiver) = RpcStreamSender::channel();
        metrics.add_listener(sender);
        metrics.add_event(
            SegmentEvent::Page {
                name: "Screen Viewed".into(),
                properties: Default::default(),
                timestamp: "2026-07-02T13:38:08.243Z".into(),
            },
            &common,
        );
        metrics.add_event(
            SegmentEvent::FirstMoveInWorld(SegmentEventFirstMoveInWorld {}),
            &common,
        );
        let got = receiver.try_recv().unwrap();
        assert_eq!(got.event, "First Move In World");
        assert_eq!(got.properties, serde_json::json!({}));
        assert!(receiver.try_recv().is_err());
        assert_eq!(metrics.events.len(), 2);

        // a listener whose scene has gone is dropped on the next engine event
        drop(receiver);
        metrics.add_event(
            SegmentEvent::FirstMoveInWorld(SegmentEventFirstMoveInWorld {}),
            &common,
        );
        assert!(metrics.listeners.is_empty());
    }

    fn common() -> SegmentEventCommonExplorerFields {
        SegmentEventCommonExplorerFields::new("s".into(), "1.0".into(), None, "dev")
    }

    fn batch_items(
        metrics: &mut SegmentMetricsEvents,
        now: DateTime<Utc>,
    ) -> Vec<serde_json::Value> {
        metrics
            .next_batch("user", now)
            .iter()
            .map(|item| serde_json::from_str(item).unwrap())
            .collect()
    }

    fn first_move(metrics: &mut SegmentMetricsEvents, common: &SegmentEventCommonExplorerFields) {
        metrics.add_event(
            SegmentEvent::FirstMoveInWorld(SegmentEventFirstMoveInWorld {}),
            common,
        );
    }

    // The sign-in funnel is queued anonymous and leaves after the login: each event goes out with
    // the identity and realm of its own moment, under a messageId of its own.
    #[test]
    fn a_queued_event_keeps_the_fields_of_its_moment() {
        let mut common = common();
        let mut metrics = SegmentMetricsEvents::default();
        first_move(&mut metrics, &common);
        common.dcl_eth_address = "0xabc".into();
        common.realm = "https://peer.decentraland.org/".into();
        first_move(&mut metrics, &common);

        let batch = batch_items(&mut metrics, Utc::now());
        assert_eq!(batch[0]["properties"]["dcl_eth_address"], "unauthenticated");
        assert_eq!(batch[0]["properties"]["realm"], "no-realm");
        assert_eq!(batch[1]["properties"]["dcl_eth_address"], "0xabc");
        assert_eq!(
            batch[1]["properties"]["realm"],
            "https://peer.decentraland.org/"
        );
        assert!(matches!(
            batch[0]["properties"]["environment"].as_str(),
            Some("prod" | "dev")
        ));
        assert!(Uuid::parse_str(batch[0]["messageId"].as_str().unwrap()).is_ok());
        assert_ne!(batch[0]["messageId"], batch[1]["messageId"]);
        metrics.sent();
        assert!(metrics.next_batch("user", Utc::now()).is_empty());
    }

    #[test]
    fn dcl_dev_does_not_label_local_events_flushed_after_leaving_the_scene() {
        let mut common = common();
        common.environment = "dev".into();
        common.dcl_dev_deployment = true;
        common.is_local_scene = true;
        let mut metrics = SegmentMetricsEvents::default();
        first_move(&mut metrics, &common);
        common.is_local_scene = false;
        first_move(&mut metrics, &common);

        let batch = batch_items(&mut metrics, Utc::now());
        assert_eq!(batch[0]["properties"]["is_local_scene"], true);
        assert!(batch[0]["properties"].get("deployment").is_none());
        assert_eq!(batch[1]["properties"]["deployment"], "dcl_dev");
    }

    #[test]
    fn update_events_use_the_local_realm_resolved_in_the_previous_frame() {
        let mut app = App::new();
        let mut config = SegmentConfig::new("user".into(), "s".into(), "1.0".into(), None, false);
        config.common.environment = "dev".into();
        config.common.dcl_dev_deployment = true;
        app.insert_resource(config)
            .init_resource::<AppConfig>()
            .init_resource::<Time>()
            .init_resource::<PreviewMode>()
            .init_resource::<CurrentRealm>()
            .init_resource::<bevy_console::ConsoleConfiguration>()
            .add_event::<bevy_console::ConsoleCommandEntered>()
            .add_event::<bevy_console::PrintConsoleLine>()
            .add_event::<SystemApi>()
            .add_plugins(SegmentMetricPlugin)
            .add_systems(
                PostUpdate,
                |mut realm: ResMut<CurrentRealm>, mut resolved: Local<bool>| {
                    if !*resolved {
                        realm.about_url = "http://127.0.0.1:8000/about".into();
                        *resolved = true;
                    }
                },
            )
            .add_systems(
                Update,
                (|mut metrics: ResMut<SegmentMetricsEvents>, config: Res<SegmentConfig>| {
                    first_move(&mut metrics, config.common());
                })
                // Force the stale order if the local-scene reader moves back to Update.
                .before(mark_local_scene),
            );

        app.update();
        app.update();
        let batch = batch_items(
            &mut app.world_mut().resource_mut::<SegmentMetricsEvents>(),
            Utc::now(),
        );
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0]["properties"]["deployment"], "dcl_dev");
        assert_eq!(batch[1]["properties"]["is_local_scene"], true);
        assert!(batch[1]["properties"].get("deployment").is_none());
    }

    // After a sign-out the events are nobody's again, as before the sign-in.
    #[test]
    fn the_signed_out_wallet_is_not_on_later_events() {
        let mut config = SegmentConfig::new("user".into(), "s".into(), "1.0".into(), None, false);
        let mut metrics = SegmentMetricsEvents::default();
        config.update_identity("0xabc".into(), false, &Default::default());
        first_move(&mut metrics, config.common());
        config.reset_identity(&Default::default());
        first_move(&mut metrics, config.common());

        let batch = batch_items(&mut metrics, Utc::now());
        assert_eq!(batch[0]["properties"]["dcl_eth_address"], "0xabc");
        assert_eq!(batch[1]["properties"]["dcl_eth_address"], "unauthenticated");
        assert_eq!(batch[1]["properties"]["dcl_is_guest"], false);
    }

    // A wallet signed in with its own delegation, valid from `now_millis` for thirty days.
    pub(crate) fn signed_in(
        now_millis: i64,
        guest_account: bool,
    ) -> (wallet::Wallet, SegmentConfig) {
        let mut root = wallet::Wallet::default();
        root.finalize_as_guest();
        let address = root.address().unwrap();
        let (ephemeral, delegates) =
            wallet::local_guest::sign_identity(&wallet::local_guest::new_root_key(), now_millis)
                .unwrap();
        let mut wallet = wallet::Wallet::default();
        wallet.finalize(address, ephemeral, delegates, guest_account);
        let mut config = SegmentConfig::new("user".into(), "s".into(), "1.0".into(), None, false);
        config.update_identity(format!("{address:#x}"), guest_account, &Default::default());
        (wallet, config)
    }

    // A client event goes with the chain read now; without one the node would refuse it, so
    // there are no fields to send it with: before login, a guest, a guest account, an expired
    // delegation, or a wallet that is not the identity being reported.
    #[test]
    fn client_events_need_the_wallets_own_live_chain() {
        let (wallet, config) = signed_in(Utc::now().timestamp_millis(), false);
        let common = config.client_event_common(&wallet).unwrap();
        let chain: serde_json::Value =
            serde_json::from_str(common.auth_chain.as_deref().unwrap()).unwrap();
        assert_eq!(chain[0]["type"], "SIGNER");
        assert_eq!(chain[0]["payload"], common.dcl_eth_address.as_str());
        assert_eq!(chain[1]["type"], "ECDSA_EPHEMERAL");
        assert_eq!(chain.as_array().unwrap().len(), 2);
        assert!(config.common().auth_chain.is_none());

        let (wallet, config) = signed_in(Utc::now().timestamp_millis(), true);
        assert!(config.client_event_common(&wallet).is_none());
        let (wallet, config) = signed_in(0, false);
        assert!(config.client_event_common(&wallet).is_none());

        let (wallet, mut config) = signed_in(Utc::now().timestamp_millis(), false);
        config.reset_identity(&Default::default());
        assert!(config.client_event_common(&wallet).is_none());

        let mut guest = wallet::Wallet::default();
        assert!(config.client_event_common(&guest).is_none());
        guest.finalize_as_guest();
        config.update_identity(
            format!("{:#x}", guest.address().unwrap()),
            true,
            &Default::default(),
        );
        assert!(config.client_event_common(&guest).is_none());
    }

    // A boot asked for a scene being developed says so before the realm resolves (the realm
    // resource exists, empty, from the first frame); once it does, the realm says.
    #[test]
    fn a_loopback_boot_is_a_local_scene_until_the_realm_says() {
        let mut app = App::new();
        app.init_resource::<PreviewMode>()
            .init_resource::<CurrentRealm>()
            .insert_resource(SegmentConfig::new(
                "user".into(),
                "s".into(),
                "1.0".into(),
                None,
                true,
            ))
            .add_systems(PreUpdate, mark_local_scene);
        let local = |app: &App| {
            app.world()
                .resource::<SegmentConfig>()
                .common()
                .is_local_scene
        };
        app.update();
        assert!(local(&app));
        app.world_mut().resource_mut::<CurrentRealm>().about_url =
            "http://127.0.0.1:8000/about".into();
        app.update();
        assert!(local(&app));
        app.world_mut().resource_mut::<CurrentRealm>().about_url =
            "https://peer.decentraland.org/about".into();
        app.update();
        assert!(!local(&app));
    }

    // The build's key when it has one, the shared key otherwise; an empty value is what CI
    // exports for a variable nobody set.
    #[test]
    fn the_build_picks_its_configured_key() {
        assert_eq!(configured_key(Some("k")), "k");
        assert_eq!(configured_key(Some("")), SHARED_WRITE_KEY);
        assert_eq!(configured_key(None), SHARED_WRITE_KEY);
    }

    // A dev build is dev even against the production site; only `1` marks one, so a stray `0` or
    // an unset CI variable leaves a release build prod.
    #[test]
    fn a_dev_build_is_dev_everywhere() {
        for hosted_web in [true, false] {
            let launch = resolved_launch(Some("decentraland.org"), hosted_web, Some("1"), false);
            assert_eq!(launch.environment, "dev");
            assert!(!launch.dcl_dev_deployment);

            for dev_build in [None, Some(""), Some("0")] {
                let launch =
                    resolved_launch(Some("decentraland.org"), hosted_web, dev_build, false);
                assert_eq!(launch.environment, "prod");
                assert!(!launch.dcl_dev_deployment);
            }
        }
    }

    #[test]
    fn dcl_dev_launch_requires_the_exact_host_and_a_regular_web_launch() {
        for (hosted_web, dev_build, boot_local, eligible) in [
            (true, None, false, true),
            (true, Some("0"), false, true),
            (true, Some(""), false, true),
            (true, Some("1"), false, false),
            (true, None, true, false),
            (false, None, false, false),
        ] {
            let launch = resolved_launch(Some("dcl.dev"), hosted_web, dev_build, boot_local);
            assert_eq!(launch.environment, "dev");
            assert_eq!(launch.dcl_dev_deployment, eligible);
        }
    }

    #[test]
    fn other_hosts_are_unlabelled_dev_launches() {
        for host in [
            None,
            Some("localhost"),
            Some("127.0.0.1"),
            Some("play.decentraland.org"),
            Some("play.decentraland.zone"),
            Some("decentraland.org.example.com"),
            Some("preview.dcl.dev"),
            Some("dcl.dev.example.org"),
            Some("abgen-cdn.decentraland.org"),
        ] {
            for hosted_web in [true, false] {
                let launch = resolved_launch(host, hosted_web, None, false);
                assert_eq!(launch.environment, "dev", "{host:?}");
                assert!(!launch.dcl_dev_deployment, "{host:?}");
            }
        }
    }

    // A batch Segment refused is dropped, and the next one is not held behind it.
    #[test]
    fn a_rejected_batch_is_dropped_and_the_next_goes_out() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        first_move(&mut metrics, &common);
        let rejected = metrics.next_batch("user", Utc::now());
        metrics.send_rejected();
        first_move(&mut metrics, &common);
        let next = metrics.next_batch("user", Utc::now());
        assert_eq!(next.len(), 1);
        assert_ne!(next, rejected);
    }

    // Only Segment refusing the request itself (a 4xx) is final; a timeout, a rate limit or a
    // server error is sent again.
    #[test]
    fn a_timeout_a_rate_limit_and_a_server_error_are_retried_and_another_4xx_is_not() {
        for status in [408, 429, 500, 502, 503] {
            assert!(is_transient(status), "{status}");
        }
        for status in [400, 401, 403, 404, 413] {
            assert!(!is_transient(status), "{status}");
        }
    }

    // A send that failed goes out again as it was, same messageIds, after a wait that doubles
    // from 10 s up to 10 min; once all of it is older than the warehouse reads it is dropped and
    // what queued behind it goes out.
    #[test]
    fn a_failed_batch_is_resent_unchanged_after_a_growing_wait_until_it_is_stale() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        let t0 = Utc::now();
        first_move(&mut metrics, &common);
        let batch = metrics.next_batch("user", t0);
        assert_eq!(batch.len(), 1);

        let second = chrono::Duration::seconds(1);
        let mut now = t0;
        for wait in [10, 20, 40, 80, 160, 320, 600, 600] {
            metrics.send_failed(now);
            first_move(&mut metrics, &common);
            let wait = chrono::Duration::seconds(wait);
            assert!(metrics.next_batch("user", now + wait - second).is_empty());
            now += wait;
            assert_eq!(metrics.next_batch("user", now), batch);
        }

        let late = t0 + MAX_EVENT_AGE + second;
        metrics.add_event(
            SegmentEvent::Page {
                name: "Screen Viewed".into(),
                properties: Default::default(),
                timestamp: late.to_rfc3339(),
            },
            &common,
        );
        metrics.send_failed(late);
        let next = batch_items(&mut metrics, late);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0]["event"], "Screen Viewed");
    }

    // Held past what the warehouse reads, an event is dropped rather than sent late: the engine's
    // by its queue time, the page's by the time it reported.
    #[test]
    fn an_event_older_than_the_warehouse_reads_is_dropped() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        let now = Utc::now();
        let page = |hours_ago: i64| SegmentEvent::Page {
            name: "Screen Viewed".into(),
            properties: Default::default(),
            timestamp: (now - chrono::Duration::hours(hours_ago)).to_rfc3339(),
        };
        metrics.add_event(page(37), &common);
        metrics.add_event(page(35), &common);
        first_move(&mut metrics, &common);
        let sent = batch_items(&mut metrics, now);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["event"], "Screen Viewed");
        assert_eq!(sent[1]["event"], "First Move In World");

        metrics.sent();
        first_move(&mut metrics, &common);
        assert!(metrics
            .next_batch("user", now + chrono::Duration::hours(37))
            .is_empty());
    }

    // Held events go out oldest first; past the cap the oldest are the ones dropped.
    #[test]
    fn queue_is_fifo_and_capped() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        for i in 0..=MAX_QUEUED_EVENTS {
            metrics.add_event(
                SegmentEvent::TimeSpentInWorld(SegmentEventTimeSpentInWorld {
                    time_spent: i as f32,
                    realm_name: "main".into(),
                }),
                &common,
            );
        }
        assert_eq!(metrics.events.len(), MAX_QUEUED_EVENTS);
        let spent = |q: &QueuedEvent| match &q.event {
            SegmentEvent::TimeSpentInWorld(e) => e.time_spent,
            _ => unreachable!(),
        };
        assert_eq!(spent(metrics.events.front().unwrap()), 1.0);
        assert_eq!(
            spent(metrics.events.back().unwrap()),
            MAX_QUEUED_EVENTS as f32
        );
        assert!(metrics.overflow_logged);
    }

    #[test]
    fn a_raw_pointer_measurement_does_not_block_the_rest_of_a_batch() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        metrics.add_event_with_id(
            SegmentEvent::Runtime(RuntimeAnalytics::SceneEntitiesRetrieved {
                count: 3,
                failed_count: 0,
                elapsed: Duration::from_millis(12),
                success: true,
            }),
            &common,
            "raw-measurement".into(),
        );
        first_move(&mut metrics, &common);

        let batch = batch_items(&mut metrics, Utc::now());
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0]["event"], "First Move In World");
        assert!(metrics.events.is_empty());
    }

    #[test]
    fn pointer_diagnostics_keep_counts_without_displacing_ordinary_events() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        metrics.update_pointer_scope(Some(&common));
        first_move(&mut metrics, &common);
        for sample in 0..MAX_QUEUED_EVENTS {
            metrics.add_event(
                SegmentEvent::Runtime(RuntimeAnalytics::AvatarAttachmentRetrieved {
                    count: 4,
                    failed_count: 1,
                    elapsed: Duration::from_millis(if sample % 2 == 0 { 10 } else { 40 }),
                    success: true,
                }),
                &common,
            );
        }
        for success in [true, false] {
            metrics.add_event(
                SegmentEvent::Runtime(RuntimeAnalytics::SceneEntitiesRetrieved {
                    count: 3,
                    failed_count: 3,
                    elapsed: Duration::from_millis(32),
                    success,
                }),
                &common,
            );
        }
        assert_eq!(metrics.events.len(), 1);
        assert!(!metrics.overflow_logged);

        let now = Utc::now();
        let batch = batch_items(&mut metrics, now);
        assert_eq!(batch.len(), 4);
        assert_eq!(batch[0]["event"], "First Move In World");
        let attachments = batch
            .iter()
            .find(|event| event["event"] == "avatar_attachment_retrieved")
            .unwrap();
        assert_eq!(attachments["properties"]["count"], MAX_QUEUED_EVENTS * 4);
        assert_eq!(attachments["properties"]["failed_count"], MAX_QUEUED_EVENTS);
        assert_eq!(attachments["properties"]["batch_count"], MAX_QUEUED_EVENTS);
        assert_eq!(attachments["properties"]["duration"], 25);
        assert_eq!(attachments["properties"]["success"], true);
        let outcomes: Vec<_> = batch
            .iter()
            .filter(|event| event["event"] == "scene_entities_retrieved")
            .map(|event| event["properties"]["success"].as_bool().unwrap())
            .collect();
        assert!(outcomes.contains(&true) && outcomes.contains(&false));

        metrics.send_failed(now);
        metrics.add_event(
            SegmentEvent::Runtime(RuntimeAnalytics::AvatarAttachmentRetrieved {
                count: 2,
                failed_count: 2,
                elapsed: Duration::from_millis(13),
                success: false,
            }),
            &common,
        );
        assert_eq!(batch_items(&mut metrics, now + RETRY_DELAY), batch);
        metrics.sent();
        assert!(batch_items(&mut metrics, now + chrono::Duration::seconds(29)).is_empty());
        let next = batch_items(&mut metrics, now + chrono::Duration::seconds(30));
        assert_eq!(next.len(), 1);
        assert_eq!(next[0]["properties"]["batch_count"], 1);
        assert_eq!(next[0]["properties"]["success"], false);

        // A failed diagnostic-only send must not hold up the next ordinary event.
        metrics.send_failed(now + POINTER_INTERVAL);
        first_move(&mut metrics, &common);
        let next = batch_items(&mut metrics, now + POINTER_INTERVAL);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0]["event"], "First Move In World");
    }

    #[test]
    fn pointer_diagnostics_use_one_consented_analytics_scope() {
        let original = common();
        let mut metrics = SegmentMetricsEvents::default();
        let request = |count| {
            SegmentEvent::Runtime(RuntimeAnalytics::SceneEntitiesRetrieved {
                count,
                failed_count: 0,
                elapsed: Duration::from_millis(12),
                success: true,
            })
        };
        metrics.add_event(request(100), &original); // before consent
        first_move(&mut metrics, &original);
        metrics.update_pointer_scope(Some(&original));
        metrics.add_event(request(200), &original);
        metrics.update_pointer_scope(None); // revoked
        metrics.add_event(request(300), &original);
        metrics.update_pointer_scope(Some(&original));
        metrics.add_event(request(400), &original);

        let mut later = original.clone();
        later.dcl_eth_address = "next-wallet".into();
        metrics.update_pointer_scope(Some(&later));
        metrics.add_event(request(500), &later);
        later.realm = "next-realm".into();
        metrics.update_pointer_scope(Some(&later));
        metrics.add_event(request(600), &later);
        later.session_id = "next-session".into();
        later.position = "1,2".into();
        metrics.update_pointer_scope(Some(&later));
        metrics.add_event(request(7), &later);
        later.position = "3,4".into();
        metrics.update_pointer_scope(Some(&later));
        metrics.add_event(request(8), &later);

        let batch = batch_items(&mut metrics, Utc::now());
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0]["event"], "First Move In World");
        assert_eq!(batch[1]["context"]["dcl_eth_address"], "next-wallet");
        assert_eq!(batch[1]["context"]["realm"], "next-realm");
        assert_eq!(batch[1]["context"]["session_id"], "next-session");
        assert_eq!(batch[1]["properties"]["position"], "no-position");
        assert_eq!(batch[1]["properties"]["batch_count"], 2);
        assert_eq!(batch[1]["properties"]["count"], 15);
    }

    #[test]
    fn realm_name_is_bounded_at_a_unicode_character_boundary() {
        let mut config =
            SegmentConfig::new("user".into(), "session".into(), "1.0".into(), None, false);
        let realm = "https://worlds-content-server.example/world/sandbox.dcl.eth";
        config.update_realm(realm.into(), Some("sandbox.dcl.eth".into()));
        assert_eq!(
            config.common().realm_name.as_deref(),
            Some("sandbox.dcl.eth")
        );
        let prefix = "界".repeat(100);
        config.update_realm(realm.into(), Some(format!("{prefix}suffix")));
        assert_eq!(config.common().realm_name.as_deref(), Some(prefix.as_str()));
        assert_eq!(config.common().realm, realm);
        config.update_realm(realm.into(), None);
        assert!(config.common().realm_name.is_none());
    }
}
