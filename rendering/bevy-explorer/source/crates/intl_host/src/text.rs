//! Reading the strings and options of a request, and writing the JSON of an answer.

use crate::Failure;
use serde::de::{Deserializer, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::fmt;
use writeable::{Part, PartsWrite};

/// A string of the scene's. JavaScript strings may hold half of a surrogate pair, which JSON
/// carries as an escape and a Rust string cannot hold, so each is read as U+FFFD.
pub(crate) struct Text(pub String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl Visitor<'_> for Bytes {
            type Value = Text;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_str<E>(self, text: &str) -> Result<Text, E> {
                Ok(Text(text.to_owned()))
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Text, E> {
                Ok(Text(whole(bytes)))
            }
        }
        // asked for as bytes, serde_json hands over a lone surrogate instead of refusing it
        deserializer.deserialize_bytes(Bytes)
    }
}

fn whole(mut bytes: &[u8]) -> String {
    let mut text = String::new();
    loop {
        match std::str::from_utf8(bytes) {
            Ok(rest) => {
                text.push_str(rest);
                return text;
            }
            Err(error) => {
                let (good, bad) = bytes.split_at(error.valid_up_to());
                text.push_str(std::str::from_utf8(good).unwrap_or_default());
                text.push('\u{FFFD}');
                // half a pair is three bytes, which UTF-8 calls three errors
                let half = bad.len() >= 3 && bad[0] == 0xED && bad[1] >= 0xA0;
                let skipped = if half {
                    3
                } else {
                    error.error_len().unwrap_or(bad.len())
                };
                bytes = &bad[skipped.min(bad.len())..];
            }
        }
    }
}

pub(crate) fn read<'a, T: Deserialize<'a>>(json: &'a RawValue) -> Result<T, Failure> {
    serde_json::from_str(json.get())
        .map_err(|error| Failure::other(format!("malformed Intl request: {error}")))
}

/// The options of a request: what the scene set, already converted by the guest.
pub(crate) struct Options(HashMap<String, Value>);

enum Value {
    Flag(bool),
    Number(f64),
    Text(String),
}

impl Options {
    pub fn read(json: &RawValue) -> Result<Self, Failure> {
        let raw: HashMap<String, &RawValue> = read(json)?;
        let mut options = HashMap::new();
        for (name, value) in raw {
            let value = match value.get().as_bytes().first() {
                Some(b'"') => Value::Text(read::<Text>(value)?.0),
                Some(b't' | b'f') => Value::Flag(read(value)?),
                _ => Value::Number(read(value)?),
            };
            options.insert(name, value);
        }
        Ok(Self(options))
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        match self.0.get(name) {
            Some(Value::Text(text)) => Some(text),
            _ => None,
        }
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.0.get(name) {
            Some(Value::Flag(flag)) => Some(*flag),
            Some(Value::Text(text)) => Some(!text.is_empty()),
            Some(Value::Number(number)) => Some(*number != 0.0 && !number.is_nan()),
            None => None,
        }
    }

    /// A number that could not cross as a JSON number crosses as its name.
    pub fn number(&self, name: &str) -> Option<f64> {
        match self.0.get(name) {
            Some(Value::Number(number)) => Some(*number),
            Some(Value::Text(text)) => Some(match text.as_str() {
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ => f64::NAN,
            }),
            Some(Value::Flag(flag)) => Some(f64::from(u8::from(*flag))),
            None => None,
        }
    }

    /// An option that is one of a few strings, as the one of `allowed` it equals.
    pub fn choice(
        &self,
        kind: &str,
        name: &str,
        allowed: &[&'static str],
    ) -> Result<Option<&'static str>, Failure> {
        let Some(value) = self.0.get(name) else {
            return Ok(None);
        };
        let text = match value {
            Value::Text(text) => text.clone(),
            Value::Flag(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
        };
        match allowed.iter().find(|allowed| **allowed == text) {
            Some(found) => Ok(Some(found)),
            None => Err(Failure::range(format!(
                "Value {text} out of range for Intl.{kind} options property {name}"
            ))),
        }
    }
}

pub(crate) fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

/// A JSON object written key by key, so that its keys keep the order they were given in.
pub(crate) struct Object(String);

impl Object {
    pub fn new() -> Self {
        Self(String::from("{"))
    }

    pub fn raw(&mut self, name: &str, json: &str) -> &mut Self {
        if self.0.len() > 1 {
            self.0.push(',');
        }
        self.0.push_str(&quoted(name));
        self.0.push(':');
        self.0.push_str(json);
        self
    }

    pub fn text(&mut self, name: &str, value: &str) -> &mut Self {
        self.raw(name, &quoted(value))
    }

    pub fn maybe(&mut self, name: &str, value: Option<&str>) -> &mut Self {
        match value {
            Some(value) => self.text(name, value),
            None => self,
        }
    }

    pub fn number(&mut self, name: &str, value: u32) -> &mut Self {
        self.raw(name, &value.to_string())
    }

    pub fn flag(&mut self, name: &str, value: bool) -> &mut Self {
        self.raw(name, if value { "true" } else { "false" })
    }

    pub fn finish(&self) -> String {
        format!("{}}}", self.0)
    }
}

pub(crate) fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// One piece of a formatted value: the `type` and `value` of `formatToParts`.
pub(crate) type Piece = (&'static str, String);

pub(crate) fn pieces_json(pieces: &[Piece]) -> String {
    list(pieces.iter().map(|(kind, value)| {
        let mut piece = Object::new();
        piece.text("type", kind).text("value", value);
        piece.finish()
    }))
}

pub(crate) fn joined(pieces: &[Piece]) -> String {
    pieces.iter().map(|(_, value)| value.as_str()).collect()
}

/// Collects what an ICU4X formatter writes, with the parts each run of text was written
/// under, outermost first. Two runs under the same part stay apart when the formatter opened
/// that part twice.
#[derive(Default)]
pub(crate) struct Runs {
    open: Vec<(Part, u32)>,
    opened: u32,
    pub runs: Vec<(Vec<Part>, String)>,
    last: Vec<u32>,
}

impl fmt::Write for Runs {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.is_empty() {
            return Ok(());
        }
        let ids: Vec<u32> = self.open.iter().map(|(_, id)| *id).collect();
        match self.runs.last_mut() {
            Some((_, run)) if self.last == ids => run.push_str(text),
            _ => {
                self.runs.push((
                    self.open.iter().map(|(part, _)| *part).collect(),
                    text.to_owned(),
                ));
                self.last = ids;
            }
        }
        Ok(())
    }
}

impl PartsWrite for Runs {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut write: impl FnMut(&mut Self) -> fmt::Result,
    ) -> fmt::Result {
        self.opened += 1;
        self.open.push((part, self.opened));
        let result = write(self);
        self.open.pop();
        result
    }
}
