//! The Log levels debug panel section: one level per category, the debounce window and what it
//! hid.

use std::time::Duration;

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use serde_json::{json, Map, Value};
use tracing::level_filters::LevelFilter;

use super::{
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

pub(crate) struct LogLevelsDebugPanelPlugin;

impl Plugin for LogLevelsDebugPanelPlugin {
    fn build(&self, app: &mut App) {
        let rows: Vec<(&str, String, String)> = std::iter::once((DEFAULT_CATEGORY, "Default"))
            .chain(CATEGORIES.iter().map(|(name, label, _)| (*name, *label)))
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
                max: 60.0,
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
        let by_category: Map<String, Value> = std::iter::once(DEFAULT_CATEGORY)
            .chain(CATEGORIES.iter().map(|(name, _, _)| *name))
            .map(|name| {
                let level = levels
                    .matrix
                    .level(name)
                    .map_or_else(|| STARTUP_LEVEL.to_owned(), |level| level.to_string());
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
    /// default (targets no category names) or a category from `/log_levels`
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
                level.map_or_else(|| STARTUP_LEVEL.to_owned(), |level| level.to_string())
            )),
            Err(e) => input.reply_failed(e),
        }
    }
}

/// Hide a message the console and session log showed within this many seconds; 0 shows every
/// repeat.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/log_debounce")]
struct LogDebounceCommand {
    seconds: f64,
}

fn set_log_debounce(mut input: ConsoleCommand<LogDebounceCommand>, levels: Res<LogLevels>) {
    if let Some(Ok(command)) = input.take() {
        let Ok(window) = Duration::try_from_secs_f64(command.seconds) else {
            input.reply_failed(format!(
                "invalid debounce window `{}`: use seconds, 0 or more",
                command.seconds
            ));
            return;
        };
        levels.set_debounce_window(window);
        input.reply_ok(format!("log debounce window: {}s", window.as_secs_f64()));
    }
}
