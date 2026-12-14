//! `Intl.PluralRules`, `Intl.ListFormat`, `Intl.RelativeTimeFormat`, `Intl.Collator`, and the
//! case mapping behind `toLocaleLowerCase` and `toLocaleUpperCase`.

use crate::locale::{self, Keyword, Service};
use crate::number::{numeric, Digits, Numeric};
use crate::text::{list, pieces_json, quoted, read, Object, Options, Piece, Runs, Text};
use crate::{unknown, Defaults, Failure};
use fixed_decimal::Sign;
use icu::casemap::CaseMapper;
use icu::collator::options::{AlternateHandling, CaseLevel, CollatorOptions, Strength};
use icu::experimental::relativetime::options::Numeric as RelativeNumeric;
use icu::experimental::relativetime::{RelativeTimeFormatter, RelativeTimeFormatterOptions};
use icu::list::options::{ListFormatterOptions, ListLength};
use icu::list::ListFormatter;
use icu::locale::preferences::extensions::unicode::keywords::CollationCaseFirst;
use icu::locale::Locale;
use icu::plurals::{PluralCategory, PluralRuleType};
use serde_json::value::RawValue;
use std::cmp::Ordering;
use std::collections::HashMap;
use writeable::Writeable;

// ---- PluralRules ----

pub(crate) struct PluralRules {
    rules: icu::plurals::PluralRules,
    digits: Digits,
    resolved: String,
}

fn category_name(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

impl PluralRules {
    pub fn new(
        locales: &[Locale],
        options: &Options,
        defaults: &Defaults,
    ) -> Result<Self, Failure> {
        const KIND: &str = "PluralRules";
        let resolved = locale::resolve(locales, defaults, Service::Plural);
        let kind = options
            .choice(KIND, "type", &["cardinal", "ordinal"])?
            .unwrap_or("cardinal");
        let digits = Digits::read(options, KIND, 0, 3, false)?;
        let rule_type = if kind == "ordinal" {
            PluralRuleType::Ordinal
        } else {
            PluralRuleType::Cardinal
        };
        let rules = icu::plurals::PluralRules::try_new((&resolved.base).into(), rule_type.into())
            .map_err(Failure::data)?;

        let mut object = Object::new();
        object
            .text("locale", &resolved.base.to_string())
            .text("type", kind)
            .text("notation", "standard");
        digits.describe(&mut object);
        let all = [
            PluralCategory::Zero,
            PluralCategory::One,
            PluralCategory::Two,
            PluralCategory::Few,
            PluralCategory::Many,
            PluralCategory::Other,
        ];
        let has: Vec<PluralCategory> = rules.categories().collect();
        let categories = all
            .iter()
            .filter(|category| has.contains(category))
            .map(|category| quoted(category_name(*category)));
        object.raw("pluralCategories", &list(categories));
        digits.describe_rounding(&mut object);
        Ok(Self {
            rules,
            digits,
            resolved: object.finish(),
        })
    }

    pub fn call(&mut self, method: &str, args: &RawValue) -> Result<String, Failure> {
        match method {
            "resolvedOptions" => Ok(self.resolved.clone()),
            "select" => {
                let (number,): (&RawValue,) = read(args)?;
                let category = match numeric(number)? {
                    Numeric::Finite(mut number) => {
                        self.digits.apply(&mut number);
                        category_name(self.rules.category_for(&number))
                    }
                    _ => "other",
                };
                Ok(quoted(category))
            }
            _ => Err(unknown("PluralRules", method)),
        }
    }
}

// ---- ListFormat ----

pub(crate) struct ListFormat {
    formatter: ListFormatter,
    resolved: String,
}

impl ListFormat {
    pub fn new(
        locales: &[Locale],
        options: &Options,
        defaults: &Defaults,
    ) -> Result<Self, Failure> {
        const KIND: &str = "ListFormat";
        let resolved = locale::resolve(locales, defaults, Service::List);
        let kind = options
            .choice(KIND, "type", &["conjunction", "disjunction", "unit"])?
            .unwrap_or("conjunction");
        let style = options
            .choice(KIND, "style", &["long", "short", "narrow"])?
            .unwrap_or("long");
        let length = match style {
            "short" => ListLength::Short,
            "narrow" => ListLength::Narrow,
            _ => ListLength::Wide,
        };
        let prefs = (&resolved.base).into();
        let options = ListFormatterOptions::default().with_length(length);
        let formatter = match kind {
            "disjunction" => ListFormatter::try_new_or(prefs, options),
            "unit" => ListFormatter::try_new_unit(prefs, options),
            _ => ListFormatter::try_new_and(prefs, options),
        }
        .map_err(Failure::data)?;
        let mut object = Object::new();
        object
            .text("locale", &resolved.base.to_string())
            .text("type", kind)
            .text("style", style);
        Ok(Self {
            formatter,
            resolved: object.finish(),
        })
    }

    pub fn call(&mut self, method: &str, args: &RawValue) -> Result<String, Failure> {
        match method {
            "resolvedOptions" => Ok(self.resolved.clone()),
            "format" | "formatToParts" => {
                let (items,): (Vec<Text>,) = read(args)?;
                let formatted = self
                    .formatter
                    .format(items.iter().map(|item| item.0.as_str()));
                if method == "format" {
                    return Ok(quoted(&formatted.to_string()));
                }
                let mut runs = Runs::default();
                let _ = formatted.write_to_parts(&mut runs);
                let pieces: Vec<Piece> = runs
                    .runs
                    .into_iter()
                    .map(|(parts, text)| {
                        let element = parts
                            .first()
                            .is_some_and(|part| *part == icu::list::parts::ELEMENT);
                        (if element { "element" } else { "literal" }, text)
                    })
                    .collect();
                Ok(pieces_json(&pieces))
            }
            _ => Err(unknown("ListFormat", method)),
        }
    }
}

// ---- RelativeTimeFormat ----

pub(crate) struct RelativeTimeFormat {
    locale: Locale,
    style: &'static str,
    numeric: RelativeNumeric,
    /// ICU4X has a formatter for each unit, made when a scene first asks for the unit.
    units: HashMap<String, RelativeTimeFormatter>,
    digits: Digits,
    resolved: String,
}

impl RelativeTimeFormat {
    pub fn new(
        locales: &[Locale],
        options: &Options,
        defaults: &Defaults,
    ) -> Result<Self, Failure> {
        const KIND: &str = "RelativeTimeFormat";
        let resolved = locale::resolve(locales, defaults, Service::Relative);
        let numbering = Keyword::resolve(
            &resolved,
            "nu",
            options.text("numberingSystem"),
            locale::numbering_system,
        );
        let style = options
            .choice(KIND, "style", &["long", "short", "narrow"])?
            .unwrap_or("long");
        let numeric = options
            .choice(KIND, "numeric", &["always", "auto"])?
            .unwrap_or("always");
        let mut object = Object::new();
        object.text(
            "locale",
            &locale::reported(&resolved.base, &[&numbering]).to_string(),
        );
        object.text("style", style).text("numeric", numeric);
        let system = numbering
            .value
            .clone()
            .unwrap_or_else(|| locale::default_numbering_system(&resolved.base));
        object.text("numberingSystem", &system);
        Ok(Self {
            locale: locale::used(&resolved.base, &[&numbering]),
            style,
            numeric: if numeric == "auto" {
                RelativeNumeric::Auto
            } else {
                RelativeNumeric::Always
            },
            units: HashMap::new(),
            // the number inside is formatted as a default NumberFormat formats it
            digits: Digits::read(
                &Options::read(&RawValue::from_string("{}".to_owned()).map_err(Failure::data)?)?,
                KIND,
                0,
                3,
                false,
            )?,
            resolved: object.finish(),
        })
    }

    fn unit(&mut self, unit: &str) -> Result<&RelativeTimeFormatter, Failure> {
        if !self.units.contains_key(unit) {
            let prefs = (&self.locale).into();
            let mut options = RelativeTimeFormatterOptions::default();
            options.numeric = self.numeric;
            macro_rules! make {
                ($($style:literal $unit:literal $constructor:ident,)*) => {
                    match (self.style, unit) {
                        $(($style, $unit) => RelativeTimeFormatter::$constructor(prefs, options),)*
                        _ => return Err(Failure::range(format!(
                            "Invalid unit argument for Intl.RelativeTimeFormat.prototype.format() '{unit}'"
                        ))),
                    }
                };
            }
            let formatter = make!(
                "long" "second" try_new_long_second,
                "long" "minute" try_new_long_minute,
                "long" "hour" try_new_long_hour,
                "long" "day" try_new_long_day,
                "long" "week" try_new_long_week,
                "long" "month" try_new_long_month,
                "long" "quarter" try_new_long_quarter,
                "long" "year" try_new_long_year,
                "short" "second" try_new_short_second,
                "short" "minute" try_new_short_minute,
                "short" "hour" try_new_short_hour,
                "short" "day" try_new_short_day,
                "short" "week" try_new_short_week,
                "short" "month" try_new_short_month,
                "short" "quarter" try_new_short_quarter,
                "short" "year" try_new_short_year,
                "narrow" "second" try_new_narrow_second,
                "narrow" "minute" try_new_narrow_minute,
                "narrow" "hour" try_new_narrow_hour,
                "narrow" "day" try_new_narrow_day,
                "narrow" "week" try_new_narrow_week,
                "narrow" "month" try_new_narrow_month,
                "narrow" "quarter" try_new_narrow_quarter,
                "narrow" "year" try_new_narrow_year,
            )
            .map_err(Failure::data)?;
            self.units.insert(unit.to_owned(), formatter);
        }
        self.units
            .get(unit)
            .ok_or_else(|| Failure::other("no relative time formatter"))
    }

    pub fn call(&mut self, method: &str, args: &RawValue) -> Result<String, Failure> {
        match method {
            "resolvedOptions" => Ok(self.resolved.clone()),
            "format" => {
                let (number, unit): (&RawValue, Text) = read(args)?;
                let Numeric::Finite(mut number) = numeric(number)? else {
                    return Err(Failure::range(
                        "Value need to be finite number for Intl.RelativeTimeFormat.prototype.format()",
                    ));
                };
                // rounding may leave nothing of a small negative number but its sign, which
                // still says the time is past
                let negative = number.sign == Sign::Negative;
                number.sign = Sign::None;
                self.digits.apply(&mut number);
                number.sign = if negative { Sign::Negative } else { Sign::None };
                Ok(quoted(&self.unit(&unit.0)?.format(number).to_string()))
            }
            _ => Err(unknown("RelativeTimeFormat", method)),
        }
    }
}

// ---- Collator ----

pub(crate) struct Collator {
    collator: icu::collator::CollatorBorrowed<'static>,
    resolved: String,
}

/// The collations a locale may name with `-u-co-`. "standard" and "search" are not among
/// them: a scene asks for those with `usage`.
const COLLATIONS: [&str; 17] = [
    "big5han", "compat", "dict", "direct", "ducet", "emoji", "eor", "gb2312", "phonebk",
    "phonetic", "pinyin", "reformed", "searchjl", "stroke", "trad", "unihan", "zhuyin",
];

impl Collator {
    pub fn new(
        locales: &[Locale],
        options: &Options,
        defaults: &Defaults,
    ) -> Result<Self, Failure> {
        const KIND: &str = "Collator";
        let usage = options
            .choice(KIND, "usage", &["sort", "search"])?
            .unwrap_or("sort");
        let resolved = locale::resolve(locales, defaults, Service::Collator);
        let numeric_option = options
            .flag("numeric")
            .map(|numeric| if numeric { "true" } else { "false" });
        let case_first_option = options.choice(KIND, "caseFirst", &["upper", "lower", "false"])?;
        let collation = Keyword::resolve(&resolved, "co", options.text("collation"), |name| {
            COLLATIONS.contains(&name) && locale::collation(&resolved.base, name)
        });
        let numeric = Keyword::resolve(&resolved, "kn", numeric_option, |value| {
            matches!(value, "true" | "false")
        });
        let case_first = Keyword::resolve(&resolved, "kf", case_first_option, |value| {
            matches!(value, "upper" | "lower" | "false")
        });
        let sensitivity =
            options.choice(KIND, "sensitivity", &["base", "accent", "case", "variant"])?;
        let ignore_punctuation = options.flag("ignorePunctuation");

        let reported = locale::reported(&resolved.base, &[&collation, &numeric, &case_first]);
        let search = Keyword::resolve(&resolved, "co", Some("search"), |_| true);
        let used = match usage {
            "search" => locale::used(&resolved.base, &[&search, &numeric, &case_first]),
            _ => locale::used(&resolved.base, &[&collation, &numeric, &case_first]),
        };

        let mut collator_options = CollatorOptions::default();
        (collator_options.strength, collator_options.case_level) = match sensitivity {
            Some("base") => (Some(Strength::Primary), Some(CaseLevel::Off)),
            Some("accent") => (Some(Strength::Secondary), Some(CaseLevel::Off)),
            Some("case") => (Some(Strength::Primary), Some(CaseLevel::On)),
            Some(_) => (Some(Strength::Tertiary), Some(CaseLevel::Off)),
            None => (None, None),
        };
        collator_options.alternate_handling = ignore_punctuation.map(|ignore| match ignore {
            true => AlternateHandling::Shifted,
            false => AlternateHandling::NonIgnorable,
        });
        let collator = icu::collator::Collator::try_new((&used).into(), collator_options)
            .map_err(Failure::data)?;
        let in_force = collator.resolved_options();

        let mut object = Object::new();
        object
            .text("locale", &reported.to_string())
            .text("usage", usage);
        object.text("sensitivity", sensitivity.unwrap_or("variant"));
        object.flag(
            "ignorePunctuation",
            in_force.alternate_handling == AlternateHandling::Shifted,
        );
        let named = collation.value.as_deref().filter(|_| usage == "sort");
        object.text("collation", named.unwrap_or("default"));
        object.flag("numeric", numeric.value.as_deref() == Some("true"));
        // a language may put capitals first without being asked, as Danish does
        object.text(
            "caseFirst",
            match in_force.case_first {
                CollationCaseFirst::Upper => "upper",
                CollationCaseFirst::Lower => "lower",
                _ => "false",
            },
        );
        Ok(Self {
            collator,
            resolved: object.finish(),
        })
    }

    pub fn call(&mut self, method: &str, args: &RawValue) -> Result<String, Failure> {
        match method {
            "resolvedOptions" => Ok(self.resolved.clone()),
            "compare" => {
                let (left, right): (Text, Text) = read(args)?;
                Ok(match self.collator.compare(&left.0, &right.0) {
                    Ordering::Less => "-1",
                    Ordering::Equal => "0",
                    Ordering::Greater => "1",
                }
                .to_owned())
            }
            _ => Err(unknown("Collator", method)),
        }
    }
}

// ---- case mapping ----

/// `toLocaleLowerCase` and `toLocaleUpperCase`: the language of the first locale asked for, or
/// of the default, decides the few mappings that differ by language (Turkish, Azeri,
/// Lithuanian, Greek).
pub(crate) fn cased(text: &str, locales: &[Locale], defaults: &Defaults, upper: bool) -> String {
    let fallback =
        locale::canonical_list(std::slice::from_ref(&defaults.locale)).unwrap_or_default();
    let language = match locales.first().or(fallback.first()) {
        Some(locale) => locale.id.clone(),
        None => icu::locale::LanguageIdentifier::UNKNOWN,
    };
    let mapper = CaseMapper::new();
    match upper {
        true => mapper.uppercase_to_string(text, &language).into_owned(),
        false => mapper.lowercase_to_string(text, &language).into_owned(),
    }
}
