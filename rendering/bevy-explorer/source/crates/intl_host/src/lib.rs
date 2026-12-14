//! The native host of the guest's `Intl`: the answers a scene's locale-sensitive calls need,
//! from ICU4X, with `jiff` for the rules of time zones.
//!
//! The guest's JavaScript (`js-guest/src/intl.js`, where the protocol is written down) sends
//! one request as JSON text and wants the result as JSON text, or an error to throw.
//! [`Host::answer`] is that function. It keeps the formatters it makes, so that a scene
//! formatting or comparing in a loop builds each formatter once.

mod datetime;
mod locale;
mod number;
mod others;
mod text;

use serde::Deserialize;
use serde_json::value::RawValue;
use text::{list, quoted, read, Options, Text};

/// What the host uses where a scene names no locale or no time zone: the user's own.
#[derive(Clone, Debug)]
pub struct Defaults {
    /// A BCP 47 language tag, such as `en-US`.
    pub locale: String,
    /// An IANA time zone name, such as `Europe/London`.
    pub time_zone: String,
}

/// The time zone the machine is set to, by its IANA name: the `TZ` variable where there is one,
/// and the system's own setting otherwise. UTC when neither names a zone.
pub fn system_time_zone() -> String {
    jiff::tz::TimeZone::try_system()
        .ok()
        .and_then(|zone| zone.iana_name().map(str::to_owned))
        .unwrap_or("UTC".to_owned())
}

/// The JavaScript error a request ends in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    RangeError,
    TypeError,
    /// A plain `Error`: the request was not one the guest's shim makes.
    Error,
}

impl ErrorKind {
    /// The name of the error's constructor in JavaScript.
    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::RangeError => "RangeError",
            ErrorKind::TypeError => "TypeError",
            ErrorKind::Error => "Error",
        }
    }
}

/// An error for the guest to throw.
#[derive(Clone, Debug)]
pub struct Failure {
    pub kind: ErrorKind,
    pub message: String,
}

impl Failure {
    pub(crate) fn range(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::RangeError,
            message: message.into(),
        }
    }

    pub(crate) fn other(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Error,
            message: message.into(),
        }
    }

    /// ICU4X could not build a formatter from its own data, which no request should cause.
    pub(crate) fn data(error: impl std::fmt::Display) -> Self {
        Self::other(format!("no locale data: {error}"))
    }
}

#[derive(Deserialize)]
struct Request<'a> {
    kind: String,
    #[serde(borrow)]
    locales: &'a RawValue,
    #[serde(borrow)]
    options: &'a RawValue,
    method: String,
    #[serde(borrow)]
    args: &'a RawValue,
}

enum Formatter {
    DateTime(Box<datetime::DateTimeFormat>),
    Number(Box<number::NumberFormat>),
    Plural(Box<others::PluralRules>),
    List(Box<others::ListFormat>),
    Relative(Box<others::RelativeTimeFormat>),
    Collator(Box<others::Collator>),
}

/// How many formatters a host keeps. A scene that makes formatters without end costs this
/// many: the one used longest ago makes room for a new one.
const KEPT: usize = 64;

struct Kept {
    key: String,
    used: u64,
    formatter: Formatter,
}

/// One scene's `Intl` host.
pub struct Host {
    defaults: Defaults,
    kept: Vec<Kept>,
    uses: u64,
}

impl Host {
    pub fn new(defaults: Defaults) -> Self {
        Self {
            defaults,
            kept: Vec::new(),
            uses: 0,
        }
    }

    /// Changes the locale used where a scene names none. The formatters kept were made with
    /// the old one, and are made again as they are next asked for.
    pub fn set_locale(&mut self, locale: &str) {
        if self.defaults.locale != locale {
            self.defaults.locale = locale.to_owned();
            self.kept.clear();
        }
    }

    /// Answers one request with the JSON text of its result.
    pub fn answer(&mut self, request: &str) -> Result<String, Failure> {
        let request: Request = serde_json::from_str(request)
            .map_err(|error| Failure::other(format!("malformed Intl request: {error}")))?;
        let kind = request.kind.as_str();
        let method = request.method.as_str();
        let tags = || -> Result<Vec<String>, Failure> {
            Ok(read::<Vec<Text>>(request.locales)?
                .into_iter()
                .map(|tag| tag.0)
                .collect())
        };
        match (kind, method) {
            ("Intl", "getCanonicalLocales") => {
                let locales = locale::canonical_list(&tags()?)?;
                Ok(list(
                    locales.iter().map(|locale| quoted(&locale.to_string())),
                ))
            }
            // not of `Intl`: the guest's own `Date` reads local time by this
            ("TimeZone", "offset") => {
                let (milliseconds,): (f64,) = read(request.args)?;
                Ok(datetime::offset_seconds(&self.defaults.time_zone, milliseconds).to_string())
            }
            ("String", "toLocaleLowerCase" | "toLocaleUpperCase") => {
                let (text,): (Text,) = read(request.args)?;
                let locales = locale::canonical_list(&tags()?)?;
                Ok(quoted(&others::cased(
                    &text.0,
                    &locales,
                    &self.defaults,
                    method == "toLocaleUpperCase",
                )))
            }
            (
                "DateTimeFormat" | "NumberFormat" | "PluralRules" | "ListFormat"
                | "RelativeTimeFormat" | "Collator",
                _,
            ) => {
                if method == "supportedLocalesOf" {
                    let locales = locale::canonical_list(&tags()?)?;
                    let service = locale::Service::named(kind);
                    return Ok(list(
                        locales
                            .iter()
                            .filter(|locale| locale::available(locale, service).is_some())
                            .map(|locale| quoted(&locale.to_string())),
                    ));
                }
                let key = format!("{kind}{}{}", request.locales.get(), request.options.get());
                let index = match self.kept.iter().position(|kept| kept.key == key) {
                    Some(index) => index,
                    None => {
                        let formatter =
                            self.make(kind, &tags()?, &Options::read(request.options)?)?;
                        self.keep(key, formatter)
                    }
                };
                self.uses += 1;
                let kept = &mut self.kept[index];
                kept.used = self.uses;
                match (&mut kept.formatter, method) {
                    (Formatter::DateTime(formatter), _) => formatter.call(method, request.args),
                    (Formatter::Number(formatter), _) => formatter.call(method, request.args),
                    (Formatter::Plural(formatter), _) => formatter.call(method, request.args),
                    (Formatter::List(formatter), _) => formatter.call(method, request.args),
                    (Formatter::Relative(formatter), _) => formatter.call(method, request.args),
                    (Formatter::Collator(formatter), _) => formatter.call(method, request.args),
                }
            }
            _ => Err(unknown(kind, method)),
        }
    }

    fn make(&self, kind: &str, tags: &[String], options: &Options) -> Result<Formatter, Failure> {
        let locales = locale::canonical_list(tags)?;
        let defaults = &self.defaults;
        Ok(match kind {
            "DateTimeFormat" => Formatter::DateTime(Box::new(datetime::DateTimeFormat::new(
                &locales, options, defaults,
            )?)),
            "NumberFormat" => Formatter::Number(Box::new(number::NumberFormat::new(
                &locales, options, defaults,
            )?)),
            "PluralRules" => Formatter::Plural(Box::new(others::PluralRules::new(
                &locales, options, defaults,
            )?)),
            "ListFormat" => Formatter::List(Box::new(others::ListFormat::new(
                &locales, options, defaults,
            )?)),
            "RelativeTimeFormat" => Formatter::Relative(Box::new(others::RelativeTimeFormat::new(
                &locales, options, defaults,
            )?)),
            _ => Formatter::Collator(Box::new(others::Collator::new(
                &locales, options, defaults,
            )?)),
        })
    }

    fn keep(&mut self, key: String, formatter: Formatter) -> usize {
        let kept = Kept {
            key,
            used: 0,
            formatter,
        };
        if self.kept.len() < KEPT {
            self.kept.push(kept);
            return self.kept.len() - 1;
        }
        let oldest = (0..self.kept.len())
            .min_by_key(|index| self.kept[*index].used)
            .unwrap_or(0);
        self.kept[oldest] = kept;
        oldest
    }
}

pub(crate) fn unknown(kind: &str, method: &str) -> Failure {
    Failure::other(format!("no Intl request {kind} {method}"))
}

/// Answers one request without keeping anything for the next.
pub fn answer(request: &str, defaults: &Defaults) -> Result<String, Failure> {
    Host::new(defaults.clone()).answer(request)
}
