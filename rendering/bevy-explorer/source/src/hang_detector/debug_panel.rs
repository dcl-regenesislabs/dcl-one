//! The hang detector's debug panel section, and `/hang`, which freezes the main loop to test it.

use std::time::Duration;

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use serde_json::{json, Value};

use super::{watch::CAPTURE_THRESHOLDS, HangDetector, HangHistory};

/// The longest freeze `/hang` makes.
const MAX_HANG_SECONDS: f32 = 30.0;

pub(super) struct HangDebugPanelPlugin;

impl Plugin for HangDebugPanelPlugin {
    fn build(&self, app: &mut App) {
        app.insert_non_send_resource(MainThreadOnly)
            .add_console_command::<HangCommand, _>(hang)
            .add_console_command::<HangStateCommand, _>(hang_state)
            .add_debug_section(DebugSection {
                title: "Hang detector",
                query: "/hang_state",
                fields: &[
                    ("Main thread stack sampling", "stackSampling"),
                    ("Capture thresholds (ms)", "thresholdsMs"),
                    ("Hangs reported this run", "reported"),
                    ("Last hang (ms)", "lastHang.stalledMs"),
                    ("Last hang stack frames per capture", "lastHang.frames"),
                    ("Last hang minidumps", "lastHang.minidumps"),
                ],
                actions: &[("Freeze the main loop for 6 s", "/hang 6")],
                inputs: &[],
            });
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

/// The hang detector's state and the last hang it reported.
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
        json!({
            "stalledMs": hang.stalled_for.as_millis() as u64,
            "frames": hang.captures.iter().map(|capture| match &capture.stack {
                Ok(stack) => json!(stack.lines().count()),
                Err(e) => json!(e),
            }).collect::<Vec<_>>(),
            "minidumps": if cfg!(windows) {
                json!(hang.captures.iter().filter_map(|capture| capture.minidump.as_ref().map(|dump| match dump {
                    Ok(path) => json!(path.display().to_string()),
                    Err(e) => json!(e),
                })).collect::<Vec<_>>())
            } else {
                Value::Null
            },
        })
    });
    let mut unavailable = serde_json::Map::new();
    if last_hang.is_none() {
        unavailable.insert(
            "lastHang".to_owned(),
            json!("no hang reported since the start"),
        );
    } else if !cfg!(windows) {
        unavailable.insert(
            "lastHang.minidumps".to_owned(),
            json!("minidumps are written on Windows only"),
        );
    }
    cmd.reply_ok(
        json!({
            "stackSampling": detector.sampling_error.as_deref().unwrap_or("available"),
            "thresholdsMs": CAPTURE_THRESHOLDS.iter().map(|threshold| threshold.as_millis() as u64).collect::<Vec<_>>(),
            "reported": history.reported,
            "lastHang": last_hang.unwrap_or(Value::Null),
            "unavailable": unavailable,
        })
        .to_string(),
    );
}
