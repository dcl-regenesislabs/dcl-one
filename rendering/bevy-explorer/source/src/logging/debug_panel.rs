//! The Log levels debug panel section: one level per category, the debounce window and what it
//! hid.

use std::time::Duration;

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use serde_json::{json, Map, Value};
use tracing::level_filters::LevelFilter;

use super::{
    debounce::MAX_WINDOW,
    matrix::{CATEGORIES, DEFAULT_CATEGORY},
    LogLevels,
};

/// The level argument that returns a category to the startup filter.
const STARTUP_LEVEL: &str = "startup";

const LEVEL_OPTIONS: &[(&str, &str)] = &[
    ("Startup filter", STARTUP_LEVEL),
    ("Off", "off"),
    ("Error", "error"),
    ("Warn", "warn"),
    ("Info", "info"),
    ("Debug", "debug"),
    ("Trace", "trace"),
];

/// The default row, then each category: name and label.
fn rows() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once((DEFAULT_CATEGORY, "Default"))
        .chain(CATEGORIES.iter().map(|(name, label, _)| (*name, *label)))
}

/// A level as the commands take it; `None` is the startup filter's.
fn level_name(level: Option<LevelFilter>) -> String {
    level.map_or_else(|| STARTUP_LEVEL.to_owned(), |level| level.to_string())
}

pub(crate) struct LogLevelsDebugPanelPlugin;

impl Plugin for LogLevelsDebugPanelPlugin {
    fn build(&self, app: &mut App) {
        let rows: Vec<(&str, String, String)> = rows()
            .map(|(name, label)| {
                (
                    label,
                    format!("levels.{name}"),
                    format!("/log_level {name} {{value}}"),
                )
            })
            .collect();
        let mut inputs: Vec<DebugInput> = rows
            .iter()
            .map(|(label, field, command)| DebugInput {
                label,
                field,
                command,
                kind: DebugInputKind::Select(LEVEL_OPTIONS),
            })
            .collect();
        inputs.push(DebugInput {
            label: "Debounce window (s)",
            field: "debounceSeconds",
            command: "/log_debounce {value}",
            kind: DebugInputKind::Number {
                min: 0.0,
                max: MAX_WINDOW.as_secs_f64(),
                step: 1.0,
            },
        });

        app.add_console_command::<LogLevelsCommand, _>(log_levels)
            .add_console_command::<LogLevelCommand, _>(set_log_level)
            .add_console_command::<LogDebounceCommand, _>(set_log_debounce)
            .add_debug_section(DebugSection {
                title: "Log levels",
                query: "/log_levels",
                fields: &[
                    ("Effective filter", "filter"),
                    ("Repeats hidden since startup", "suppressed"),
                ],
                actions: &[],
                inputs: &inputs,
            });
    }
}

/// Each category's log level (`startup` while it follows the startup filter), the effective
/// filter and the debounce window, as JSON.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/log_levels")]
struct LogLevelsCommand;

fn log_levels(mut input: ConsoleCommand<LogLevelsCommand>, levels: Res<LogLevels>) {
    if let Some(Ok(_)) = input.take() {
        let by_category: Map<String, Value> = rows()
            .map(|(name, _)| {
                let level = level_name(levels.matrix.level(name));
                (name.to_owned(), Value::String(level))
            })
            .collect();
        input.reply_ok(
            json!({
                "levels": by_category,
                "filter": levels.matrix.filter(),
                "debounceSeconds": levels.debounce.window().as_secs_f64(),
                "suppressed": levels.debounce.suppressed(),
            })
            .to_string(),
        );
    }
}

/// Set a category's log level: off, error, warn, info, debug, trace, or startup for the
/// startup filter's.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/log_level")]
struct LogLevelCommand {
    /// default (the bare level: targets no directive names, unset categories included) or a
    /// category from `/log_levels`
    category: String,
    level: String,
}

fn set_log_level(mut input: ConsoleCommand<LogLevelCommand>, mut levels: ResMut<LogLevels>) {
    if let Some(Ok(command)) = input.take() {
        let level = if command.level == STARTUP_LEVEL {
            None
        } else {
            match command.level.parse::<LevelFilter>() {
                Ok(level) => Some(level),
                Err(_) => {
                    input.reply_failed(format!(
                        "unknown level `{}`: use off, error, warn, info, debug, trace or {STARTUP_LEVEL}",
                        command.level
                    ));
                    return;
                }
            }
        };
        match levels.set(&command.category, level) {
            Ok(()) => input.reply_ok(format!(
                "log level {}: {}",
                command.category,
                level_name(level)
            )),
            Err(e) => input.reply_failed(e),
        }
    }
}

/// Hide a message the console and session log showed within this many seconds (whole
/// milliseconds, 60 at most); 0 shows every repeat.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/log_debounce")]
struct LogDebounceCommand {
    seconds: f64,
}

fn set_log_debounce(mut input: ConsoleCommand<LogDebounceCommand>, levels: Res<LogLevels>) {
    if let Some(Ok(command)) = input.take() {
        let max = MAX_WINDOW.as_secs_f64();
        if !(0.0..=max).contains(&command.seconds) {
            input.reply_failed(format!(
                "invalid debounce window `{}`: use 0 to {max} seconds",
                command.seconds
            ));
            return;
        }
        let window = Duration::from_millis((command.seconds * 1000.0).round() as u64);
        levels.set_debounce_window(window);
        input.reply_ok(format!("log debounce window: {}s", window.as_secs_f64()));
    }
}
