//! `Intl.DateTimeFormat`.
//!
//! ECMA-402 lets a scene pick each field and its width on its own (`{ month: "short", day:
//! "2-digit" }`). ICU4X does not: it offers a few sets of fields, each in three lengths, and
//! has the locale's pattern for those. So a request is answered in two steps. The nearest set
//! and length ICU4X has gives the locale's pattern, with its order and punctuation. Then the
//! widths in that pattern are set to the ones the scene asked for, as ICU's own pattern
//! generator does after finding its best match, and the date is formatted with the result.
//! The second step needs the calendar at compile time, and is done for the Gregorian one,
//! which is what a scene gets unless it asks otherwise. A date in another calendar is
//! formatted with ICU4X's pattern as it stands.
//!
//! `jiff` says what the clock reads in a time zone at an instant. ICU4X then names the zone.

use crate::locale::{self, Keyword, Service};
use crate::text::{joined, pieces_json, quoted, read, Object, Options, Piece, Runs};
use crate::{unknown, Defaults, Failure};
use icu::calendar::{AnyCalendarKind, Date, Gregorian, Iso};
use icu::datetime::fieldsets::builder::{DateFields, FieldSetBuilder, ZoneStyle};
use icu::datetime::fieldsets::enums::CompositeFieldSet;
use icu::datetime::options::{Alignment, Length, SubsecondDigits, TimePrecision, YearStyle};
use icu::datetime::pattern::{DateTimePattern, FixedCalendarDateTimeNames};
use icu::datetime::DateTimeFormatter;
use icu::locale::Locale;
use icu::time::zone::iana::IanaParserExtended;
use icu::time::zone::models::AtTime;
use icu::time::zone::{IanaParser, UtcOffset};
use icu::time::{DateTime, Time, TimeZone, TimeZoneInfo, ZonedDateTime};
use serde_json::value::RawValue;
use std::collections::HashMap;
use writeable::{Part, TryWriteable, Writeable};

const KIND: &str = "DateTimeFormat";

// ---- time zones ----

struct Zone {
    /// What `resolvedOptions().timeZone` reports.
    name: String,
    rules: jiff::tz::TimeZone,
    /// ICU4X's name for the zone, by which it finds what the zone is called.
    id: TimeZone,
}

/// Names that all mean UTC, and that V8 reports as "UTC".
const UTC_NAMES: [&str; 18] = [
    "utc",
    "etc/utc",
    "etc/gmt",
    "gmt",
    "etc/uct",
    "uct",
    "etc/zulu",
    "zulu",
    "etc/universal",
    "universal",
    "etc/greenwich",
    "greenwich",
    "gmt0",
    "etc/gmt0",
    "gmt+0",
    "gmt-0",
    "etc/gmt+0",
    "etc/gmt-0",
];

/// An offset given as a time zone: `+01:00`, `-0530` or `+01`.
fn offset_minutes(name: &str) -> Option<i32> {
    let bytes = name.as_bytes();
    let sign = match bytes.first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return None,
    };
    let digits: Vec<i32> = match bytes.len() {
        3 => vec![bytes[1], bytes[2], b'0', b'0'],
        5 => vec![bytes[1], bytes[2], bytes[3], bytes[4]],
        6 if bytes[3] == b':' => vec![bytes[1], bytes[2], bytes[4], bytes[5]],
        _ => return None,
    }
    .into_iter()
    .map(|byte| {
        if byte.is_ascii_digit() {
            i32::from(byte - b'0')
        } else {
            -1
        }
    })
    .collect();
    if digits.contains(&-1) {
        return None;
    }
    let (hours, minutes) = (digits[0] * 10 + digits[1], digits[2] * 10 + digits[3]);
    (hours < 24 && minutes < 60).then_some(sign * (hours * 60 + minutes))
}

fn zone(name: &str) -> Result<Zone, Failure> {
    let invalid = || Failure::range(format!("Invalid time zone specified: {name}"));
    if let Some(minutes) = offset_minutes(name) {
        let offset = jiff::tz::Offset::from_seconds(minutes * 60).map_err(|_| invalid())?;
        let (hours, minutes) = (minutes.abs() / 60, minutes.abs() % 60);
        let sign = if name.starts_with('-') { '-' } else { '+' };
        return Ok(Zone {
            name: format!("{sign}{hours:02}:{minutes:02}"),
            rules: jiff::tz::TimeZone::fixed(offset),
            id: TimeZone::UNKNOWN,
        });
    }
    if UTC_NAMES.contains(&name.to_ascii_lowercase().as_str()) {
        return Ok(Zone {
            name: "UTC".to_owned(),
            rules: jiff::tz::TimeZone::UTC,
            id: IanaParser::new().parse("UTC"),
        });
    }
    let parsed = IanaParserExtended::new().parse(name);
    if parsed.time_zone == TimeZone::UNKNOWN {
        return Err(invalid());
    }
    let rules = jiff::tz::TimeZone::get(parsed.canonical)
        .or_else(|_| jiff::tz::TimeZone::get(parsed.normalized))
        .map_err(|_| invalid())?;
    Ok(Zone {
        name: parsed.canonical.to_owned(),
        rules,
        id: parsed.time_zone,
    })
}

/// Seconds east of UTC in a zone at an instant, and none in a zone that is not known.
pub(crate) fn offset_seconds(time_zone: &str, milliseconds: f64) -> i32 {
    zone(time_zone).map_or(0, |zone| zone.moment(milliseconds).offset)
}

/// A date and time with its zone, as ICU4X takes one to format.
type Zoned = ZonedDateTime<Iso, TimeZoneInfo<AtTime>>;

/// What the clock reads somewhere at an instant.
struct Moment {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    nanosecond: u32,
    /// seconds east of UTC
    offset: i32,
}

impl Zone {
    fn moment(&self, milliseconds: f64) -> Moment {
        let milliseconds = milliseconds as i64;
        if let Ok(timestamp) = jiff::Timestamp::from_millisecond(milliseconds) {
            let zoned = timestamp.to_zoned(self.rules.clone());
            return Moment {
                year: i32::from(zoned.year()),
                month: zoned.month() as u8,
                day: zoned.day() as u8,
                hour: zoned.hour() as u8,
                minute: zoned.minute() as u8,
                second: zoned.second() as u8,
                nanosecond: zoned.subsec_nanosecond() as u32,
                offset: zoned.offset().seconds(),
            };
        }
        // A Date reaches some 270,000 years either side of 1970 and jiff 10,000. Out there
        // no zone has rules, so the clock is read in UTC.
        let (days, of_day) = (
            milliseconds.div_euclid(86_400_000),
            milliseconds.rem_euclid(86_400_000),
        );
        // the days-to-date arithmetic of the proleptic Gregorian calendar
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let month = if shifted_month < 10 {
            shifted_month + 3
        } else {
            shifted_month - 9
        };
        Moment {
            year: (year_of_era + era * 400 + i64::from(month <= 2)) as i32,
            month: month as u8,
            day: (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u8,
            hour: (of_day / 3_600_000) as u8,
            minute: (of_day / 60_000 % 60) as u8,
            second: (of_day / 1000 % 60) as u8,
            nanosecond: (of_day % 1000) as u32 * 1_000_000,
            offset: 0,
        }
    }

    fn date_time(&self, milliseconds: f64) -> Result<Zoned, Failure> {
        let invalid = |_| Failure::range("Invalid time value");
        let moment = self.moment(milliseconds);
        let date = Date::try_new_iso(moment.year, moment.month, moment.day).map_err(invalid)?;
        let time = Time::try_new(moment.hour, moment.minute, moment.second, moment.nanosecond)
            .map_err(invalid)?;
        let offset = UtcOffset::try_from_seconds(moment.offset).ok();
        let zone = self
            .id
            .with_offset(offset)
            .at_date_time_iso(DateTime { date, time });
        Ok(ZonedDateTime { date, time, zone })
    }
}

// ---- patterns ----

/// A date pattern of UTS 35 in pieces: a field is a letter and how many times it is written,
/// and anything else is kept as it was written, quotes included.
enum Token {
    Field(char, usize),
    Other(String),
}

fn tokens(pattern: &str) -> Vec<Token> {
    let characters: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < characters.len() {
        let character = characters[at];
        let start = at;
        if character.is_ascii_alphabetic() {
            while at < characters.len() && characters[at] == character {
                at += 1;
            }
            tokens.push(Token::Field(character, at - start));
        } else if character == '\'' {
            // quoted text runs to the next quote that is not doubled
            at += 1;
            while at < characters.len() {
                if characters[at] == '\'' {
                    at += 1;
                    if characters.get(at) != Some(&'\'') {
                        break;
                    }
                }
                at += 1;
            }
            tokens.push(Token::Other(
                characters[start..at.min(characters.len())].iter().collect(),
            ));
        } else {
            at += 1;
            tokens.push(Token::Other(character.to_string()));
        }
    }
    tokens
}

/// The widths a scene asked for, to be written over those of the locale's pattern.
#[derive(Default)]
struct Widths {
    weekday: Option<&'static str>,
    era: Option<&'static str>,
    year: Option<&'static str>,
    month: Option<&'static str>,
    day: Option<&'static str>,
    hour: Option<&'static str>,
    /// The hour cycle, when the scene or its locale named one.
    hour_cycle: Option<&'static str>,
    /// Two shapes for which V8 writes a number with one digit where the locale's pattern
    /// has two: the hour of `{ hour: "numeric", minute: "2-digit" }` on the locale's own
    /// 24-hour clock, with no seconds and no zone, and the day of `{ month: "2-digit",
    /// day: "numeric" }`. In both, ICU's pattern generator finds no pattern made for those
    /// widths and sets each field's.
    one_digit_hour: bool,
    one_digit_day: bool,
}

fn named_width(width: &str) -> usize {
    match width {
        "long" => 4,
        "narrow" => 5,
        _ => 3,
    }
}

impl Widths {
    /// The locale's pattern with the scene's widths. "numeric" leaves a field as the locale
    /// writes it, which may be with two digits; V8 does the same.
    fn over(&self, pattern: &str) -> String {
        let mut adjusted = String::new();
        for token in tokens(pattern) {
            let (letter, count) = match token {
                Token::Other(text) => {
                    adjusted.push_str(&text);
                    continue;
                }
                Token::Field(letter, count) => (letter, count),
            };
            let (letter, count) = match (letter, self) {
                (
                    'y',
                    Widths {
                        year: Some("2-digit"),
                        ..
                    },
                ) => ('y', 2),
                ('y', Widths { year: Some(_), .. }) => ('y', 1),
                (
                    'M' | 'L',
                    Widths {
                        month: Some("2-digit"),
                        ..
                    },
                ) if count <= 2 => (letter, 2),
                (
                    'M' | 'L',
                    Widths {
                        month: Some(width @ ("short" | "long" | "narrow")),
                        ..
                    },
                ) if count >= 3 => (letter, named_width(width)),
                (
                    'd',
                    Widths {
                        day: Some("2-digit"),
                        ..
                    },
                ) => ('d', 2),
                (
                    'd',
                    Widths {
                        one_digit_day: true,
                        ..
                    },
                ) => ('d', 1),
                (
                    'E' | 'c',
                    Widths {
                        weekday: Some(width),
                        ..
                    },
                ) => (letter, named_width(width)),
                (
                    'G',
                    Widths {
                        era: Some(width), ..
                    },
                ) => (
                    'G',
                    if *width == "short" {
                        1
                    } else {
                        named_width(width)
                    },
                ),
                ('h' | 'H' | 'K' | 'k', _) => {
                    let twelve = matches!(letter, 'h' | 'K');
                    let letter = match self.hour_cycle {
                        Some("h11") if twelve => 'K',
                        Some("h12") if twelve => 'h',
                        Some("h23" | "h24") if !twelve => 'H',
                        _ => letter,
                    };
                    // V8 writes a 12-hour clock's hour with one digit unless asked for two,
                    // and a 24-hour clock's as the locale does
                    let count = match self.hour {
                        Some("2-digit") => 2,
                        Some(_) if twelve || self.one_digit_hour => 1,
                        _ => count,
                    };
                    (letter, count)
                }
                _ => (letter, count),
            };
            adjusted.extend(std::iter::repeat_n(letter, count));
        }
        adjusted
    }
}

/// What `resolvedOptions()` says of the fields: read off the pattern, as V8 reads it off
/// ICU's, so that it reports what will be printed rather than what was asked for.
fn describe_fields(pattern: &str, to_24: bool, object: &mut Object) {
    let fields: Vec<(char, usize)> = tokens(pattern)
        .into_iter()
        .filter_map(|token| match token {
            Token::Field(letter, count) => Some((letter, count)),
            Token::Other(_) => None,
        })
        .collect();
    let field = |letters: &[char]| {
        fields
            .iter()
            .find(|(letter, _)| letters.contains(letter))
            .copied()
    };
    let name = |count: usize| match count {
        4 => "long",
        5 => "narrow",
        _ => "short",
    };
    let digits = |count: usize| if count == 2 { "2-digit" } else { "numeric" };
    if let Some((letter, _)) = field(&['h', 'H', 'K', 'k']) {
        let cycle = match letter {
            'h' => "h12",
            'K' => "h11",
            'H' if to_24 => "h24",
            _ => "h23",
        };
        object
            .text("hourCycle", cycle)
            .flag("hour12", matches!(letter, 'h' | 'K'));
    }
    if let Some((_, count)) = field(&['E', 'c']) {
        object.text("weekday", name(count));
    }
    if let Some((_, count)) = field(&['G']) {
        object.text("era", name(count));
    }
    if let Some((_, count)) = field(&['y']) {
        object.text("year", digits(count));
    }
    if let Some((_, count)) = field(&['M', 'L']) {
        object.text(
            "month",
            if count <= 2 {
                digits(count)
            } else {
                name(count)
            },
        );
    }
    if let Some((_, count)) = field(&['d']) {
        object.text("day", digits(count));
    }
    if let Some((_, count)) = field(&['B']) {
        object.text("dayPeriod", name(count));
    }
    if let Some((_, count)) = field(&['h', 'H', 'K', 'k']) {
        object.text("hour", digits(count));
    }
    if let Some((_, count)) = field(&['m']) {
        object.text("minute", digits(count));
    }
    if let Some((_, count)) = field(&['s']) {
        object.text("second", digits(count));
    }
    if let Some((_, count)) = field(&['S']) {
        object.number("fractionalSecondDigits", count as u32);
    }
    let zone = match field(&['z', 'O', 'v']) {
        Some(('z', 4)) => Some("long"),
        Some(('z', _)) => Some("short"),
        Some(('O', 4)) => Some("longOffset"),
        Some(('O', _)) => Some("shortOffset"),
        Some(('v', 4)) => Some("longGeneric"),
        Some(('v', _)) => Some("shortGeneric"),
        _ => None,
    };
    object.maybe("timeZoneName", zone);
}

// ---- the formatter ----

type Skeleton = DateTimeFormatter<CompositeFieldSet>;

/// Where the pattern for a date comes from.
enum Source {
    /// The locale's pattern for the nearest set of fields ICU4X has.
    Skeleton(Box<Skeleton>),
    /// The same, with the date in it exchanged for another: the pattern of `whole` holds
    /// that of `date`, which is replaced by that of `named`. For a scene that asks for a
    /// short month and a time in a locale whose medium date writes the month as a number
    /// (de: 04.07.2026, 13:05). The long date has the month's name; the medium pattern has
    /// the way the locale joins a date to a time at that length.
    Exchanged {
        whole: Box<Skeleton>,
        date: Box<Skeleton>,
        named: Box<Skeleton>,
    },
    /// Minutes and seconds with no hour, which ICU4X has no set for.
    Fixed(String),
}

impl Source {
    /// The locale's pattern for a date at this instant.
    fn pattern(&self, when: &Zoned) -> String {
        match self {
            Source::Skeleton(formatter) => formatter.format(when).pattern().to_string(),
            Source::Exchanged { whole, date, named } => {
                let whole = whole.format(when).pattern().to_string();
                let date = date.format(when).pattern().to_string();
                whole.replacen(&date, &named.format(when).pattern().to_string(), 1)
            }
            Source::Fixed(pattern) => pattern.clone(),
        }
    }

    /// The formatter that writes dates when the pattern cannot be filled in here.
    fn formatter(&self) -> Option<&Skeleton> {
        match self {
            Source::Skeleton(formatter) => Some(formatter),
            Source::Exchanged { whole, .. } => Some(whole),
            Source::Fixed(_) => None,
        }
    }
}

pub(crate) struct DateTimeFormat {
    zone: Zone,
    source: Source,
    /// The names and digits a pattern is filled in with. Absent for a calendar other than the
    /// Gregorian, whose dates the skeleton's own formatter writes.
    names: Option<Box<FixedCalendarDateTimeNames<Gregorian, CompositeFieldSet>>>,
    widths: Widths,
    /// The patterns made so far, by the locale's pattern each was made from.
    patterns: HashMap<String, DateTimePattern>,
    resolved: String,
}

fn calendar_name(kind: AnyCalendarKind) -> &'static str {
    match kind {
        AnyCalendarKind::Buddhist => "buddhist",
        AnyCalendarKind::Chinese => "chinese",
        AnyCalendarKind::Coptic => "coptic",
        AnyCalendarKind::Dangi => "dangi",
        AnyCalendarKind::Ethiopian => "ethiopic",
        AnyCalendarKind::EthiopianAmeteAlem => "ethioaa",
        AnyCalendarKind::Hebrew => "hebrew",
        AnyCalendarKind::Indian => "indian",
        AnyCalendarKind::HijriTabularTypeIIFriday => "islamic-civil",
        AnyCalendarKind::HijriTabularTypeIIThursday => "islamic-tbla",
        AnyCalendarKind::HijriUmmAlQura => "islamic-umalqura",
        AnyCalendarKind::Japanese => "japanese",
        AnyCalendarKind::Persian => "persian",
        AnyCalendarKind::Roc => "roc",
        _ => "gregory",
    }
}

const CALENDARS: [&str; 15] = [
    "buddhist",
    "chinese",
    "coptic",
    "dangi",
    "ethioaa",
    "ethiopic",
    "gregory",
    "hebrew",
    "indian",
    "islamic-civil",
    "islamic-tbla",
    "islamic-umalqura",
    "japanese",
    "persian",
    "roc",
];

impl DateTimeFormat {
    pub fn new(
        locales: &[Locale],
        options: &Options,
        defaults: &Defaults,
    ) -> Result<Self, Failure> {
        let resolved = locale::resolve(locales, defaults, Service::DateTime);
        let calendar = Keyword::resolve(&resolved, "ca", options.text("calendar"), |name| {
            CALENDARS.contains(&name)
        });
        let numbering = Keyword::resolve(
            &resolved,
            "nu",
            options.text("numberingSystem"),
            locale::numbering_system,
        );
        let hour12 = options.flag("hour12");
        let cycles = ["h11", "h12", "h23", "h24"];
        let cycle_option = match hour12 {
            Some(true) => Some("h12"),
            Some(false) => Some("h23"),
            None => options.choice(KIND, "hourCycle", &cycles)?,
        };
        let mut cycle = Keyword::resolve(&resolved, "hc", cycle_option, |cycle| {
            cycles.contains(&cycle)
        });
        if hour12.is_some() {
            // `hour12` decides, and what the locale said of hour cycles is not reported
            cycle = Keyword::resolve(
                &locale::resolve(&[], defaults, Service::DateTime),
                "hc",
                cycle_option,
                |_| true,
            );
        }
        let zone = zone(options.text("timeZone").unwrap_or(&defaults.time_zone))?;

        let choice = |name: &str, allowed: &[&'static str]| options.choice(KIND, name, allowed);
        let names = ["narrow", "short", "long"];
        let digits = ["2-digit", "numeric"];
        let styles = ["full", "long", "medium", "short"];
        let weekday = choice("weekday", &names)?;
        let era = choice("era", &names)?;
        let year = choice("year", &digits)?;
        let month = choice("month", &["2-digit", "numeric", "narrow", "short", "long"])?;
        let day = choice("day", &digits)?;
        let hour = choice("hour", &digits)?;
        let minute = choice("minute", &digits)?;
        let second = choice("second", &digits)?;
        let subseconds = options
            .number("fractionalSecondDigits")
            .filter(|digits| (1.0..=3.0).contains(digits));
        let zone_name = choice(
            "timeZoneName",
            &[
                "short",
                "long",
                "shortOffset",
                "longOffset",
                "shortGeneric",
                "longGeneric",
            ],
        )?;
        let date_style = choice("dateStyle", &styles)?;
        let time_style = choice("timeStyle", &styles)?;
        let styled = date_style.is_some() || time_style.is_some();

        // ---- the nearest set of fields ICU4X has ----
        let mut builder = FieldSetBuilder::new();
        let mut fixed = None;
        if styled {
            builder.date_fields = date_style.map(|style| {
                if style == "full" {
                    DateFields::YMDE
                } else {
                    DateFields::YMD
                }
            });
            builder.length = Some(match date_style {
                Some("full" | "long") => Length::Long,
                Some("short") => Length::Short,
                _ => Length::Medium,
            });
            builder.time_precision = time_style.map(|style| match style {
                "short" => TimePrecision::Minute,
                _ => TimePrecision::Second,
            });
            builder.zone_style = match time_style {
                Some("full") => Some(ZoneStyle::SpecificLong),
                Some("long") => Some(ZoneStyle::SpecificShort),
                _ => None,
            };
        } else {
            let timed = hour.is_some();
            let has_date = weekday.is_some()
                || era.is_some()
                || year.is_some()
                || month.is_some()
                || day.is_some();
            if !timed && (minute.is_some() || second.is_some()) && !has_date && zone_name.is_none()
            {
                let fraction = subseconds
                    .map(|digits| format!(".{}", "S".repeat(digits as usize)))
                    .unwrap_or_default();
                fixed = Some(
                    match (minute.is_some(), second.is_some() || subseconds.is_some()) {
                        (true, true) => format!("mm:ss{fraction}"),
                        (true, false) => "m".to_owned(),
                        _ => format!("s{fraction}"),
                    },
                );
            }
            // an era is written with a year, and a time or a zone with a whole date
            let with_year = year.is_some() || era.is_some();
            let whole = timed || minute.is_some() || second.is_some() || zone_name.is_some();
            builder.date_fields =
                match (with_year, month.is_some(), day.is_some(), weekday.is_some()) {
                    (false, false, false, false) => None,
                    (false, false, false, true) => Some(DateFields::E),
                    (false, false, true, false) => Some(DateFields::D),
                    (false, false, true, true) => Some(DateFields::DE),
                    (false, true, false, false) if !whole => Some(DateFields::M),
                    (false, true, _, false) => Some(DateFields::MD),
                    (false, true, _, true) => Some(DateFields::MDE),
                    (true, false, false, false) if !whole => Some(DateFields::Y),
                    (true, true, false, false) if !whole => Some(DateFields::YM),
                    (true, _, _, false) => Some(DateFields::YMD),
                    (true, _, _, true) => Some(DateFields::YMDE),
                };
            // The length is the month's alone, as it is in ICU, where the month decides how a
            // date and a time are joined. The other widths are written over the pattern.
            builder.length = Some(match month {
                Some("long") => Length::Long,
                Some("short" | "narrow") => Length::Medium,
                _ => Length::Short,
            });
            // A locale may write padded numbers in another order than plain ones (en-CA has
            // 7/3/2026 and 2026-07-03). ICU4X keeps that pattern under "column" alignment,
            // which pads every number, so it is asked for when the scene pads all of them.
            let numbers = [
                month.filter(|month| matches!(*month, "numeric" | "2-digit")),
                day,
                hour,
            ];
            if numbers.iter().flatten().count() > 0
                && numbers.iter().flatten().all(|width| *width == "2-digit")
            {
                builder.alignment = Some(Alignment::Column);
            }
            if with_year {
                builder.year_style = Some(if era.is_some() {
                    YearStyle::WithEra
                } else {
                    YearStyle::Full
                });
            }
            if timed || minute.is_some() || second.is_some() {
                builder.time_precision = Some(
                    match (second.is_some() || subseconds.is_some(), subseconds) {
                        (true, Some(digits)) => TimePrecision::Subsecond(match digits as u8 {
                            1 => SubsecondDigits::S1,
                            2 => SubsecondDigits::S2,
                            _ => SubsecondDigits::S3,
                        }),
                        (true, None) => TimePrecision::Second,
                        (false, _) if minute.is_some() => TimePrecision::Minute,
                        _ => TimePrecision::Hour,
                    },
                );
            }
            builder.zone_style = zone_name.map(|name| match name {
                "long" => ZoneStyle::SpecificLong,
                "shortOffset" => ZoneStyle::LocalizedOffsetShort,
                "longOffset" => ZoneStyle::LocalizedOffsetLong,
                "shortGeneric" => ZoneStyle::GenericShort,
                "longGeneric" => ZoneStyle::GenericLong,
                _ => ZoneStyle::SpecificShort,
            });
        }
        let field_set = builder.clone().build_composite().or_else(|_| {
            // nothing here should be refused, and if something is, a plain date is the answer
            let mut plain = FieldSetBuilder::new();
            plain.date_fields = Some(DateFields::YMD);
            plain.length = Some(Length::Short);
            plain.build_composite()
        });
        let field_set = field_set.map_err(Failure::data)?;

        // ---- the locale, with what the scene chose of calendar, digits and hour cycle ----
        // ICU4X knows no clock that runs from 1 to 24: it is asked for 0 to 23, and the
        // pattern's letter is changed afterwards
        let cycle_asked = cycle
            .value
            .as_deref()
            .map(|cycle| if cycle == "h24" { "h23" } else { cycle });
        let cycle_used = Keyword::resolve(
            &locale::resolve(&[], defaults, Service::DateTime),
            "hc",
            cycle_asked,
            |_| true,
        );
        let used = locale::used(&resolved.base, &[&calendar, &numbering, &cycle_used]);
        let reported = locale::reported(&resolved.base, &[&calendar, &numbering, &cycle]);
        let make = |field_set: CompositeFieldSet| {
            DateTimeFormatter::try_new((&used).into(), field_set).or_else(|_| {
                // a calendar ICU4X cannot format in is answered in the Gregorian one
                let gregorian = Keyword::resolve(
                    &locale::resolve(&[], defaults, Service::DateTime),
                    "ca",
                    Some("gregory"),
                    |_| true,
                );
                let used = locale::used(&resolved.base, &[&gregorian, &numbering, &cycle_used]);
                DateTimeFormatter::try_new((&used).into(), field_set)
            })
        };
        let formatter = make(field_set).map_err(Failure::data)?;
        let calendar_kind = formatter.calendar().kind();
        let mut source = Source::Skeleton(Box::new(formatter));
        if matches!(month, Some("short" | "narrow")) {
            // Some locales write the month as a number at medium length (de: 04.07.2026). A
            // scene that asks for a short month wants its name, which the long pattern has.
            let sample = zone.date_time(978_350_400_000.0)?;
            let numeric = tokens(&source.pattern(&sample))
                .iter()
                .any(|token| matches!(token, Token::Field('M' | 'L', 1 | 2)));
            let mut date_only = builder.clone();
            date_only.time_precision = None;
            date_only.zone_style = None;
            let medium = date_only.clone().build_composite();
            date_only.length = Some(Length::Long);
            let long = date_only.build_composite();
            if let (true, Ok(medium), Ok(long)) = (numeric, medium, long) {
                let named = Box::new(make(long).map_err(Failure::data)?);
                source = match (
                    source,
                    builder.time_precision.is_some() || builder.zone_style.is_some(),
                ) {
                    (Source::Skeleton(whole), true) => Source::Exchanged {
                        whole,
                        date: Box::new(make(medium).map_err(Failure::data)?),
                        named,
                    },
                    _ => Source::Skeleton(named),
                };
            }
        }
        let names = match calendar_kind {
            AnyCalendarKind::Gregorian => Some(Box::new(
                FixedCalendarDateTimeNames::<Gregorian, CompositeFieldSet>::try_new((&used).into())
                    .map_err(Failure::data)?,
            )),
            _ => None,
        };
        let widths = match styled {
            true => Widths {
                hour: Some("numeric"),
                hour_cycle: cycle_static(&cycle),
                ..Default::default()
            },
            false => Widths {
                weekday,
                era,
                year,
                month,
                day,
                hour,
                hour_cycle: cycle_static(&cycle),
                one_digit_hour: hour == Some("numeric")
                    && minute == Some("2-digit")
                    && second.is_none()
                    && subseconds.is_none()
                    && zone_name.is_none()
                    && cycle.value.is_none(),
                one_digit_day: month == Some("2-digit") && day == Some("numeric"),
            },
        };

        let mut format = Self {
            zone,
            source: match fixed {
                Some(pattern) => Source::Fixed(pattern),
                None => source,
            },
            names,
            widths,
            patterns: HashMap::new(),
            resolved: String::new(),
        };

        // ---- what resolvedOptions() says ----
        let mut object = Object::new();
        object.text("locale", &reported.to_string());
        object.text("calendar", calendar_name(calendar_kind));
        let numbering = numbering
            .value
            .clone()
            .unwrap_or_else(|| locale::default_numbering_system(&resolved.base));
        object
            .text("numberingSystem", &numbering)
            .text("timeZone", &format.zone.name);
        // any instant does: the fields of a pattern are the same for every date
        let pattern = format.pattern_at(978_350_400_000.0).unwrap_or_default();
        let to_24 = format.widths.hour_cycle == Some("h24");
        if styled {
            let mut fields = Object::new();
            describe_fields(&pattern, to_24, &mut fields);
            let fields = fields.finish();
            if time_style.is_some() {
                for name in ["hourCycle", "hour12"] {
                    let key = format!("\"{name}\":");
                    if let Some(at) = fields.find(&key) {
                        let value = &fields[at + key.len()..];
                        let end = value.find([',', '}']).unwrap_or(value.len());
                        object.raw(name, &value[..end]);
                    }
                }
            }
            object
                .maybe("dateStyle", date_style)
                .maybe("timeStyle", time_style);
        } else {
            describe_fields(&pattern, to_24, &mut object);
        }
        format.resolved = object.finish();
        Ok(format)
    }

    /// The pattern a date at this instant is written with, the scene's widths applied.
    fn pattern_at(&mut self, milliseconds: f64) -> Result<String, Failure> {
        let when = self.zone.date_time(milliseconds)?;
        let pattern = self.source.pattern(&when);
        Ok(if self.names.is_some() {
            self.widths.over(&pattern)
        } else {
            pattern
        })
    }

    fn pieces(&mut self, milliseconds: f64) -> Result<Vec<Piece>, Failure> {
        let when = self.zone.date_time(milliseconds)?;
        let mut runs = Runs::default();
        let mut written = false;
        if let Some(names) = &mut self.names {
            let source = self.source.pattern(&when);
            let widths = &self.widths;
            let pattern = self.patterns.entry(source).or_insert_with_key(|source| {
                let adjusted = widths.over(source);
                DateTimePattern::try_from_pattern_str(&adjusted)
                    .or_else(|_| DateTimePattern::try_from_pattern_str(source))
                    .unwrap_or_else(|_| {
                        DateTimePattern::try_from_pattern_str("y-MM-dd").expect("a valid pattern")
                    })
            });
            let gregorian = ZonedDateTime {
                date: when.date.to_calendar(Gregorian),
                time: when.time,
                zone: when.zone,
            };
            if let Ok(formatter) = names.include_for_pattern(pattern) {
                let _ = formatter.format(&gregorian).try_write_to_parts(&mut runs);
                written = true;
            }
        }
        if !written {
            if let Some(formatter) = self.source.formatter() {
                let _ = formatter.format(&when).write_to_parts(&mut runs);
            }
        }
        let mut pieces: Vec<Piece> = Vec::new();
        for (parts, mut text) in runs.runs {
            let kind = piece_kind(&parts);
            // ICU4X has no clock that runs from 1 to 24, so its midnight is renamed
            if kind == "hour"
                && self.widths.hour_cycle == Some("h24")
                && (text == "0" || text == "00")
            {
                text = "24".to_owned();
            }
            match pieces.last_mut() {
                Some((last, value)) if *last == "literal" && kind == "literal" => {
                    value.push_str(&text)
                }
                _ => pieces.push((kind, text)),
            }
        }
        Ok(pieces)
    }

    pub fn call(&mut self, method: &str, args: &RawValue) -> Result<String, Failure> {
        match method {
            "resolvedOptions" => Ok(self.resolved.clone()),
            "format" | "formatToParts" => {
                let (milliseconds,): (f64,) = read(args)?;
                if !milliseconds.is_finite() || milliseconds.abs() > 8.64e15 {
                    return Err(Failure::range("Invalid time value"));
                }
                let pieces = self.pieces(milliseconds)?;
                Ok(if method == "format" {
                    quoted(&joined(&pieces))
                } else {
                    pieces_json(&pieces)
                })
            }
            _ => Err(unknown(KIND, method)),
        }
    }
}

fn cycle_static(cycle: &Keyword) -> Option<&'static str> {
    ["h11", "h12", "h23", "h24"]
        .into_iter()
        .find(|name| cycle.value.as_deref() == Some(name))
}

/// The `type` of `formatToParts` for a run of text ICU4X wrote under these parts.
fn piece_kind(parts: &[Part]) -> &'static str {
    use icu::datetime::parts;
    let has = |part: Part| parts.contains(&part);
    if has(parts::SECOND) {
        // ICU4X writes seconds and their fraction as one number
        if has(icu::decimal::parts::FRACTION) {
            return "fractionalSecond";
        } else if has(icu::decimal::parts::DECIMAL) {
            return "literal";
        }
        return "second";
    }
    let kinds = [
        (parts::ERA, "era"),
        (parts::YEAR, "year"),
        (parts::RELATED_YEAR, "relatedYear"),
        (parts::YEAR_NAME, "yearName"),
        (parts::MONTH, "month"),
        (parts::DAY, "day"),
        (parts::WEEKDAY, "weekday"),
        (parts::DAY_PERIOD, "dayPeriod"),
        (parts::HOUR, "hour"),
        (parts::MINUTE, "minute"),
        (parts::TIME_ZONE_NAME, "timeZoneName"),
    ];
    kinds
        .into_iter()
        .find(|(part, _)| has(*part))
        .map(|(_, kind)| kind)
        .unwrap_or("literal")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets() {
        assert_eq!(offset_minutes("+01:00"), Some(60));
        assert_eq!(offset_minutes("-0530"), Some(-330));
        assert_eq!(offset_minutes("+01"), Some(60));
        assert_eq!(offset_minutes("+25:00"), None);
        assert_eq!(offset_minutes("+1"), None);
        assert_eq!(offset_minutes("Z"), None);
    }

    #[test]
    fn widths_over_a_pattern() {
        let widths = Widths {
            month: Some("2-digit"),
            day: Some("2-digit"),
            year: Some("numeric"),
            ..Default::default()
        };
        assert_eq!(widths.over("M/d/yy"), "MM/dd/y");
        let widths = Widths {
            weekday: Some("long"),
            month: Some("short"),
            ..Default::default()
        };
        assert_eq!(
            widths.over("EEE, MMMM d 'at' h:mm a"),
            "EEEE, MMM d 'at' h:mm a"
        );
        let widths = Widths {
            hour: Some("2-digit"),
            hour_cycle: Some("h24"),
            ..Default::default()
        };
        assert_eq!(widths.over("H:mm 'o''clock'"), "HH:mm 'o''clock'");
    }

    #[test]
    fn beyond_jiff() {
        // the last instant a Date can hold: 13 September 275760
        let zone = zone("UTC").unwrap();
        let moment = zone.moment(8.64e15);
        assert_eq!((moment.year, moment.month, moment.day), (275_760, 9, 13));
        let moment = zone.moment(-8.64e15);
        assert_eq!((moment.year, moment.month, moment.day), (-271_821, 4, 20));
    }
}
