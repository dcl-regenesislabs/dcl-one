//! Desktop crash reports to Sentry, in a build that names a DSN (`BEVY_SENTRY_DSN`), for a user who
//! accepted the terms before this run started. A panic goes out from this process as an event with
//! its stack trace. A build that also sets `BEVY_SENTRY_MINIDUMPS=1` sends a native crash (a fault
//! in V8, ffmpeg, a driver) as a minidump from a reporter process, this binary run again, which
//! [`init`] starts. Reports carry the session's tags and wallet as they were when it crashed, the
//! last log lines as breadcrumbs, and the tail of the session log. Sentry groups them by their
//! symbolicated stack.
//!
//! Sentry keeps a scope per thread, so the session and the breadcrumbs are kept here, for every
//! thread, and put on each event as it is sent. The reporter process is sent them by one
//! background thread, so no logging thread waits on its socket.
//!
//! The session is read from the crash snapshot (`crate::crash`) by its generation, so these
//! systems need no order with the one that refreshes it: a change reaches them a frame later at
//! most.

use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{sync_channel, RecvTimeoutError, SyncSender},
        Mutex, OnceLock,
    },
    time::Duration,
};

use bevy::{
    log::{
        tracing::{Event, Level, Subscriber},
        tracing_subscriber::{layer::Context, Layer},
    },
    prelude::*,
    render::renderer::RenderAdapterInfo,
};
use bevy_console::ConsoleCommand;
use common::{structs::AppConfig, sync::MutexExt};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use perf_output::{
    layer::event_text,
    scrub::{credentials, is_credential_name, REDACTED},
};
use sentry::{
    integrations::minidump::MinidumpIntegration,
    protocol::{Attachment, Breadcrumb, DebugImage, Map, User, Value},
    ClientInitGuard, ClientOptions,
};

use crate::{
    crash::snapshot_since, crash_marker::stamp_marker, data_definition::UNAUTHENTICATED,
    segment_system::environment,
};

const DSN: Option<&str> = option_env!("BEVY_SENTRY_DSN");

/// `1` in a build that sends native crashes as minidumps. A minidump holds the process's stack
/// memory unscrubbed, so a build sends them only when this is set (see the decision record).
const MINIDUMPS: Option<&str> = option_env!("BEVY_SENTRY_MINIDUMPS");

/// The session log's path, for this process's panics and for the reporter process, which inherits
/// it.
const SESSION_LOG_ENV: &str = "DCL_EXPLORER_CRASHED_SESSION_LOG";

/// The most of the session log's tail a report attaches.
const LOG_TAIL_BYTES: u64 = 1024 * 1024;

/// The breadcrumbs a report carries, newest last.
const MAX_BREADCRUMBS: usize = 100;

/// The panics a run reports: a panic the app survives (a scene's, a task's) can repeat.
const MAX_PANIC_REPORTS: u32 = 10;

/// The breadcrumbs waiting for the reporter process; more are dropped rather than waited for.
const REPORTER_QUEUE: usize = 1024;

/// How soon a change to the session reaches the reporter process when no breadcrumb wakes its
/// thread.
const SCOPE_INTERVAL: Duration = Duration::from_millis(250);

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

/// The last log lines, for every thread's events.
static BREADCRUMBS: Mutex<VecDeque<Breadcrumb>> = Mutex::new(VecDeque::new());

/// The queue of breadcrumbs to the thread that sends the reporter process its scope; set while it
/// runs.
static REPORTER: OnceLock<SyncSender<Breadcrumb>> = OnceLock::new();

/// The session changed since the reporter process was last sent it.
static SESSION_CHANGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Default)]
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
    session_log: &std::path::Path,
    consent: impl FnOnce() -> bool,
) -> Option<ClientInitGuard> {
    let dsn = DSN.filter(|dsn| !dsn.is_empty())?;
    let minidumps = MINIDUMPS == Some("1");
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
    let mut options = ClientOptions::default();
    if minidumps {
        options = options.add_integration(reporter);
    }
    options.release = Some(release.into());
    // until the session's tag says, after the arguments are parsed (`prepare`)
    options.environment = Some(environment().into());
    // the machine's host name otherwise
    options.server_name = Some("decentra-bevy".into());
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

/// The thread that sends the reporter process its scope: the breadcrumbs in the order they were
/// queued, and the session as it stands whenever it changed, so a session change is never lost to
/// a full queue.
fn start_reporter_updates() {
    let (sender, crumbs) = sync_channel(REPORTER_QUEUE);
    if REPORTER.set(sender).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("crash reporter scope".to_owned())
        .spawn(move || {
            let mut sent = Session::default();
            loop {
                match crumbs.recv_timeout(SCOPE_INTERVAL) {
                    Ok(crumb) => sentry::with_integration(|reporter: &MinidumpIntegration, _| {
                        reporter.add_breadcrumb(crumb)
                    }),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if SESSION_CHANGED.swap(false, Ordering::Relaxed) {
                    let session = SESSION.lock_ignore_poison().clone();
                    send_session_changes(&sent, &session);
                    sent = session;
                }
            }
        });
    if let Err(e) = spawned {
        warn!("crash reporter scope updates did not start: {e}");
    }
}

/// Sends the reporter process what differs between the session it has and `session`.
fn send_session_changes(sent: &Session, session: &Session) {
    sentry::with_integration(|reporter: &MinidumpIntegration, _| {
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
    });
}

/// An event as it is sent: with the session and the breadcrumbs this process keeps, its
/// environment from the session's tag, and its text made [`private`]. A panic past
/// [`MAX_PANIC_REPORTS`] is not sent. The reporter process keeps no session, so its events keep
/// what its scope was sent. The locks are only tried: a panic can start while its thread holds
/// one.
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
    if let Some(crumbs) = BREADCRUMBS.try_lock_ignore_poison() {
        if !crumbs.is_empty() {
            event.breadcrumbs.values = crumbs.iter().cloned().collect();
        }
    }
    if let Some(environment) = event.tags.get(ENVIRONMENT_TAG) {
        event.environment = Some(environment.clone().into());
    }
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
    // module paths, which hold the user's name; symbolication matches by debug id
    if let Some(home) = home_dir() {
        for image in &mut event.debug_meta.to_mut().images {
            match image {
                DebugImage::Symbolic(image) => {
                    image.name = without_home(&image.name, &home);
                    if let Some(file) = &mut image.debug_file {
                        *file = without_home(file, &home);
                    }
                }
                DebugImage::Apple(image) => image.name = without_home(&image.name, &home),
                _ => {}
            }
        }
    }
    Some(event)
}

/// `text` as a report may carry it: the credentials `credentials` knows replaced, and the user's
/// home folder written `~`.
fn private(text: &str) -> String {
    let text = credentials(text);
    match home_dir() {
        Some(home) => without_home(&text, &home),
        None => text.into_owned(),
    }
}

/// The user's home folder, when it is long enough to name only itself.
fn home_dir() -> Option<String> {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok()
        .filter(|home| home.trim_end_matches(['/', '\\']).len() >= 4)
}

/// `text` with `home` written `~`, as written and as `Debug` escapes a Windows path, in any case
/// on Windows.
fn without_home(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    let mut text = text.to_owned();
    for form in [home.to_owned(), home.replace('\\', "\\\\")] {
        text = replace_path(&text, &form, cfg!(windows));
    }
    text
}

fn replace_path(text: &str, path: &str, any_case: bool) -> String {
    if !any_case {
        return text.replace(path, "~");
    }
    // ASCII lowering keeps every byte offset of `text`
    let lowered = text.to_ascii_lowercase();
    let path = path.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, _) in lowered.match_indices(&path) {
        if at < copied {
            continue;
        }
        out.push_str(&text[copied..at]);
        out.push('~');
        copied = at + path.len();
    }
    out.push_str(&text[copied..]);
    out
}

/// A panic's report attaches the session log's tail as it stands when the panic starts, while the
/// run still reports panics. The hook runs before Sentry's, which it wraps, and clears the
/// attachment after: a caught panic must not leave it on the scope for the next report.
fn attach_log_to_panics() {
    let next = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if PANIC_REPORTS.load(Ordering::Relaxed) < MAX_PANIC_REPORTS {
            if let Some(tail) = session_log_tail() {
                sentry::configure_scope(|scope| scope.add_attachment(tail));
            }
        }
        next(info);
        sentry::configure_scope(|scope| scope.clear_attachments());
    }));
}

/// The whole lines in the last [`LOG_TAIL_BYTES`] of the session log, each made [`private`]: a
/// line cut at the start could hide a credential's name from the scrubber.
fn session_log_tail() -> Option<Attachment> {
    let log = PathBuf::from(std::env::var_os(SESSION_LOG_ENV)?);
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer).ok()?;
    if start > 0 {
        let first_line_end = buffer
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buffer.len(), |at| at + 1);
        buffer.drain(..first_line_end);
    }
    let mut text = String::with_capacity(buffer.len());
    for line in String::from_utf8_lossy(&buffer).lines() {
        text.push_str(&private(line));
        text.push('\n');
    }
    Some(Attachment {
        buffer: text.into_bytes(),
        filename: "session.log".to_owned(),
        content_type: Some("text/plain".to_owned()),
        ..Default::default()
    })
}

/// Every log line at info and above as a breadcrumb, made private, kept for every thread's reports
/// and queued for the reporter process. Lines below info are not kept.
pub struct BreadcrumbLayer;

impl<S: Subscriber> Layer<S> for BreadcrumbLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let level = match *event.metadata().level() {
            Level::ERROR => sentry::Level::Error,
            Level::WARN => sentry::Level::Warning,
            Level::INFO => sentry::Level::Info,
            _ => return,
        };
        let text = event_text(event);
        let mut data = Map::new();
        for (name, value) in text.fields {
            data.insert(name.to_owned(), Value::String(value));
        }
        let mut crumb = Breadcrumb {
            ty: "log".to_owned(),
            category: Some(text.category),
            level,
            message: Some(text.message),
            data,
            ..Default::default()
        };
        scrub(&mut crumb);
        if let Some(reporter) = REPORTER.get() {
            let _ = reporter.try_send(crumb.clone());
        }
        let mut crumbs = BREADCRUMBS.lock_ignore_poison();
        if crumbs.len() == MAX_BREADCRUMBS {
            crumbs.pop_front();
        }
        crumbs.push_back(crumb);
    }
}

/// A breadcrumb made private: a field named as a credential redacted whole, any other text where
/// it names one.
fn scrub(crumb: &mut Breadcrumb) {
    if let Some(message) = &mut crumb.message {
        *message = private(message);
    }
    for (name, value) in crumb.data.iter_mut() {
        if is_credential_name(name) {
            *value = Value::String(REDACTED.to_owned());
        } else if let Value::String(text) = value {
            *text = private(text);
        }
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

/// The desktop's crash reporting: the crash marker for the next run's report, and the session on
/// Sentry's reports while Sentry runs.
pub(crate) struct CrashReportingPlugin;

impl Plugin for CrashReportingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                stamp_marker,
                stamp_session.run_if(active),
                stamp_gpu
                    .run_if(active)
                    .run_if(resource_added::<RenderAdapterInfo>),
            ),
        )
        .add_console_command::<CrashReportingDebug, _>(crash_reporting_debug)
        .add_preview_console_command::<DebugCrash, _>(debug_crash)
        .add_debug_section(DebugSection {
            title: "Crash reporting",
            query: "/debug_crash_reporting",
            fields: &[
                ("Service", "service"),
                ("Reporting this run", "active"),
                ("Minidumps", "minidumps"),
                ("Terms accepted", "termsAccepted"),
            ],
            actions: &[
                ("Panic (preview)", "/debug_crash panic"),
                ("Native crash (preview)", "/debug_crash native"),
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
    // panic text loses its credentials; panics past the cap are not sent.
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
        assert_eq!(event.tags["realm"], "main");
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

    // The home folder is written `~` as written, as `Debug` escapes a Windows path, and in any
    // case where paths ignore it.
    #[test]
    fn the_home_folder_is_written_as_a_tilde() {
        assert_eq!(
            without_home(
                "config file loaded from \"/home/ada/.config/x\"",
                "/home/ada/"
            ),
            "config file loaded from \"~/.config/x\""
        );
        assert_eq!(
            replace_path(
                r#"loaded from "C:\\Users\\Ada\\x""#,
                r"C:\\Users\\Ada",
                false
            ),
            r#"loaded from "~\\x""#
        );
        assert_eq!(
            replace_path("C:\\USERS\\ADA\\x", "c:\\users\\ada", true),
            "~\\x"
        );
    }
}
