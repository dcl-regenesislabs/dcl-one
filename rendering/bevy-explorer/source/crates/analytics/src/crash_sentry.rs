//! Desktop crash reports. The run's crash marker holds the session as it is now, for the next
//! run's Segment report (`system_ui::crash_report`). In a build that names a DSN
//! (`BEVY_SENTRY_DSN`), for a user who accepted the terms before this run started, crashes also go
//! to Sentry: a panic from this process as an event with its stack trace, a native crash (a fault
//! in V8, ffmpeg, a driver) as a minidump from a reporter process, this binary run again, which
//! [`init`] starts. Both carry the session's tags and wallet as they were when it crashed, the last
//! log lines as breadcrumbs, and the tail of the session log as an attachment. Sentry groups them
//! by their symbolicated stack.
//!
//! Sentry keeps a scope per thread, so the session and the breadcrumbs are kept here, for every
//! thread, and put on each event as it is sent; the reporter process is sent them as they change.

use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use bevy::{
    log::{
        tracing::{
            field::{Field, Visit},
            Event, Level, Subscriber,
        },
        tracing_subscriber::{layer::Context, Layer},
    },
    prelude::*,
    render::renderer::RenderAdapterInfo,
    tasks::IoTaskPool,
};
use bevy_console::ConsoleCommand;
use common::{
    feature_flags::{FeatureFlags, FlagsSource},
    structs::AppConfig,
    sync::MutexExt,
};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use perf_output::scrub::{credentials, is_credential_name, REDACTED};
use sentry::{
    integrations::minidump::MinidumpIntegration,
    protocol::{Attachment, Breadcrumb, Map, User, Value},
    ClientInitGuard, ClientOptions,
};
use system_bridge::settings::Settings;

use crate::{
    data_definition::{SegmentEventCommonExplorerFields, UNAUTHENTICATED},
    segment_system::{environment, SegmentConfig},
    settings_snapshot::snapshot,
};

const DSN: Option<&str> = option_env!("BEVY_SENTRY_DSN");

/// The session log's path, for this process's panics and for the reporter process, which inherits
/// it.
const SESSION_LOG_ENV: &str = "DCL_EXPLORER_CRASHED_SESSION_LOG";

/// The most of the session log's tail a report attaches.
const LOG_TAIL_BYTES: u64 = 1024 * 1024;

/// The breadcrumbs a report carries, newest last.
const MAX_BREADCRUMBS: usize = 100;

/// The tag that holds the environment the session resolved (`segment_system::environment`); the
/// event's own environment is set from it, in the reporter process too.
const ENVIRONMENT_TAG: &str = "environment";

/// Sentry runs in this process: [`init`] started it.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// The session as the reports carry it, for every thread's events.
static SESSION: Mutex<Session> = Mutex::new(Session {
    user: None,
    tags: BTreeMap::new(),
    extras: BTreeMap::new(),
});

/// The last log lines, for every thread's events.
static BREADCRUMBS: Mutex<VecDeque<Breadcrumb>> = Mutex::new(VecDeque::new());

struct Session {
    user: Option<String>,
    tags: BTreeMap<&'static str, String>,
    extras: BTreeMap<&'static str, Value>,
}

/// Starts Sentry, unless the build names no DSN or `consent` is false. Call it before anything
/// only the app does: in the reporter process it never returns, so it does not ask for consent
/// there; the app asked before it started the reporter.
///
/// Keep the guard for the whole run: dropping it flushes and stops the client.
pub fn init(
    release: String,
    session_log: &Path,
    consent: impl FnOnce() -> bool,
) -> Option<ClientInitGuard> {
    let dsn = DSN.filter(|dsn| !dsn.is_empty())?;
    let reporter = MinidumpIntegration::new()
        .inherit_args(false)
        .process_name("decentra-bevy crash reporter")
        .before_capture(|scope, _minidump| {
            if let Some(tail) = session_log_tail() {
                scope.add_attachment(tail);
            }
        });
    if !reporter.is_crash_reporter_process() {
        if !consent() {
            return None;
        }
        // before the reporter starts, so it inherits it
        std::env::set_var(SESSION_LOG_ENV, session_log);
    }
    let mut options = ClientOptions::default().add_integration(reporter);
    options.release = Some(release.into());
    // until the session's tag says, after the arguments are parsed (`prepare`)
    options.environment = Some(environment().into());
    // the machine's host name otherwise
    options.server_name = Some("decentra-bevy".into());
    options.before_send = Some(std::sync::Arc::new(|event| Some(prepare(event))));
    let guard = sentry::init((dsn, options));
    ACTIVE.store(guard.is_enabled(), Ordering::Relaxed);
    attach_log_to_panics();
    Some(guard)
}

/// Sentry runs in this process.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// An event as it is sent: with the session and the breadcrumbs this process keeps, its
/// environment from the session's tag, and its text scrubbed of credentials. The reporter process
/// keeps none, so its events keep what its scope was sent. The locks are only tried: a panic can
/// start while its thread holds one.
fn prepare(mut event: sentry::protocol::Event<'static>) -> sentry::protocol::Event<'static> {
    if let Some(session) = SESSION.try_lock_ignore_poison() {
        if let Some(user) = &session.user {
            event.user = Some(User {
                id: Some(user.clone()),
                ..Default::default()
            });
        }
        for (key, value) in &session.tags {
            event.tags.insert((*key).to_owned(), value.clone());
        }
        for (key, value) in &session.extras {
            event.extra.insert((*key).to_owned(), value.clone());
        }
    }
    if let Some(crumbs) = BREADCRUMBS.try_lock_ignore_poison() {
        if !crumbs.is_empty() {
            event.breadcrumbs.values = crumbs.iter().cloned().collect();
        }
    }
    if let Some(environment) = event.tags.get(ENVIRONMENT_TAG) {
        event.environment = Some(environment.clone().into());
    }
    if let Some(message) = &mut event.message {
        *message = credentials(message).into_owned();
    }
    if let Some(entry) = &mut event.logentry {
        entry.message = credentials(&entry.message).into_owned();
    }
    for exception in &mut event.exception.values {
        if let Some(value) = &mut exception.value {
            *value = credentials(value).into_owned();
        }
    }
    event
}

/// A panic's report attaches the session log's tail as it stands when the panic starts. The hook
/// runs before Sentry's, which it wraps, and clears the attachment after: a caught panic must not
/// leave it on the scope for the next report.
fn attach_log_to_panics() {
    let next = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(tail) = session_log_tail() {
            sentry::configure_scope(|scope| scope.add_attachment(tail));
        }
        next(info);
        sentry::configure_scope(|scope| scope.clear_attachments());
    }));
}

/// The last [`LOG_TAIL_BYTES`] of the session log, with the credentials `credentials` knows
/// removed and the home folder written `~`.
fn session_log_tail() -> Option<Attachment> {
    let log = PathBuf::from(std::env::var_os(SESSION_LOG_ENV)?);
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL_BYTES)))
        .ok()?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer).ok()?;
    let text = String::from_utf8_lossy(&buffer);
    let text = credentials(&text);
    // the user's name, in every path under their home folder
    let text = match home_dir() {
        Some(home) if !home.is_empty() => text.replace(&home, "~"),
        _ => text.into_owned(),
    };
    Some(Attachment {
        buffer: text.into_bytes(),
        filename: "session.log".to_owned(),
        content_type: Some("text/plain".to_owned()),
        ..Default::default()
    })
}

fn home_dir() -> Option<String> {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok()
}

/// Every log line at info and above as a breadcrumb, credentials removed, kept for every thread's
/// reports and sent to the reporter process. Lines below info are not kept.
pub struct BreadcrumbLayer;

impl<S: Subscriber> Layer<S> for BreadcrumbLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        let level = match *metadata.level() {
            Level::ERROR => sentry::Level::Error,
            Level::WARN => sentry::Level::Warning,
            Level::INFO => sentry::Level::Info,
            _ => return,
        };
        let mut fields = CrumbFields::default();
        event.record(&mut fields);
        let mut crumb = Breadcrumb {
            ty: "log".to_owned(),
            category: Some(
                fields
                    .log_target
                    .unwrap_or_else(|| metadata.target().to_owned()),
            ),
            level,
            message: Some(fields.message),
            data: fields.data,
            ..Default::default()
        };
        scrub(&mut crumb);
        sentry::with_integration(|reporter: &MinidumpIntegration, _| {
            reporter.add_breadcrumb(crumb.clone())
        });
        let mut crumbs = BREADCRUMBS.lock_ignore_poison();
        if crumbs.len() == MAX_BREADCRUMBS {
            crumbs.pop_front();
        }
        crumbs.push_back(crumb);
    }
}

/// An event's message, its `log` bridge target and its other fields by name.
#[derive(Default)]
struct CrumbFields {
    message: String,
    log_target: Option<String>,
    data: Map<String, Value>,
}

impl Visit for CrumbFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message.push_str(value),
            "log.target" => self.log_target = Some(value.to_owned()),
            name if name.starts_with("log.") => {}
            name => {
                self.data
                    .insert(name.to_owned(), Value::String(value.to_owned()));
            }
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.message.push_str(&format!("{value:?}")),
            name if name.starts_with("log.") => {}
            name => {
                self.data
                    .insert(name.to_owned(), Value::String(format!("{value:?}")));
            }
        }
    }
}

/// A breadcrumb with its credentials removed: a field named as a credential whole, any other
/// text where it names one.
fn scrub(crumb: &mut Breadcrumb) {
    if let Some(message) = &mut crumb.message {
        *message = credentials(message).into_owned();
    }
    for (name, value) in crumb.data.iter_mut() {
        if is_credential_name(name) {
            *value = Value::String(REDACTED.to_owned());
        } else if let Value::String(text) = value {
            *text = credentials(text).into_owned();
        }
    }
}

/// Sets the session's tags (and the user, `None` to keep it) for every thread's reports and the
/// reporter's; only what changed is sent.
fn stamp(
    user: Option<Option<String>>,
    tags: Vec<(&'static str, String)>,
    extras: Vec<(&'static str, Value)>,
) {
    let mut session = SESSION.lock_ignore_poison();
    let user = user.filter(|user| *user != session.user);
    let tags: Vec<_> = tags
        .into_iter()
        .filter(|(key, value)| session.tags.get(key) != Some(value))
        .collect();
    let extras: Vec<_> = extras
        .into_iter()
        .filter(|(key, value)| session.extras.get(key) != Some(value))
        .collect();
    sentry::with_integration(|reporter: &MinidumpIntegration, _| {
        if let Some(user) = &user {
            reporter.set_user(user.clone().map(|id| User {
                id: Some(id),
                ..Default::default()
            }));
        }
        for (key, value) in &tags {
            reporter.set_tag((*key).to_owned(), Some(value.clone()));
        }
        for (key, value) in &extras {
            reporter.set_extra((*key).to_owned(), Some(value.clone()));
        }
    });
    if let Some(user) = user {
        session.user = user;
    }
    session.tags.extend(tags);
    session.extras.extend(extras);
}

/// The session's wallet (none before a sign-in), realm, parcel, session id and environment, its
/// feature flags and changed settings.
fn stamp_session(
    common: &SegmentEventCommonExplorerFields,
    feature_flags: Option<(String, String)>,
    settings: serde_json::Map<String, serde_json::Value>,
) {
    let user = (common.dcl_eth_address != UNAUTHENTICATED).then(|| common.dcl_eth_address.clone());
    let mut extras = vec![("settings_changed", Value::Object(settings))];
    if let Some((flags, overridden)) = feature_flags {
        extras.push(("feature_flags", Value::String(flags)));
        extras.push(("feature_flags_override", Value::String(overridden)));
    }
    stamp(
        Some(user),
        vec![
            ("session_id", common.session_id.clone()),
            ("realm", common.realm.clone()),
            ("position", common.position.clone()),
            ("is_guest", common.dcl_is_guest.to_string()),
            ("renderer_type", common.dcl_renderer_type.clone()),
            ("local_scene", common.is_local_scene.to_string()),
            (ENVIRONMENT_TAG, environment().to_owned()),
        ],
        extras,
    );
}

/// This run's crash marker, while it may be written: [`close_session_marker`] ends that.
struct Marker {
    path: Option<PathBuf>,
    /// the newest write that reached the file; an older one finishing late is dropped
    written: u64,
}

static MARKER: Mutex<Marker> = Mutex::new(Marker {
    path: None,
    written: 0,
});

/// Names this run's crash marker, which [`CrashReportingPlugin`] keeps stamped with the session.
pub fn set_session_marker(marker: PathBuf) {
    MARKER.lock_ignore_poison().path = Some(marker);
}

/// Removes this run's crash marker on a graceful exit; a write still in flight finds it closed.
pub fn close_session_marker() {
    let mut marker = MARKER.lock_ignore_poison();
    if let Some(path) = marker.path.take() {
        let _ = std::fs::remove_file(path);
    }
}

/// Stamps the reports and the crash marker with the session when it changes. The marker holds the
/// session's common fields as JSON; it is written off the frame, the newest write last.
fn stamp_crashed_session(
    config: Res<SegmentConfig>,
    flags: Res<FeatureFlags>,
    settings: Res<Settings>,
    mut marked: Local<(String, u64)>,
) {
    if !config.is_changed() && !flags.is_changed() && !settings.is_changed() {
        return;
    }
    if active() {
        stamp_session(
            config.common(),
            (flags.source() != FlagsSource::Pending)
                .then(|| (flags.report(), flags.overrides_report())),
            snapshot(&settings),
        );
    }
    let Ok(json) = serde_json::to_string(config.common()) else {
        return;
    };
    if marked.0 == json {
        return;
    }
    marked.1 += 1;
    let write = marked.1;
    marked.0 = json.clone();
    IoTaskPool::get()
        .spawn(async move {
            let mut marker = MARKER.lock_ignore_poison();
            if write <= marker.written {
                return;
            }
            let Some(path) = &marker.path else {
                return;
            };
            // written whole beside it and renamed over it: a crash mid-write keeps the last stamp
            let staged = path.with_extension("touch.tmp");
            if let Err(e) =
                std::fs::write(&staged, json).and_then(|()| std::fs::rename(&staged, path))
            {
                warn!("failed to stamp the crash marker {}: {e}", path.display());
            }
            marker.written = write;
        })
        .detach();
}

/// The GPU the session renders with, once the renderer knows it.
fn stamp_gpu(adapter: Res<RenderAdapterInfo>) {
    if !active() {
        return;
    }
    stamp(
        None,
        vec![
            ("gpu", adapter.name.clone()),
            ("gpu_backend", format!("{:?}", adapter.backend)),
            (
                "gpu_driver",
                format!("{} {}", adapter.driver, adapter.driver_info),
            ),
        ],
        Vec::new(),
    );
}

pub(crate) struct CrashReportingPlugin;

impl Plugin for CrashReportingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                stamp_crashed_session,
                stamp_gpu.run_if(resource_added::<RenderAdapterInfo>),
            ),
        )
        .add_console_command::<CrashReportingDebug, _>(crash_reporting_debug)
        .add_debug_section(DebugSection {
            title: "Crash reporting",
            query: "/debug_crash_reporting",
            fields: &[
                ("Service", "service"),
                ("Reporting this run", "active"),
                ("Terms accepted", "termsAccepted"),
            ],
            actions: &[
                ("Panic", "/debug_crash_reporting panic"),
                ("Native crash", "/debug_crash_reporting native"),
            ],
            inputs: &[],
        });
    }
}

/// Crash reporting's state, or a crash to check a report against: a Rust panic, or a native crash
/// (a stack overflow, which faults past Rust's own handling into the minidump reporter).
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_crash_reporting")]
struct CrashReportingDebug {
    #[arg(value_parser = ["panic", "native"])]
    crash: Option<String>,
}

fn crash_reporting_debug(mut cmd: ConsoleCommand<CrashReportingDebug>, config: Res<AppConfig>) {
    let Some(Ok(args)) = cmd.take() else { return };
    match args.crash.as_deref() {
        Some("panic") => panic!("/debug_crash_reporting panic"),
        Some(_) => {
            let depth = overflow_stack(std::hint::black_box(1));
            cmd.reply_failed(format!("the stack held {depth} frames"));
        }
        None => {
            let service = match DSN.filter(|dsn| !dsn.is_empty()) {
                Some(_) => "Sentry",
                None => "None in this build",
            };
            let state = serde_json::json!({
                "service": service,
                "active": active(),
                "termsAccepted": config.terms_accepted(),
            });
            cmd.reply_ok(state.to_string());
        }
    }
}

/// Recurses until the stack overflows; a frame holds a page so the guard page is reached quickly.
fn overflow_stack(depth: u64) -> u64 {
    let frame = std::hint::black_box([depth as u8; 4096]);
    if std::hint::black_box(depth) == 0 {
        return u64::from(frame[0]);
    }
    overflow_stack(depth + 1) + u64::from(frame[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    // A field named as a credential is redacted whole, whatever its value looks like; other text
    // keeps its shape with the values it names redacted.
    #[test]
    fn a_breadcrumb_loses_its_credentials() {
        let mut crumb = Breadcrumb {
            message: Some(r#"login {"privateKey":"0xabc"}"#.to_owned()),
            ..Default::default()
        };
        crumb
            .data
            .insert("privateKey".to_owned(), Value::String("0xabc".to_owned()));
        crumb
            .data
            .insert("signature".to_owned(), serde_json::json!({ "r": "0x1" }));
        crumb
            .data
            .insert("realm".to_owned(), Value::String("main".to_owned()));
        scrub(&mut crumb);
        assert!(!crumb.message.as_deref().unwrap().contains("0xabc"));
        assert_eq!(crumb.data["privateKey"], REDACTED);
        assert_eq!(crumb.data["signature"], REDACTED);
        assert_eq!(crumb.data["realm"], "main");
    }

    // An event is sent with the session every thread shares and its environment tag, and its
    // panic text loses its credentials.
    #[test]
    fn an_event_carries_the_shared_session_and_loses_its_credentials() {
        stamp(
            Some(Some("0xwallet".to_owned())),
            vec![
                ("realm", "main".to_owned()),
                (ENVIRONMENT_TAG, "dev".to_owned()),
            ],
            Vec::new(),
        );
        let event = std::thread::spawn(|| {
            prepare(sentry::protocol::Event {
                exception: vec![sentry::protocol::Exception {
                    value: Some(r#"panicked at {"signature":"0xsig"}"#.to_owned()),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            })
        })
        .join()
        .unwrap();
        assert_eq!(event.user.unwrap().id.as_deref(), Some("0xwallet"));
        assert_eq!(event.tags["realm"], "main");
        assert_eq!(event.environment.as_deref(), Some("dev"));
        assert!(!event.exception.values[0]
            .value
            .as_deref()
            .unwrap()
            .contains("0xsig"));
    }
}
