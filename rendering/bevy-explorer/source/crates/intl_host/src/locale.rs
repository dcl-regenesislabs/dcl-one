//! Language tags: which are well formed, their canonical form, and which locale a formatter
//! ends up with.
//!
//! ECMA-402 resolves a requested locale against the list of locales the implementation has.
//! ICU4X's compiled data has no such list: it drops every locale whose data equals its
//! parent's, and answers any request by falling back toward the root. So "has" is worked out
//! here: a language is there when asking for its month names does not end at the root, and
//! a script or region is kept when the data, or what ICU4X knows about likely subtags, says it
//! belongs with the language.

use crate::{Defaults, Failure};
use icu::locale::{Locale, LocaleCanonicalizer, LocaleExpander};
use icu_provider::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Service {
    DateTime,
    Number,
    Plural,
    List,
    Relative,
    Collator,
}

impl Service {
    pub fn named(kind: &str) -> Self {
        match kind {
            "DateTimeFormat" => Service::DateTime,
            "NumberFormat" => Service::Number,
            "PluralRules" => Service::Plural,
            "ListFormat" => Service::List,
            "RelativeTimeFormat" => Service::Relative,
            _ => Service::Collator,
        }
    }
}

const BAD_TAG: &str = "Incorrect locale information provided";

/// The shape of a Unicode BCP 47 locale identifier: the check `intl.js` makes with a regular
/// expression, and the two it leaves to the host (no variant and no extension twice).
pub(crate) fn well_formed(tag: &str) -> bool {
    let subtags: Vec<String> = tag.split('-').map(str::to_ascii_lowercase).collect();
    let alphabetic = |subtag: &str| subtag.bytes().all(|byte| byte.is_ascii_alphabetic());
    let digits = |subtag: &str| subtag.bytes().all(|byte| byte.is_ascii_digit());
    if subtags.iter().any(|subtag| {
        subtag.is_empty()
            || subtag.len() > 8
            || !subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) {
        return false;
    }
    let language = &subtags[0];
    if !alphabetic(language) || !matches!(language.len(), 2 | 3 | 5..=8) {
        return false;
    }
    let mut at = 1;
    if subtags
        .get(at)
        .is_some_and(|subtag| subtag.len() == 4 && alphabetic(subtag))
    {
        at += 1;
    }
    if subtags.get(at).is_some_and(|subtag| {
        (subtag.len() == 2 && alphabetic(subtag)) || (subtag.len() == 3 && digits(subtag))
    }) {
        at += 1;
    }
    let mut seen: Vec<&str> = Vec::new();
    while let Some(subtag) = subtags.get(at) {
        let variant =
            subtag.len() >= 5 || (subtag.len() == 4 && subtag.as_bytes()[0].is_ascii_digit());
        if !variant {
            break;
        } else if seen.contains(&subtag.as_str()) {
            return false;
        }
        seen.push(subtag);
        at += 1;
    }
    while let Some(singleton) = subtags
        .get(at)
        .filter(|subtag| subtag.len() == 1 && subtag.as_str() != "x")
    {
        if seen.contains(&singleton.as_str()) {
            return false;
        }
        seen.push(singleton);
        at += 1;
        let start = at;
        while subtags.get(at).is_some_and(|subtag| subtag.len() >= 2) {
            at += 1;
        }
        if at == start {
            return false;
        }
    }
    if subtags.get(at).is_some_and(|subtag| subtag == "x") {
        return subtags.len() > at + 1;
    }
    at == subtags.len()
}

/// The canonical forms of the locales a scene asked for, each once, in its order.
pub(crate) fn canonical_list(tags: &[String]) -> Result<Vec<Locale>, Failure> {
    const CANONICALIZER: LocaleCanonicalizer = LocaleCanonicalizer::new_extended();
    let mut locales: Vec<Locale> = Vec::new();
    for tag in tags {
        if !well_formed(tag) {
            return Err(Failure::range(BAD_TAG));
        }
        let mut locale = Locale::try_from_str(tag)
            .map_err(|_| Failure::range(format!("Invalid language tag: {tag}")))?;
        CANONICALIZER.canonicalize(&mut locale);
        if !locales.contains(&locale) {
            locales.push(locale);
        }
    }
    Ok(locales)
}

enum Found {
    /// The data has an entry for exactly this locale.
    Here,
    /// The data for this locale is a parent's, which this names.
    Above(String),
    /// Nothing short of the root has data.
    Nowhere,
}

/// Where a provider finds one kind of data for a locale.
fn found<M: DataMarker>(provider: &impl DataProvider<M>, tag: &str, attributes: &str) -> Found {
    let (Ok(locale), Ok(attributes)) = (
        Locale::try_from_str(tag),
        DataMarkerAttributes::try_from_str(attributes),
    ) else {
        return Found::Nowhere;
    };
    let locale = DataLocale::from(&locale);
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, &locale),
        ..Default::default()
    };
    match provider
        .load(request)
        .map(|response| response.metadata.locale)
    {
        Ok(None) => Found::Here,
        Ok(Some(parent)) if !parent.is_unknown() => Found::Above(parent.to_string()),
        _ => Found::Nowhere,
    }
}

/// Where ICU4X finds a locale's month names. Every language ICU4X has data for has its own:
/// the root's are placeholders.
fn month_names(tag: &str) -> Found {
    found::<icu::datetime::provider::neo::DatetimeNamesMonthGregorianV1>(
        &icu::datetime::provider::Baked,
        tag,
        "3",
    )
}

fn here<M: DataMarker>(provider: &impl DataProvider<M>, tag: &str) -> bool {
    matches!(found::<M>(provider, tag, ""), Found::Here)
}

/// Languages CLDR has in more than one script, for which a locale keeps a script subtag even
/// when it is the usual one (`zh-Hans-CN`).
const SEVERAL_SCRIPTS: &[&str] = &[
    "az", "bs", "ff", "hi", "kk", "kok", "ks", "mni", "pa", "sat", "sd", "shi", "sr", "su", "uz",
    "vai", "yue", "zh",
];

/// Whether a service has a locale for a language in a region, rather than only for the
/// language.
fn regional(
    language: &str,
    tag: &str,
    region: icu::locale::subtags::Region,
    service: Service,
) -> bool {
    const EXPANDER: LocaleExpander = LocaleExpander::new_extended();
    let with_region = format!("{tag}-{}", region.as_str());
    match service {
        // plural rules are by language, but for the few regions with rules of their own
        Service::Plural => here::<icu::plurals::provider::PluralsCardinalV1>(
            &icu::plurals::provider::Baked,
            &with_region,
        ),
        // so is collation, and V8 has these besides
        Service::Collator => {
            language == "zh"
                || with_region == "en-US"
                || here::<icu::collator::provider::CollationMetadataV1>(
                    &icu::collator::provider::Baked,
                    &with_region,
                )
        }
        _ => {
            // CLDR knows the locale when some data is its own, or comes from a parent other
            // than the bare language (`en-GB` is a child of `en-001`). Three kinds of data are
            // looked at, since any one of them may be the same as the language's.
            let own = |found: Found| match found {
                Found::Here => true,
                Found::Above(parent) => parent != tag,
                Found::Nowhere => false,
            };
            let day_periods = found::<icu::datetime::provider::neo::DatetimeNamesDayperiodV1>(
                &icu::datetime::provider::Baked,
                &with_region,
                "3",
            );
            let symbols = found::<icu::decimal::provider::DecimalSymbolsV1>(
                &icu::decimal::provider::Baked,
                &with_region,
                "",
            );
            if own(month_names(&with_region)) || own(day_periods) || own(symbols) {
                return true;
            }
            // the region the language is most likely written in, or a region whose most
            // likely language this is: what ICU4X knows of likely subtags says both
            let likely = |tag: &str| {
                let mut id: icu::locale::LanguageIdentifier = tag
                    .parse()
                    .unwrap_or(icu::locale::LanguageIdentifier::UNKNOWN);
                EXPANDER.maximize(&mut id);
                id
            };
            let nowhere = likely("und");
            let there = likely(&format!("und-{}", region.as_str()));
            likely(tag).region == Some(region)
                || (there.language.as_str() == language
                    && (there.language != nowhere.language || there.script != nowhere.script))
        }
    }
}

/// The locale a service has for a requested one: its language, and its script and region where
/// they are known to go with the language. `None` when the language has no data.
pub(crate) fn available(locale: &Locale, service: Service) -> Option<Locale> {
    let language = locale.id.language;
    if language.is_unknown() || matches!(month_names(language.as_str()), Found::Nowhere) {
        return None;
    }
    let mut tag = language.as_str().to_owned();
    if let Some(script) = locale.id.script {
        let with_script = format!("{tag}-{}", script.as_str());
        // plural rules are the same in every script of a language
        let kept = service != Service::Plural
            && match month_names(&with_script) {
                Found::Here => true,
                Found::Above(_) => SEVERAL_SCRIPTS.contains(&language.as_str()),
                Found::Nowhere => false,
            };
        if !kept {
            // subtags are given up from the right, so the region goes with the script
            return Locale::try_from_str(&tag).ok();
        }
        tag = with_script;
    }
    if let Some(region) = locale.id.region {
        if regional(language.as_str(), &tag, region, service) {
            tag = format!("{tag}-{}", region.as_str());
        }
    }
    Locale::try_from_str(&tag).ok()
}

/// Whether ICU4X has a named collation for a locale (`phonebk` for `de`).
pub(crate) fn collation(base: &Locale, name: &str) -> bool {
    !matches!(
        found::<icu::collator::provider::CollationTailoringV1>(
            &icu::collator::provider::Baked,
            &base.to_string(),
            name
        ),
        Found::Nowhere
    )
}

/// The outcome of ECMA-402's ResolveLocale, before the Unicode extension keys are looked at.
pub(crate) struct Resolved {
    /// The locale the service has, without extensions.
    pub base: Locale,
    /// The requested locale it was found for, whose `-u-` keywords may still apply.
    requested: Option<Locale>,
}

pub(crate) fn resolve(requested: &[Locale], defaults: &Defaults, service: Service) -> Resolved {
    for locale in requested {
        if let Some(base) = available(locale, service) {
            return Resolved {
                base,
                requested: Some(locale.clone()),
            };
        }
    }
    // the default locale is what a number formatter has for it, whatever the service: V8
    // reports `en-US` for plural rules it has only for `en`
    let fallback = || Locale::try_from_str("en-US").unwrap_or(Locale::UNKNOWN);
    let base = canonical_list(std::slice::from_ref(&defaults.locale))
        .ok()
        .and_then(|locales| {
            locales
                .first()
                .and_then(|locale| available(locale, Service::Number))
        })
        .unwrap_or_else(fallback);
    Resolved {
        base,
        requested: None,
    }
}

impl Resolved {
    /// The value of a Unicode extension key in the requested locale: `nu` of `en-u-nu-arab`
    /// is `arab`. A key given with no value means `true`.
    pub fn keyword(&self, key: &str) -> Option<String> {
        let key: icu::locale::extensions::unicode::Key = key.parse().ok()?;
        let value = self
            .requested
            .as_ref()?
            .extensions
            .unicode
            .keywords
            .get(&key)?;
        let value = value.to_string();
        Some(if value.is_empty() {
            "true".to_owned()
        } else {
            value
        })
    }
}

/// One Unicode extension key of a service, resolved as ECMA-402 does: the locale's own value
/// if the service supports it, then the option's if it supports that and it differs.
pub(crate) struct Keyword {
    pub key: &'static str,
    /// The value in force, if any was given and supported.
    pub value: Option<String>,
    /// Whether the value came from the locale, and so is reported as part of it.
    in_locale: bool,
}

impl Keyword {
    pub fn resolve(
        resolved: &Resolved,
        key: &'static str,
        option: Option<&str>,
        supported: impl Fn(&str) -> bool,
    ) -> Self {
        let mut keyword = Keyword {
            key,
            value: None,
            in_locale: false,
        };
        if let Some(value) = resolved.keyword(key).filter(|value| supported(value)) {
            keyword.value = Some(value);
            keyword.in_locale = true;
        }
        if let Some(option) = option.filter(|option| supported(option)) {
            if keyword.value.as_deref() != Some(option) {
                keyword.value = Some(option.to_owned());
                keyword.in_locale = false;
            }
        }
        keyword
    }
}

fn extended(base: &Locale, keywords: &[&Keyword], all: bool) -> Locale {
    let mut chosen: Vec<(&str, &str)> = keywords
        .iter()
        .filter(|keyword| all || keyword.in_locale)
        .filter_map(|keyword| keyword.value.as_deref().map(|value| (keyword.key, value)))
        .collect();
    if chosen.is_empty() {
        return base.clone();
    }
    chosen.sort();
    let mut tag = format!("{base}-u");
    for (key, value) in chosen {
        tag.push('-');
        tag.push_str(key);
        if value != "true" {
            tag.push('-');
            tag.push_str(value);
        }
    }
    Locale::try_from_str(&tag).unwrap_or_else(|_| base.clone())
}

/// The locale `resolvedOptions()` reports: the base, and the keywords the locale itself gave.
pub(crate) fn reported(base: &Locale, keywords: &[&Keyword]) -> Locale {
    extended(base, keywords, false)
}

/// The locale ICU4X is given: the base, and every keyword in force, wherever it came from.
pub(crate) fn used(base: &Locale, keywords: &[&Keyword]) -> Locale {
    extended(base, keywords, true)
}

/// Whether ICU4X has digits for a numbering system.
pub(crate) fn numbering_system(name: &str) -> bool {
    let Ok(attributes) = DataMarkerAttributes::try_from_str(name) else {
        return false;
    };
    let root = DataLocale::default();
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, &root),
        ..Default::default()
    };
    let response: Result<DataResponse<icu::decimal::provider::DecimalDigitsV1>, _> =
        icu::decimal::provider::Baked.load(request);
    response.is_ok()
}

/// The numbering system a locale's numbers are written in when none is asked for.
pub(crate) fn default_numbering_system(locale: &Locale) -> String {
    let locale = DataLocale::from(locale);
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_locale(&locale),
        ..Default::default()
    };
    let response: Result<DataResponse<icu::decimal::provider::DecimalSymbolsV1>, _> =
        icu::decimal::provider::Baked.load(request);
    response
        .map(|response| response.payload.get().numsys().to_owned())
        .unwrap_or_else(|_| "latn".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes() {
        for good in [
            "en",
            "en-US",
            "zh-Hant-TW",
            "de-1996",
            "en-u-nu-arab",
            "es-419",
            "sr-Latn",
            "en-US-x-mine",
            "und",
            "ja-Latn-hepburn-heploc",
        ] {
            assert!(well_formed(good), "{good}");
        }
        for bad in [
            "",
            "e",
            "en-",
            "en_US",
            "x",
            "x-foo",
            "abcd",
            "en-a",
            "en-u",
            "en-x",
            "en--US",
            "en-emodeng-emodeng",
            "en-u-ca-gregory-u-nu-latn",
            "i-klingon",
            "en-GB-oed",
        ] {
            assert!(!well_formed(bad), "{bad}");
        }
    }

    #[test]
    fn availability() {
        let has = |tag: &str| {
            available(&tag.parse().unwrap(), Service::Number).map(|locale| locale.to_string())
        };
        assert_eq!(has("en-US").as_deref(), Some("en-US"));
        assert_eq!(has("en-XX").as_deref(), Some("en"));
        assert_eq!(has("zh-Hant").as_deref(), Some("zh-Hant"));
        assert_eq!(has("xx-XX"), None);
        assert_eq!(has("und"), None);
    }
}
