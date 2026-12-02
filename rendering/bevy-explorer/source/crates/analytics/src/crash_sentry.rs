//! Desktop crash reports to Sentry, in a build that names a DSN (`BEVY_SENTRY_DSN`) for a user who
//! accepted the terms before this run started. A panic goes out from this process as an event
//! with its stack trace; a native crash (a fault in V8, ffmpeg, a driver) goes out as a minidump
//! from a reporter process, this binary run again, which [`init`] starts. Both carry the session's
//! tags and wallet as they were when it crashed, the last log lines as breadcrumbs, and the tail of
//! the session log as an attachment. Sentry groups them by their symbolicated stack.

use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use bevy::{
    log::{
        tracing::{Event, Level},
        tracing_subscriber::{layer::Context, Layer, Registry},
    },
    prelude::*,
    render::renderer::RenderAdapterInfo,
};
use bevy_console::ConsoleCommand;
use common::{structs::AppConfig, sync::MutexExt};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use perf_output::scrub::credentials;
use sentry::{
    integrations::{
        minidump::MinidumpIntegration,
        tracing::{breadcrumb_from_event, EventMapping},
    },
    protocol::{Attachment, Breadcrumb, User, Value},
    ClientInitGuard, ClientOptions,
};

use crate::data_definition::SegmentEventCommonExplorerFields;

const DSN: Option<&str> = option_env!("BEVY_SENTRY_DSN");

/// The session log's path, for this process's panics and for the reporter process, which inherits it.
const SESSION_LOG_ENV: &str = "DCL_EXPLORER_CRASHED_SESSION_LOG";

/// The most of the session log's tail a report attaches.
const LOG_TAIL_BYTES: u64 = 1024 * 1024;

/// Sentry runs in this process: [`init`] started it.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// What was last stamped on the reports, so an unchanged session sends nothing to the reporter.
static STAMPED: Mutex<Option<Stamp>> = Mutex::new(None);

#[derive(PartialEq, Clone)]
struct Stamp {
    user: String,
    tags: Vec<(&'static str, String)>,
    extras: Vec<(&'static str, Value)>,
}

/// Starts crash reporting, unless the build names no DSN or `consent` is false. Call it before
/// anything only the app does: in the reporter process it never returns, so it does not ask for
/// consent there; the app asked before it started the reporter.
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
    options.environment = Some(crate::segment_system::environment().into());
    // the machine's host name otherwise
    options.server_name = Some("decentra-bevy".into());
    let guard = sentry::init((dsn, options));
    ACTIVE.store(guard.is_enabled(), Ordering::Relaxed);
    attach_log_to_panics();
    Some(guard)
}

/// Crash reporting runs in this process.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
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

/// The last [`LOG_TAIL_BYTES`] of the session log, credentials removed.
fn session_log_tail() -> Option<Attachment> {
    let log = PathBuf::from(std::env::var_os(SESSION_LOG_ENV)?);
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL_BYTES)))
        .ok()?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer).ok()?;
    let text = String::from_utf8_lossy(&buffer);
    Some(Attachment {
        buffer: credentials(&text).into_owned().into_bytes(),
        filename: "session.log".to_owned(),
        content_type: Some("text/plain".to_owned()),
        ..Default::default()
    })
}

/// Every log line at info and above as a breadcrumb, credentials removed, in this process and in
/// the reporter's. Lines below info are not kept.
pub fn breadcrumb_layer() -> impl Layer<Registry> {
    sentry::integrations::tracing::layer()
        .span_filter(|_| false)
        .event_mapper(|event: &Event<'_>, _: Context<'_, Registry>| {
            if *event.metadata().level() > Level::INFO {
                return EventMapping::Ignore;
            }
            let mut crumb = breadcrumb_from_event(event, None::<&Context<'_, Registry>>);
            scrub(&mut crumb);
            sentry::with_integration(|reporter: &MinidumpIntegration, _| {
                reporter.add_breadcrumb(crumb.clone())
            });
            EventMapping::Breadcrumb(crumb)
        })
}

fn scrub(crumb: &mut Breadcrumb) {
    if let Some(message) = &mut crumb.message {
        *message = credentials(message).into_owned();
    }
    for value in crumb.data.values_mut() {
        if let Value::String(text) = value {
            *text = credentials(text).into_owned();
        }
    }
}

/// Stamps the reports with the session as it is now: its wallet, realm, parcel and the session id
/// the analytics events carry, the feature flags and the changed settings. Unchanged values are
/// not sent again.
pub fn stamp_session(
    common: &SegmentEventCommonExplorerFields,
    feature_flags: Option<&(String, String)>,
    settings: &serde_json::Map<String, serde_json::Value>,
) {
    if !active() {
        return;
    }
    let mut extras = vec![("settings_changed", Value::Object(settings.clone()))];
    if let Some((flags, overridden)) = feature_flags {
        extras.push(("feature_flags", Value::String(flags.clone())));
        extras.push(("feature_flags_override", Value::String(overridden.clone())));
    }
    let stamp = Stamp {
        user: common.dcl_eth_address.clone(),
        tags: vec![
            ("session_id", common.session_id.clone()),
            ("realm", common.realm.clone()),
            ("position", common.position.clone()),
            ("is_guest", common.dcl_is_guest.to_string()),
            ("renderer_type", common.dcl_renderer_type.clone()),
            ("local_scene", common.is_local_scene.to_string()),
        ],
        extras,
    };
    let mut stamped = STAMPED.lock_ignore_poison();
    if stamped.as_ref() == Some(&stamp) {
        return;
    }
    apply(&stamp);
    *stamped = Some(stamp);
}

fn apply(stamp: &Stamp) {
    let user = User {
        id: Some(stamp.user.clone()),
        ..Default::default()
    };
    sentry::configure_scope(|scope| {
        scope.set_user(Some(user.clone()));
        for (key, value) in &stamp.tags {
            scope.set_tag(key, value);
        }
        for (key, value) in &stamp.extras {
            scope.set_extra(key, value.clone());
        }
    });
    sentry::with_integration(|reporter: &MinidumpIntegration, _| {
        reporter.set_user(Some(user));
        for (key, value) in &stamp.tags {
            reporter.set_tag((*key).to_owned(), Some(value.clone()));
        }
        for (key, value) in &stamp.extras {
            reporter.set_extra((*key).to_owned(), Some(value.clone()));
        }
    });
}

/// The GPU the session renders with, once the renderer knows it.
fn stamp_gpu(adapter: Option<Res<RenderAdapterInfo>>) {
    let Some(adapter) = adapter.filter(|adapter| adapter.is_added()) else {
        return;
    };
    if !active() {
        return;
    }
    let tags = [
        ("gpu", adapter.name.clone()),
        ("gpu_backend", format!("{:?}", adapter.backend)),
        (
            "gpu_driver",
            format!("{} {}", adapter.driver, adapter.driver_info),
        ),
    ];
    sentry::configure_scope(|scope| {
        for (key, value) in &tags {
            scope.set_tag(key, value);
        }
    });
    sentry::with_integration(|reporter: &MinidumpIntegration, _| {
        for (key, value) in tags {
            reporter.set_tag(key.to_owned(), Some(value));
        }
    });
}

pub struct CrashReportingPlugin;

impl Plugin for CrashReportingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, stamp_gpu)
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
