//! The hang detector's debug panel section and, in preview, `/hang` and `/hang_worker`, which
//! freeze the main loop from the main thread and from a system the executor may run on a worker.

use std::time::Duration;

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use serde_json::{json, Value};

use super::{minidump, watch::CAPTURE_THRESHOLDS, HangDetector, MainLoopHang};

/// The longest freeze `/hang` makes.
const MAX_HANG_SECONDS: f32 = 30.0;

pub(super) struct HangDebugPanelPlugin;

impl Plugin for HangDebugPanelPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HangHistory>()
            .insert_non_send_resource(MainThreadOnly)
            .add_systems(Update, record_hangs_system)
            .add_console_command::<HangStateCommand, _>(hang_state)
            .add_preview_console_command::<HangCommand, _>(hang)
            .add_preview_console_command::<HangWorkerCommand, _>(hang_worker)
            .add_preview_debug_inputs(DebugSection {
                title: "Hang detector",
                query: "/hang_state",
                fields: &[
                    ("Main thread stack sampling", "stackSampling"),
                    ("Capture thresholds (ms)", "thresholdsMs"),
                    ("Hangs this run", "hangs"),
                    ("Last hang (ms)", "lastHang.stalledMs"),
                    ("Last hang stack frames per capture", "lastHang.frames"),
                    ("Last hang minidumps", "lastHang.minidumps"),
                ],
                actions: &[
                    ("Freeze the main thread for 6 s", "/hang 6"),
                    ("Freeze a worker system for 6 s", "/hang_worker 6"),
                ],
                inputs: &[],
            });
    }
}

/// The last hang of this run.
#[derive(Resource, Default)]
struct HangHistory {
    last: Option<MainLoopHang>,
}

fn record_hangs_system(mut hangs: EventReader<MainLoopHang>, mut history: ResMut<HangHistory>) {
    if let Some(hang) = hangs.read().last() {
        history.last = Some(hang.clone());
    }
}

/// Keeps `/hang` on the main thread, which the watchdog samples.
struct MainThreadOnly;

/// Block the main thread, so the hang detector reports a hang.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/hang")]
struct HangCommand {
    /// Seconds, at most 30.
    seconds: f32,
}

fn hang(mut cmd: ConsoleCommand<HangCommand>, _: NonSend<MainThreadOnly>) {
    let Some(Ok(HangCommand { seconds })) = cmd.take() else {
        return;
    };
    if !(0.0..=MAX_HANG_SECONDS).contains(&seconds) {
        cmd.reply_failed(format!("seconds must be within 0 and {MAX_HANG_SECONDS}"));
        return;
    }
    std::thread::sleep(Duration::from_secs_f32(seconds));
    cmd.reply_ok(format!("the main loop was blocked for {seconds} s"));
}

/// Block the main loop from an ordinary system, which the executor may run on a worker thread.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/hang_worker")]
struct HangWorkerCommand {
    /// Seconds, at most 30.
    seconds: f32,
}

fn hang_worker(mut cmd: ConsoleCommand<HangWorkerCommand>) {
    let Some(Ok(HangWorkerCommand { seconds })) = cmd.take() else {
        return;
    };
    if !(0.0..=MAX_HANG_SECONDS).contains(&seconds) {
        cmd.reply_failed(format!("seconds must be within 0 and {MAX_HANG_SECONDS}"));
        return;
    }
    std::thread::sleep(Duration::from_secs_f32(seconds));
    cmd.reply_ok(format!("a system blocked the main loop for {seconds} s"));
}

/// The hang detector's state and the last hang of this run.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/hang_state")]
struct HangStateCommand;

fn hang_state(
    mut cmd: ConsoleCommand<HangStateCommand>,
    detector: Res<HangDetector>,
    history: Res<HangHistory>,
) {
    let Some(Ok(HangStateCommand)) = cmd.take() else {
        return;
    };
    let last_hang = history.last.as_ref().map(|hang| {
        let frames: Vec<Value> = hang
            .captures
            .iter()
            .map(|capture| match &capture.stack {
                Ok(stack) => json!(stack.lines().count()),
                Err(e) => json!(e),
            })
            .collect();
        let minidumps: Vec<Value> = hang
            .captures
            .iter()
            .filter_map(|capture| capture.minidump.as_ref())
            .map(|dump| match dump {
                Ok(path) => json!(super::file_name(path)),
                Err(e) => json!(e),
            })
            .collect();
        json!({
            "stalledMs": hang.stalled_for.as_millis() as u64,
            "frames": frames,
            "minidumps": if minidump::SUPPORTED { json!(minidumps) } else { Value::Null },
        })
    });
    let mut unavailable = serde_json::Map::new();
    if last_hang.is_none() {
        unavailable.insert("lastHang".to_owned(), json!("no hang since the start"));
    } else if !minidump::SUPPORTED {
        unavailable.insert(
            "lastHang.minidumps".to_owned(),
            json!("minidumps are written on Windows only"),
        );
    }
    let thresholds: Vec<u64> = CAPTURE_THRESHOLDS
        .iter()
        .map(|threshold| threshold.as_millis() as u64)
        .collect();
    cmd.reply_ok(
        json!({
            "stackSampling": detector.sampling_error.as_deref().unwrap_or("available"),
            "thresholdsMs": thresholds,
            "hangs": history.last.as_ref().map_or(0, |hang| hang.number),
            "lastHang": last_hang.unwrap_or(Value::Null),
            "unavailable": unavailable,
        })
        .to_string(),
    );
}
