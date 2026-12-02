//! The desktop hang detector. A watchdog thread polls the main loop's heartbeat every 250 ms
//! and, while it stalls, captures the main thread's stack at 2.5 s, 3.75 s and 5 s, and on
//! Windows a minidump of the process at the first of them. When the loop runs again the hang is
//! reported once, as an `Explorer Error` of type `Hang`, and sent as [`MainLoopHang`]. Each
//! capture is also logged as one line of raw addresses, so a hang the process never comes back
//! from reaches the next run's crash report through the log.

mod debug_panel;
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
use bevy::{platform::time::Instant, prelude::*};
use common::sync::MutexExt;

use sample::MainThread;
use watch::{Poll, Step, Watch, POLL_INTERVAL};

/// The largest serialized report, leaving room within Segment's 32 kB per event for the common
/// fields.
const MAX_REPORT_BYTES: usize = 28_000;
/// The most hangs one run reports and writes minidumps for; later ones are only logged and
/// counted.
const MAX_REPORTS_PER_RUN: u32 = 10;

/// Watches the main loop from its own thread. Added on the main thread, which it samples.
pub struct HangDetectorPlugin;

impl Plugin for HangDetectorPlugin {
    fn build(&self, app: &mut App) {
        let shared = Arc::new(Shared::default());
        let (main_thread, sampling_error) = match MainThread::current() {
            Ok(main_thread) => (Some(main_thread), None),
            Err(e) => {
                info!("hang reports will carry no stack: {e}");
                (None, Some(e))
            }
        };
        let watched = shared.clone();
        let sampler = main_thread.ok_or_else(|| sampling_error.clone().unwrap_or_default());
        let executable = sample::executable();
        if let Err(e) = std::thread::Builder::new()
            .name("hang-watchdog".to_owned())
            .spawn(move || run_watchdog(&watched, sampler.as_ref(), executable.as_ref()))
        {
            error!("the hang watchdog did not start: {e}");
            return;
        }
        app.insert_resource(HangDetector {
            shared,
            sampling_error,
        })
        .add_event::<MainLoopHang>()
        .add_systems(First, main_loop_heartbeat_system)
        // before `Last`, where other systems block on network teardown at exit
        .add_systems(
            PostUpdate,
            stop_watchdog_on_exit_system.run_if(on_event::<AppExit>),
        )
        .add_systems(
            Last,
            stop_watchdog_on_exit_system.run_if(on_event::<AppExit>),
        )
        .add_plugins(debug_panel::HangDebugPanelPlugin);
    }
}

/// The main loop ran again after a hang: how long it stalled and what was captured meanwhile.
#[derive(Event, Clone)]
pub struct MainLoopHang {
    /// The hang's place among this run's hangs, from 1.
    pub number: u32,
    pub stalled_for: Duration,
    pub captures: Vec<Capture>,
}

/// The main thread at one threshold of a hang.
#[derive(Clone)]
pub struct Capture {
    pub threshold: Duration,
    /// The symbolized stack, or why there is none.
    pub stack: Result<String, String>,
    /// The minidump's path or why there is none; `None` where no dump was attempted.
    pub minidump: Option<Result<PathBuf, String>>,
}

/// What the main loop and the watchdog thread share.
#[derive(Default)]
struct Shared {
    /// Frames the main loop has run.
    beats: AtomicU64,
    /// Set when the app exits; the watchdog thread then stops.
    stopped: AtomicBool,
    /// Hangs that ended, for the main loop to report.
    ended: Mutex<Vec<MainLoopHang>>,
}

#[derive(Resource)]
struct HangDetector {
    shared: Arc<Shared>,
    /// Why hang reports carry no stack.
    sampling_error: Option<String>,
}

/// A capture before its stack is symbolized, which waits until the hang ends.
struct RawCapture {
    threshold: Duration,
    ips: Result<Vec<usize>, String>,
    minidump: Option<Result<PathBuf, String>>,
}

fn run_watchdog(
    shared: &Shared,
    sampler: Result<&MainThread, &String>,
    executable: Option<&(String, usize)>,
) {
    minidump::remove_old();
    let mut watch = Watch::default();
    let mut last_beat = 0;
    let mut hangs = 0;
    let mut captures: Vec<RawCapture> = Vec::new();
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
            Step::Capture { threshold } => {
                // one dump per hang, at its first capture, and none past the report cap: each
                // dump suspends every thread of the hung process
                let write_dump = captures.is_empty() && hangs < MAX_REPORTS_PER_RUN;
                let started = Instant::now();
                captures.push(capture(threshold, sampler, executable, write_dump));
                // the capture's time is stall time only if the loop is still stalled
                if shared.beats.load(Ordering::Relaxed) == last_beat {
                    watch.extend_stall(started.elapsed());
                }
            }
            Step::Ended { stalled_for } => {
                info!(
                    "the main loop responded again after {:.2} s",
                    stalled_for.as_secs_f32()
                );
                let captures = std::mem::take(&mut captures)
                    .into_iter()
                    .map(|raw| Capture {
                        threshold: raw.threshold,
                        stack: raw.ips.map(|mut ips| {
                            sample::drop_stale_link(&mut ips);
                            sample::symbolicate(&ips)
                        }),
                        minidump: raw.minidump,
                    })
                    .collect();
                hangs += 1;
                shared.ended.lock_ignore_poison().push(MainLoopHang {
                    number: hangs,
                    stalled_for,
                    captures,
                });
            }
        }
    }
}

/// Samples the main thread and logs its stack as raw addresses, then, when `write_dump`, writes
/// a minidump and logs its file name. Nothing here resolves symbols, which takes locks the stalled
/// thread may hold; the stack is logged before the dump, which can deadlock in process, since the
/// log is what reaches the next run's crash report then.
fn capture(
    threshold: Duration,
    sampler: Result<&MainThread, &String>,
    executable: Option<&(String, usize)>,
    write_dump: bool,
) -> RawCapture {
    let ips = sampler.map_err(String::clone).and_then(MainThread::sample);
    let seconds = threshold.as_secs_f32();
    match &ips {
        Ok(ips) => warn!(
            "the main loop has not responded for {seconds:.2} s; main thread {}",
            sample::raw_frames(ips, executable)
        ),
        Err(e) => warn!("the main loop has not responded for {seconds:.2} s; no stack: {e}"),
    }
    let minidump = if write_dump {
        minidump::write(threshold)
    } else {
        None
    };
    match &minidump {
        Some(Ok(path)) => warn!("hang minidump at {seconds:.2} s: {}", file_name(path)),
        Some(Err(e)) => warn!("no hang minidump at {seconds:.2} s: {e}"),
        None => {}
    }
    RawCapture {
        threshold,
        ips,
        minidump,
    }
}

/// A dump's file name: its full path holds the account name.
fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Advances the heartbeat and reports the hangs that ended since the previous frame.
fn main_loop_heartbeat_system(
    detector: Res<HangDetector>,
    mut hangs: EventWriter<MainLoopHang>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    config: Res<SegmentConfig>,
) {
    detector.shared.beats.fetch_add(1, Ordering::Relaxed);
    let ended = std::mem::take(&mut *detector.shared.ended.lock_ignore_poison());
    for hang in ended {
        if hang.number <= MAX_REPORTS_PER_RUN {
            metrics.add_event(
                SegmentEvent::ExplorerError(hang_report(&hang)),
                config.common(),
            );
        }
        hangs.write(hang);
    }
}

fn stop_watchdog_on_exit_system(detector: Res<HangDetector>) {
    detector.shared.stopped.store(true, Ordering::Relaxed);
}

/// The hang's length and minidump files as the message, each capture's stack as the stack.
fn hang_report(hang: &MainLoopHang) -> SegmentEventExplorerError {
    let mut message = format!(
        "The main loop did not respond for {:.2} s",
        hang.stalled_for.as_secs_f32()
    );
    let mut stack = String::new();
    for capture in &hang.captures {
        let seconds = capture.threshold.as_secs_f32();
        match &capture.minidump {
            Some(Ok(path)) => {
                let _ = write!(message, "\nminidump at {seconds:.2} s: {}", file_name(path));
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
    let mut report = SegmentEventExplorerError {
        error_type: "Hang".to_owned(),
        error_message: message,
        error_stack: stack,
    };
    // serializing only grows the stack, so first cut its text to the limit at a line, then drop
    // its last lines until the serialized report fits
    if report.error_stack.len() > MAX_REPORT_BYTES {
        let keep = report.error_stack.as_bytes()[..MAX_REPORT_BYTES]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |at| at + 1);
        report.error_stack.truncate(keep);
    }
    while serde_json::to_string(&report).map_or(0, |json| json.len()) > MAX_REPORT_BYTES {
        let keep = report
            .error_stack
            .trim_end_matches('\n')
            .rfind('\n')
            .unwrap_or(0);
        if keep == 0 {
            report.error_stack.clear();
            break;
        }
        report.error_stack.truncate(keep + 1);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    // The report names the hang's length, each capture's stack or why it has none, and only the
    // file name of a minidump; serialized, it stays within its size whatever the stacks' length,
    // cut at a line.
    #[test]
    fn a_hang_report_carries_each_capture() {
        let hang = MainLoopHang {
            number: 1,
            stalled_for: Duration::from_millis(5250),
            captures: vec![
                Capture {
                    threshold: Duration::from_millis(2500),
                    stack: Ok("  0: main\n".to_owned()),
                    minidump: Some(Ok(PathBuf::from("account").join("hang-1-2-2500ms.dmp"))),
                },
                Capture {
                    threshold: Duration::from_millis(3750),
                    stack: Err("not answered".to_owned()),
                    minidump: Some(Err("denied".to_owned())),
                },
                Capture {
                    threshold: Duration::from_millis(5000),
                    stack: Ok("  1: \\path\\é\n".repeat(MAX_REPORT_BYTES / 4)),
                    minidump: None,
                },
            ],
        };
        let report = hang_report(&hang);
        assert_eq!(report.error_type, "Hang");
        assert_eq!(
            report.error_message,
            "The main loop did not respond for 5.25 s\nminidump at 2.50 s: hang-1-2-2500ms.dmp\nno minidump at 3.75 s: denied"
        );
        assert!(report.error_stack.starts_with(
            "main thread at 2.50 s:\n  0: main\n\nmain thread at 3.75 s: no stack: not answered\n\nmain thread at 5.00 s:\n"
        ));
        assert!(serde_json::to_string(&report).unwrap().len() <= MAX_REPORT_BYTES);
        assert!(report.error_stack.ends_with('\n'));
    }
}
