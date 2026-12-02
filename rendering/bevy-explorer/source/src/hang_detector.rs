//! The desktop hang detector, after unity-explorer's main-thread watchdog: a watchdog thread polls
//! the main loop's heartbeat every 250 ms and, while it stalls, captures the main thread's stack
//! (and on Windows a minidump of the process) at 2.5 s, 3.75 s and 5 s. When the loop runs again
//! the hang is reported once, as an `Explorer Error` of type `Hang`, and sent as [`MainLoopHang`].
//! A loop that never runs again leaves the captures in the log, which the next run's crash report
//! sends.

mod debug_panel;
#[cfg(windows)]
mod minidump;
mod sample;
mod watch;

use std::{
    fmt::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use analytics::{
    data_definition::{SegmentEvent, SegmentEventExplorerError},
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};
use bevy::prelude::*;
use common::sync::MutexExt;

use sample::MainThread;
use watch::{Poll, Step, Watch, POLL_INTERVAL};

/// The largest stack text one report carries.
const MAX_REPORTED_STACK_BYTES: usize = 24_000;

/// Watches the main loop from its own thread. Added on the main thread, which it samples.
pub struct HangDetectorPlugin;

impl Plugin for HangDetectorPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(windows)]
        clear_minidumps();
        let shared = Arc::new(Shared::default());
        let (main_thread, sampling_error) = match MainThread::current() {
            Ok(main_thread) => (Some(main_thread), None),
            Err(e) => {
                warn!("hang reports will carry no stack: {e}");
                (None, Some(e))
            }
        };
        let watched = shared.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("hang-watchdog".to_owned())
            .spawn(move || run_watchdog(&watched, main_thread.as_ref()))
        {
            warn!("the hang watchdog did not start: {e}");
            return;
        }
        app.insert_resource(HangDetector {
            shared,
            sampling_error,
        })
        .init_resource::<HangHistory>()
        .add_event::<MainLoopHang>()
        .add_systems(First, main_loop_heartbeat_system)
        .add_systems(Last, stop_watchdog_on_exit_system)
        .add_plugins(debug_panel::HangDebugPanelPlugin);
    }
}

/// The main loop ran again after a hang of `stalled_for`.
#[derive(Event, Clone, Copy, Debug)]
pub struct MainLoopHang {
    pub stalled_for: Duration,
}

/// What the main loop and the watchdog thread share.
#[derive(Default)]
struct Shared {
    /// Frames the main loop has run.
    beats: AtomicU64,
    /// Set when the app exits; the watchdog thread then stops.
    stopped: AtomicBool,
    /// Hangs that ended, for the main loop to report.
    ended: Mutex<Vec<Hang>>,
}

#[derive(Resource)]
struct HangDetector {
    shared: Arc<Shared>,
    /// Why hang reports carry no stack.
    sampling_error: Option<String>,
}

/// The hangs reported this run.
#[derive(Resource, Default)]
struct HangHistory {
    reported: u32,
    last: Option<Hang>,
}

struct Hang {
    stalled_for: Duration,
    captures: Vec<Capture>,
}

/// The main thread at one threshold of a hang.
struct Capture {
    threshold: Duration,
    /// The symbolicated stack, or why there is none.
    stack: Result<String, String>,
    /// On Windows, the minidump's path or why there is none.
    minidump: Option<Result<PathBuf, String>>,
}

fn run_watchdog(shared: &Shared, main_thread: Option<&MainThread>) {
    let mut watch = Watch::default();
    let mut last_beat = 0;
    let mut captures = Vec::new();
    loop {
        std::thread::sleep(POLL_INTERVAL);
        if shared.stopped.load(Ordering::Relaxed) {
            return;
        }
        let beat = shared.beats.load(Ordering::Relaxed);
        let poll = if beat == 0 {
            Poll::NotStarted
        } else if beat != last_beat {
            last_beat = beat;
            Poll::MainLoopRan
        } else {
            Poll::NoHeartbeat
        };
        match watch.advance(poll) {
            Step::Nothing => {}
            Step::Capture { threshold } => captures.push(capture(threshold, main_thread)),
            Step::Ended { stalled_for } => {
                info!(
                    "the main loop responded again after {:.2} s",
                    stalled_for.as_secs_f32()
                );
                shared.ended.lock_ignore_poison().push(Hang {
                    stalled_for,
                    captures: std::mem::take(&mut captures),
                });
            }
        }
    }
}

/// Samples the main thread and, on Windows, writes a minidump; logs both, so a hang the process
/// never comes back from still reaches the crash report through the log.
fn capture(threshold: Duration, main_thread: Option<&MainThread>) -> Capture {
    let stack = match main_thread {
        Some(main_thread) => main_thread.sample().map(|ips| sample::symbolicate(&ips)),
        None => Err("stack sampling is unavailable".to_owned()),
    };
    let minidump = write_minidump(threshold);
    let shown_stack = match &stack {
        Ok(stack) => stack.as_str(),
        Err(e) => e.as_str(),
    };
    match &minidump {
        Some(Ok(path)) => warn!(
            "the main loop has not responded for {:.2} s; minidump {}; main thread stack:\n{shown_stack}",
            threshold.as_secs_f32(),
            path.display()
        ),
        Some(Err(e)) => warn!(
            "the main loop has not responded for {:.2} s; no minidump: {e}; main thread stack:\n{shown_stack}",
            threshold.as_secs_f32()
        ),
        None => warn!(
            "the main loop has not responded for {:.2} s; main thread stack:\n{shown_stack}",
            threshold.as_secs_f32()
        ),
    }
    Capture {
        threshold,
        stack,
        minidump,
    }
}

/// Where this run writes its minidumps: `hang-dumps` beside the session logs.
#[cfg(windows)]
fn minidump_dir() -> Option<PathBuf> {
    platform::project_directories().map(|dirs| dirs.data_local_dir().join("hang-dumps"))
}

/// Removes the minidumps of earlier runs, as unity-explorer does on start.
#[cfg(windows)]
fn clear_minidumps() {
    let Some(dir) = minidump_dir() else {
        return;
    };
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!("failed to clear {}: {e}", dir.display());
        }
    }
}

#[cfg(windows)]
fn write_minidump(threshold: Duration) -> Option<Result<PathBuf, String>> {
    Some(match minidump_dir() {
        Some(dir) => minidump::write(&dir, threshold),
        None => Err("no local data directory".to_owned()),
    })
}

#[cfg(not(windows))]
fn write_minidump(_threshold: Duration) -> Option<Result<PathBuf, String>> {
    None
}

/// Advances the heartbeat and reports the hangs that ended since the previous frame.
fn main_loop_heartbeat_system(
    detector: Res<HangDetector>,
    mut history: ResMut<HangHistory>,
    mut hangs: EventWriter<MainLoopHang>,
    mut metrics: Option<ResMut<SegmentMetricsEvents>>,
    config: Option<Res<SegmentConfig>>,
) {
    detector.shared.beats.fetch_add(1, Ordering::Relaxed);
    let ended = std::mem::take(&mut *detector.shared.ended.lock_ignore_poison());
    if ended.is_empty() {
        return;
    }
    for hang in ended {
        if let (Some(metrics), Some(config)) = (metrics.as_mut(), config.as_ref()) {
            metrics.add_event(
                SegmentEvent::ExplorerError(hang_report(&hang)),
                config.common(),
            );
        }
        hangs.write(MainLoopHang {
            stalled_for: hang.stalled_for,
        });
        history.reported += 1;
        history.last = Some(hang);
    }
}

fn stop_watchdog_on_exit_system(detector: Res<HangDetector>, mut exit: EventReader<AppExit>) {
    if exit.read().next().is_some() {
        detector.shared.stopped.store(true, Ordering::Relaxed);
    }
}

/// The hang's length and minidumps as the message, each capture's stack as the stack.
fn hang_report(hang: &Hang) -> SegmentEventExplorerError {
    let mut message = format!(
        "The main loop did not respond for {:.2} s",
        hang.stalled_for.as_secs_f32()
    );
    let mut stack = String::new();
    for capture in &hang.captures {
        let seconds = capture.threshold.as_secs_f32();
        match &capture.minidump {
            Some(Ok(path)) => {
                let _ = write!(message, "\nminidump at {seconds:.2} s: {}", path.display());
            }
            Some(Err(e)) => {
                let _ = write!(message, "\nno minidump at {seconds:.2} s: {e}");
            }
            None => {}
        }
        let _ = match &capture.stack {
            Ok(frames) => writeln!(stack, "main thread at {seconds:.2} s:\n{frames}"),
            Err(e) => writeln!(stack, "main thread at {seconds:.2} s: no stack: {e}\n"),
        };
    }
    if stack.len() > MAX_REPORTED_STACK_BYTES {
        let mut end = MAX_REPORTED_STACK_BYTES;
        while !stack.is_char_boundary(end) {
            end -= 1;
        }
        stack.truncate(end);
    }
    SegmentEventExplorerError {
        error_type: "Hang".to_owned(),
        error_message: message,
        error_stack: stack,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The report names the hang's length and every capture's stack, or why it has none, and
    // stays within its size whatever the stacks' length.
    #[test]
    fn a_hang_report_carries_each_capture() {
        let hang = Hang {
            stalled_for: Duration::from_millis(5250),
            captures: vec![
                Capture {
                    threshold: Duration::from_millis(2500),
                    stack: Ok("  0: main\n".to_owned()),
                    minidump: None,
                },
                Capture {
                    threshold: Duration::from_millis(3750),
                    stack: Err("not answered".to_owned()),
                    minidump: Some(Err("denied".to_owned())),
                },
                Capture {
                    threshold: Duration::from_millis(5000),
                    stack: Ok("é".repeat(MAX_REPORTED_STACK_BYTES)),
                    minidump: None,
                },
            ],
        };
        let report = hang_report(&hang);
        assert_eq!(report.error_type, "Hang");
        assert_eq!(
            report.error_message,
            "The main loop did not respond for 5.25 s\nno minidump at 3.75 s: denied"
        );
        assert!(report
            .error_stack
            .starts_with("main thread at 2.50 s:\n  0: main\n\nmain thread at 3.75 s: no stack: not answered\n\nmain thread at 5.00 s:\n"));
        assert!(report.error_stack.len() <= MAX_REPORTED_STACK_BYTES);
    }
}
