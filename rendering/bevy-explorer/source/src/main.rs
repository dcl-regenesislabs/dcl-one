#![cfg_attr(not(feature = "console"), windows_subsystem = "windows")]

use std::{
    error::Error,
    fmt::Display,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use bevy::log::tracing_subscriber::{Layer, Registry};
use bevy::{
    app::AppExit,
    log::{tracing_subscriber::fmt::writer::BoxMakeWriter, BoxedLayer},
    prelude::*,
};
use clap::Parser;
use console::log_ring::LogRingLayer;
use dcl_deno_ipc::{init_runtime, InvalidSandboxOverride, SandboxRefused};
use mimalloc::MiMalloc;
use perf_output::{
    layer::PerfLogLayer,
    sink::{DeferredSink, FileSink},
};
use system_ui::crash_report;
use webgpu_build::{
    logging::Logging, serialized_app_config, DecentralandApp, DecentralandAppConfig,
    DecentralandArguments,
};

// mimalloc; with the profiler, wrapped to count every allocation and its bytes
#[cfg(feature = "performance-profiler")]
#[global_allocator]
static GLOBAL: webgpu_build::perf::allocation_counter::CountingAllocator<MiMalloc> =
    webgpu_build::perf::allocation_counter::CountingAllocator(MiMalloc);
#[cfg(not(feature = "performance-profiler"))]
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;
static SESSION_LOG: OnceLock<String> = OnceLock::new();
/// The benchmark log (`--log-file`). The command line is parsed after the logger starts, so the
/// layer is installed with it and holds what is logged until [`open_benchmark_log`] knows
/// where it goes.
static BENCHMARK_LOG: DeferredSink = DeferredSink::new();

#[cfg(target_os = "linux")]
static DISPLAY_BACKEND_NOTICE: OnceLock<&'static str> = OnceLock::new();

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct DisplayBackendDecision {
    remove_wayland_display: bool,
    notice: Option<&'static str>,
}

/// Decides whether `WAYLAND_DISPLAY` should be removed and what fallback notice to emit before
/// threads start, so winit and CEF (`ozone_platform`) always choose the same display server.
/// (`WAYLAND_SOCKET` is always removed by [`select_display_backend`] before probing.)
///
/// `winit` checks `std::env::var("WAYLAND_DISPLAY")` (UTF-8 only), so a non-UTF-8
/// `WAYLAND_DISPLAY` is removed even if a raw OS socket at that path could be opened.
#[cfg(target_os = "linux")]
fn decide_display_backend(
    wayland_socket: Option<&std::ffi::OsStr>,
    wayland_display: Option<&std::ffi::OsStr>,
    x11_display: Option<&std::ffi::OsStr>,
    can_connect_wayland: impl FnOnce() -> bool,
) -> DisplayBackendDecision {
    let had_wayland_socket = wayland_socket.is_some_and(|v| !v.is_empty());
    // winit reads `DISPLAY` with `std::env::var` too: a value that is not UTF-8 names no display.
    let has_x11 = x11_display
        .and_then(|v| v.to_str())
        .is_some_and(|v| !v.is_empty());

    match wayland_display {
        Some(raw) => match raw.to_str() {
            Some(display) if !display.is_empty() => {
                if can_connect_wayland() {
                    DisplayBackendDecision {
                        remove_wayland_display: false,
                        notice: None,
                    }
                } else if has_x11 {
                    DisplayBackendDecision {
                        remove_wayland_display: true,
                        notice: Some(
                            "the Wayland session cannot be reached, or libwayland-client is missing: starting on X11",
                        ),
                    }
                } else {
                    DisplayBackendDecision {
                        remove_wayland_display: false,
                        notice: Some(
                            "the Wayland session cannot be reached, or libwayland-client is missing, and DISPLAY names no X11 display",
                        ),
                    }
                }
            }
            None => DisplayBackendDecision {
                remove_wayland_display: true,
                notice: Some(if has_x11 {
                    "WAYLAND_DISPLAY is not valid UTF-8: starting on X11"
                } else {
                    "WAYLAND_DISPLAY is not valid UTF-8: set a UTF-8 WAYLAND_DISPLAY or DISPLAY"
                }),
            },
            Some(_) => DisplayBackendDecision {
                remove_wayland_display: false,
                notice: had_wayland_socket.then_some(if has_x11 {
                    "WAYLAND_SOCKET without WAYLAND_DISPLAY is not supported with the HUD browser: starting on X11"
                } else {
                    "WAYLAND_SOCKET without WAYLAND_DISPLAY is not supported: set WAYLAND_DISPLAY or DISPLAY"
                }),
            },
        },
        None => DisplayBackendDecision {
            remove_wayland_display: false,
            notice: had_wayland_socket.then_some(if has_x11 {
                "WAYLAND_SOCKET without WAYLAND_DISPLAY is not supported with the HUD browser: starting on X11"
            } else {
                "WAYLAND_SOCKET without WAYLAND_DISPLAY is not supported: set WAYLAND_DISPLAY or DISPLAY"
            }),
        },
    }
}

/// The descriptor that an inherited `WAYLAND_SOCKET` names, when the value is the number of one
/// above the standard streams.
#[cfg(target_os = "linux")]
fn inherited_wayland_socket(value: &std::ffi::OsStr) -> Option<libc::c_int> {
    let fd = value.to_str().and_then(|v| v.parse::<libc::c_int>().ok());
    fd.filter(|fd| *fd > libc::STDERR_FILENO)
}

/// Closes the descriptor that an inherited `WAYLAND_SOCKET` names. `wayland-client` owns that
/// descriptor when it connects through the variable. With the variable removed nothing else
/// closes it, and every child process would inherit the connection to the compositor.
#[cfg(target_os = "linux")]
fn close_inherited_wayland_socket(value: &std::ffi::OsStr) {
    if let Some(fd) = inherited_wayland_socket(value) {
        // SAFETY: the parent process passed this descriptor for this process to own, and no
        // thread that could use it has started. `close` on a number that is not open fails.
        unsafe { libc::close(fd) };
    }
}

/// Keeps winit and the HUD browser (`cef_offscreen` `ozone_platform`) on one display server, and
/// avoids multi-threaded environment mutation.
///
/// 1. `WAYLAND_SOCKET` is removed, and its descriptor closed, before any thread starts: an
///    inherited single-client socket cannot be shared with CEF (which connects only via
///    `WAYLAND_DISPLAY`), and `wayland-client::Connection::connect_to_env` calls
///    `env::remove_var("WAYLAND_SOCKET")` later when winit builds its event loop after logging
///    and V8 threads have already started.
/// 2. When `WAYLAND_DISPLAY` is set, normalize non-UTF-8 values (which winit ignores via
///    `std::env::var`) and probe the Wayland connection with `wayland-client`. If it cannot be
///    reached (stale variable, wrong `XDG_RUNTIME_DIR`, or missing `libwayland-client`) and
///    `DISPLAY` is set, remove `WAYLAND_DISPLAY` so both winit and CEF start on X11.
///
/// Must run first in `main` while the process is single-threaded.
#[cfg(target_os = "linux")]
fn select_display_backend() {
    use wayland_client::Connection;

    let wayland_socket = std::env::var_os("WAYLAND_SOCKET");
    let wayland_display = std::env::var_os("WAYLAND_DISPLAY");
    let x11_display = std::env::var_os("DISPLAY");

    // Clear WAYLAND_SOCKET before probing WAYLAND_DISPLAY so connect_to_env probes WAYLAND_DISPLAY
    // instead of consuming WAYLAND_SOCKET.
    if let Some(socket) = &wayland_socket {
        std::env::remove_var("WAYLAND_SOCKET");
        close_inherited_wayland_socket(socket);
    }

    let decision = decide_display_backend(
        wayland_socket.as_deref(),
        wayland_display.as_deref(),
        x11_display.as_deref(),
        || Connection::connect_to_env().is_ok(),
    );
    if decision.remove_wayland_display {
        std::env::remove_var("WAYLAND_DISPLAY");
    }
    if let Some(notice) = decision.notice {
        eprintln!("{notice}");
        let _ = DISPLAY_BACKEND_NOTICE.set(notice);
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    select_display_backend();

    // As the registered `decentraland://` handler (windows/linux) the OS spawns a fresh process
    // per link: a sign-in link belongs to the running explorer, hand it over through the launcher
    // bridge file and stop here. Any other link is a place to boot into (`deep_link` below).
    if let Some(url) = platform::deeplink::signin_link_arg() {
        if let Err(e) = platform::deeplink::write_launcher_bridge(&url) {
            eprintln!("failed to relay deep link: {e}");
            std::process::exit(1);
        }
        return;
    }

    decentraland_log_file();
    create_logs_folder();
    create_log_files();

    let decentraland_app = DecentralandApp::new(Logging {
        // `RUST_LOG`, when set, replaces the default filter
        filter: std::env::var("RUST_LOG")
            .ok()
            .filter(|filter| !filter.is_empty())
            .unwrap_or_else(|| {
                "info,wgpu=error,naga=error,bevy_animation=error,matrix=error,symphonia=warn"
                    .to_owned()
            }),
        record_layer: {
            // the benchmark log, then the ring `/scene_logs` reads
            let layer = <PerfLogLayer as Layer<Registry>>::and_then(
                PerfLogLayer::new(&BENCHMARK_LOG),
                LogRingLayer::new(),
            );
            #[cfg(feature = "performance-profiler")]
            let layer = Layer::<Registry>::and_then(
                layer,
                webgpu_build::perf::profiled_scopes::profiled_scopes_layer(),
            );
            Some(Box::new(layer) as BoxedLayer)
        },
        session_log: Some(BoxMakeWriter::new(session_log_writer())),
    });

    #[cfg(target_os = "linux")]
    if let Some(notice) = DISPLAY_BACKEND_NOTICE.get() {
        warn!("{notice}");
    }

    // requires local version of `bevy_mod_debugdump` due to once_cell version conflict.
    // probably resolved by updating deno. TODO: add feature flag for this after bumping deno
    // bevy_mod_debugdump::print_main_schedule(&mut app);
    // a `console` build keeps the default panic hook, which prints to stderr: a panic there makes
    // no exception block in the benchmark log
    #[cfg(not(feature = "console"))]
    log_panics::init();

    // args first, so --help and a bad flag answer without spawning the scene runtime
    let exit_code = match decentraland_app_config() {
        Ok(decentraland_app_config) => {
            // start the scene host, running scenes in V8 where asked to
            dcl_deno_ipc::SCENES_IN_V8.store(
                decentraland_app_config.arguments.v8,
                std::sync::atomic::Ordering::SeqCst,
            );
            if let Err(error) = init_runtime() {
                scene_runtime_startup_error(error)
            } else {
                // the autopilot ends its run with a code, success or failure
                let exit = decentraland_app.build(decentraland_app_config).run();
                // the app is gone, so its av threads are leaving: let them, rather than have
                // process teardown kill one inside ffmpeg
                #[cfg(feature = "ffmpeg")]
                av::video_stream::join_av_threads(std::time::Duration::from_secs(2));
                match exit {
                    AppExit::Success => 0,
                    AppExit::Error(code) => code.get().into(),
                }
            }
        }
        // No need to generate a crash report if the failure is due to an user error
        Err(UserError(code)) => code,
    };

    // Graceful exits don't need to have the log sent to the analytics server
    // so we remove the touch file
    let _ = std::fs::remove_file(crash_marker());

    // after the touch file is gone: an early exit would leave it behind and the next run would
    // report the usage error as a crash
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

/// The session log, appended to as `startup_error` appends, so neither writes over the other's
/// lines.
fn session_log_writer() -> tracing_appender::non_blocking::NonBlocking {
    let (non_blocking, guard) = tracing_appender::non_blocking(
        File::options()
            .append(true)
            .open(SESSION_LOG.get().unwrap())
            .unwrap(),
    );
    Box::leak(guard.into());
    non_blocking
}

fn decentraland_app_config() -> Result<DecentralandAppConfig, UserError> {
    let mut arguments = decentraland_app_arguments()?;
    open_benchmark_log(
        arguments.log_file.as_deref(),
        &BENCHMARK_LOG,
        arguments.client.autopilot,
    )?;
    check_csv_folder(arguments.csv.as_deref(), arguments.client.autopilot)?;
    let app_config = serialized_app_config();
    let crash_file = decentraland_crash_file();

    // the analytics session, in the crash marker so the next run reports a crash under it
    let session_id = arguments
        .client
        .session_id
        .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
    if let Err(e) = std::fs::write(crash_marker(), session_id) {
        warn!("failed to write the session id to the crash marker: {e}");
    }

    Ok(DecentralandAppConfig::new(
        app_config, arguments, crash_file,
    ))
}

/// `--log-file`: the whole session in the benchmark harness's line format.
/// It is written beside the session log, which stays as it is: the crash report sends that
/// file's tail, and the touch file next to it marks a run that did not end gracefully; neither
/// belongs to where a benchmark's log goes. Without the flag nothing is written.
///
/// A benchmark run that cannot create its log does not start: the harness reads no log as no
/// exceptions, so the run would be scored clean. Any other launch logs the failure and goes on.
fn open_benchmark_log(
    path: Option<&std::path::Path>,
    log: &DeferredSink,
    autopilot: bool,
) -> Result<(), UserError> {
    let Some(path) = path else {
        log.close();
        return Ok(());
    };
    match FileSink::create(path) {
        Ok(sink) => {
            log.open(sink);
            Ok(())
        }
        Err(e) => {
            log.close();
            let message = format!("can't create the log file {}: {e}", path.display());
            if autopilot {
                startup_error(&message);
                Err(UserError(BENCHMARK_OUTPUT_ERROR))
            } else {
                error!("{message}");
                Ok(())
            }
        }
    }
}

/// `--csv` under the autopilot: a run whose CSV has no folder to go in does not start, as one
/// whose log cannot be created does, instead of arriving and measuring for nothing. The file
/// itself is created only when measuring begins, so a run that never arrives leaves none.
/// Without the autopilot the flag writes nothing, and nothing is checked.
fn check_csv_folder(path: Option<&std::path::Path>, autopilot: bool) -> Result<(), UserError> {
    let Some(path) = path.filter(|_| autopilot) else {
        return Ok(());
    };
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        // a bare file name goes in the working folder
        _ => std::path::Path::new("."),
    };
    if folder.is_dir() {
        return Ok(());
    }
    startup_error(&format!(
        "can't create the benchmark CSV {}: the folder {} does not exist",
        path.display(),
        folder.display()
    ));
    Err(UserError(BENCHMARK_OUTPUT_ERROR))
}

fn scene_runtime_startup_error(error: anyhow::Error) -> i32 {
    let message = format!("failed to start the scene runtime: {error:#}");
    startup_error(&message);
    if error.is::<InvalidSandboxOverride>() || error.is::<SandboxRefused>() {
        return 1;
    }
    // Preserve the crash marker and panic diagnostics for an unexpected startup failure.
    panic!("{message}");
}

/// The reason a launch stops before the app runs. It is logged, and also appended to the session
/// log at once: the logger's writer to that file is non-blocking and the process exits right
/// after, before the writer would get to it, and a Windows build has no console to show it.
fn startup_error(message: &str) {
    error!("{message}");
    let Some(session_log) = SESSION_LOG.get() else {
        return;
    };
    if let Ok(mut file) = File::options().append(true).open(session_log) {
        let _ = writeln!(file, "ERROR {message}");
    }
}

/// The benchmark harness passes `-logFile <path>`; it is `--log-file` here: clap has no
/// multi-letter flags behind a single dash.
fn harness_spellings(
    args: impl Iterator<Item = std::ffi::OsString>,
) -> impl Iterator<Item = std::ffi::OsString> {
    args.map(|arg| {
        if arg == "-logFile" {
            "--log-file".into()
        } else {
            arg
        }
    })
}

fn decentraland_app_arguments() -> Result<DecentralandArguments, UserError> {
    let parsed = DecentralandArguments::try_parse_from(harness_spellings(std::env::args_os()));
    let mut args = match parsed {
        Ok(args) => args,
        // --help, or a bad flag: clap's own message (an error also lands in the session log via
        // tracing), and no crash report
        Err(e) => {
            if e.use_stderr() {
                error!("{e}");
            } else {
                let _ = e.print();
            }
            return Err(UserError(e.exit_code()));
        }
    };

    if let Some(link) = &args.client.deep_link {
        let place = platform::deeplink::parse_place_link(link).map_err(|e| {
            error!("{link}: {e}");
            UserError(USAGE_ERROR)
        })?;
        if args.client.referrer.is_none() {
            args.client.referrer = place.referrer.clone();
        }
        apply_place_link(&mut args.launch, place).map_err(|e| {
            error!("{link}: {e}");
            UserError(USAGE_ERROR)
        })?;
    }

    webgpu_build::launch::latch(&args.launch, None).map_err(|e| {
        error!("{e}");
        UserError(USAGE_ERROR)
    })?;

    if let Some(port) = args.network_devtools {
        let address = platform::devtools::start(port).map_err(|e| {
            error!("Could not start Network inspector: {e}");
            UserError(USAGE_ERROR)
        })?;
        info!("Explorer Network inspector http://{address}/json/list");
    }

    // An explicit --system-scene (a scene source, or "none" for the engine's builtin ui) opts out of the
    // react HUD entirely — the given ui scene drives instead (see lib.rs).
    args.hud = args.client.system_scene.is_none();
    if args.client.system_scene.is_none() {
        args.client.system_scene = default_ui_scene();
    }
    if args.launch.bundled_portables.is_none() {
        args.launch.bundled_portables = bundled_realm(native_hud_roots(), MOVEMENT_SCENE);
    }
    Ok(args)
}

/// A place link's launch options, under the explicit flags, which win. The link's gateway applies
/// only without `--gateway`, and must then be one [`common::gateway::Gateway::parse_link`] accepts
/// for the session's base domain.
fn apply_place_link(
    launch: &mut system_api_types::launch_options::LaunchOptions,
    place: platform::deeplink::PlaceLink,
) -> Result<(), String> {
    launch.realm = launch.realm.take().or(place.realm);
    launch.position = launch.position.take().or(place.position);
    launch.base_domain = launch.base_domain.take().or(place.base_domain);
    if launch.gateway.is_none() {
        if let Some(gateway) = place.gateway {
            let base_domain = common::base_domain::normalize(
                launch
                    .base_domain
                    .as_deref()
                    .unwrap_or(common::base_domain::DEFAULT),
            );
            common::gateway::Gateway::parse_link(&gateway, &base_domain)?;
            launch.gateway = Some(gateway);
        }
    }
    Ok(())
}

/// react HUD builds default to the bundled bridge-scene static export (a file realm, loaded with
/// no server; `pnpm run bundle:native` in react-web generates it). If absent there is NO ui
/// scene — the react HUD's built-in fallback relay covers login/chat/loading.
fn default_ui_scene() -> Option<String> {
    #[cfg(feature = "react-hud-cef")]
    {
        bundled_realm(native_hud_roots(), "assets/bridge-scene/BevyExplorerUI")
    }
    #[cfg(not(feature = "react-hud-cef"))]
    None
}

/// The movement scene this build ships, the default portable when `--portables` is absent: its
/// static export (`pnpm run export-native` in movement-scene writes it), a file realm like the
/// bundled bridge scene. Absent, the engine's default stands (`DEFAULT_PORTABLES`, the movement
/// scene's world).
const MOVEMENT_SCENE: &str = "assets/movement-scene/MovementScene";

/// A file realm the build ships, `realm` under the first of `roots` that has its `about`. The
/// bridge scene and the movement scene both resolve here, so they share roots and order.
fn bundled_realm(
    roots: impl IntoIterator<Item = std::path::PathBuf>,
    realm: &str,
) -> Option<String> {
    roots
        .into_iter()
        .map(|root| root.join(realm))
        .find(|realm| realm.join("about").is_file())
        .map(|realm| realm.to_string_lossy().into_owned())
}

#[inline(always)]
fn data_local_dir() -> PathBuf {
    let dirs = platform::project_directories().unwrap();
    dirs.data_local_dir().to_owned()
}

fn create_logs_folder() {
    let log_dir = data_local_dir();
    std::fs::create_dir_all(log_dir).unwrap();
}

fn create_log_files() {
    File::create(SESSION_LOG.get().unwrap())
        .expect("failed to create log file")
        .write_all(format!("{}\n\n", SESSION_LOG.get().unwrap()).as_bytes())
        .expect("failed to create log file");

    File::create(crash_marker()).unwrap();
    println!("log file: {}", SESSION_LOG.get().unwrap());
}

/// Generate the file name for the log files of current instance
/// and saves it to [`SESSION_LOG`]
fn decentraland_log_file() {
    let log_dir = data_local_dir();
    let session_time: chrono::DateTime<chrono::Utc> = chrono::DateTime::from_timestamp_millis(
        web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    )
    .unwrap();
    let session_log = log_dir.join(format!("{}.log", session_time.format("%Y%m%d-%H%M%S")));
    SESSION_LOG
        .set(session_log.to_string_lossy().into_owned())
        .unwrap();
}

/// This run's crash marker: created with the log, removed on a graceful exit.
fn crash_marker() -> PathBuf {
    crash_report::marker_of(Path::new(SESSION_LOG.get().unwrap()))
}

/// The log of an earlier run that left its crash marker behind.
fn decentraland_crash_file() -> Option<PathBuf> {
    crash_report::crashed_log(&data_local_dir(), Path::new(SESSION_LOG.get().unwrap()))
}

/// A launch that stopped before the app ran, carrying the process exit status: 0 when the user
/// asked for something and got it (`--help`), [`USAGE_ERROR`] when a flag or a value was refused.
#[derive(Debug)]
struct UserError(i32);

/// clap's exit status for a usage error, so a value this binary refuses reads to a script exactly
/// like a flag clap refuses.
const USAGE_ERROR: i32 = 2;

/// The exit status of an autopilot run stopped before the app ran because its output has nowhere
/// to go: the `--log-file` could not be created, or the `--csv` folder does not exist. It leaves
/// no CSV.
const BENCHMARK_OUTPUT_ERROR: i32 = 1;

impl Display for UserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            0 => write!(f, "Nothing to run."),
            code => write!(f, "Method failed due to user error (exit code {code})."),
        }
    }
}

impl Error for UserError {}

// Roots to search for the bundled native HUD files and movement scene: cwd, the dev checkout
// (`cargo run` from any directory), and the executable's directory (packaged layouts).
fn native_hud_roots() -> Vec<std::path::PathBuf> {
    let mut roots = vec![
        std::path::PathBuf::from("."),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
    ];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    {
        roots.push(dir);
    }
    roots
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, path::Path};

    use super::*;

    #[test]
    fn scene_runtime_configuration_failures_exit_gracefully() {
        let invalid_override =
            anyhow::anyhow!("unknown sandbox mode").context(InvalidSandboxOverride);
        assert_eq!(scene_runtime_startup_error(invalid_override), 1);
        assert_eq!(scene_runtime_startup_error(SandboxRefused.into()), 1);
    }

    #[test]
    #[should_panic(expected = "failed to start the scene runtime: missing sidecar")]
    fn unexpected_scene_runtime_startup_failures_preserve_the_crash_path() {
        scene_runtime_startup_error(anyhow::anyhow!("missing sidecar"));
    }

    #[test]
    fn the_first_root_with_an_exported_movement_scene_is_the_default_portable() {
        let base = std::env::temp_dir().join(format!("bundled_movement_{}", std::process::id()));
        let (empty, bundled, later) =
            (base.join("empty"), base.join("bundled"), base.join("later"));
        for root in [&bundled, &later] {
            let realm = root.join("assets/movement-scene/MovementScene");
            std::fs::create_dir_all(&realm).unwrap();
            std::fs::write(realm.join("about"), "{}").unwrap();
        }
        std::fs::create_dir_all(empty.join("assets/movement-scene/MovementScene")).unwrap();
        let found = bundled_realm([empty.clone(), bundled.clone(), later], MOVEMENT_SCENE);
        let none = bundled_realm([empty], MOVEMENT_SCENE);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(
            found.map(std::path::PathBuf::from),
            Some(bundled.join("assets/movement-scene/MovementScene"))
        );
        assert_eq!(none, None);
    }

    fn spelled(args: &[&str]) -> Vec<OsString> {
        harness_spellings(args.iter().map(OsString::from)).collect()
    }

    #[test]
    fn the_harnesss_log_file_flag_is_spelled_the_way_clap_reads_it() {
        assert_eq!(
            spelled(&["x", "-logFile", "run.log", "--autopilot"]),
            ["x", "--log-file", "run.log", "--autopilot"]
        );
    }

    #[test]
    fn only_the_exact_token_is_rewritten() {
        let untouched = [
            "x",
            "-logfile",
            "-logFile=run.log",
            "--logFile",
            "-logFiles",
            "--log-file",
            "--csv",
            "-logFile.log",
            "",
        ];
        assert_eq!(spelled(&untouched), untouched);
    }

    #[test]
    fn the_harnesss_command_line_parses() {
        let measured = spelled(&[
            "decentra-bevy",
            "-logFile",
            "out/build_1.log",
            "--autopilot",
            "--csv",
            "out/build_1.csv",
            "--realm",
            "supportteam.dcl.eth",
        ]);
        let args = DecentralandArguments::try_parse_from(measured).unwrap();
        assert!(args.client.autopilot);
        assert_eq!(args.csv.as_deref(), Some(Path::new("out/build_1.csv")));
        assert_eq!(args.log_file.as_deref(), Some(Path::new("out/build_1.log")));
        assert_eq!(args.launch.realm.as_deref(), Some("supportteam.dcl.eth"));

        // the warm-up launch names no CSV
        let warm_up = spelled(&[
            "decentra-bevy",
            "-logFile",
            "out/build_0.log",
            "--autopilot",
        ]);
        let args = DecentralandArguments::try_parse_from(warm_up).unwrap();
        assert!(args.client.autopilot && args.csv.is_none());
        assert_eq!(args.log_file.as_deref(), Some(Path::new("out/build_0.log")));
    }

    #[test]
    fn gateway_is_a_launch_option() {
        let args = DecentralandArguments::try_parse_from([
            "explorer",
            "--gateway",
            "https://gateway.example.test",
            "--places",
            "https://custom.test/base",
        ])
        .unwrap();
        assert_eq!(
            args.launch.gateway.as_deref(),
            Some("https://gateway.example.test")
        );
        assert_eq!(
            args.launch.services.places.as_deref(),
            Some("https://custom.test/base")
        );
    }

    #[test]
    fn a_link_selects_only_a_decentraland_gateway_and_the_flag_wins() {
        use system_api_types::launch_options::LaunchOptions;
        let link = |raw: &str| platform::deeplink::parse_place_link(raw).unwrap();

        let mut launch = LaunchOptions::default();
        apply_place_link(
            &mut launch,
            link("decentraland://open?position=1,2&gateway=https://gateway.decentraland.org"),
        )
        .unwrap();
        assert_eq!(
            launch.gateway.as_deref(),
            Some("https://gateway.decentraland.org")
        );
        assert_eq!(launch.position.as_deref(), Some("1,2"));

        for raw in [
            "decentraland://open?gateway=https://gateway.example.test",
            // an org session never moves onto zone's gateway by link
            "decentraland://open?gateway=https://gateway.decentraland.zone",
        ] {
            let refused = apply_place_link(&mut LaunchOptions::default(), link(raw)).unwrap_err();
            assert!(refused.contains("--gateway"), "{raw}: {refused}");
        }
        let mut zone = LaunchOptions::default();
        apply_place_link(
            &mut zone,
            link("decentraland://open?dclenv=zone&gateway=https://gateway.decentraland.zone"),
        )
        .unwrap();
        assert_eq!(
            zone.gateway.as_deref(),
            Some("https://gateway.decentraland.zone")
        );

        // the flag wins, so the link's gateway is never applied nor refused
        let mut flagged = LaunchOptions {
            gateway: Some("https://gateway.example.test".to_owned()),
            ..Default::default()
        };
        let foreign = link("decentraland://open?gateway=https://other.example.test");
        apply_place_link(&mut flagged, foreign).unwrap();
        assert_eq!(
            flagged.gateway.as_deref(),
            Some("https://gateway.example.test")
        );
    }

    #[test]
    fn signing_follows_the_resolved_gateway_route_including_explicit_overrides() {
        use common::base_domain::{self, Service};
        let gateway = "https://gateway.example.test";
        base_domain::set_gateway(gateway).unwrap();
        base_domain::set_services([
            (Service::Places, gateway),
            (
                Service::SocialApi,
                "https://private:secret@custom.example/override",
            ),
            (
                Service::PreviewGatekeeper,
                "https://gateway.example.test/comms-gatekeeper-local/custom",
            ),
        ])
        .unwrap();
        let bases: std::collections::HashMap<_, _> =
            base_domain::hud_services().into_iter().collect();
        assert_eq!(bases["socialApi"], "https://custom.example/override");
        assert_eq!(bases["events"], format!("{gateway}/events"));
        assert_eq!(
            bases["cameraReel"],
            format!("{gateway}/camera-reel-service")
        );
        assert_eq!(bases["reels"], "https://decentraland.org/reels");
        let notices = format!(
            "{}/notifications/read?private=value",
            bases["notifications"]
        );
        assert_eq!(
            base_domain::gateway_signed_path(&notices)
                .unwrap()
                .as_deref(),
            Some("/notifications/read")
        );
        assert!(!serde_json::to_string(&bases).unwrap().contains("secret"));
        let adapter = base_domain::url(Service::CommsGatekeeper, "/get-scene-adapter");
        assert_eq!(
            base_domain::gateway_signed_path(&adapter)
                .unwrap()
                .as_deref(),
            Some("/get-scene-adapter")
        );
        let preview = base_domain::url(Service::PreviewGatekeeper, "/adapter");
        assert_eq!(
            base_domain::gateway_signed_path(&preview)
                .unwrap()
                .as_deref(),
            Some("/custom/adapter")
        );
        assert_eq!(
            base_domain::gateway_signed_path(&bases["socialApi"]).unwrap(),
            None
        );
        assert_eq!(
            base_domain::url(Service::Places, "/tiles"),
            format!("{gateway}/tiles")
        );
    }

    fn log_file_in_a_missing_folder() -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("no_such_folder_{}", std::process::id()))
            .join("run.log")
    }

    #[test]
    fn a_benchmark_run_that_cannot_create_its_log_does_not_start() {
        let path = log_file_in_a_missing_folder();
        let log = DeferredSink::new();
        let refused = open_benchmark_log(Some(&path), &log, true).unwrap_err();
        assert_ne!(refused.0, 0);
        assert!(!path.exists(), "nothing was created");
    }

    #[test]
    fn any_other_launch_goes_on_without_the_log_it_could_not_create() {
        let path = log_file_in_a_missing_folder();
        let log = DeferredSink::new();
        assert!(open_benchmark_log(Some(&path), &log, false).is_ok());
        assert!(open_benchmark_log(None, &log, true).is_ok());
    }

    #[test]
    fn a_log_that_can_be_created_opens_for_a_benchmark_run() {
        let path = std::env::temp_dir().join(format!("benchmark_log_{}.log", std::process::id()));
        let log = DeferredSink::new();
        assert!(open_benchmark_log(Some(&path), &log, true).is_ok());
        assert!(path.exists());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_benchmark_run_whose_csv_has_no_folder_does_not_start() {
        let path = log_file_in_a_missing_folder().with_file_name("run.csv");
        let refused = check_csv_folder(Some(&path), true).unwrap_err();
        assert_ne!(refused.0, 0);
        assert!(!path.exists(), "nothing was created");
    }

    #[test]
    fn a_csv_folder_that_exists_starts_the_run_and_creates_nothing_yet() {
        let path = std::env::temp_dir().join(format!("benchmark_csv_{}.csv", std::process::id()));
        assert!(check_csv_folder(Some(&path), true).is_ok());
        assert!(!path.exists(), "the CSV is created when measuring begins");
        // a bare file name goes in the working folder
        assert!(check_csv_folder(Some(Path::new("run.csv")), true).is_ok());
    }

    #[test]
    fn the_csv_folder_is_not_checked_without_the_autopilot() {
        let path = log_file_in_a_missing_folder().with_file_name("run.csv");
        assert!(check_csv_folder(Some(&path), false).is_ok());
        assert!(check_csv_folder(None, true).is_ok());
    }

    #[test]
    fn network_inspection_requires_an_explicit_native_flag() {
        let link = DecentralandArguments::try_parse_from([
            "explorer",
            "decentraland://?position=1,2&networkDevtools=9223&network-devtools=9223",
        ])
        .unwrap();
        assert!(link.network_devtools.is_none());
        let args =
            DecentralandArguments::try_parse_from(["explorer", "--network-devtools", "9223"])
                .unwrap();
        assert_eq!(args.network_devtools, Some(9223));
        assert!(DecentralandArguments::try_parse_from(
            ["explorer", "--network-devtools", "65536",]
        )
        .is_err());
    }

    #[test]
    fn the_flag_as_the_harness_spells_it_is_not_clap_s_own() {
        // why `harness_spellings` exists
        assert!(DecentralandArguments::try_parse_from(["x", "-logFile", "run.log"]).is_err());
    }

    #[test]
    fn the_headless_only_service_flags_are_unknown_to_the_client() {
        for flag in ["--storage", "--credits"] {
            assert!(
                DecentralandArguments::try_parse_from(["x", flag, "https://example.org"]).is_err()
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_inherited_wayland_socket_is_closed() {
        use std::io::Read;
        use std::os::fd::IntoRawFd;
        use std::os::unix::net::UnixStream;

        let (inherited, mut peer) = UnixStream::pair().unwrap();
        let fd = inherited.into_raw_fd();
        close_inherited_wayland_socket(std::ffi::OsStr::new(&fd.to_string()));
        // The peer reads the end of the stream only when the other end is closed. An end that
        // stays open fails the read at the timeout.
        peer.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);

        // Values that name no descriptor of this kind are left alone.
        for value in ["", "x", "-1", "0", "2"] {
            assert_eq!(
                inherited_wayland_socket(std::ffi::OsStr::new(value)),
                None,
                "{value:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn display_backend_selection_normalizes_wayland_and_falls_back_to_x11() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let w = Some(OsStr::new("wayland-1"));
        let x = Some(OsStr::new(":0"));
        let bad_utf8 = Some(OsStr::from_bytes(b"wayland-\xff"));

        // Reachable UTF-8 WAYLAND_DISPLAY stays on Wayland.
        assert_eq!(
            decide_display_backend(Some(OsStr::new("7")), w, x, || true),
            DisplayBackendDecision {
                remove_wayland_display: false,
                notice: None,
            }
        );

        // Unreachable WAYLAND_DISPLAY with DISPLAY falls back to X11.
        assert_eq!(
            decide_display_backend(None, w, x, || false),
            DisplayBackendDecision {
                remove_wayland_display: true,
                notice: Some(
                    "the Wayland session cannot be reached, or libwayland-client is missing: starting on X11"
                ),
            }
        );

        // Unreachable WAYLAND_DISPLAY without DISPLAY stays intact and reports the missing fallback.
        let no_fallback = DisplayBackendDecision {
            remove_wayland_display: false,
            notice: Some(
                "the Wayland session cannot be reached, or libwayland-client is missing, and DISPLAY names no X11 display",
            ),
        };
        assert_eq!(decide_display_backend(None, w, None, || false), no_fallback);
        // winit ignores a DISPLAY that is not UTF-8, so it is no fallback: WAYLAND_DISPLAY stays.
        assert_eq!(
            decide_display_backend(None, w, Some(OsStr::from_bytes(b":\xff")), || false),
            no_fallback
        );

        // Non-UTF-8 WAYLAND_DISPLAY is removed even if a socket probe would succeed, because winit
        // uses `std::env::var` (UTF-8 only) and would otherwise split from CEF.
        assert_eq!(
            decide_display_backend(None, bad_utf8, x, || true),
            DisplayBackendDecision {
                remove_wayland_display: true,
                notice: Some("WAYLAND_DISPLAY is not valid UTF-8: starting on X11"),
            }
        );
        assert_eq!(
            decide_display_backend(None, bad_utf8, None, || true),
            DisplayBackendDecision {
                remove_wayland_display: true,
                notice: Some(
                    "WAYLAND_DISPLAY is not valid UTF-8: set a UTF-8 WAYLAND_DISPLAY or DISPLAY"
                ),
            }
        );

        // WAYLAND_SOCKET without WAYLAND_DISPLAY reports fallback/guidance.
        assert_eq!(
            decide_display_backend(Some(OsStr::new("7")), None, x, || true),
            DisplayBackendDecision {
                remove_wayland_display: false,
                notice: Some(
                    "WAYLAND_SOCKET without WAYLAND_DISPLAY is not supported with the HUD browser: starting on X11"
                ),
            }
        );
        assert_eq!(
            decide_display_backend(Some(OsStr::new("7")), Some(OsStr::new("")), None, || true),
            DisplayBackendDecision {
                remove_wayland_display: false,
                notice: Some(
                    "WAYLAND_SOCKET without WAYLAND_DISPLAY is not supported: set WAYLAND_DISPLAY or DISPLAY"
                ),
            }
        );
    }
}
