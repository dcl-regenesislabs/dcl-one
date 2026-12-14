//! The text of a tracing event, for a layer that writes or keeps it.

use std::fmt::{Debug, Write};

use bevy::log::tracing::field::{Field, Visit};

/// An event's fields: the message, the other fields as ` name=value` after it (as the console
/// layer prints them), and the `log` bridge's own. Record an event into one with
/// `event.record(&mut fields)`.
#[derive(Default)]
pub struct Fields {
    message: String,
    others: String,
    log_target: Option<String>,
    log_file: Option<String>,
    log_line: Option<u32>,
}

impl Fields {
    /// The target an event from the `log` crate carries; the event's own is the bridge's.
    pub fn log_target(&self) -> Option<&str> {
        self.log_target.as_deref()
    }

    /// The source file an event from the `log` crate carries.
    pub fn log_file(&self) -> Option<&str> {
        self.log_file.as_deref()
    }

    /// The source line an event from the `log` crate carries.
    pub fn log_line(&self) -> Option<u32> {
        self.log_line
    }

    /// The message, then the other fields as ` name=value`.
    pub fn message(&self) -> String {
        if self.message.is_empty() {
            self.others.trim_start().to_owned()
        } else {
            format!("{}{}", self.message, self.others)
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message.push_str(value),
            "log.target" => self.log_target = Some(value.to_owned()),
            "log.file" => self.log_file = Some(value.to_owned()),
            _ => self.record_debug(field, &value),
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "log.line" {
            self.log_line = u32::try_from(value).ok();
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        match field.name() {
            "message" => {
                let _ = write!(self.message, "{value:?}");
            }
            name if name.starts_with("log.") => {}
            name => {
                let _ = write!(self.others, " {name}={value:?}");
            }
        }
    }
}
