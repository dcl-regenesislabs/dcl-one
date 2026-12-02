use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use bevy_console::ConsoleCommand;
use chrono::{DateTime, Utc};
use common::{
    rpc::RpcStreamSender,
    structs::{AppConfig, CurrentRealm, PreviewMode},
    util::{is_loopback_url, reqwest_client, TaskCompat, TaskExt},
};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{collections::VecDeque, time::Duration};
use system_bridge::{AnalyticsEvent, SystemApi};
use uuid::Uuid;

use crate::data_definition::{
    build_segment_event_batch_item, SegmentEvent, SegmentEventCommonExplorerFields,
};
pub struct SegmentMetricPlugin;

impl Plugin for SegmentMetricPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(SegmentMetricTimer(Timer::new(
            Duration::from_secs(10),
            TimerMode::Repeating,
        )))
        .init_resource::<SegmentMetricsEvents>()
        .init_resource::<QueueFile>()
        .add_console_command::<AnalyticsDebug, _>(analytics_debug)
        .add_debug_section(DebugSection {
            title: "Analytics",
            query: "/debug_analytics",
            fields: &[
                ("Service", "service"),
                ("Terms accepted", "consent"),
                ("Events queued", "queued"),
                ("Restored from the last run", "restored"),
                ("Saving the queue", "saving"),
                ("Failed queue writes", "writeFailures"),
                ("Batch in flight", "inFlight"),
                ("Rejected batches", "rejections"),
            ],
            actions: &[("Flush queued events", "/debug_analytics flush")],
            inputs: &[],
        })
        .add_systems(
            Update,
            (
                subscribe_analytics_listeners,
                mark_local_scene,
                restore_queue,
                send_segment_metric_event,
            )
                .chain(),
        )
        .add_systems(Last, save_queue);
    }
}

#[derive(Resource)]
pub struct SegmentConfig {
    user_id: String,
    write_key: String,
    common: SegmentEventCommonExplorerFields,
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
    file: Res<QueueFile>,
    config: Res<AppConfig>,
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
        cmd.reply_ok(serde_json::json!({
            "service": "Segment", "consent": config.terms_accepted(), "queued": events.events.len(),
            "restored": events.restored, "saving": file.saving(&events, &config),
            "writeFailures": file.failures, "inFlight": events.in_flight.is_some(), "rejections": events.rejections
        }).to_string());
    }
}

/// An event as it goes out, built with the common fields of the moment it was queued: behind the
/// consent gate a queue can hold the whole sign-in, and a batch sent after it must not stamp the
/// pre-login screens with the wallet. This is what the queue file holds.
#[derive(Serialize, Deserialize)]
struct QueuedEvent {
    /// The page's time for a page event (which can predate the engine), the queue time for the
    /// engine's own.
    happened_at: DateTime<Utc>,
    /// The Segment batch item as JSON, its `userId` set when it is sent; kept serialized so that
    /// saving the queue copies it rather than serializing it again.
    item: Box<RawValue>,
}

impl QueuedEvent {
    fn new(
        event: &SegmentEvent,
        common: &SegmentEventCommonExplorerFields,
        message_id: String,
        queued_at: DateTime<Utc>,
    ) -> Result<Self, serde_json::Error> {
        let happened_at = match event {
            SegmentEvent::Page { timestamp, .. } => DateTime::parse_from_rfc3339(timestamp)
                .map(|at| at.to_utc())
                .unwrap_or(queued_at),
            _ => queued_at,
        };
        let item =
            build_segment_event_batch_item(String::new(), common, event, queued_at, message_id)?;
        Ok(Self {
            happened_at,
            item: serde_json::value::to_raw_value(&item)?,
        })
    }

    /// The batch item with `userId` set; `None` when the item is not a JSON object (a damaged
    /// queue file).
    fn batch_item(&self, user_id: &str) -> Option<String> {
        let mut item: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(self.item.get()).ok()?;
        item.insert("userId".into(), user_id.into());
        Some(serde_json::Value::Object(item).to_string())
    }
}

/// What a queue file holds: `seq` orders the files, the newest readable one wins.
#[derive(Serialize)]
struct SavedQueue<'a> {
    seq: u64,
    events: Vec<&'a QueuedEvent>,
}

/// A queue file as read back; each event is checked on its own, so one damaged entry does not
/// cost the rest.
#[derive(Deserialize)]
struct ReadQueue {
    seq: u64,
    events: Vec<Box<RawValue>>,
}

/// The newest readable queue file among `contents`, with its `seq`, keeping its well-formed
/// events; `(0, [])` when there is none.
fn newest_saved_queue(contents: &[String]) -> (u64, Vec<QueuedEvent>) {
    let newest = contents
        .iter()
        .filter_map(|json| match serde_json::from_str::<ReadQueue>(json) {
            Ok(queue) => Some(queue),
            Err(e) => {
                warn!("ignoring an unreadable analytics queue file: {e}");
                None
            }
        })
        .max_by_key(|queue| queue.seq);
    let Some(queue) = newest else {
        return (0, Vec::new());
    };
    let events = queue
        .events
        .iter()
        .filter_map(|raw| serde_json::from_str(raw.get()).ok())
        .collect();
    (queue.seq, events)
}

/// The batch being sent, to go out again as it is (same messageIds) until it arrives, Segment
/// refuses it or all of it is older than the warehouse reads.
struct InFlight {
    batch: Vec<String>,
    /// The batch's events, kept in the queue file until the batch is settled.
    events: Vec<QueuedEvent>,
    attempts: u32,
    /// The latest moment in the batch: once it is past the horizon, nothing in the batch is young.
    newest: DateTime<Utc>,
    retry_at: DateTime<Utc>,
}

#[derive(Resource, Default)]
pub struct SegmentMetricsEvents {
    events: VecDeque<QueuedEvent>,
    in_flight: Option<InFlight>,
    overflow_logged: bool,
    /// How many events the queue files brought back from earlier runs; `None` until they have
    /// been read. Nothing is sent or saved before then: a file would be overwritten unread.
    restored: Option<usize>,
    /// The queue changed since the queue file was last written.
    unsaved: bool,
    /// Batches Segment refused, pacing the log: a wrong key refuses every one.
    rejections: u32,
    /// System scenes watching the engine's events as they are queued
    /// (`SystemApi::GetAnalyticsEventStream`).
    listeners: Vec<RpcStreamSender<AnalyticsEvent>>,
}

/// Events held while consent is pending or sends fail; past this the oldest go.
const MAX_QUEUED_EVENTS: usize = 2000;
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
/// The queue and the batch in flight, so that what a crash or a quit leaves unsent goes out on the
/// next run: in the config directory natively, replaced whole by each write. On the web, in the
/// origin's private file system, which has no atomic replace: writes alternate between two files,
/// so one cut short by a closing tab leaves the previous one readable.
#[cfg(not(target_arch = "wasm32"))]
const QUEUE_FILES: &[&str] = &["analytics-queue.json"];
#[cfg(target_arch = "wasm32")]
const QUEUE_FILES: &[&str] = &["analytics-queue-a.json", "analytics-queue-b.json"];
/// A changed queue is written at most this often: what a crash loses.
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
/// Reads of the queue files before giving up, and the pause between them: another instance can
/// hold a file briefly (the web's sync access handles are exclusive in some browsers).
const QUEUE_READ_ATTEMPTS: u32 = 3;
const QUEUE_READ_RETRY_PAUSE: Duration = Duration::from_millis(100);
/// A read of the queue files that has not answered by then restores nothing and turns saving off,
/// so that a stuck read does not hold back sending.
const QUEUE_READ_DEADLINE: Duration = Duration::from_secs(5);
/// Failed writes per error line after the first.
const WRITE_FAILURES_PER_LOG: u32 = 30;

/// `prod` or `dev`, on every event: prod only against Decentraland's production site, unless the
/// build was made with `BEVY_ANALYTICS_DEV=1` (CI does for a desktop build of a ref other than main
/// or a tag). Natively the site is the resolved base domain (`--base-domain`, `decentraland.org` by
/// default) in a release build, so a debug run and a build pointed at the zone staging domain are
/// dev. The web engine is always a release build and one npm version serves every site, so there
/// the page's host decides.
pub fn environment() -> &'static str {
    #[cfg(not(target_arch = "wasm32"))]
    let production = !cfg!(debug_assertions) && is_production_site(common::base_domain::get());
    #[cfg(target_arch = "wasm32")]
    let production = page_host().is_some_and(|host| is_production_site(&host));
    resolved_environment(DEV_BUILD, production)
}

fn resolved_environment(dev_build: Option<&str>, production: bool) -> &'static str {
    if production && dev_build != Some("1") {
        "prod"
    } else {
        "dev"
    }
}

/// Only `decentraland.org` itself: its subdomains (the CDN, which serves every published version
/// and PR preview, among them) are not where players play.
fn is_production_site(host: &str) -> bool {
    host == "decentraland.org"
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
        self.add_event_with_id(event, common, Uuid::new_v4().to_string());
    }

    /// Queue an event under the messageId its sender minted: the page's own events keep theirs
    /// across a hand-over it has to repeat.
    pub(crate) fn add_event_with_id(
        &mut self,
        event: SegmentEvent,
        common: &SegmentEventCommonExplorerFields,
        message_id: String,
    ) {
        if !self.listeners.is_empty() {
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
        match QueuedEvent::new(&event, common, message_id, Utc::now()) {
            Ok(queued) => self.push(queued),
            Err(e) => error!("Event not serializable: {e}"),
        }
    }

    /// Queues behind what is there, dropping the oldest past the cap.
    fn push(&mut self, queued: QueuedEvent) {
        if self.events.len() >= MAX_QUEUED_EVENTS {
            self.events.pop_front();
            if !self.overflow_logged {
                warn!("segment queue exceeded {MAX_QUEUED_EVENTS} events; dropping the oldest");
                self.overflow_logged = true;
            }
        }
        self.events.push_back(queued);
        self.unsaved = true;
    }

    /// What the queue files held: earlier runs' events, ahead of this run's, under the same cap;
    /// those older than the warehouse reads are dropped. The batch a run had in flight is among
    /// them and goes out again under its messageIds.
    fn restore(&mut self, saved: Vec<QueuedEvent>, now: DateTime<Utc>) {
        let queued_now = std::mem::take(&mut self.events);
        let saved: Vec<_> = saved
            .into_iter()
            .filter(|queued| now - queued.happened_at <= MAX_EVENT_AGE)
            .collect();
        // the cap drops the oldest, restored ones first
        let over_cap = (saved.len() + queued_now.len()).saturating_sub(MAX_QUEUED_EVENTS);
        self.restored = Some(saved.len().saturating_sub(over_cap));
        for queued in saved.into_iter().chain(queued_now) {
            self.push(queued);
        }
        self.unsaved = true;
    }

    /// A queue file's contents: the batch in flight, then the queue.
    fn saved_json(&self, seq: u64) -> String {
        let in_flight = self.in_flight.iter().flat_map(|f| f.events.iter());
        let events = in_flight.chain(self.events.iter()).collect();
        serde_json::to_string(&SavedQueue { seq, events }).expect("queued events serialize")
    }

    pub fn add_listener(&mut self, listener: RpcStreamSender<AnalyticsEvent>) {
        self.listeners.push(listener);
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
        let mut events = Vec::new();
        let mut size = 0;
        let mut newest = DateTime::<Utc>::MIN_UTC;
        while let Some(queued) = self.events.front() {
            let happened_at = queued.happened_at;
            if now - happened_at > MAX_EVENT_AGE {
                self.events.pop_front();
                self.unsaved = true;
                continue;
            }
            let Some(json) = queued.batch_item(user_id) else {
                warn!("dropping a damaged queued event");
                self.events.pop_front();
                self.unsaved = true;
                continue;
            };
            if json.len() > SEGMENT_EVENT_SIZE_LIMIT_BYTES {
                error!("Event too large: {}", json.len());
                self.events.pop_front();
                self.unsaved = true;
                continue;
            }
            if size + json.len() > SEGMENT_BATCH_SIZE_LIMIT_BYTES {
                break;
            }
            size += json.len();
            newest = newest.max(happened_at);
            batch.push(json);
            events.extend(self.events.pop_front());
        }
        if !batch.is_empty() {
            self.in_flight = Some(InFlight {
                batch: batch.clone(),
                events,
                attempts: 0,
                newest,
                retry_at: now,
            });
        }
        batch
    }

    fn sent(&mut self) {
        self.in_flight = None;
        self.unsaved = true;
    }

    /// Segment refused the batch: it would never get better, the next one goes out instead.
    fn send_rejected(&mut self) {
        self.in_flight = None;
        self.unsaved = true;
        self.rejections += 1;
    }

    /// The send failed: the batch goes out again after a wait that doubles each time, while any
    /// of it is still young enough to be read.
    fn send_failed(&mut self, now: DateTime<Utc>) {
        let Some(in_flight) = self.in_flight.as_mut() else {
            return;
        };
        if now - in_flight.newest > MAX_EVENT_AGE {
            warn!(
                "dropping a segment batch of {} events after {} failed sends: older than the \
                 warehouse reads",
                in_flight.batch.len(),
                in_flight.attempts + 1
            );
            self.in_flight = None;
            self.unsaved = true;
            return;
        }
        in_flight.attempts += 1;
        let doublings = (in_flight.attempts - 1).min(16);
        in_flight.retry_at = now + (RETRY_DELAY * (1 << doublings)).min(MAX_RETRY_DELAY);
    }
}

/// Reads the queue files once, at the start of the run, into the queue. Missing files restore
/// nothing. A read that keeps failing restores what the other files hold and turns saving off for
/// the run, rather than overwriting what could not be read.
fn restore_queue(
    time: Res<Time<Real>>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    mut file: ResMut<QueueFile>,
    mut read: Local<Option<Task<Vec<std::io::Result<Option<String>>>>>>,
    mut attempts: Local<u32>,
    mut retry_at: Local<Duration>,
    mut deadline: Local<Option<Duration>>,
) {
    if metrics.restored.is_some() {
        return;
    }
    let deadline = *deadline.get_or_insert(time.elapsed() + QUEUE_READ_DEADLINE);
    if read.is_none() && time.elapsed() >= *retry_at {
        *read = Some(IoTaskPool::get().spawn(async {
            let mut contents = Vec::new();
            for name in QUEUE_FILES {
                contents.push(platform::read_state_file(name).await);
            }
            contents
        }));
    }
    // a read that has answered counts even when this frame comes late
    let Some(results) = read.as_mut().and_then(|task| task.complete()) else {
        if time.elapsed() >= deadline {
            warn!("the analytics queue read did not answer, not saving it this run");
            *read = None;
            file.disabled = true;
            metrics.restore(Vec::new(), Utc::now());
        }
        return;
    };
    *read = None;
    *attempts += 1;
    let failed = results.iter().any(|result| result.is_err());
    if failed && *attempts < QUEUE_READ_ATTEMPTS {
        *retry_at = time.elapsed() + QUEUE_READ_RETRY_PAUSE;
        return;
    }
    let mut contents = Vec::new();
    for result in results {
        match result {
            Ok(Some(json)) => contents.push(json),
            Ok(None) => {}
            Err(e) => {
                warn!("can't read the analytics queue, not saving it this run: {e}");
                file.disabled = true;
            }
        }
    }
    let (seq, saved) = newest_saved_queue(&contents);
    file.seq = seq;
    metrics.restore(saved, Utc::now());
}

/// Writes the changed queue to the next queue file, once the terms are accepted (before, the
/// queue stays in memory, as nothing of a run that never accepts them is kept), one write at a
/// time and at most once a [`SAVE_INTERVAL`]. A failed write is tried again. On exit, natively, it
/// waits for that write and writes what is left.
fn save_queue(
    time: Res<Time<Real>>,
    app_config: Res<AppConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    mut file: ResMut<QueueFile>,
    mut exit: EventReader<AppExit>,
) {
    let exiting = exit.read().last().is_some();
    if let Some((seq, mut write)) = file.write.take() {
        #[cfg(not(target_arch = "wasm32"))]
        let result = if exiting {
            Some(bevy::tasks::block_on(&mut write))
        } else {
            write.complete()
        };
        #[cfg(target_arch = "wasm32")]
        let result = write.complete();
        match result {
            None => file.write = Some((seq, write)),
            Some(result) => {
                if !file.finish_write(seq, result) {
                    metrics.unsaved = true;
                }
            }
        }
    }
    if metrics.restored.is_none()
        || file.disabled
        || !metrics.unsaved
        || !app_config.terms_accepted()
    {
        return;
    }
    // the web has no last frame to rely on: there the latest write is what the next run reads
    if exiting {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (seq, name) = file.next_write();
            let json = metrics.saved_json(seq);
            metrics.unsaved = false;
            let result = bevy::tasks::block_on(platform::write_state_file(name, json.as_bytes()));
            file.finish_write(seq, result);
        }
        return;
    }
    if file.write.is_some()
        || file
            .last_write
            .is_some_and(|at| time.elapsed() - at < SAVE_INTERVAL)
    {
        return;
    }
    let (seq, name) = file.next_write();
    let json = metrics.saved_json(seq);
    metrics.unsaved = false;
    file.last_write = Some(time.elapsed());
    let write = IoTaskPool::get()
        .spawn(async move { platform::write_state_file(name, json.as_bytes()).await });
    file.write = Some((seq, write));
}

/// The queue files' state for this run.
#[derive(Resource, Default)]
struct QueueFile {
    /// The `seq` of the latest file read or written whole; the next write takes the one after.
    seq: u64,
    /// A file could not be read: none is written this run.
    disabled: bool,
    /// The write under way, with its `seq`.
    write: Option<(u64, Task<std::io::Result<()>>)>,
    /// When the latest write started, in [`Time<Real>`].
    last_write: Option<Duration>,
    /// Failed writes, pacing the log: a full disk or quota fails every one.
    failures: u32,
}

impl QueueFile {
    /// `off` once a read failed, `waiting` for the read or the terms, else `on`.
    fn saving(&self, events: &SegmentMetricsEvents, config: &AppConfig) -> &'static str {
        if self.disabled {
            "off"
        } else if events.restored.is_none() || !config.terms_accepted() {
            "waiting"
        } else {
            "on"
        }
    }

    /// The `seq` and file of the next write: always the one after the latest whole file, so a
    /// failed write is retried in the same file and never in the one holding the latest good copy.
    fn next_write(&self) -> (u64, &'static str) {
        let seq = self.seq + 1;
        (seq, QUEUE_FILES[seq as usize % QUEUE_FILES.len()])
    }

    /// Records a write's outcome; `false` when it failed and the queue is still unsaved.
    fn finish_write(&mut self, seq: u64, result: std::io::Result<()>) -> bool {
        match result {
            Ok(()) => {
                self.seq = seq;
                true
            }
            Err(e) => {
                self.failures += 1;
                if self.failures == 1 || self.failures.is_multiple_of(WRITE_FAILURES_PER_LOG) {
                    warn!(
                        "can't write the analytics queue ({} failed writes so far): {e}",
                        self.failures
                    );
                }
                false
            }
        }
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
        let mut common =
            SegmentEventCommonExplorerFields::new(session_id, version, campaign_anon_user_id);
        common.is_local_scene = boot_local;
        Self {
            user_id,
            common,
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

    pub fn update_realm(&mut self, realm: String) {
        self.common.realm = realm;
    }

    pub fn update_identity(&mut self, dcl_eth_address: String, dcl_is_guest: bool) {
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
    pub fn reset_identity(&mut self) {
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
    let due = timer.0.tick(time.delta()).just_finished();
    let now = Utc::now();
    // settled as soon as it answers, so a delivered batch leaves the saved queue at once and a
    // quit right after does not send it again next run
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
            None => *send_task = Some(t),
        }
    }
    if !due || send_task.is_some() {
        return;
    }

    // nothing leaves before the user accepted the terms, or before the queue file is read (its
    // older events go first); events keep queuing meanwhile
    if !app_config.terms_accepted() || metrics.restored.is_none() {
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
        SegmentEventCommonExplorerFields::new("s".into(), "1.0".into(), None)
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

    // After a sign-out the events are nobody's again, as before the sign-in.
    #[test]
    fn the_signed_out_wallet_is_not_on_later_events() {
        let mut config = SegmentConfig::new("user".into(), "s".into(), "1.0".into(), None, false);
        let mut metrics = SegmentMetricsEvents::default();
        config.update_identity("0xabc".into(), false);
        first_move(&mut metrics, config.common());
        config.reset_identity();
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
        config.update_identity(format!("{address:#x}"), guest_account);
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
        config.reset_identity();
        assert!(config.client_event_common(&wallet).is_none());

        let mut guest = wallet::Wallet::default();
        assert!(config.client_event_common(&guest).is_none());
        guest.finalize_as_guest();
        config.update_identity(format!("{:#x}", guest.address().unwrap()), true);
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
            .add_systems(Update, mark_local_scene);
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
        assert_eq!(resolved_environment(Some("1"), true), "dev");
        assert_eq!(resolved_environment(Some(""), true), "prod");
        assert_eq!(resolved_environment(Some("0"), true), "prod");
        assert_eq!(resolved_environment(None, true), "prod");
        assert_eq!(resolved_environment(None, false), "dev");
    }

    // Only Decentraland's production site is prod: the page's host on the web, the resolved base
    // domain natively.
    #[test]
    fn only_the_production_site_is_prod() {
        assert!(is_production_site("decentraland.org"));
        assert!(!is_production_site("play.decentraland.org"));
        assert!(!is_production_site("play.decentraland.zone"));
        assert!(!is_production_site("localhost"));
        assert!(!is_production_site("decentraland.org.example.com"));
        assert!(!is_production_site("cdn.decentraland.org"));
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

    // What a run leaves unsent, the batch in flight among it, comes back on the next run ahead of
    // what that run queued, under the same messageIds, its moment and fields kept.
    #[test]
    fn the_queue_file_brings_back_an_earlier_runs_events_first() {
        let mut common = common();
        let mut earlier = SegmentMetricsEvents::default();
        common.dcl_eth_address = "0xabc".into();
        first_move(&mut earlier, &common);
        let in_flight = earlier.next_batch("user", Utc::now());
        earlier.send_failed(Utc::now());
        first_move(&mut earlier, &common);
        let (seq, saved) = newest_saved_queue(&[earlier.saved_json(7)]);
        assert_eq!(seq, 7);
        assert_eq!(saved.len(), 2);

        let mut next = SegmentMetricsEvents::default();
        first_move(&mut next, &super::tests::common());
        assert!(next.restored.is_none());
        next.restore(saved, Utc::now());
        assert_eq!(next.restored, Some(2));
        assert!(next.unsaved);

        let batch = batch_items(&mut next, Utc::now());
        assert_eq!(batch.len(), 3);
        let first: serde_json::Value = serde_json::from_str(&in_flight[0]).unwrap();
        assert_eq!(batch[0], first);
        assert_eq!(batch[0]["userId"], "user");
        assert_eq!(batch[1]["properties"]["dcl_eth_address"], "0xabc");
        assert_eq!(batch[2]["properties"]["dcl_eth_address"], "unauthenticated");
    }

    // Restored events count against the cap like any others: the oldest go first.
    #[test]
    fn restored_events_share_the_cap() {
        let common = common();
        let mut earlier = SegmentMetricsEvents::default();
        for _ in 0..MAX_QUEUED_EVENTS {
            first_move(&mut earlier, &common);
        }
        let (_, saved) = newest_saved_queue(&[earlier.saved_json(1)]);
        let oldest_kept = saved[1].item.get().to_owned();

        let mut next = SegmentMetricsEvents::default();
        first_move(&mut next, &common);
        next.restore(saved, Utc::now());
        assert_eq!(next.events.len(), MAX_QUEUED_EVENTS);
        assert_eq!(next.events.front().unwrap().item.get(), oldest_kept);
    }

    // The newest readable file wins: one cut short mid-write leaves the one before it. A damaged
    // entry is dropped alone, and so, when it is sent, is an item that is not an object.
    #[test]
    fn the_newest_readable_queue_file_wins_and_damaged_entries_are_dropped() {
        let common = common();
        let mut metrics = SegmentMetricsEvents::default();
        first_move(&mut metrics, &common);
        let older = metrics.saved_json(1);
        first_move(&mut metrics, &common);
        let newer = metrics.saved_json(2);
        let cut = newer[..newer.len() - 5].to_owned();

        assert_eq!(
            newest_saved_queue(&[older.clone(), newer.clone()]).1.len(),
            2
        );
        let (seq, events) = newest_saved_queue(&[cut, older.clone()]);
        assert_eq!((seq, events.len()), (1, 1));
        assert_eq!(newest_saved_queue(&[]).0, 0);

        let happened_at = serde_json::to_string(&Utc::now()).unwrap();
        let damaged = format!(
            r#"{{"seq":3,"events":[{{"item":{{}}}},{{"happened_at":{happened_at},"item":[1]}},{}]}}"#,
            serde_json::to_string(&metrics.events[0]).unwrap()
        );
        let (_, events) = newest_saved_queue(&[damaged]);
        assert_eq!(events.len(), 2);
        let mut restored = SegmentMetricsEvents::default();
        restored.restore(events, Utc::now());
        assert_eq!(restored.next_batch("user", Utc::now()).len(), 1);
    }

    // A failed write is retried in the file it failed on, which a cut-short write has already
    // spoiled, never in the one that holds the latest whole queue; a whole write moves on.
    #[test]
    fn a_failed_write_is_retried_in_the_same_file() {
        let mut file = QueueFile {
            seq: 5,
            ..Default::default()
        };
        let (seq, name) = file.next_write();
        assert_eq!(seq, 6);
        assert!(!file.finish_write(seq, Err(std::io::ErrorKind::Other.into())));
        assert_eq!(file.next_write(), (6, name));
        assert_eq!(file.failures, 1);
        assert!(file.finish_write(6, Ok(())));
        assert_eq!(file.next_write().0, 7);
        assert_eq!(file.next_write().1, QUEUE_FILES[7 % QUEUE_FILES.len()]);
    }

    // Before the terms are accepted nothing is written: the queue stays unsaved in memory.
    #[test]
    fn nothing_is_saved_before_the_terms_are_accepted() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<AppConfig>()
            .init_resource::<SegmentMetricsEvents>()
            .init_resource::<QueueFile>()
            .add_event::<AppExit>()
            .add_systems(Update, save_queue);
        assert!(!app.world().resource::<AppConfig>().terms_accepted());
        let mut metrics = app.world_mut().resource_mut::<SegmentMetricsEvents>();
        metrics.restore(Vec::new(), Utc::now());
        first_move(&mut metrics, &common());
        app.update();
        let file = app.world().resource::<QueueFile>();
        assert!(file.write.is_none());
        assert_eq!(file.seq, 0);
        assert!(app.world().resource::<SegmentMetricsEvents>().unsaved);
        assert_eq!(
            file.saving(
                app.world().resource::<SegmentMetricsEvents>(),
                app.world().resource::<AppConfig>()
            ),
            "waiting"
        );
    }

    // `restored` counts what the cap kept of the earlier runs' events.
    #[test]
    fn restored_counts_what_the_cap_kept() {
        let common = common();
        let mut earlier = SegmentMetricsEvents::default();
        for _ in 0..MAX_QUEUED_EVENTS {
            first_move(&mut earlier, &common);
        }
        let (_, saved) = newest_saved_queue(&[earlier.saved_json(1)]);
        let mut next = SegmentMetricsEvents::default();
        for _ in 0..3 {
            first_move(&mut next, &common);
        }
        next.restore(saved, Utc::now());
        assert_eq!(next.restored, Some(MAX_QUEUED_EVENTS - 3));
    }

    // An earlier run's event older than the warehouse reads is not brought back.
    #[test]
    fn a_restored_event_past_the_horizon_is_dropped() {
        let common = common();
        let mut earlier = SegmentMetricsEvents::default();
        first_move(&mut earlier, &common);
        let (_, saved) = newest_saved_queue(&[earlier.saved_json(1)]);
        let mut next = SegmentMetricsEvents::default();
        next.restore(
            saved,
            Utc::now() + MAX_EVENT_AGE + chrono::Duration::seconds(1),
        );
        assert_eq!(next.restored, Some(0));
        assert!(next.events.is_empty());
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
        let spent = |q: &QueuedEvent| {
            let item: serde_json::Value = serde_json::from_str(q.item.get()).unwrap();
            item["properties"]["time_spent"].as_f64().unwrap()
        };
        assert_eq!(spent(metrics.events.front().unwrap()), 1.0);
        assert_eq!(
            spent(metrics.events.back().unwrap()),
            MAX_QUEUED_EVENTS as f64
        );
        assert!(metrics.overflow_logged);
    }
}
