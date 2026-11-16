//! `Intl.NumberFormat`, and the digit options it shares with `Intl.PluralRules`.
//!
//! ICU4X formats a decimal that is already rounded. The rounding ECMA-402 specifies (fraction
//! and significant digits, their priority, increments, the nine modes) is done here on a
//! `fixed_decimal::Decimal`, which holds every digit of the number the scene gave.
//!
//! Percent, currency, unit and compact formatting are ICU4X's experimental formatters. Each of
//! them formats a number its own way, so they are used for what they put around the number:
//! the number is formatted through one, found again in the result, and what stands before and
//! after it is kept. That leaves the digits, grouping and sign to the code here.

use crate::locale::{self, Keyword, Service};
use crate::text::{joined, pieces_json, quoted, read, Object, Options, Piece, Runs, Text};
use crate::{unknown, Defaults, ErrorKind, Failure};
use fixed_decimal::{
    CompactDecimal, Decimal, RoundingIncrement, Sign, SignedRoundingMode, UnsignedRoundingMode,
};
use icu::decimal::options::{DecimalFormatterOptions, GroupingStrategy};
use icu::decimal::DecimalFormatter;
use icu::experimental::compactdecimal::CompactDecimalFormatter;
use icu::experimental::dimension::currency::formatter::CurrencyFormatter;
use icu::experimental::dimension::currency::long_formatter::LongCurrencyFormatter;
use icu::experimental::dimension::currency::options::Width as CurrencyWidth;
use icu::experimental::dimension::currency::CurrencyCode;
use icu::experimental::dimension::percent::formatter::PercentFormatter;
use icu::experimental::dimension::units::formatter::UnitsFormatter;
use icu::experimental::dimension::units::options::Width as UnitWidth;
use icu::locale::Locale;
use serde_json::value::RawValue;
use writeable::Writeable;

// ---- the number a scene gave ----

pub(crate) enum Numeric {
    NotANumber,
    Infinite { negative: bool },
    Finite(Decimal),
}

/// Reads a number of the protocol: a JSON number, or a string holding the name of a value
/// JSON has no number for, or the digits of a BigInt or of a decimal given as a string.
pub(crate) fn numeric(json: &RawValue) -> Result<Numeric, Failure> {
    let text = match json.get().as_bytes().first() {
        Some(b'"') => read::<Text>(json)?.0,
        _ => json.get().to_owned(),
    };
    Ok(parse(&text))
}

fn parse(text: &str) -> Numeric {
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    match body {
        "NaN" => return Numeric::NotANumber,
        "Infinity" => return Numeric::Infinite { negative },
        _ => {}
    }
    let (digits, exponent) = match body.find(['e', 'E']) {
        Some(at) => (&body[..at], &body[at + 1..]),
        None => (body, "0"),
    };
    // an exponent too long to read is one no double could have
    let exponent: i64 = exponent.parse().unwrap_or(if exponent.starts_with('-') {
        -1_000_000
    } else {
        1_000_000
    });
    let digits = match (digits.strip_prefix('.'), digits.strip_suffix('.')) {
        (Some(fraction), _) => format!("0.{fraction}"),
        (_, Some(whole)) => whole.to_owned(),
        _ => digits.to_owned(),
    };
    let Ok(mut decimal) = Decimal::try_from_str(&digits) else {
        return Numeric::NotANumber;
    };
    let sign = if negative { Sign::Negative } else { Sign::None };
    if decimal.absolute.is_zero() {
        let mut zero = Decimal::from(0);
        zero.sign = sign;
        return Numeric::Finite(zero);
    }
    // V8 reads a decimal string beyond the range of a double as infinity or zero
    let top = i64::from(decimal.absolute.nonzero_magnitude_start()) + exponent;
    if top > 308 {
        return Numeric::Infinite { negative };
    } else if top < -324 {
        let mut zero = Decimal::from(0);
        zero.sign = sign;
        return Numeric::Finite(zero);
    }
    decimal.multiply_pow10(exponent as i16);
    decimal.sign = sign;
    Numeric::Finite(decimal)
}

// ---- digit options ----

#[derive(Clone, Copy, PartialEq)]
enum Rounding {
    Fraction,
    Significant,
    MorePrecision,
    LessPrecision,
}

/// The outcome of ECMA-402's SetNumberFormatDigitOptions.
#[derive(Clone)]
pub(crate) struct Digits {
    min_integer: u32,
    min_fraction: u32,
    max_fraction: u32,
    min_significant: u32,
    max_significant: u32,
    rounding: Rounding,
    increment: u32,
    mode: &'static str,
    strip_if_integer: bool,
}

const INCREMENTS: [u32; 15] = [
    1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
];
const MODES: [&str; 9] = [
    "ceil",
    "floor",
    "expand",
    "trunc",
    "halfCeil",
    "halfFloor",
    "halfExpand",
    "halfTrunc",
    "halfEven",
];

fn bounded(
    options: &Options,
    name: &str,
    min: u32,
    max: u32,
    fallback: Option<u32>,
) -> Result<Option<u32>, Failure> {
    match options.number(name) {
        None => Ok(fallback),
        Some(value) if value.is_nan() || value < f64::from(min) || value > f64::from(max) => {
            Err(Failure::range(format!("{name} value is out of range.")))
        }
        Some(value) => Ok(Some(value.floor() as u32)),
    }
}

impl Digits {
    /// `kind` is the constructor's name, for error messages. The defaults are those of the
    /// number's style, and `compact` is whether its notation is.
    pub fn read(
        options: &Options,
        kind: &str,
        min_fraction_default: u32,
        max_fraction_default: u32,
        compact: bool,
    ) -> Result<Self, Failure> {
        let min_integer = bounded(options, "minimumIntegerDigits", 1, 21, Some(1))?.unwrap_or(1);
        let increment = bounded(options, "roundingIncrement", 1, 5000, Some(1))?.unwrap_or(1);
        if !INCREMENTS.contains(&increment) {
            return Err(Failure::range("roundingIncrement value is out of range."));
        }
        let mode = options
            .choice(kind, "roundingMode", &MODES)?
            .unwrap_or("halfExpand");
        let priority = options
            .choice(
                kind,
                "roundingPriority",
                &["auto", "morePrecision", "lessPrecision"],
            )?
            .unwrap_or("auto");
        let strip = options
            .choice(kind, "trailingZeroDisplay", &["auto", "stripIfInteger"])?
            .unwrap_or("auto");
        // ECMA-402 now says that an increment makes the default maximum the minimum. V8 does
        // not do that, and refuses an increment given without fraction digits; so does this.
        let has_significant =
            options.has("minimumSignificantDigits") || options.has("maximumSignificantDigits");
        let has_fraction =
            options.has("minimumFractionDigits") || options.has("maximumFractionDigits");
        let (mut need_significant, mut need_fraction) = (true, true);
        if priority == "auto" {
            need_significant = has_significant;
            if need_significant || (!has_fraction && compact) {
                need_fraction = false;
            }
        }
        let (mut min_significant, mut max_significant) = (1, 21);
        if need_significant && has_significant {
            min_significant =
                bounded(options, "minimumSignificantDigits", 1, 21, Some(1))?.unwrap_or(1);
            max_significant = bounded(
                options,
                "maximumSignificantDigits",
                min_significant,
                21,
                Some(21),
            )?
            .unwrap_or(21);
        }
        let (mut min_fraction, mut max_fraction) = (min_fraction_default, max_fraction_default);
        if need_fraction && has_fraction {
            let min = bounded(options, "minimumFractionDigits", 0, 100, None)?;
            let max = bounded(options, "maximumFractionDigits", 0, 100, None)?;
            (min_fraction, max_fraction) = match (min, max) {
                (Some(min), Some(max)) if min > max => {
                    return Err(Failure::range(
                        "maximumFractionDigits value is out of range.",
                    ));
                }
                (Some(min), Some(max)) => (min, max),
                (Some(min), None) => (min, max_fraction_default.max(min)),
                (None, Some(max)) => (min_fraction_default.min(max), max),
                (None, None) => (min_fraction_default, max_fraction_default),
            };
        }
        let rounding = if !need_significant && !need_fraction {
            // what compact notation does when the scene asks for nothing
            (min_fraction, max_fraction, min_significant, max_significant) = (0, 0, 1, 2);
            Rounding::MorePrecision
        } else if priority == "morePrecision" {
            Rounding::MorePrecision
        } else if priority == "lessPrecision" {
            Rounding::LessPrecision
        } else if has_significant {
            Rounding::Significant
        } else {
            Rounding::Fraction
        };
        if increment != 1 {
            if rounding != Rounding::Fraction {
                return Err(Failure {
                    kind: ErrorKind::TypeError,
                    message: "roundingIncrement value is out of range.".to_owned(),
                });
            } else if max_fraction != min_fraction {
                return Err(Failure::range(
                    "maximumFractionDigits value is out of range.",
                ));
            }
        }
        Ok(Self {
            min_integer,
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
            rounding,
            increment,
            mode,
            strip_if_integer: strip == "stripIfInteger",
        })
    }

    fn mode(&self) -> SignedRoundingMode {
        use UnsignedRoundingMode::*;
        match self.mode {
            "ceil" => SignedRoundingMode::Ceil,
            "floor" => SignedRoundingMode::Floor,
            "halfCeil" => SignedRoundingMode::HalfCeil,
            "halfFloor" => SignedRoundingMode::HalfFloor,
            "expand" => SignedRoundingMode::Unsigned(Expand),
            "trunc" => SignedRoundingMode::Unsigned(Trunc),
            "halfTrunc" => SignedRoundingMode::Unsigned(HalfTrunc),
            "halfEven" => SignedRoundingMode::Unsigned(HalfEven),
            _ => SignedRoundingMode::Unsigned(HalfExpand),
        }
    }

    /// ECMA-402's ToRawFixed. Answers with the power of ten it rounded to.
    fn to_fixed(&self, decimal: &mut Decimal) -> i16 {
        // an increment of 50 is an increment of 5 one place up
        let (shift, increment) = match self.increment {
            1 => (0, RoundingIncrement::MultiplesOf1),
            2 => (0, RoundingIncrement::MultiplesOf2),
            5 => (0, RoundingIncrement::MultiplesOf5),
            10 => (1, RoundingIncrement::MultiplesOf1),
            20 => (1, RoundingIncrement::MultiplesOf2),
            25 => (0, RoundingIncrement::MultiplesOf25),
            50 => (1, RoundingIncrement::MultiplesOf5),
            100 => (2, RoundingIncrement::MultiplesOf1),
            200 => (2, RoundingIncrement::MultiplesOf2),
            250 => (1, RoundingIncrement::MultiplesOf25),
            500 => (2, RoundingIncrement::MultiplesOf5),
            1000 => (3, RoundingIncrement::MultiplesOf1),
            2000 => (3, RoundingIncrement::MultiplesOf2),
            2500 => (2, RoundingIncrement::MultiplesOf25),
            _ => (3, RoundingIncrement::MultiplesOf5),
        };
        let position = shift - self.max_fraction as i16;
        decimal.round_with_mode_and_increment(position, self.mode(), increment);
        decimal.absolute.trim_end();
        decimal.absolute.pad_end(-(self.min_fraction as i16));
        -(self.max_fraction as i16)
    }

    /// ECMA-402's ToRawPrecision. Answers with the power of ten it rounded to.
    fn to_precision(&self, decimal: &mut Decimal) -> i16 {
        if decimal.absolute.is_zero() {
            decimal.absolute.trim_end();
            decimal.absolute.pad_end(1 - self.min_significant as i16);
            return 1 - self.max_significant as i16;
        }
        let top = decimal.absolute.nonzero_magnitude_start();
        decimal.round_with_mode(top - self.max_significant as i16 + 1, self.mode());
        // rounding 99.9 to two digits gives 100, whose top digit is one place higher
        let top = decimal.absolute.nonzero_magnitude_start();
        decimal.absolute.trim_end();
        decimal
            .absolute
            .pad_end(top - self.min_significant as i16 + 1);
        top - self.max_significant as i16 + 1
    }

    /// Rounds and pads a number as ECMA-402's FormatNumericToString does.
    pub fn apply(&self, decimal: &mut Decimal) {
        match self.rounding {
            Rounding::Fraction => {
                self.to_fixed(decimal);
            }
            Rounding::Significant => {
                self.to_precision(decimal);
            }
            Rounding::MorePrecision | Rounding::LessPrecision => {
                let mut fixed = decimal.clone();
                let fixed_to = self.to_fixed(&mut fixed);
                let precise_to = self.to_precision(decimal);
                let precise_is_finer = precise_to <= fixed_to;
                if precise_is_finer != (self.rounding == Rounding::MorePrecision) {
                    *decimal = fixed;
                }
            }
        }
        if self.strip_if_integer {
            decimal.absolute.trim_end_if_integer();
        }
        decimal.absolute.pad_start(self.min_integer as i16);
    }

    /// The digit options as `resolvedOptions()` lists them, up to the significant digits.
    pub fn describe(&self, object: &mut Object) {
        object.number("minimumIntegerDigits", self.min_integer);
        if self.rounding != Rounding::Significant {
            object.number("minimumFractionDigits", self.min_fraction);
            object.number("maximumFractionDigits", self.max_fraction);
        }
        if self.rounding != Rounding::Fraction {
            object.number("minimumSignificantDigits", self.min_significant);
            object.number("maximumSignificantDigits", self.max_significant);
        }
    }

    /// The rest of them, which come last.
    pub fn describe_rounding(&self, object: &mut Object) {
        object.number("roundingIncrement", self.increment);
        object.text("roundingMode", self.mode);
        let priority = match self.rounding {
            Rounding::MorePrecision => "morePrecision",
            Rounding::LessPrecision => "lessPrecision",
            _ => "auto",
        };
        object.text("roundingPriority", priority);
        object.text(
            "trailingZeroDisplay",
            if self.strip_if_integer {
                "stripIfInteger"
            } else {
                "auto"
            },
        );
    }
}

// ---- NumberFormat ----

/// The units ECMA-402 lets a scene name, alone or as one "per" another.
const UNITS: [&str; 45] = [
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

/// How many digits follow the decimal point of a currency, where it is not two (ISO 4217).
/// ECMA-402 takes its default fraction digits from this, and ICU4X does not carry it.
fn currency_digits(code: &str) -> u32 {
    match code {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

/// What a style puts around a number.
enum Style {
    Decimal,
    Percent(Box<PercentFormatter<DecimalFormatter>>),
    Currency {
        formatter: Box<CurrencyFormatter>,
        code: CurrencyCode,
        show_code: bool,
    },
    CurrencyName {
        formatter: Box<LongCurrencyFormatter>,
        code: CurrencyCode,
    },
    Unit(Box<UnitsFormatter>),
    /// A unit ICU4X has no name for: the number is all there is.
    Bare,
}

enum Notation {
    Standard,
    Scientific { engineering: bool },
    Compact(Box<CompactDecimalFormatter>),
}

pub(crate) struct NumberFormat {
    /// The scene's digits, grouping and numbering system.
    decimal: DecimalFormatter,
    /// What the currency and unit formatters use inside, to find the number in their results.
    plain: DecimalFormatter,
    digits: Digits,
    style: Style,
    piece: &'static str,
    notation: Notation,
    percent: bool,
    sign_display: &'static str,
    minus: Vec<Piece>,
    plus: Vec<Piece>,
    /// For `useGrouping: "always"`: the separator, and how many digits follow the last one.
    always_grouped: Option<(String, usize)>,
    resolved: String,
}

/// A locale's minus or plus sign as pieces: some come with a mark that sets their direction,
/// which is a literal of its own.
fn sign_pieces(formatter: &DecimalFormatter, sign: Sign) -> Vec<Piece> {
    let (kind, part, plain) = match sign {
        Sign::Negative => ("minusSign", icu::decimal::parts::MINUS_SIGN, "-"),
        _ => ("plusSign", icu::decimal::parts::PLUS_SIGN, "+"),
    };
    let mut one = Decimal::from(1);
    one.sign = sign;
    let mut runs = Runs::default();
    let _ = formatter.format(&one).write_to_parts(&mut runs);
    let text = runs
        .runs
        .into_iter()
        .find(|(parts, _)| parts.contains(&part))
        .map(|(_, text)| text)
        .unwrap_or_else(|| plain.to_owned());
    let bare = text.trim_start_matches(is_spacing);
    let mut pieces = Vec::new();
    if bare.len() < text.len() {
        pieces.push(("literal", text[..text.len() - bare.len()].to_owned()));
    }
    let sign = bare.trim_end_matches(is_spacing);
    pieces.push((kind, sign.to_owned()));
    if sign.len() < bare.len() {
        pieces.push(("literal", bare[sign.len()..].to_owned()));
    }
    pieces
}

fn is_spacing(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{200E}' | '\u{200F}' | '\u{061C}')
}

/// What stands before and after `inner` in `full`, as pieces: spacing next to the number is a
/// literal and the rest is of the given kind.
fn around(full: &str, inner: &str, kind: &'static str) -> Option<(Vec<Piece>, Vec<Piece>)> {
    let at = full.find(inner)?;
    let before = &full[..at];
    let after = &full[at + inner.len()..];
    let mut prefix = Vec::new();
    let named = before.trim_end_matches(is_spacing);
    if !named.is_empty() {
        prefix.push((kind, named.to_owned()));
    }
    if named.len() < before.len() {
        prefix.push(("literal", before[named.len()..].to_owned()));
    }
    let mut suffix = Vec::new();
    let named = after.trim_start_matches(is_spacing);
    if named.len() < after.len() {
        suffix.push(("literal", after[..after.len() - named.len()].to_owned()));
    }
    if !named.is_empty() {
        suffix.push((kind, named.to_owned()));
    }
    Some((prefix, suffix))
}

impl NumberFormat {
    pub fn new(
        locales: &[Locale],
        options: &Options,
        defaults: &Defaults,
    ) -> Result<Self, Failure> {
        const KIND: &str = "NumberFormat";
        let type_error = |message: &str| Failure {
            kind: ErrorKind::TypeError,
            message: message.to_owned(),
        };
        let resolved = locale::resolve(locales, defaults, Service::Number);
        let numbering = Keyword::resolve(
            &resolved,
            "nu",
            options.text("numberingSystem"),
            locale::numbering_system,
        );
        let reported = locale::reported(&resolved.base, &[&numbering]);
        let used = locale::used(&resolved.base, &[&numbering]);

        let style = options
            .choice(KIND, "style", &["decimal", "percent", "currency", "unit"])?
            .unwrap_or("decimal");
        let currency = match options.text("currency") {
            Some(code)
                if code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_alphabetic()) =>
            {
                Some(code.to_ascii_uppercase())
            }
            Some(code) => return Err(Failure::range(format!("Invalid currency code : {code}"))),
            None => None,
        };
        let currency_display = options
            .choice(
                KIND,
                "currencyDisplay",
                &["code", "symbol", "narrowSymbol", "name"],
            )?
            .unwrap_or("symbol");
        let currency_sign = options
            .choice(KIND, "currencySign", &["standard", "accounting"])?
            .unwrap_or("standard");
        let unit = options.text("unit");
        if let Some(unit) = unit {
            let known = |unit: &str| UNITS.contains(&unit);
            let valid = known(unit)
                || unit
                    .split_once("-per-")
                    .is_some_and(|(top, bottom)| known(top) && known(bottom));
            if !valid {
                return Err(Failure::range(format!(
                    "Invalid unit argument for Intl.NumberFormat() '{unit}'"
                )));
            }
        }
        let unit_display = options
            .choice(KIND, "unitDisplay", &["short", "narrow", "long"])?
            .unwrap_or("short");
        if style == "currency" && currency.is_none() {
            return Err(type_error("Currency code is required with currency style."));
        } else if style == "unit" && unit.is_none() {
            return Err(type_error(
                "Invalid unit argument for Intl.NumberFormat() ''",
            ));
        }
        let notation = options
            .choice(
                KIND,
                "notation",
                &["standard", "scientific", "engineering", "compact"],
            )?
            .unwrap_or("standard");
        let (min_fraction, max_fraction) = match (style, currency.as_deref()) {
            ("currency", Some(code)) if notation == "standard" => {
                (currency_digits(code), currency_digits(code))
            }
            ("percent", _) => (0, 0),
            _ => (0, 3),
        };
        let digits = Digits::read(
            options,
            KIND,
            min_fraction,
            max_fraction,
            notation == "compact",
        )?;
        let compact_display = options
            .choice(KIND, "compactDisplay", &["short", "long"])?
            .unwrap_or("short");
        let default_grouping = if notation == "compact" {
            "min2"
        } else {
            "auto"
        };
        let grouping = if options.flag("useGrouping") == Some(false)
            && options.text("useGrouping").is_none()
        {
            "false"
        } else {
            options
                .choice(KIND, "useGrouping", &["min2", "auto", "always"])?
                .unwrap_or(default_grouping)
        };
        let sign_display = options
            .choice(
                KIND,
                "signDisplay",
                &["auto", "never", "always", "exceptZero", "negative"],
            )?
            .unwrap_or("auto");

        let mut decimal_options = DecimalFormatterOptions::default();
        decimal_options.grouping_strategy = Some(match grouping {
            "false" => GroupingStrategy::Never,
            "always" => GroupingStrategy::Always,
            "min2" => GroupingStrategy::Min2,
            _ => GroupingStrategy::Auto,
        });
        let decimal =
            DecimalFormatter::try_new((&used).into(), decimal_options).map_err(Failure::data)?;
        let plain =
            DecimalFormatter::try_new((&used).into(), Default::default()).map_err(Failure::data)?;

        let (style_formatter, piece) = match (style, currency.as_deref(), unit) {
            ("percent", _, _) => {
                let inner = DecimalFormatter::try_new((&used).into(), decimal_options)
                    .map_err(Failure::data)?;
                let formatter = PercentFormatter::try_new_with_decimal_formatter(
                    (&used).into(),
                    inner,
                    Default::default(),
                )
                .map_err(Failure::data)?;
                (Style::Percent(Box::new(formatter)), "percentSign")
            }
            ("currency", Some(code), _) => {
                let code = CurrencyCode(code.parse().map_err(Failure::data)?);
                let style = if currency_display == "name" {
                    let formatter = LongCurrencyFormatter::try_new((&used).into(), &code)
                        .map_err(Failure::data)?;
                    Style::CurrencyName {
                        formatter: Box::new(formatter),
                        code,
                    }
                } else {
                    let width = if currency_display == "narrowSymbol" {
                        CurrencyWidth::Narrow
                    } else {
                        CurrencyWidth::Short
                    };
                    let formatter = CurrencyFormatter::try_new((&used).into(), width.into())
                        .map_err(Failure::data)?;
                    Style::Currency {
                        formatter: Box::new(formatter),
                        code,
                        show_code: currency_display == "code",
                    }
                };
                (style, "currency")
            }
            ("unit", _, Some(unit)) => {
                let width = match unit_display {
                    "long" => UnitWidth::Long,
                    "narrow" => UnitWidth::Narrow,
                    _ => UnitWidth::Short,
                };
                match UnitsFormatter::try_new((&used).into(), unit, width.into()) {
                    Ok(formatter) => (Style::Unit(Box::new(formatter)), "unit"),
                    Err(_) => (Style::Bare, "unit"),
                }
            }
            _ => (Style::Decimal, "literal"),
        };
        let notation_formatter = match notation {
            "compact" => {
                let formatter = if compact_display == "long" {
                    CompactDecimalFormatter::try_new_long((&used).into(), decimal_options.into())
                } else {
                    CompactDecimalFormatter::try_new_short((&used).into(), decimal_options.into())
                };
                Notation::Compact(Box::new(formatter.map_err(Failure::data)?))
            }
            "scientific" => Notation::Scientific { engineering: false },
            "engineering" => Notation::Scientific { engineering: true },
            _ => Notation::Standard,
        };

        let mut object = Object::new();
        object.text("locale", &reported.to_string());
        let numbering = numbering
            .value
            .clone()
            .unwrap_or_else(|| locale::default_numbering_system(&resolved.base));
        object
            .text("numberingSystem", &numbering)
            .text("style", style);
        if style == "currency" {
            object.maybe("currency", currency.as_deref());
            object
                .text("currencyDisplay", currency_display)
                .text("currencySign", currency_sign);
        }
        if style == "unit" {
            object.maybe("unit", unit).text("unitDisplay", unit_display);
        }
        digits.describe(&mut object);
        if grouping == "false" {
            object.flag("useGrouping", false);
        } else {
            object.text("useGrouping", grouping);
        }
        object.text("notation", notation);
        if notation == "compact" {
            object.text("compactDisplay", compact_display);
        }
        object.text("signDisplay", sign_display);
        digits.describe_rounding(&mut object);

        // ICU4X groups "always" as it groups by default, which in some locales leaves a
        // four-digit number alone. Where it does, the separator is put in here.
        let mut always_grouped = None;
        if grouping == "always" {
            let mut runs = Runs::default();
            let _ = decimal
                .format(&Decimal::from(1_234_567_890_u64))
                .write_to_parts(&mut runs);
            let separator = runs
                .runs
                .iter()
                .find(|(parts, _)| parts.contains(&icu::decimal::parts::GROUP));
            let last = runs
                .runs
                .iter()
                .rev()
                .find(|(parts, _)| parts.contains(&icu::decimal::parts::INTEGER));
            if let (Some((_, separator)), Some((_, last))) = (separator, last) {
                always_grouped = Some((separator.clone(), last.chars().count()));
            }
        }

        Ok(Self {
            minus: sign_pieces(&decimal, Sign::Negative),
            plus: sign_pieces(&decimal, Sign::Positive),
            always_grouped,
            decimal,
            plain,
            digits,
            style: style_formatter,
            piece,
            notation: notation_formatter,
            percent: style == "percent",
            sign_display,
            resolved: object.finish(),
        })
    }

    pub fn call(&mut self, method: &str, args: &RawValue) -> Result<String, Failure> {
        match method {
            "resolvedOptions" => Ok(self.resolved.clone()),
            "format" | "formatToParts" => {
                let (number,): (&RawValue,) = read(args)?;
                let pieces = self.pieces(numeric(number)?);
                Ok(if method == "format" {
                    quoted(&joined(&pieces))
                } else {
                    pieces_json(&pieces)
                })
            }
            _ => Err(unknown("NumberFormat", method)),
        }
    }

    /// The digits of a number without its sign, as the scene's decimal formatter writes them.
    fn digits_of(&self, number: &Decimal) -> Vec<Piece> {
        let mut number = number.clone();
        number.sign = Sign::None;
        let mut runs = Runs::default();
        let _ = self.decimal.format(&number).write_to_parts(&mut runs);
        let mut pieces: Vec<Piece> = runs
            .runs
            .into_iter()
            .map(|(parts, text)| {
                let kind = match parts.last() {
                    Some(part) if *part == icu::decimal::parts::INTEGER => "integer",
                    Some(part) if *part == icu::decimal::parts::FRACTION => "fraction",
                    Some(part) if *part == icu::decimal::parts::GROUP => "group",
                    Some(part) if *part == icu::decimal::parts::DECIMAL => "decimal",
                    _ => "literal",
                };
                (kind, text)
            })
            .collect();
        if let Some((separator, after)) = &self.always_grouped {
            let grouped = pieces.iter().any(|(kind, _)| *kind == "group");
            if let Some(at) = pieces
                .iter()
                .position(|(kind, _)| *kind == "integer")
                .filter(|_| !grouped)
            {
                let digits: Vec<char> = pieces[at].1.chars().collect();
                if digits.len() > *after {
                    let (head, tail) = digits.split_at(digits.len() - after);
                    pieces[at].1 = head.iter().collect();
                    pieces.insert(at + 1, ("group", separator.clone()));
                    pieces.insert(at + 2, ("integer", tail.iter().collect()));
                }
            }
        }
        pieces
    }

    fn pieces(&self, number: Numeric) -> Vec<Piece> {
        // the number without its sign, what notation makes of it, and the value the style's
        // words are chosen for (a plural, for a unit or a currency's name)
        let (negative, zero, mut pieces, shown) = match number {
            Numeric::NotANumber => (
                false,
                true,
                vec![("nan", "NaN".to_owned())],
                Decimal::from(0),
            ),
            Numeric::Infinite { negative } => (
                negative,
                false,
                vec![("infinity", "∞".to_owned())],
                Decimal::from(0),
            ),
            Numeric::Finite(mut number) => {
                let negative = number.sign == Sign::Negative;
                if self.percent {
                    number.multiply_pow10(2);
                }
                let (pieces, shown) = self.noted(number);
                (negative, shown.absolute.is_zero(), pieces, shown)
            }
        };
        let finite = !matches!(pieces.first(), Some(("nan" | "infinity", _)));
        // the style's words, found around the number its formatter wrote
        let written = match &self.style {
            Style::Decimal | Style::Bare => None,
            Style::Percent(formatter) => Some((
                formatter.format(&shown).to_string(),
                self.decimal.format(&shown).to_string(),
            )),
            Style::Currency {
                formatter, code, ..
            } => Some((
                formatter.format_fixed_decimal(&shown, *code).to_string(),
                self.plain.format(&shown).to_string(),
            )),
            Style::CurrencyName { formatter, code } => Some((
                formatter.format_fixed_decimal(&shown, *code).to_string(),
                self.plain.format(&shown).to_string(),
            )),
            Style::Unit(formatter) => Some((
                formatter.format_fixed_decimal(&shown).to_string(),
                self.plain.format(&shown).to_string(),
            )),
        };
        if let Some((full, inner)) = written {
            let Some((mut prefix, mut suffix)) = around(&full, &inner, self.piece) else {
                // a pattern with no number in it, such as the Arabic for one metre: the words
                // are the whole answer, as they are in V8
                return vec![(self.piece, full)];
            };
            if let Style::Currency {
                code,
                show_code: true,
                ..
            } = &self.style
            {
                (prefix, suffix) = coded(prefix, suffix, code.0.as_str());
            }
            // ICU sets a currency code off from digits with a space, and not from a word
            if !finite
                && prefix.len() == 2
                && prefix[1].1 == "\u{a0}"
                && prefix[0].1.ends_with(char::is_alphabetic)
            {
                prefix.pop();
            }
            prefix.append(&mut pieces);
            prefix.extend(suffix);
            pieces = prefix;
        }
        let sign = match self.sign_display {
            "never" => None,
            "always" => Some(negative),
            "exceptZero" => (!zero).then_some(negative),
            "negative" => (negative && !zero).then_some(true),
            _ => negative.then_some(true),
        };
        match sign {
            Some(true) => [self.minus.clone(), pieces].concat(),
            Some(false) => [self.plus.clone(), pieces].concat(),
            None => pieces,
        }
    }

    /// A number in the formatter's notation, without its sign: its pieces, and the rounded
    /// number that stands in them (for compact notation, the part before the word). The
    /// number is rounded with its sign, which a mode such as "floor" depends on.
    fn noted(&self, number: Decimal) -> (Vec<Piece>, Decimal) {
        let (pieces, mut shown) = self.noted_signed(number);
        shown.sign = Sign::None;
        (pieces, shown)
    }

    fn noted_signed(&self, mut number: Decimal) -> (Vec<Piece>, Decimal) {
        match &self.notation {
            Notation::Standard => {
                self.digits.apply(&mut number);
                (self.digits_of(&number), number)
            }
            Notation::Scientific { engineering } => {
                let step = if *engineering { 3 } else { 1 };
                let mut exponent = match number.absolute.is_zero() {
                    true => 0,
                    false => number.absolute.nonzero_magnitude_start().div_euclid(step) * step,
                };
                let mut mantissa = number.clone();
                mantissa.multiply_pow10(-exponent);
                self.digits.apply(&mut mantissa);
                // 9.9996 rounds to 10.000, which is 1.000 with the next exponent
                if !mantissa.absolute.is_zero()
                    && mantissa.absolute.nonzero_magnitude_start() >= step
                {
                    exponent += step;
                    mantissa = number;
                    mantissa.multiply_pow10(-exponent);
                    self.digits.apply(&mut mantissa);
                }
                let mut pieces = self.digits_of(&mantissa);
                pieces.push(("exponentSeparator", "E".to_owned()));
                if exponent < 0 {
                    pieces.push(("exponentMinusSign", joined(&self.minus)));
                }
                let power = Decimal::from(exponent.unsigned_abs());
                pieces.push(("exponentInteger", self.plain.format(&power).to_string()));
                (pieces, mantissa)
            }
            Notation::Compact(formatter) => {
                let mut magnitude = match number.absolute.is_zero() {
                    true => 0,
                    false => number.absolute.nonzero_magnitude_start(),
                };
                let (significand, exponent) = loop {
                    let exponent = formatter.compact_exponent_for_magnitude(magnitude);
                    let mut significand = number.clone();
                    significand.multiply_pow10(-i16::from(exponent));
                    self.digits.apply(&mut significand);
                    if significand.absolute.is_zero() {
                        break (significand, exponent);
                    }
                    // 999.9 thousand rounds to 1000 thousand, which is 1 million
                    let rounded =
                        significand.absolute.nonzero_magnitude_start() + i16::from(exponent);
                    if rounded > magnitude
                        && formatter.compact_exponent_for_magnitude(rounded) != exponent
                    {
                        magnitude = rounded;
                        continue;
                    }
                    break (significand, exponent);
                };
                let mut pieces = self.digits_of(&significand);
                let mut bare = significand.clone();
                bare.sign = Sign::None;
                let compact = CompactDecimal::from_significand_and_exponent(bare, exponent);
                if let Ok(formatted) = formatter.format_compact_decimal(&compact) {
                    let full = formatted.to_string();
                    match around(&full, &joined(&pieces), "compact") {
                        Some((mut prefix, suffix)) => {
                            prefix.append(&mut pieces);
                            prefix.extend(suffix);
                            pieces = prefix;
                        }
                        // a pattern with no digits in it, such as the French for a thousand
                        None => pieces = vec![("compact", full)],
                    }
                }
                (pieces, significand)
            }
        }
    }
}

/// A currency's affixes with its ISO code where the symbol stood, set off from the number by
/// a no-break space as ICU does for a code made of letters.
fn coded(prefix: Vec<Piece>, suffix: Vec<Piece>, code: &str) -> (Vec<Piece>, Vec<Piece>) {
    let spaced = |pieces: &[Piece]| pieces.iter().any(|(kind, _)| *kind == "literal");
    let mut new_prefix = Vec::new();
    if prefix.iter().any(|(kind, _)| *kind == "currency") {
        new_prefix.push(("currency", code.to_owned()));
        let space = prefix
            .iter()
            .find(|(kind, _)| *kind == "literal")
            .map(|(_, text)| text.clone());
        new_prefix.push((
            "literal",
            if spaced(&prefix) {
                space.unwrap_or_default()
            } else {
                "\u{a0}".to_owned()
            },
        ));
    }
    let mut new_suffix = Vec::new();
    if suffix.iter().any(|(kind, _)| *kind == "currency") {
        let space = suffix
            .iter()
            .find(|(kind, _)| *kind == "literal")
            .map(|(_, text)| text.clone());
        new_suffix.push((
            "literal",
            if spaced(&suffix) {
                space.unwrap_or_default()
            } else {
                "\u{a0}".to_owned()
            },
        ));
        new_suffix.push(("currency", code.to_owned()));
    }
    (new_prefix, new_suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rounded(text: &str, options: &str) -> String {
        let options =
            Options::read(&serde_json::value::RawValue::from_string(options.to_owned()).unwrap())
                .unwrap();
        let digits = Digits::read(&options, "NumberFormat", 0, 3, false).unwrap();
        let Numeric::Finite(mut number) = parse(text) else {
            panic!("not finite")
        };
        digits.apply(&mut number);
        number.to_string()
    }

    #[test]
    fn rounding() {
        assert_eq!(rounded("1234567.891", "{}"), "1234567.891");
        assert_eq!(rounded("3.14159", r#"{"maximumFractionDigits":1}"#), "3.1");
        assert_eq!(
            rounded("1234.5", r#"{"minimumFractionDigits":2}"#),
            "1234.50"
        );
        assert_eq!(rounded("999.995", r#"{"maximumFractionDigits":2}"#), "1000");
        assert_eq!(
            rounded("0.000001234", r#"{"maximumSignificantDigits":3}"#),
            "0.00000123"
        );
        assert_eq!(rounded("99.9", r#"{"maximumSignificantDigits":2}"#), "100");
        assert_eq!(rounded("5", r#"{"minimumSignificantDigits":3}"#), "5.00");
        assert_eq!(rounded("1.5e-7", "{}"), "0");
        assert_eq!(rounded("-0.0004", "{}"), "-0");
        assert_eq!(
            rounded(
                "2.5",
                r#"{"maximumFractionDigits":0,"roundingMode":"halfEven"}"#
            ),
            "2"
        );
        assert_eq!(
            rounded(
                "1.23",
                r#"{"roundingIncrement":5,"minimumFractionDigits":2,"maximumFractionDigits":2}"#
            ),
            "1.25"
        );
        assert_eq!(rounded("7", r#"{"minimumIntegerDigits":3}"#), "007");
    }

    #[test]
    fn numbers_that_are_not_json_numbers() {
        assert!(matches!(parse("NaN"), Numeric::NotANumber));
        assert!(matches!(
            parse("-Infinity"),
            Numeric::Infinite { negative: true }
        ));
        assert!(matches!(
            parse("1e400"),
            Numeric::Infinite { negative: false }
        ));
        let Numeric::Finite(zero) = parse("-0") else {
            panic!()
        };
        assert_eq!(zero.sign, Sign::Negative);
        let Numeric::Finite(big) = parse("12345678901234567890123") else {
            panic!()
        };
        assert_eq!(big.to_string(), "12345678901234567890123");
        let Numeric::Finite(small) = parse("1.5e-7") else {
            panic!()
        };
        assert_eq!(small.to_string(), "0.00000015");
    }
}
