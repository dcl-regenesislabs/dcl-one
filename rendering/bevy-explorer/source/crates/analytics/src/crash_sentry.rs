//! Desktop crash reports to Sentry, in a build with the `crash-reports` feature that names a DSN
//! (`BEVY_SENTRY_DSN`), for a user who accepted the terms before this run started. A panic goes out
//! from this process as an event with its stack trace. A build that also sets
//! `BEVY_SENTRY_MINIDUMPS=1` sends a native crash (a fault in V8, ffmpeg, a driver) as a minidump
//! from a reporter process, this binary run again, which [`init`] starts. Reports carry the
//! session's tags and wallet as they were when it crashed, the last log lines as breadcrumbs, and
//! the tail of the session log. Sentry groups them by their symbolicated stack.
//!
//! Sentry keeps a scope per thread, so the session is kept here for every thread, and the last log
//! lines in the crash ring (`crate::crash`); both are put on each event as it is sent, and nothing
//! is scrubbed until then. The reporter process is sent them by one background thread, so no
//! logging thread waits on its socket or pays for its scrubbing.
//!
//! The session is read from the crash snapshot (`crate::crash`) by its generation, so these
//! systems need no order with the one that refreshes it: a change reaches them a frame later at
//! most.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime},
};

use bevy::{log::tracing::Level, prelude::*, render::renderer::RenderAdapterInfo};
use bevy_console::ConsoleCommand;
use common::{structs::AppConfig, sync::MutexExt};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use perf_output::scrub::{is_credential_name, REDACTED};
use sentry::{
    integrations::minidump::MinidumpIntegration,
    protocol::{Attachment, Breadcrumb, DebugImage, Map, User, Value},
    ClientInitGuard, ClientOptions,
};

use crate::{
    crash::{recent_lines, snapshot_since, LoggedLine},
    data_definition::UNAUTHENTICATED,
    private_text::{home_dir, log_tail, private, without_home},
    segment_system::environment,
};

const DSN: Option<&str> = option_env!("BEVY_SENTRY_DSN");

/// `1` in a build that sends native crashes as minidumps. A minidump holds the process's stack
/// memory unscrubbed, so a build sends them only when this is set (see the decision record).
const MINIDUMPS: Option<&str> = option_env!("BEVY_SENTRY_MINIDUMPS");

/// The session log's path, for this process's panics and for the reporter process, which inherits
/// it.
const SESSION_LOG_ENV: &str = "DCL_EXPLORER_CRASHED_SESSION_LOG";

/// The most of the session log's tail a native crash's report attaches, from the reporter process.
const MINIDUMP_LOG_BYTES: u64 = 1024 * 1024;

/// The most of the session log's tail a panic's report attaches: it is read and scrubbed on the
/// panicking thread.
const PANIC_LOG_BYTES: u64 = 256 * 1024;

/// The breadcrumbs a report carries, newest last.
const MAX_BREADCRUMBS: usize = 100;

/// The panics a run reports: a panic the app survives (a scene's, a task's) can repeat.
const MAX_PANIC_REPORTS: u32 = 10;

/// How often the reporter process is sent the new log lines and the session's changes.
const SCOPE_INTERVAL: Duration = Duration::from_millis(250);

/// How long a report may hold up the panicking thread, or the exit, while it uploads.
const SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// The tag that holds the environment the session resolved (`segment_system::environment`); the
/// event's own environment is set from it, in the reporter process too.
const ENVIRONMENT_TAG: &str = "environment";

/// Sentry runs in this process: [`init`] started it.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// The panics reported so far.
static PANIC_REPORTS: AtomicU32 = AtomicU32::new(0);

/// The session as the reports carry it, for every thread's events.
static SESSION: Mutex<Session> = Mutex::new(Session {
    user: None,
    tags: BTreeMap::new(),
    extras: BTreeMap::new(),
});

/// The session changed since the reporter process was last sent it.
static SESSION_CHANGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Default)]
struct Session {
    user: Option<String>,
    tags: BTreeMap<&'static str, String>,
    extras: BTreeMap<&'static str, Value>,
}

/// Starts Sentry, unless the build names no DSN or `consent` is false. Call it before anything
/// only the app does: in a minidump build's reporter process it never returns, so it does not ask
/// for consent there; the app asked before it started the reporter.
///
/// Keep the guard for the whole run, and drop it before the process exits: dropping it flushes and
/// stops the client.
pub fn init(
    release: String,
    session_log: &std::path::Path,
    consent: impl FnOnce() -> bool,
) -> Option<ClientInitGuard> {
    let dsn = DSN.filter(|dsn| !dsn.is_empty())?;
    let minidumps = MINIDUMPS == Some("1");
    let reporter = MinidumpIntegration::new()
        .inherit_args(false)
        .process_name("decentra-bevy crash reporter")
        .before_capture(|scope, _minidump| {
            if let Some(tail) = session_log_tail(MINIDUMP_LOG_BYTES) {
                scope.add_attachment(tail);
            }
        });
    if !(minidumps && reporter.is_crash_reporter_process()) {
        if !consent() {
            return None;
        }
        // before the reporter starts, so it inherits it
        std::env::set_var(SESSION_LOG_ENV, session_log);
    }
    let mut options = ClientOptions::default();
    if minidumps {
        options = options.add_integration(reporter);
    }
    options.release = Some(release.into());
    // the machine's host name otherwise
    options.server_name = Some("decentra-bevy".into());
    options.shutdown_timeout = SEND_TIMEOUT;
    options.before_send = Some(std::sync::Arc::new(prepare));
    let guard = sentry::init((dsn, options));
    ACTIVE.store(guard.is_enabled(), Ordering::Relaxed);
    attach_log_to_panics();
    if minidumps && guard.is_enabled() {
        start_reporter_updates();
    }
    Some(guard)
}

/// Sentry runs in this process.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The thread that sends the reporter process its scope, every [`SCOPE_INTERVAL`]: the log lines
/// logged since, as breadcrumbs, and the session as it stands when it changed.
fn start_reporter_updates() {
    let spawned = std::thread::Builder::new()
        .name("crash reporter scope".to_owned())
        .spawn(|| {
            let mut sent = Session::default();
            let mut last_line = None;
            loop {
                std::thread::sleep(SCOPE_INTERVAL);
                let lines = recent_lines(last_line);
                if let Some(line) = lines.last() {
                    last_line = Some(line.seq);
                }
                let session = SESSION_CHANGED
                    .swap(false, Ordering::Relaxed)
                    .then(|| SESSION.lock_ignore_poison().clone());
                sentry::with_integration(|reporter: &MinidumpIntegration, _| {
                    for line in &lines {
                        reporter.add_breadcrumb(breadcrumb(line));
                    }
                    if let Some(session) = &session {
                        send_session_changes(reporter, &sent, session);
                    }
                });
                if let Some(session) = session {
                    sent = session;
                }
            }
        });
    if let Err(e) = spawned {
        // before the logger starts
        eprintln!("crash reporter scope updates did not start: {e}");
    }
}

/// Sends the reporter process what differs between the session it has and `session`.
fn send_session_changes(reporter: &MinidumpIntegration, sent: &Session, session: &Session) {
    if session.user != sent.user {
        reporter.set_user(session.user.clone().map(|id| User {
            id: Some(id),
            ..Default::default()
        }));
    }
    for (key, value) in &session.tags {
        if sent.tags.get(key) != Some(value) {
            reporter.set_tag((*key).to_owned(), Some(value.clone()));
        }
    }
    for (key, value) in &session.extras {
        if sent.extras.get(key) != Some(value) {
            reporter.set_extra((*key).to_owned(), Some(value.clone()));
        }
    }
}

/// An event as it is sent: with the session and the last log lines, its environment from the
/// session's tag (or as it resolves now), and its text made [`private`]. A panic past
/// [`MAX_PANIC_REPORTS`] is not sent. The reporter process keeps no session, so its events keep
/// what its scope was sent. The locks are only tried: a panic can start while its thread holds
/// one, and then the event goes without what it guards.
fn prepare(
    mut event: sentry::protocol::Event<'static>,
) -> Option<sentry::protocol::Event<'static>> {
    let panic = event.exception.values.iter().any(|exception| {
        exception
            .mechanism
            .as_ref()
            .is_some_and(|mechanism| mechanism.ty == "panic")
    });
    if panic && PANIC_REPORTS.fetch_add(1, Ordering::Relaxed) >= MAX_PANIC_REPORTS {
        return None;
    }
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
    let lines = recent_lines(None);
    if !lines.is_empty() {
        let skip = lines.len().saturating_sub(MAX_BREADCRUMBS);
        event.breadcrumbs.values = lines[skip..].iter().map(breadcrumb).collect();
    }
    let environment = event
        .tags
        .get(ENVIRONMENT_TAG)
        .cloned()
        .unwrap_or_else(|| environment().to_owned());
    event.environment = Some(environment.into());
    make_private(&mut event);
    Some(event)
}

/// Every text of an event that a session or a log line can put credentials or the user's name in.
fn make_private(event: &mut sentry::protocol::Event<'static>) {
    if let Some(message) = &mut event.message {
        *message = private(message);
    }
    if let Some(entry) = &mut event.logentry {
        entry.message = private(&entry.message);
    }
    for exception in &mut event.exception.values {
        if let Some(value) = &mut exception.value {
            *value = private(value);
        }
    }
    for value in event.tags.values_mut() {
        *value = private(value);
    }
    for value in event.extra.values_mut() {
        if let Value::String(text) = value {
            *text = private(text);
        }
    }
    // module paths, which hold the user's name; symbolication matches by debug id
    if let Some(home) = home_dir() {
        for image in &mut event.debug_meta.to_mut().images {
            match image {
                DebugImage::Symbolic(image) => {
                    image.name = without_home(&image.name, home);
                    if let Some(file) = &mut image.debug_file {
                        *file = without_home(file, home);
                    }
                }
                DebugImage::Apple(image) => image.name = without_home(&image.name, home),
                _ => {}
            }
        }
    }
}

/// A panic's report attaches the session log's tail as it stands when the panic starts, while the
/// run still reports panics. The hook runs before Sentry's, which it wraps, and clears the
/// attachment after: a caught panic must not leave it on the scope for the next report.
fn attach_log_to_panics() {
    let next = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if PANIC_REPORTS.load(Ordering::Relaxed) < MAX_PANIC_REPORTS {
            if let Some(tail) = session_log_tail(PANIC_LOG_BYTES) {
                sentry::configure_scope(|scope| scope.add_attachment(tail));
            }
        }
        next(info);
        sentry::configure_scope(|scope| scope.clear_attachments());
    }));
}

/// The session log's whole lines in its last `bytes`, made private, as an attachment.
fn session_log_tail(bytes: u64) -> Option<Attachment> {
    let log = PathBuf::from(std::env::var_os(SESSION_LOG_ENV)?);
    Some(Attachment {
        buffer: log_tail(&log, bytes)?.into_bytes(),
        filename: "session.log".to_owned(),
        content_type: Some("text/plain".to_owned()),
        ..Default::default()
    })
}

/// A log line as a breadcrumb, made private: a field named as a credential redacted whole, any
/// other text where it names one.
fn breadcrumb(line: &LoggedLine) -> Breadcrumb {
    let level = match line.level {
        Level::ERROR => sentry::Level::Error,
        Level::WARN => sentry::Level::Warning,
        _ => sentry::Level::Info,
    };
    let mut data = Map::new();
    for (name, value) in &line.fields {
        let value = if is_credential_name(name) {
            REDACTED.to_owned()
        } else {
            private(value)
        };
        data.insert((*name).to_owned(), Value::String(value));
    }
    Breadcrumb {
        timestamp: SystemTime::from(line.at),
        ty: "log".to_owned(),
        category: Some(private(&line.category)),
        level,
        message: Some(private(&line.message)),
        data,
        ..Default::default()
    }
}

/// Sets the session's tags (and the user, `None` to keep it) for every thread's reports and the
/// reporter's.
fn stamp(
    user: Option<Option<String>>,
    tags: Vec<(&'static str, String)>,
    extras: Vec<(&'static str, Value)>,
) {
    let mut session = SESSION.lock_ignore_poison();
    if let Some(user) = user {
        session.user = user;
    }
    session.tags.extend(tags);
    session.extras.extend(extras);
    SESSION_CHANGED.store(true, Ordering::Relaxed);
}

/// Stamps the reports with the session from the crash snapshot when it changes: the wallet (none
/// before a sign-in), realm, parcel, session id and environment, the feature flags and changed
/// settings.
fn stamp_session(mut seen: Local<u64>) {
    let Some((generation, snapshot)) = snapshot_since(*seen) else {
        return;
    };
    *seen = generation;
    let common = &snapshot.common;
    let user = (common.dcl_eth_address != UNAUTHENTICATED).then(|| common.dcl_eth_address.clone());
    let mut extras = vec![("settings_changed", Value::Object(snapshot.settings))];
    if let Some((flags, overridden)) = snapshot.feature_flags {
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

/// The GPU the session renders with, once the renderer knows it.
fn stamp_gpu(adapter: Res<RenderAdapterInfo>) {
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

/// The session on Sentry's reports while Sentry runs, and the commands to check them.
pub(crate) struct CrashReportingPlugin;

impl Plugin for CrashReportingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                stamp_session.run_if(active),
                stamp_gpu
                    .run_if(active)
                    .run_if(resource_added::<RenderAdapterInfo>),
            ),
        )
        .add_console_command::<CrashReportingDebug, _>(crash_reporting_debug)
        .add_preview_console_command::<DebugCrash, _>(debug_crash)
        .add_preview_debug_inputs(DebugSection {
            title: "Crash reporting",
            query: "/debug_crash_reporting",
            fields: &[
                ("Service", "service"),
                ("Reporting this run", "active"),
                ("Minidumps", "minidumps"),
                ("Terms accepted", "termsAccepted"),
            ],
            actions: &[
                ("Panic", "/debug_crash panic"),
                ("Native crash", "/debug_crash native"),
            ],
            inputs: &[],
        });
    }
}

/// Crash reporting's state.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_crash_reporting")]
struct CrashReportingDebug;

fn crash_reporting_debug(mut cmd: ConsoleCommand<CrashReportingDebug>, config: Res<AppConfig>) {
    let Some(Ok(_)) = cmd.take() else { return };
    let service = match DSN.filter(|dsn| !dsn.is_empty()) {
        Some(_) => "Sentry",
        None => "None in this build",
    };
    let state = serde_json::json!({
        "service": service,
        "active": active(),
        "minidumps": active() && MINIDUMPS == Some("1"),
        "termsAccepted": config.terms_accepted(),
    });
    cmd.reply_ok(state.to_string());
}

/// A crash to check a report against, in a preview run only: a Rust panic, or a native crash (a
/// stack overflow, which faults past Rust's own handling into the minidump reporter).
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_crash")]
struct DebugCrash {
    #[arg(value_parser = ["panic", "native"])]
    crash: String,
}

fn debug_crash(mut cmd: ConsoleCommand<DebugCrash>) {
    let Some(Ok(args)) = cmd.take() else { return };
    if args.crash == "panic" {
        panic!("/debug_crash panic");
    }
    let depth = overflow_stack(std::hint::black_box(1));
    cmd.reply_failed(format!("the stack held {depth} frames"));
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
        let crumb = breadcrumb(&LoggedLine {
            seq: 0,
            level: Level::WARN,
            category: "comms".to_owned(),
            message: r#"login {"privateKey":"0xabc"}"#.to_owned(),
            fields: vec![
                ("privateKey", "\"0xabc\"".to_owned()),
                ("refresh_token", "{ r: 1 }".to_owned()),
                ("realm", "\"main\"".to_owned()),
            ],
            at: chrono::Utc::now(),
        });
        assert!(!crumb.message.as_deref().unwrap().contains("0xabc"));
        assert_eq!(crumb.data["privateKey"], REDACTED);
        assert_eq!(crumb.data["refresh_token"], REDACTED);
        assert_eq!(crumb.data["realm"], "\"main\"");
        assert_eq!(crumb.level, sentry::Level::Warning);
    }

    // An event is sent with the session every thread shares and its environment tag, and its
    // panic text and tags lose their credentials; panics past the cap are not sent.
    #[test]
    fn an_event_carries_the_shared_session_and_loses_its_credentials() {
        stamp(
            Some(Some("0xwallet".to_owned())),
            vec![
                ("realm", "https://user:pass@realm.example/".to_owned()),
                (ENVIRONMENT_TAG, "dev".to_owned()),
            ],
            Vec::new(),
        );
        let panic = || sentry::protocol::Event {
            exception: vec![sentry::protocol::Exception {
                value: Some(r#"panicked at {"signature":"0xsig"}"#.to_owned()),
                mechanism: Some(sentry::protocol::Mechanism {
                    ty: "panic".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let event = std::thread::spawn(move || prepare(panic()))
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(event.user.unwrap().id.as_deref(), Some("0xwallet"));
        assert_eq!(event.tags["realm"], "https://REDACTED@realm.example/");
        assert_eq!(event.environment.as_deref(), Some("dev"));
        assert!(!event.exception.values[0]
            .value
            .as_deref()
            .unwrap()
            .contains("0xsig"));
        let sent = (1..MAX_PANIC_REPORTS + 5)
            .filter(|_| prepare(panic()).is_some())
            .count();
        assert_eq!(sent as u32, MAX_PANIC_REPORTS - 1);
    }
}
