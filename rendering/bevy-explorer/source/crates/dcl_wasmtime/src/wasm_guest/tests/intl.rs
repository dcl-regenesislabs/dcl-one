//! `Intl` in the interpreter guest, which carries no locale data and asks its host: here the
//! native one, which answers from ICU4X (`crates/intl_host`). V8 has its own. And the
//! interpreter's own `Date`, which reads local time in the time zone that host has.

use super::*;

/// The time zone the tests here that compare with V8 are run in.
const ZONE: &str = "Europe/London";

/// The locale and time zone every scene in these tests' container falls back on. The time zone
/// is the one V8 has in this process, since a scene's own `Date` reads local time by it in
/// both: `TZ` where it is set, as it is for the tests here (`pinned`), and the machine's.
pub(super) fn defaults() -> intl_host::Defaults {
    intl_host::Defaults {
        locale: "en-US".to_owned(),
        time_zone: intl_host::system_time_zone(),
    }
}

/// V8 takes its default locale and time zone from the environment (`LC_ALL`, `TZ`), once for
/// the process, and a test shares its process with every other. So a test that is to compare
/// with V8 runs in a process of its own that has both set, to the locale of `defaults` and to
/// `ZONE`: this test binary again, asked for that one test. True in that process, where the
/// test is to do its work; false in the first, once the other has passed.
fn pinned(test: &str) -> bool {
    const MARK: &str = "DCL_INTL_PINNED";
    if std::env::var_os(MARK).is_some() {
        return true;
    }
    let module = module_path!()
        .split_once("::")
        .expect("a module in the crate")
        .1;
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            &format!("{module}::{test}"),
            "--exact",
            "--include-ignored",
            "--nocapture",
        ])
        .env(MARK, "1")
        .env("TZ", ZONE)
        .env("LC_ALL", "en_US.UTF-8")
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{said}"
    );
    print!("{said}");
    false
}

/// For a script: `t(name, call)` logs what a call answers with, or the error it throws, with
/// every character outside ASCII as its escape, so that a narrow space does not read as a space.
const HEAD: &str = r#"
        "use strict";
        const { crdtSendToRenderer } = require('~system/EngineApi');
        const show = (text) => text.replace(/[^\x20-\x7e]/g, (c) => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'));
        const t = (name, call) => {
            let answer;
            try {
                answer = call();
            } catch (error) {
                answer = `THROWS ${error && error.name}: ${error && error.message}`;
            }
            console.log(show(`${name} => ${typeof answer === 'string' ? answer : JSON.stringify(answer)}`));
        };
        const november = new Date(Date.UTC(2026, 10, 14, 18, 5, 9));
        const july = new Date(Date.UTC(2026, 6, 4, 3, 30, 0));
        const parts = (list) => list.map((part) => `${part.type}:${part.value}`).join(' ');
"#;

/// A scene's loop, for V8's host, which insists on one.
const LOOP: &str = r#"
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
"#;

// What scenes ask of `Intl` and of the locale-sensitive methods, each answer logged: the calls
// deployed scenes were found making, what a translation library makes, what is refused, and a
// clock formatted every tick. Nothing here is a call ICU4X is known to answer otherwise than
// V8's ICU: those are in `what_differs_from_v8`.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn intl_answers_what_v8_answers() {
    if !pinned("intl_answers_what_v8_answers") {
        return;
    }
    let script = r#"
        // ---- what is there ----
        t('typeof Intl', () => typeof Intl);
        t('Intl tag', () => Object.prototype.toString.call(Intl));
        t('constructors', () => ['DateTimeFormat', 'NumberFormat', 'PluralRules', 'ListFormat', 'RelativeTimeFormat', 'Collator'].map((name) => `${typeof Intl[name]} ${Intl[name].name} ${Object.prototype.toString.call(new Intl[name]('en'))}`).join(', '));
        t('instanceof', () => [new Intl.NumberFormat() instanceof Intl.NumberFormat, Intl.DateTimeFormat() instanceof Intl.DateTimeFormat, typeof new Intl.NumberFormat().format, typeof (1).toLocaleString, typeof ''.localeCompare]);
        t('feature detection', () => [typeof Intl !== 'undefined' && !!Intl.PluralRules, typeof Intl.NumberFormat.supportedLocalesOf, typeof Intl.getCanonicalLocales]);
        t('no new', () => { try { Intl.PluralRules('en'); return 'made'; } catch (error) { return error.name; } });

        // ---- numbers ----
        t('number default', () => (1234567.891).toLocaleString());
        t('number en-US', () => (1234567.891).toLocaleString('en-US'));
        t('number de-DE', () => (1234567.891).toLocaleString('de-DE'));
        t('number fr-FR', () => (1234567.891).toLocaleString('fr-FR'));
        t('number ja-JP', () => (1234567.891).toLocaleString('ja-JP'));
        t('number hi-IN', () => (1234567.891).toLocaleString('hi-IN'));
        t('number es-ES', () => (1234.5).toLocaleString('es-ES') + ' ' + (12345.5).toLocaleString('es-ES'));
        t('number undefined locale', () => (1234567.891).toLocaleString(undefined, { maximumFractionDigits: 2 }));
        t('number list of locales', () => (1234567.891).toLocaleString(['xx-XX', 'de-DE']));
        t('number fixed digits', () => (1234.5).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 }) + ' ' + (0).toLocaleString('en-US', { minimumFractionDigits: 2 }) + ' ' + (1234.5678).toLocaleString('en-US', { maximumFractionDigits: 0 }));
        t('number integers', () => [0, 7, 42, 999, 1000, 1e6, 123456789, -5, -1234.5, 0.1, 1e21, 1.5e-7].map((n) => n.toLocaleString()).join(' '));
        t('number not finite', () => [NaN, Infinity, -Infinity, -0].map((n) => n.toLocaleString('en-US')).join(' '));
        t('number percent', () => (0.5).toLocaleString('en-US', { style: 'percent' }) + ' ' + (0.1234).toLocaleString('en-US', { style: 'percent', maximumFractionDigits: 1 }) + ' ' + (0.5).toLocaleString('de-DE', { style: 'percent' }));
        t('number currency', () => (12.5).toLocaleString('en-US', { style: 'currency', currency: 'USD' }) + ' ' + (1234.5).toLocaleString('de-DE', { style: 'currency', currency: 'EUR' }) + ' ' + (1234.5).toLocaleString('ja-JP', { style: 'currency', currency: 'JPY' }) + ' ' + (-3.5).toLocaleString('en-US', { style: 'currency', currency: 'USD' }));
        t('number currency no cents', () => (1234.56).toLocaleString('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 0 }) + ' ' + (5).toLocaleString('en-US', { style: 'currency', currency: 'USD', minimumFractionDigits: 0 }));
        t('number compact', () => [999, 1234, 12345, 1234567, 1.5e9].map((n) => n.toLocaleString('en-US', { notation: 'compact' })).join(' ') + ' ' + new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 }).format(15300));
        t('number grouping', () => (1234567).toLocaleString('en-US', { useGrouping: false }) + ' ' + (5).toLocaleString('en-US', { minimumIntegerDigits: 2 }) + ' ' + (1234.5).toLocaleString('en-US', { maximumSignificantDigits: 3 }));
        t('number sign', () => (5).toLocaleString('en-US', { signDisplay: 'always' }) + ' ' + (0).toLocaleString('en-US', { signDisplay: 'exceptZero' }));
        t('bigint', () => (12345678901234567890n).toLocaleString('en-US') + ' ' + (1234n).toLocaleString('de-DE'));
        t('NumberFormat', () => new Intl.NumberFormat('en-US', { maximumFractionDigits: 1 }).format(3.14159) + ' ' + new Intl.NumberFormat().format(1234.5) + ' ' + new Intl.NumberFormat('en-US').format('1234.50'));
        t('NumberFormat locale', () => new Intl.NumberFormat().resolvedOptions().locale + ' ' + new Intl.NumberFormat('de').resolvedOptions().locale + ' ' + new Intl.NumberFormat(['xx', 'fr-CA']).resolvedOptions().locale);
        t('NumberFormat resolved', () => new Intl.NumberFormat('en-US', { style: 'currency', currency: 'eur' }).resolvedOptions());
        t('NumberFormat parts', () => parts(new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).formatToParts(-1234.5)));
        t('NumberFormat bound', () => { const format = new Intl.NumberFormat('en-US').format; return [1, 1000, 1e6].map(format).join(' '); });
        t('NumberFormat kept', () => { let last = ''; for (let digits = 0; digits < 70; digits++) { last = new Intl.NumberFormat('en-US', { minimumFractionDigits: digits % 20 }).format(digits + 0.5); } return last + ' ' + new Intl.NumberFormat('en-US', { minimumFractionDigits: 0 }).format(0.5); });

        // ---- dates ----
        t('date default', () => november.toLocaleString());
        // in summer the default zone is an hour from UTC
        t('date default, summer', () => july.toLocaleString() + ' | ' + july.toLocaleTimeString() + ' | ' + new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' }).format(july));
        t('date en-US', () => november.toLocaleString('en-US'));
        t('date en-GB', () => november.toLocaleString('en-GB'));
        t('date halves', () => november.toLocaleDateString() + ' | ' + november.toLocaleTimeString());
        t('date halves en-US', () => july.toLocaleDateString('en-US') + ' | ' + july.toLocaleTimeString('en-US'));
        t('date month and day', () => november.toLocaleString('en-US', { month: 'long', day: 'numeric' }));
        t('date month and day default', () => november.toLocaleDateString(undefined, { month: 'long', day: 'numeric' }));
        t('date hour and minute', () => november.toLocaleString('en-US', { hour: '2-digit', minute: '2-digit' }));
        t('time hour and minute', () => november.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) + ' | ' + july.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' }));
        t('time 24 hours', () => november.toLocaleTimeString('en-US', { hour12: false }) + ' | ' + november.toLocaleTimeString('en-GB'));
        t('date long', () => november.toLocaleDateString('en-US', { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' }));
        t('date short month', () => november.toLocaleDateString('en-US', { month: 'short', day: 'numeric', year: 'numeric' }) + ' | ' + november.toLocaleDateString('en-US', { weekday: 'short' }) + ' | ' + november.toLocaleDateString('en-US', { month: 'long' }));
        t('date UTC', () => november.toLocaleString('en-US', { month: 'long', year: 'numeric', timeZone: 'UTC' }));
        t('date in a zone', () => november.toLocaleString('en-US', { timeZone: 'America/New_York' }) + ' | ' + july.toLocaleString('en-US', { timeZone: 'Asia/Tokyo' }));
        t('date read back', () => { const there = new Date(november.toLocaleString('en-US', { timeZone: 'America/New_York' })); return [there.getHours(), there.getMinutes(), there.getDate()]; });
        t('date de-DE', () => november.toLocaleString('de-DE'));
        t('date styles', () => new Intl.DateTimeFormat('en-US', { dateStyle: 'medium', timeStyle: 'short', timeZone: 'UTC' }).format(november) + ' | ' + new Intl.DateTimeFormat('en-US', { dateStyle: 'full', timeZone: 'UTC' }).format(july) + ' | ' + new Intl.DateTimeFormat('en-GB', { dateStyle: 'short', timeZone: 'UTC' }).format(july));
        t('date invalid', () => new Date(NaN).toLocaleString() + ' | ' + new Date(NaN).toLocaleDateString('en-US'));
        t('default zone', () => Intl.DateTimeFormat().resolvedOptions().timeZone);
        t('default resolved', () => Intl.DateTimeFormat().resolvedOptions());
        t('default format', () => new Intl.DateTimeFormat().format(november) + ' | ' + Intl.DateTimeFormat('en-US').format(july));
        t('zone New York, November', () => new Intl.DateTimeFormat('en-US', { timeZone: 'America/New_York', weekday: 'short', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(november));
        t('zone New York, July, parts', () => parts(new Intl.DateTimeFormat('en-CA', { timeZone: 'America/New_York', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).formatToParts(july)));
        t('zone parts read', () => { const read = {}; for (const part of new Intl.DateTimeFormat('en-CA', { timeZone: 'America/Los_Angeles', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' }).formatToParts(november)) { if (part.type !== 'literal') read[part.type] = Number(part.value); } return read; });
        t('zone London, short name', () => new Intl.DateTimeFormat('en-US', { timeZone: 'Europe/London', hour: 'numeric', minute: '2-digit', hour12: true, timeZoneName: 'short' }).format(july));
        t('zone Tokyo', () => new Intl.DateTimeFormat('en-US', { timeZone: 'Asia/Tokyo', month: 'short', day: 'numeric' }).format(november));
        t('zone and nothing else', () => new Intl.DateTimeFormat('en-US', { timeZone: 'America/Los_Angeles' }).format(november));
        t('zone day, parts', () => parts(new Intl.DateTimeFormat('en-CA', { timeZone: 'Asia/Tokyo', year: 'numeric', month: '2-digit', day: '2-digit' }).formatToParts(november)));
        t('zone twelve hours', () => { const format = new Intl.DateTimeFormat('en-US', { timeZone: 'America/New_York', hour: 'numeric', minute: '2-digit', hour12: true }); return format.format(july) + ' | ' + parts(format.formatToParts(november)); });
        // the name alone, as a scene picks it out: the whole text is in `what_differs_from_v8`
        t('zone names', () => ['America/New_York', 'Europe/London', 'Asia/Tokyo', 'UTC'].map((timeZone) => new Intl.DateTimeFormat('en-US', { timeZone, timeZoneName: 'short' }).formatToParts(july).find((part) => part.type === 'timeZoneName').value).join(' | '));
        t('zone names, with the time', () => parts(new Intl.DateTimeFormat('en-US', { timeZone: 'America/Los_Angeles', hour: 'numeric', minute: '2-digit', hour12: true, timeZoneName: 'short' }).formatToParts(november)));
        t('zone resolved', () => new Intl.DateTimeFormat('en-US', { timeZone: 'america/new_york' }).resolvedOptions().timeZone + ' ' + new Intl.DateTimeFormat('en-US', { timeZone: 'UTC' }).resolvedOptions().timeZone);
        t('date bound', () => { const format = new Intl.DateTimeFormat('en-US', { timeZone: 'UTC', hour: 'numeric', minute: '2-digit' }).format; return [november, july].map(format).join(' | '); });

        // ---- the engine's own Date, which reads local time in the host's time zone ----
        t('the clock in summer', () => `${july.getHours()} ${july.getTimezoneOffset()} ${july.toLocaleTimeString('en-US')}`);
        t('the clock', () => [july, november].map((date) => [date.getFullYear(), date.getMonth(), date.getDate(), date.getDay(), date.getHours(), date.getMinutes(), date.getTimezoneOffset()].join(' ')).join(' | '));
        t('made from fields', () => [new Date(2026, 6, 4, 12).getTime(), new Date(2026, 0, 4, 12).getTime(), new Date(2026, 6, 4).toISOString(), new Date(2026, 6).toISOString()]);
        t('parsed', () => [new Date('2026-07-04T12:00:00').getTime(), new Date('2026-07-04').getTime(), new Date('2026-07-04T12:00:00Z').getHours(), new Date('2026-07-04T12:00:00+05:30').getHours()]);
        t('set', () => { const date = new Date(july); date.setHours(0, 0, 0, 0); const other = new Date(november); other.setMonth(6); return [date.toISOString(), other.toISOString()]; });
        t('the day the clocks go forward', () => [0, 1, 2, 3, 12].map((hour) => { const at = new Date(2026, 2, 29, hour, 30); return `${at.getTime() / 60000} ${at.getHours()} ${at.getTimezoneOffset()}`; }).join(' | '));
        t('the day the clocks go back', () => [0, 1, 2, 3, 12].map((hour) => { const at = new Date(2026, 9, 25, hour, 30); return `${at.getTime() / 60000} ${at.getHours()} ${at.getTimezoneOffset()}`; }).join(' | '));
        t('midnights', () => { const days = []; for (let day = 27; day <= 30; day++) { days.push(new Date(2026, 2, day).getTime() / 3600000); } return days; });
        t('date strings', () => [july.toDateString(), july.toISOString(), july.toUTCString(), JSON.stringify(july)]);
        t('date read back', () => { const text = july.toLocaleString('en-US'); const again = new Date(text); return [again.getTime() === july.getTime(), again.getHours()]; });

        // ---- the rest, as a translation library asks ----
        t('plural', () => ['en', 'ru', 'ar'].map((language) => [0, 1, 2, 5, 21].map((n) => new Intl.PluralRules(language).select(n)).join('/')).join(' '));
        t('plural ordinal', () => [1, 2, 3, 4, 11, 22].map((n) => new Intl.PluralRules('en', { type: 'ordinal' }).select(n)).join('/'));
        // sorted, as a translation library sorts them: the order they come in is in `what_differs_from_v8`
        t('plural categories', () => ['en', 'ru', 'ar', 'ja'].map((language) => new Intl.PluralRules(language, { type: 'cardinal' }).resolvedOptions().pluralCategories.sort().join('/')).join(' '));
        t('plural resolved', () => new Intl.PluralRules('en-US').resolvedOptions());
        t('plural fractions', () => [1.5, 1.0, 0.5].map((n) => new Intl.PluralRules('en').select(n)).join('/'));
        t('translated number', () => new Intl.NumberFormat('en', { minimumFractionDigits: 2 }).format(1000) + ' ' + new Intl.NumberFormat('es', { style: 'currency', currency: 'EUR' }).format(1000.5) + ' ' + new Intl.NumberFormat('en-GB', { style: 'currency', currency: 'GBP' }).format(2));
        t('translated date', () => new Intl.DateTimeFormat('es', { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric', timeZone: 'UTC' }).format(november));
        t('relative', () => new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day') + ' | ' + new Intl.RelativeTimeFormat('es').format(3, 'hour') + ' | ' + new Intl.RelativeTimeFormat('en').format(-5, 'minutes') + ' | ' + new Intl.RelativeTimeFormat('en', { style: 'short' }).format(2, 'week'));
        t('list', () => new Intl.ListFormat('en', { style: 'long', type: 'conjunction' }).format(['a', 'b', 'c']) + ' | ' + new Intl.ListFormat('en', { type: 'disjunction' }).format(['a', 'b']) + ' | ' + new Intl.ListFormat('es').format(['uno', 'dos', 'tres']));
        t('canonical locales', () => Intl.getCanonicalLocales('EN-us') + ' ' + Intl.getCanonicalLocales(['de-de', 'JA']).join(','));
        t('supported locales', () => Intl.NumberFormat.supportedLocalesOf(['en-US', 'de-DE', 'ja-JP', 'xx-XX']).join(',') + ' ' + Intl.PluralRules.supportedLocalesOf('fr').join(','));

        // ---- text ----
        t('collator', () => ['b', 'a', 'ä', 'Z', 'z'].sort(new Intl.Collator('de').compare).join(''));
        t('collator options', () => [new Intl.Collator('en', { sensitivity: 'base' }).compare('a', 'A'), new Intl.Collator('en', { numeric: true }).compare('item 10', 'item 9'), new Intl.Collator('en').compare('item 10', 'item 9')]);
        t('localeCompare', () => ['b', 'a', 'ä', 'Z', 'z'].sort((a, b) => a.localeCompare(b)).join('') + ' ' + 'a'.localeCompare('B') + ' ' + 'a'.localeCompare('A') + ' ' + 'a'.localeCompare('a'));
        t('localeCompare sort', () => ['Zed', 'alice', 'Bob', 'carol', 'Émile', 'eve', 'bob', 'Alice', '10', '9', ''].sort((a, b) => a.localeCompare(b)).join(','));
        t('localeCompare options', () => ['a'.localeCompare('A', undefined, { sensitivity: 'base' }), '10'.localeCompare('9', undefined, { numeric: true }), 'a'.localeCompare('b', 'en'), 'z'.localeCompare('ä', 'sv'), 'z'.localeCompare('ä', 'de')]);
        t('case', () => 'İstanbul'.toLocaleLowerCase('tr') + ' ' + 'i'.toLocaleUpperCase('tr') + ' ' + 'i'.toLocaleUpperCase() + ' ' + 'Straße'.toLocaleUpperCase('de') + ' ' + 'ABC'.toLocaleLowerCase());
        t('half a pair', () => ['\ud83d'.localeCompare('a') !== 0, 'a\ud83d'.toLocaleUpperCase().length, new Intl.ListFormat('en').format(['a', 'b\ud83d']).length]);

        // ---- what is refused ----
        t('bad zone', () => Intl.DateTimeFormat('en-US', { timeZone: 'Mars/Olympus' }).format(november));
        t('bad zone, constructed', () => { try { new Intl.DateTimeFormat('en-US', { timeZone: 'Mars/Olympus' }); return 'made'; } catch (error) { return [error instanceof RangeError, error.constructor === RangeError, error.name]; } });
        t('bad zone, toLocaleString', () => november.toLocaleString('en-US', { timeZone: 'Nowhere' }));
        t('bad locale', () => (1).toLocaleString('not a locale'));
        t('locale that is a number', () => new Intl.NumberFormat(5).format(1234.5));
        t('bad option', () => new Intl.NumberFormat('en-US', { style: 'money' }));
        t('bad digits', () => (1).toLocaleString('en-US', { maximumFractionDigits: 200 }));
        t('currency without a code', () => { try { new Intl.NumberFormat('en-US', { style: 'currency' }); return 'made'; } catch (error) { return [error instanceof TypeError, error.name]; } });
        t('bad currency', () => new Intl.NumberFormat('en-US', { style: 'currency', currency: 'dollars' }));
        t('bad unit of time', () => new Intl.RelativeTimeFormat('en').format(1, 'fortnight'));
        t('bad list', () => new Intl.ListFormat('en').format([1, 2]));
        t('wrong receiver', () => { try { Intl.NumberFormat.prototype.formatToParts.call({}, 1); return 'answered'; } catch (error) { return error.name; } });

        // a clock in a user interface: asked again every tick
        let tick = 0;
        const clock = new Intl.DateTimeFormat('en-US', { timeZone: 'UTC', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            tick += 1;
            if (tick <= 5) {
                const now = new Date(july.getTime() + tick * 61000);
                t(`tick ${tick}`, () => `${clock.format(now)} ${(tick * 1234.5).toLocaleString()} ${now.toLocaleTimeString('en-US', { timeZone: 'UTC' })} ${'b'.localeCompare('a')}`);
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    compare_with_v8(&[HEAD, script].concat(), Engine::default, 8, true);
}

/// What a script's `t` logged, a line to a call.
fn answers(logs: &[String]) -> Vec<&str> {
    logs.iter()
        .map(|line| line.trim_start_matches("LOG ").trim_matches('"'))
        .collect()
}

// NOT A COMPARISON: each engine held to what it is known to answer where the two differ, so
// that a change in either is noticed. Three kinds. What the guest's `Intl` leaves undefined by
// decision, for a scene to take its own fallback. Where ICU4X's patterns are not ICU's (a few
// of the differences `crates/intl_host` is known to have). And two that are not the host's: V8
// here lists plural categories in an order the specification has since changed, and the
// interpreter's own `Date` writes its time zone as an offset without the zone's name.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn what_differs_from_v8() {
    if !pinned("what_differs_from_v8") {
        return;
    }
    let script = r#"
        t('Segmenter', () => typeof Intl.Segmenter);
        t('others', () => ['DisplayNames', 'DurationFormat', 'Locale', 'supportedValuesOf'].map((name) => typeof Intl[name]).join(' '));
        t('ranges', () => typeof Intl.NumberFormat.prototype.formatRange + ' ' + typeof Intl.DateTimeFormat.prototype.formatRange);
        t('German day and month', () => july.toLocaleDateString('de-DE', { timeZone: 'UTC' }));
        t('zone name alone', () => new Intl.DateTimeFormat('en-US', { timeZoneName: 'short', timeZone: 'America/New_York' }).format(july));
        t('year and day', () => new Intl.DateTimeFormat('en-US', { year: 'numeric', day: 'numeric', timeZone: 'UTC' }).format(july));
        t('plural categories', () => new Intl.PluralRules('ru').resolvedOptions().pluralCategories.join('/'));
        t('the zone in words', () => `${july.toString()} | ${november.toTimeString()}`);
    "#;
    let source = [HEAD, script, LOOP].concat();
    let guest = interpret_against(Engine::default(), source.clone(), 3);
    assert_eq!(
        answers(&guest),
        [
            "Segmenter => undefined",
            "others => undefined undefined undefined undefined",
            "ranges => undefined undefined",
            "German day and month => 04.07.2026",
            "zone name alone => 7/3/2026 EDT",
            "year and day => 7/4/2026",
            "plural categories => one/few/many/other",
            "the zone in words => Sat Jul 04 2026 04:30:00 GMT+0100 | 18:05:09 GMT+0000",
        ]
    );
    let scene_js = SceneJsFile(std::sync::Arc::new(source));
    let v8 = play_against(Engine::default(), run_in_v8(scene_js), 3).logs;
    assert_eq!(
        answers(&v8),
        [
            "Segmenter => function",
            "others => function function function function",
            "ranges => function function",
            "German day and month => 4.7.2026",
            "zone name alone => 7/3/2026, EDT",
            "year and day => 2026 (day: 4)",
            "plural categories => few/many/one/other",
            "the zone in words => Sat Jul 04 2026 04:30:00 GMT+0100 (British Summer Time) | 18:05:09 GMT+0000 (Greenwich Mean Time)",
        ]
    );
}

// Where a scene names no locale and no time zone it gets its host's, which the comparison
// cannot tell from the ones a host falls back on itself. The guest alone, with a host whose
// defaults are neither.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_scene_gets_its_hosts_locale_and_time_zone() {
    let script = r#"
        t('locale', () => new Intl.NumberFormat().resolvedOptions().locale);
        t('zone', () => Intl.DateTimeFormat().resolvedOptions().timeZone);
        t('number', () => (1234567.891).toLocaleString());
        t('date', () => november.toLocaleString());
        t('named', () => (1234567.891).toLocaleString('en-US') + ' | ' + november.toLocaleString('en-US', { timeZone: 'UTC' }));
        t('clock', () => [november.getHours(), november.getDate(), november.getTimezoneOffset(), new Date(2026, 10, 15, 3, 5, 9).getTime() === november.getTime()]);
    "#;
    let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
        .expect("build the interpreter guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let scene_js = SceneJsFile(std::sync::Arc::new([HEAD, script, LOOP].concat()));
    let host = intl_host::Defaults {
        locale: "de-DE".to_owned(),
        time_zone: "Asia/Tokyo".to_owned(),
    };
    let run = run_with_intl(Code::Interpreter(module), scene_js, None, None, host);
    let logs = play_against(Engine::default(), run, 3).logs;
    assert_eq!(
        answers(&logs),
        [
            "locale => de-DE",
            "zone => Asia/Tokyo",
            "number => 1.234.567,891",
            "date => 15.11.2026, 03:05:09",
            "named => 1,234,567.891 | 11/14/2026, 6:05:09 PM",
            "clock => [3,15,-540,true]",
        ]
    );
}

/// What a script of `HEAD`'s logs in the guest with a host in a time zone.
fn in_the_zone(time_zone: &str, script: &str) -> Vec<String> {
    let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
        .expect("build the interpreter guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let scene_js = SceneJsFile(std::sync::Arc::new([HEAD, script, LOOP].concat()));
    let host = intl_host::Defaults {
        locale: "en-US".to_owned(),
        time_zone: time_zone.to_owned(),
    };
    let run = run_with_intl(Code::Interpreter(module), scene_js, None, None, host);
    play_against(Engine::default(), run, 3).logs
}

// The days a zone changes its clocks, far from UTC, where a local time taken for a UTC one is
// hours from the time meant. The guest alone, since V8 has one time zone to a process: each
// line is what V8 answers, from Node started with `TZ` set to the zone. A time the clocks skip
// (02:30 as they go forward) is read as the hour after, and one they pass twice (as they go
// back) is the first of the two.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn the_days_the_clocks_change_are_read_as_v8_reads_them() {
    let script = |days: &str| {
        format!(
            r#"
        t('clock', () => [july.getHours(), july.getDate(), july.getTimezoneOffset()].join(' '));
        for (const [y, m, d] of {days}) {{
            const halves = [0, 1, 2, 3, 4, 12].map((hour) => new Date(y, m, d, hour, 30));
            t('made', () => halves.map((at) => at.getTime() / 60000).join(' '));
            t('read', () => halves.map((at) => `${{at.getHours()}}:${{at.getMinutes()}}${{at.getTimezoneOffset() >= 0 ? '+' : ''}}${{at.getTimezoneOffset()}}`).join(' '));
            t('midnight', () => new Date(y, m, d).toISOString());
            t('parsed', () => new Date(`${{y}}-${{String(m + 1).padStart(2, '0')}}-${{String(d).padStart(2, '0')}}T02:30:00`).toISOString());
        }}
    "#
        )
    };
    assert_eq!(
        answers(&in_the_zone(
            "America/New_York",
            &script("[[2026, 2, 8], [2026, 10, 1]]")
        )),
        [
            "clock => 23 3 240",
            "made => 29549130 29549190 29549250 29549250 29549310 29549790",
            "read => 0:30+300 1:30+300 3:30+240 3:30+240 4:30+240 12:30+240",
            "midnight => 2026-03-08T05:00:00.000Z",
            "parsed => 2026-03-08T07:30:00.000Z",
            "made => 29891790 29891850 29891970 29892030 29892090 29892570",
            "read => 0:30+240 1:30+240 2:30+300 3:30+300 4:30+300 12:30+300",
            "midnight => 2026-11-01T04:00:00.000Z",
            "parsed => 2026-11-01T07:30:00.000Z",
        ]
    );
    assert_eq!(
        answers(&in_the_zone(
            "Australia/Sydney",
            &script("[[2026, 3, 5], [2026, 9, 4]]")
        )),
        [
            "clock => 13 4 -600",
            "made => 29588490 29588550 29588610 29588730 29588790 29589270",
            "read => 0:30-660 1:30-660 2:30-660 3:30-600 4:30-600 12:30-600",
            "midnight => 2026-04-04T13:00:00.000Z",
            "parsed => 2026-04-04T15:30:00.000Z",
            "made => 29850630 29850690 29850750 29850750 29850810 29851290",
            "read => 0:30-600 1:30-600 3:30-660 3:30-660 4:30-660 12:30-660",
            "midnight => 2026-10-03T14:00:00.000Z",
            "parsed => 2026-10-03T16:30:00.000Z",
        ]
    );
    // a zone at a half hour from UTC, with no change of its clocks
    assert_eq!(
        answers(&in_the_zone("Asia/Kolkata", &script("[[2026, 6, 4]]"))),
        [
            "clock => 9 4 -330",
            "made => 29718420 29718480 29718540 29718600 29718660 29719140",
            "read => 0:30-330 1:30-330 2:30-330 3:30-330 4:30-330 12:30-330",
            "midnight => 2026-07-03T18:30:00.000Z",
            "parsed => 2026-07-03T21:00:00.000Z",
        ]
    );
}

// Where a scene names no locale it gets the player's language once the engine has told the
// scene it, which is the one chosen in the settings (`EXPLORER_CONFIGURATION`, read by
// `getExplorerInformation` too), and follows a change of it. Before that it gets its host's.
// The guest alone: V8's default locale is its process's.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_scene_names_no_locale_and_gets_the_players_language() {
    use dcl_component::{
        proto_components::sdk::components::PbExplorerConfiguration, CrdtType, DclReader,
        SceneComponentId, SceneCrdtTimestamp, SceneEntityId,
    };
    use prost::Message;

    // every character outside ASCII as its code, so that a narrow space does not read as one
    let script = r#"
        const plain = (text) => text.replace(/[^\x20-\x7e]/g, (c) => '<' + c.charCodeAt(0).toString(16) + '>');
        let said;
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            const now = plain([
                new Intl.NumberFormat().resolvedOptions().locale,
                (1234567.891).toLocaleString(),
                november.toLocaleDateString(undefined, { month: 'long', timeZone: 'UTC' }),
                (1234567.891).toLocaleString('en-US'),
            ].join(' | '));
            if (now !== said) {
                said = now;
                console.log(now);
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    let language = |tag: &str| {
        PbExplorerConfiguration {
            locale: Some(tag.to_owned()),
        }
        .encode_to_vec()
    };
    let mut tells = CrdtStore::default();
    tells.force_update(
        SceneComponentId::EXPLORER_CONFIGURATION,
        CrdtType::LWW_ANY,
        SceneEntityId::ROOT,
        Some(&mut DclReader::new(&language("fr"))),
    );
    let mut engine = Engine {
        tells: Some(tells),
        ..Default::default()
    };
    // the player picks another language in the settings
    engine.says(3).try_update(
        SceneComponentId::EXPLORER_CONFIGURATION,
        CrdtType::LWW_ANY,
        SceneEntityId::ROOT,
        SceneCrdtTimestamp(10),
        Some(&mut DclReader::new(&language("ja"))),
    );

    let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
        .expect("build the interpreter guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let scene_js = SceneJsFile(std::sync::Arc::new([HEAD, script].concat()));
    let host = intl_host::Defaults {
        locale: "de-DE".to_owned(),
        time_zone: "Asia/Tokyo".to_owned(),
    };
    let run = run_with_intl(Code::Interpreter(module), scene_js, None, None, host);
    let logs = play_against(engine, run, 8).logs;
    assert_eq!(
        answers(&logs),
        [
            "de-DE | 1.234.567,891 | November | 1,234,567.891",
            "fr | 1<202f>234<202f>567,891 | novembre | 1,234,567.891",
            "ja | 1,234,567.891 | 11<6708> | 1,234,567.891",
        ]
    );
}
