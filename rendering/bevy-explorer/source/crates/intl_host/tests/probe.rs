//! The probe scene's questions, asked of the host as the guest's shim asks them, with the
//! answers V8 gave. The shim's own part (the plain space `Date.prototype.toLocaleString` puts
//! where `Intl.DateTimeFormat` has U+202F) is not here: these are the host's answers.

use intl_host::{Defaults, ErrorKind, Host};

const NOVEMBER: i64 = 1_794_679_509_000; // 2026-11-14T18:05:09Z
const JULY: i64 = 1_783_135_800_000; // 2026-07-04T03:30:00Z

fn host() -> Host {
    Host::new(Defaults {
        locale: "en-US".to_owned(),
        time_zone: "Europe/London".to_owned(),
    })
}

fn ask(
    kind: &str,
    locales: &str,
    options: &str,
    method: &str,
    args: &str,
) -> Result<String, intl_host::Failure> {
    let request = format!(
        r#"{{"kind":"{kind}","locales":{locales},"options":{options},"method":"{method}","args":{args}}}"#
    );
    host().answer(&request)
}

/// The answer as a string, for requests whose result is one.
fn text(kind: &str, locales: &str, options: &str, method: &str, args: &str) -> String {
    let answer = ask(kind, locales, options, method, args).expect("an answer");
    serde_json::from_str(&answer).expect("a JSON string")
}

fn number(locales: &str, options: &str, value: &str) -> String {
    text(
        "NumberFormat",
        locales,
        options,
        "format",
        &format!("[{value}]"),
    )
}

fn date(locales: &str, options: &str, time: i64) -> String {
    text(
        "DateTimeFormat",
        locales,
        options,
        "format",
        &format!("[{time}]"),
    )
}

#[test]
fn numbers() {
    assert_eq!(number("[]", "{}", "1234567.891"), "1,234,567.891");
    assert_eq!(number(r#"["en-US"]"#, "{}", "1234567.891"), "1,234,567.891");
    assert_eq!(number(r#"["de-DE"]"#, "{}", "1234567.891"), "1.234.567,891");
    assert_eq!(
        number(r#"["fr-FR"]"#, "{}", "1234567.891"),
        "1\u{202f}234\u{202f}567,891"
    );
    assert_eq!(number(r#"["ja-JP"]"#, "{}", "1234567.891"), "1,234,567.891");
    assert_eq!(number(r#"["hi-IN"]"#, "{}", "1234567.891"), "12,34,567.891");
    assert_eq!(
        number(r#"["en-US"]"#, r#"{"style":"percent"}"#, "0.5"),
        "50%"
    );
    assert_eq!(
        number(
            r#"["en-US"]"#,
            r#"{"style":"currency","currency":"USD"}"#,
            "12.5"
        ),
        "$12.50"
    );
    assert_eq!(
        number(r#"["en-US"]"#, r#"{"minimumFractionDigits":2}"#, "1234.5"),
        "1,234.50"
    );
    assert_eq!(
        number(r#"["en-US"]"#, r#"{"notation":"compact"}"#, "1234567"),
        "1.2M"
    );
    assert_eq!(
        number(r#"["en-US"]"#, r#"{"maximumFractionDigits":1}"#, "3.14159"),
        "3.1"
    );
}

#[test]
fn numbers_json_has_no_number_for() {
    assert_eq!(number(r#"["en-US"]"#, "{}", r#""-0""#), "-0");
    assert_eq!(number(r#"["en-US"]"#, "{}", r#""NaN""#), "NaN");
    assert_eq!(number(r#"["en-US"]"#, "{}", r#""-Infinity""#), "-∞");
    assert_eq!(
        number(r#"["en-US"]"#, "{}", r#""12345678901234567890123""#),
        "12,345,678,901,234,567,890,123"
    );
    assert_eq!(
        number(r#"["en-US"]"#, "{}", "1e+21"),
        "1,000,000,000,000,000,000,000"
    );
}

#[test]
fn dates() {
    let all = r#"{"year":"numeric","month":"numeric","day":"numeric","hour":"numeric","minute":"numeric","second":"numeric"}"#;
    assert_eq!(date("[]", all, NOVEMBER), "11/14/2026, 6:05:09\u{202f}PM");
    assert_eq!(date(r#"["de-DE"]"#, all, NOVEMBER), "14.11.2026, 18:05:09");
    assert_eq!(
        date(
            r#"["en-US"]"#,
            r#"{"month":"long","day":"numeric"}"#,
            NOVEMBER
        ),
        "November 14"
    );
    assert_eq!(
        date(
            r#"["en-US"]"#,
            r#"{"hour":"2-digit","minute":"2-digit"}"#,
            NOVEMBER
        ),
        "06:05\u{202f}PM"
    );
    assert_eq!(
        date(
            r#"["en-US"]"#,
            r#"{"month":"long","year":"numeric","timeZone":"UTC"}"#,
            NOVEMBER
        ),
        "November 2026"
    );
    assert_eq!(
        date(
            r#"["en-US"]"#,
            r#"{"timeZone":"America/New_York","weekday":"short","year":"numeric","month":"2-digit","day":"2-digit","hour":"2-digit","minute":"2-digit","hourCycle":"h23"}"#,
            NOVEMBER
        ),
        "Sat, 11/14/2026, 13:05"
    );
    assert_eq!(
        date(
            r#"["en-US"]"#,
            r#"{"timeZone":"Europe/London","hour":"numeric","minute":"2-digit","hour12":true,"timeZoneName":"short"}"#,
            JULY
        ),
        "4:30\u{202f}AM GMT+1"
    );
    assert_eq!(
        date(
            r#"["en-US"]"#,
            r#"{"timeZone":"Asia/Tokyo","month":"short","day":"numeric"}"#,
            NOVEMBER
        ),
        "Nov 15"
    );
}

#[test]
fn date_parts() {
    let parts = ask(
        "DateTimeFormat",
        r#"["en-CA"]"#,
        r#"{"timeZone":"America/New_York","year":"numeric","month":"2-digit","day":"2-digit","hour":"2-digit","minute":"2-digit","hourCycle":"h23"}"#,
        "formatToParts",
        &format!("[{JULY}]"),
    )
    .expect("an answer");
    let parts: Vec<std::collections::BTreeMap<String, String>> =
        serde_json::from_str(&parts).expect("parts");
    let line: Vec<String> = parts
        .iter()
        .map(|part| format!("{}:{}", part["type"], part["value"]))
        .collect();
    assert_eq!(
        line.join(" "),
        "year:2026 literal:- month:07 literal:- day:03 literal:,  hour:23 literal:: minute:30"
    );
}

#[test]
fn resolved_options() {
    let resolved = ask(
        "DateTimeFormat",
        "[]",
        r#"{"year":"numeric","month":"numeric","day":"numeric"}"#,
        "resolvedOptions",
        "[]",
    )
    .expect("an answer");
    // compared as text: the order of the keys is part of what a scene sees
    assert_eq!(
        resolved,
        r#"{"locale":"en-US","calendar":"gregory","numberingSystem":"latn","timeZone":"Europe/London","year":"numeric","month":"numeric","day":"numeric"}"#
    );
    let locale = ask("NumberFormat", "[]", "{}", "resolvedOptions", "[]").expect("an answer");
    assert!(locale.starts_with(r#"{"locale":"en-US","#), "{locale}");
}

#[test]
fn a_time_zone_that_is_not_one() {
    let failure = ask(
        "DateTimeFormat",
        r#"["en-US"]"#,
        r#"{"timeZone":"Mars/Olympus"}"#,
        "resolvedOptions",
        "[]",
    )
    .expect_err("no such zone");
    assert_eq!(failure.kind, ErrorKind::RangeError);
    assert_eq!(failure.message, "Invalid time zone specified: Mars/Olympus");
}

#[test]
fn plurals() {
    let select = |locale: &str, options: &str, numbers: &[u32]| {
        let categories: Vec<String> = numbers
            .iter()
            .map(|number| {
                text(
                    "PluralRules",
                    &format!(r#"["{locale}"]"#),
                    options,
                    "select",
                    &format!("[{number}]"),
                )
            })
            .collect();
        categories.join("/")
    };
    assert_eq!(
        select("en", "{}", &[0, 1, 2, 5, 21]),
        "other/one/other/other/other"
    );
    assert_eq!(
        select("ru", "{}", &[0, 1, 2, 5, 21]),
        "many/one/few/many/one"
    );
    assert_eq!(
        select("ar", "{}", &[0, 1, 2, 5, 21]),
        "zero/one/two/few/many"
    );
    assert_eq!(
        select("en", r#"{"type":"ordinal"}"#, &[1, 2, 3, 4, 11, 22]),
        "one/two/few/other/other/two"
    );
}

#[test]
fn relative_times_and_lists() {
    assert_eq!(
        text(
            "RelativeTimeFormat",
            r#"["en"]"#,
            r#"{"numeric":"auto"}"#,
            "format",
            r#"[-1,"day"]"#
        ),
        "yesterday"
    );
    assert_eq!(
        text(
            "RelativeTimeFormat",
            r#"["es"]"#,
            "{}",
            "format",
            r#"[3,"hour"]"#
        ),
        "dentro de 3 horas"
    );
    assert_eq!(
        text(
            "ListFormat",
            r#"["en"]"#,
            r#"{"style":"long","type":"conjunction"}"#,
            "format",
            r#"[["a","b","c"]]"#
        ),
        "a, b, and c"
    );
}

#[test]
fn collation_and_case() {
    let compare = |locales: &str, left: &str, right: &str| {
        let answer = ask(
            "Collator",
            locales,
            "{}",
            "compare",
            &format!(r#"["{left}","{right}"]"#),
        )
        .expect("an answer");
        answer.parse::<i32>().expect("a number")
    };
    let mut words = ["b", "a", "ä", "Z", "z"];
    words.sort_by(|left, right| compare(r#"["de"]"#, left, right).cmp(&0));
    assert_eq!(words.concat(), "aäbzZ");
    assert_eq!(compare("[]", "a", "B"), -1);
    assert_eq!(compare("[]", "a", "A"), -1);
    assert_eq!(
        text(
            "String",
            r#"["tr"]"#,
            "{}",
            "toLocaleLowerCase",
            r#"["İstanbul"]"#
        ),
        "istanbul"
    );
    assert_eq!(
        text("String", r#"["tr"]"#, "{}", "toLocaleUpperCase", r#"["i"]"#),
        "İ"
    );
}

#[test]
fn supported_locales() {
    let supported = ask(
        "NumberFormat",
        r#"["en-US","de-DE","ja-JP","xx-XX"]"#,
        "{}",
        "supportedLocalesOf",
        "[]",
    )
    .expect("an answer");
    assert_eq!(supported, r#"["en-US","de-DE","ja-JP"]"#);
}

#[test]
fn a_string_with_half_a_surrogate_pair() {
    // `JSON.stringify` writes the half as an escape, which is not a character
    let answer = ask(
        "Collator",
        "[]",
        "{}",
        "compare",
        r#"["a\ud800","a\ud800"]"#,
    )
    .expect("an answer");
    assert_eq!(answer, "0");
    assert_eq!(
        text("String", "[]", "{}", "toLocaleUpperCase", r#"["x\udc00y"]"#),
        "X\u{fffd}Y"
    );
}

#[test]
fn requests_no_shim_makes() {
    let mut host = host();
    assert!(host.answer("not json").is_err());
    assert!(host
        .answer(r#"{"kind":"Collator","locales":[],"options":{},"method":"constructor","args":[]}"#)
        .is_err());
    assert!(host
        .answer(r#"{"kind":"Segmenter","locales":[],"options":{},"method":"segment","args":[]}"#)
        .is_err());
    let unknown = host.answer(
        r#"{"kind":"NumberFormat","locales":["en_US"],"options":{},"method":"format","args":[1]}"#,
    );
    assert_eq!(unknown.expect_err("a bad tag").kind, ErrorKind::RangeError);
    let style = host.answer(r#"{"kind":"NumberFormat","locales":[],"options":{"style":"money"},"method":"format","args":[1]}"#);
    assert_eq!(style.expect_err("a bad style").kind, ErrorKind::RangeError);
}

#[test]
fn a_host_keeps_no_more_formatters_than_it_says() {
    let mut host = host();
    for digits in 0..500 {
        let request = format!(
            r#"{{"kind":"NumberFormat","locales":["en-US"],"options":{{"maximumFractionDigits":{}}},"method":"format","args":[1.5]}}"#,
            digits % 100
        );
        assert!(host.answer(&request).is_ok());
    }
    // the first formatter was dropped long ago, and is made again when asked for
    let again = host.answer(r#"{"kind":"NumberFormat","locales":["en-US"],"options":{"maximumFractionDigits":0},"method":"format","args":[1.5]}"#);
    assert_eq!(again.expect("an answer"), "\"2\"");
}

// The machine's own zone has to be one the host can format in, or every date a scene formats
// without naming a zone is refused. Where `TZ` names a zone, that is the machine's.
#[test]
fn the_machines_time_zone_is_one_the_host_has() {
    let zone = intl_host::system_time_zone();
    if let Ok(named) = std::env::var("TZ") {
        if named.contains('/') {
            assert_eq!(zone, named);
        }
    }
    let mut host = Host::new(Defaults {
        locale: "en-US".to_owned(),
        time_zone: zone.clone(),
    });
    let resolved = host
        .answer(r#"{"kind":"DateTimeFormat","locales":[],"options":{},"method":"resolvedOptions","args":[]}"#)
        .expect("a formatter in the machine's zone");
    // the host says a zone by its canonical name, which for `Etc/UTC` is `UTC`
    let named = host
        .answer(&format!(
            r#"{{"kind":"DateTimeFormat","locales":[],"options":{{"timeZone":"{zone}"}},"method":"resolvedOptions","args":[]}}"#
        ))
        .expect("a formatter that names the machine's zone");
    let resolved: serde_json::Value = serde_json::from_str(&resolved).expect("JSON");
    let named: serde_json::Value = serde_json::from_str(&named).expect("JSON");
    assert_eq!(resolved, named);
}
