//! `/log_filter` and the Log levels debug panel section: the startup and current filter, a
//! directives input and a reset to the startup filter.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use serde_json::json;

use super::LogFilter;

/// The argument that restores the startup filter.
const STARTUP_ARGUMENT: &str = "startup";

pub(crate) struct LogLevelsDebugPanelPlugin;

impl Plugin for LogLevelsDebugPanelPlugin {
    fn build(&self, app: &mut App) {
        app.add_console_command::<LogFilterCommand, _>(log_filter)
            .add_debug_section(DebugSection {
                title: "Log levels",
                query: "/log_filter",
                fields: &[
                    ("Startup filter", "startup"),
                    ("Effective filter", "filter"),
                ],
                actions: &[("Reset to startup filter", "/log_filter startup")],
                inputs: &[DebugInput {
                    label: "Filter directives",
                    field: "filter",
                    command: "/log_filter {value}",
                    kind: DebugInputKind::Text,
                }],
            });
    }
}

/// Replace the log level filter: directives in `RUST_LOG` syntax (`comms=debug,scene_runner=trace`;
/// separate arguments are joined with commas), `startup` for the startup filter. With no argument,
/// replies with the startup and current filter as JSON.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/log_filter")]
struct LogFilterCommand {
    directives: Vec<String>,
}

fn log_filter(mut input: ConsoleCommand<LogFilterCommand>, mut filter: ResMut<LogFilter>) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    let result = match command.directives.as_slice() {
        [] => Ok(()),
        [argument] if argument == STARTUP_ARGUMENT => {
            filter.reset();
            Ok(())
        }
        directives => filter.set(&directives.join(",")),
    };
    match result {
        Ok(()) => input.reply_ok(
            json!({ "startup": filter.startup(), "filter": filter.current() }).to_string(),
        ),
        Err(e) => input.reply_failed(e),
    }
}
