// `Intl` and the locale-sensitive methods of `Number`, `BigInt`, `Date` and
// `String`, for an engine that has none of its own. The guest carries no locale data: every
// answer comes from the host, through one synchronous function that takes a request as JSON
// text and answers with JSON text. Evaluated once, before the scene, and only with a host that
// answers (`intl.rs`): with any other a scene has no `Intl`, and the methods as QuickJS has them.
//
// Defined here: `Intl.DateTimeFormat`, `Intl.NumberFormat`, `Intl.PluralRules`,
// `Intl.ListFormat`, `Intl.RelativeTimeFormat`, `Intl.Collator`, `Intl.getCanonicalLocales`,
// `Number.prototype.toLocaleString`, `BigInt.prototype.toLocaleString`,
// `Date.prototype.toLocaleString`, `toLocaleDateString` and `toLocaleTimeString`,
// `String.prototype.localeCompare`, `toLocaleLowerCase` and `toLocaleUpperCase`.
// Left undefined, so that a scene looking for them takes its own fallback: `Intl.Segmenter`,
// `Intl.DisplayNames`, `Intl.DurationFormat`, `Intl.Locale`, `Intl.supportedValuesOf`, and the
// range methods (`formatRange`, `formatRangeToParts`, `selectRange`).
//
// ---- the protocol ----
//
// `__dcl_intl(request)` is called with the JSON text of one object and answers with the JSON
// text of the result, or throws. What it throws has a `name` ("RangeError", "TypeError" or
// anything else, taken as "Error") and a `message`; the error the scene sees is made here from
// those two. The function is taken off the global object, so a scene cannot call it. In this
// guest it is `intl.rs`, which sends the text as the host's `Intl/Ask` method's request and
// throws the error its reply names. The native host is `source/crates/intl_host` and the web
// host `source/crates/dcl_wasm/src/intl_host.js`.
//
// A request is { "kind", "locales", "options", "method", "args" }, all five always present:
//
//   kind      "DateTimeFormat", "NumberFormat", "PluralRules", "ListFormat",
//             "RelativeTimeFormat", "Collator", "String" or "Intl"
//   locales   the locales the scene asked for, in its order: an array of language tags, each
//             well formed but not yet canonical. Empty means the host's default locale.
//   options   the options the scene gave, as an object holding only those it set. Each has
//             been read once, in the order ECMA-402 reads them, and converted: a string, a
//             boolean (`hour12`, `numeric`, `ignorePunctuation`, and `useGrouping` when false)
//             or a number. A string from a fixed set is already known to be in the set
//             (`useGrouping` is false, "always", "auto" or "min2"), `fractionalSecondDigits`
//             to be 1, 2 or 3, and `calendar`, `numberingSystem`, `collation` and `currency`
//             to have the shape of one. Left to the host: whether it has those four, the
//             whole of `timeZone` and `unit`, and the digit options (`minimumIntegerDigits`,
//             `minimumFractionDigits`, `maximumFractionDigits`, `minimumSignificantDigits`,
//             `maximumSignificantDigits`, `roundingIncrement`), whose ranges depend on each
//             other. A digit option that is not a finite number is the string "NaN",
//             "Infinity" or "-Infinity".
//   method    what to do, below
//   args      its arguments, an array
//
// The request names no formatter the host has to keep: one that carries the same `kind`,
// `locales` and `options` as an earlier one means the same formatter, and a host may keep
// the formatters it made, by those three, in a cache of whatever size it likes.
//
// For every kind but "String" and "Intl", a host with an `Intl` of its own answers
//
//   new Intl[kind](locales, options)[method](...args)
//
// and "supportedLocalesOf" with `Intl[kind].supportedLocalesOf(locales, options)`, whose
// options hold `localeMatcher` or nothing. A "String" request is `args[0][method](locales)`,
// and its `locales` holds no more than the first locale the scene gave, the only one used.
//
//   any formatter       resolvedOptions []       the object `resolvedOptions()` answers with,
//                                                 its keys in that order. This is the request
//                                                 a constructor makes, so it is where a bad
//                                                 locale, time zone or option is refused.
//                       supportedLocalesOf []    an array of language tags
//   DateTimeFormat      format [time]            a string
//                       formatToParts [time]     an array of { type, value }
//   NumberFormat        format [number]          a string
//                       formatToParts [number]   an array of { type, value }
//   PluralRules         select [number]          "zero", "one", "two", "few", "many", "other"
//   ListFormat          format [strings]         a string; `strings` is an array of strings
//                       formatToParts [strings]  an array of { type, value }
//   RelativeTimeFormat  format [number, unit]    a string; `unit` is singular ("day")
//   Collator            compare [a, b]           a negative number, zero or a positive number
//   String              toLocaleLowerCase [s]    a string, as `s.toLocaleLowerCase(locales)`
//                       toLocaleUpperCase [s]    a string
//   Intl                getCanonicalLocales []   `Intl.getCanonicalLocales(locales)`
//   TimeZone            offset [time]            seconds east of UTC at that time in the
//                                                 host's default time zone, an integer. Not
//                                                 asked from here: `intl.rs` asks it for the
//                                                 engine's own `Date`, whose local time
//                                                 (`getHours`, `new Date(y, m, d)`) is read
//                                                 by it. `locales` and `options` are empty.
//
// A time is milliseconds since the epoch: an integer, never beyond the range of a `Date`.
// A number is a JSON number when it is finite and not negative zero. Otherwise it is one of
// the strings "NaN", "Infinity", "-Infinity", "-0", or, for a BigInt or a decimal the scene
// gave as a string, its digits ("-12345678901234567890", "1.50", "1e3"): a host formats those
// digits exactly, as `Intl.NumberFormat.prototype.format` does with a string.
//
// A string is the scene's string as `JSON.stringify` writes it, so half of a surrogate pair
// arrives as its escape (`"\ud83d"`). A host whose strings cannot hold one reads U+FFFD.
//
// What does not cross: `Date.prototype.toLocaleString` and its two siblings ask for
// "DateTimeFormat" "format" with the default fields already added to the options. And a date
// is given to the scene with a plain space where the host's answer has U+202F, as V8 writes
// one.
(function () {
    'use strict';

    const host = globalThis.__dcl_intl;
    delete globalThis.__dcl_intl;

    const stringify = JSON.stringify;
    const parse = JSON.parse;
    // the clock as it was before the scene, which may put its own in `Date`'s place
    const now = Date.now;

    // ---- asking the host ----

    // The part of a request that names the formatter, as text that only wants a method.
    function formatter(kind, locales, options) {
        return `{"kind":"${kind}","locales":${stringify(locales)},"options":${stringify(options)}`;
    }

    function askText(head, method, args) {
        try {
            return host(`${head},"method":"${method}","args":${stringify(args)}}`);
        } catch (error) {
            const name = error && error.name;
            const Thrown = name === 'RangeError' ? RangeError : name === 'TypeError' ? TypeError : Error;
            throw new Thrown(error && error.message !== undefined ? `${error.message}` : `${error}`);
        }
    }

    function ask(head, method, args) {
        return parse(askText(head, method, args));
    }

    // ---- values on the way out ----

    function sentNumber(value) {
        if (value !== value) {
            return 'NaN';
        } else if (value === Infinity || value === -Infinity) {
            return value > 0 ? 'Infinity' : '-Infinity';
        } else if (value === 0 && 1 / value < 0) {
            return '-0';
        }
        return value;
    }

    const DECIMAL_TEXT = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;

    // A value given to a number formatter: a BigInt and a string of decimal digits keep every
    // digit, anything else is the number it converts to.
    function sentNumeric(value) {
        if (value !== null && (typeof value === 'object' || typeof value === 'function')) {
            const convert = value[Symbol.toPrimitive];
            if (convert !== undefined && convert !== null) {
                value = convert.call(value, 'number');
            } else {
                let primitive = typeof value.valueOf === 'function' ? value.valueOf() : value;
                if (primitive !== null && (typeof primitive === 'object' || typeof primitive === 'function')) {
                    primitive = typeof value.toString === 'function' ? value.toString() : primitive;
                }
                value = primitive;
            }
            if (value !== null && (typeof value === 'object' || typeof value === 'function')) {
                throw new TypeError('Cannot convert object to primitive value');
            }
        }
        if (typeof value === 'bigint') {
            return `${value}`;
        } else if (typeof value === 'string') {
            const text = value.trim();
            if (DECIMAL_TEXT.test(text)) {
                return text[0] === '+' ? text.slice(1) : text;
            }
        }
        return sentNumber(+value);
    }

    // ---- locales ----

    // A language tag of the shape BCP 47 and Unicode allow. Whether it names anything, and its
    // canonical form, are the host's to say.
    const LANGUAGE_TAG =
        /^(?:[a-z]{2,3}|[a-z]{5,8})(?:-[a-z]{4})?(?:-(?:[a-z]{2}|\d{3}))?(?:-(?:[a-z\d]{5,8}|\d[a-z\d]{3}))*(?:-[a-wyz\d](?:-[a-z\d]{2,8})+)*(?:-x(?:-[a-z\d]{1,8})+)?$/i;

    // `first` stops at the first locale, for the two methods of String that use no other and
    // that V8 lets through with anything after it.
    function localeList(locales, first) {
        if (locales === undefined) {
            return [];
        }
        const list = [];
        const add = (tag) => {
            if (!LANGUAGE_TAG.test(tag)) {
                throw new RangeError(`Invalid language tag: ${tag}`);
            }
            if (!list.includes(tag)) {
                list.push(tag);
            }
        };
        if (typeof locales === 'string') {
            add(locales);
            return list;
        }
        if (locales === null) {
            throw new TypeError('Cannot convert undefined or null to object');
        }
        const items = Object(locales);
        const length = Math.min(Math.max(Math.trunc(+items.length) || 0, 0), Number.MAX_SAFE_INTEGER);
        for (let index = 0; index < length; index++) {
            if (index in items) {
                const item = items[index];
                if (typeof item !== 'string' && (typeof item !== 'object' || item === null)) {
                    throw new TypeError('Language ID should be string or object.');
                }
                add(`${item}`);
                if (first) {
                    break;
                }
            }
        }
        return list;
    }

    // ---- options ----

    // How an option's value is converted. An array instead lists the strings it may be.
    const BOOLEAN = 'boolean';
    const NUMBER = 'number';
    const TEXT = 'text';
    // the name of a calendar, numbering system or collation
    const TYPE_NAME = 'type name';
    const GROUPING = 'grouping';
    const SUBSECONDS = 'subseconds';

    const TYPE_NAME_SHAPE = /^[a-z\d]{3,8}(?:-[a-z\d]{3,8})*$/i;
    const MATCHERS = ['lookup', 'best fit'];
    const WIDTHS = ['narrow', 'short', 'long'];
    const NUMERIC = ['2-digit', 'numeric'];
    const STYLES = ['full', 'long', 'medium', 'short'];

    // In the order ECMA-402 reads them.
    const DIGIT_OPTIONS = [
        ['minimumIntegerDigits', NUMBER],
        ['minimumFractionDigits', NUMBER],
        ['maximumFractionDigits', NUMBER],
        ['minimumSignificantDigits', NUMBER],
        ['maximumSignificantDigits', NUMBER],
        ['roundingIncrement', NUMBER],
        ['roundingMode', ['ceil', 'floor', 'expand', 'trunc', 'halfCeil', 'halfFloor', 'halfExpand', 'halfTrunc', 'halfEven']],
        ['roundingPriority', ['auto', 'morePrecision', 'lessPrecision']],
        ['trailingZeroDisplay', ['auto', 'stripIfInteger']],
    ];

    const OPTIONS = {
        DateTimeFormat: [
            ['localeMatcher', MATCHERS],
            ['calendar', TYPE_NAME],
            ['numberingSystem', TYPE_NAME],
            ['hour12', BOOLEAN],
            ['hourCycle', ['h11', 'h12', 'h23', 'h24']],
            ['timeZone', TEXT],
            ['weekday', WIDTHS],
            ['era', WIDTHS],
            ['year', NUMERIC],
            ['month', ['2-digit', 'numeric', 'narrow', 'short', 'long']],
            ['day', NUMERIC],
            ['dayPeriod', WIDTHS],
            ['hour', NUMERIC],
            ['minute', NUMERIC],
            ['second', NUMERIC],
            ['fractionalSecondDigits', SUBSECONDS],
            ['timeZoneName', ['short', 'long', 'shortOffset', 'longOffset', 'shortGeneric', 'longGeneric']],
            ['formatMatcher', ['basic', 'best fit']],
            ['dateStyle', STYLES],
            ['timeStyle', STYLES],
        ],
        NumberFormat: [
            ['localeMatcher', MATCHERS],
            ['numberingSystem', TYPE_NAME],
            ['style', ['decimal', 'percent', 'currency', 'unit']],
            ['currency', TEXT],
            ['currencyDisplay', ['code', 'symbol', 'narrowSymbol', 'name']],
            ['currencySign', ['standard', 'accounting']],
            ['unit', TEXT],
            ['unitDisplay', ['short', 'narrow', 'long']],
            ['notation', ['standard', 'scientific', 'engineering', 'compact']],
            ...DIGIT_OPTIONS,
            ['compactDisplay', ['short', 'long']],
            ['useGrouping', GROUPING],
            ['signDisplay', ['auto', 'never', 'always', 'exceptZero', 'negative']],
        ],
        PluralRules: [['localeMatcher', MATCHERS], ['type', ['cardinal', 'ordinal']], ...DIGIT_OPTIONS],
        ListFormat: [
            ['localeMatcher', MATCHERS],
            ['type', ['conjunction', 'disjunction', 'unit']],
            ['style', ['long', 'short', 'narrow']],
        ],
        RelativeTimeFormat: [
            ['localeMatcher', MATCHERS],
            ['numberingSystem', TYPE_NAME],
            ['style', ['long', 'short', 'narrow']],
            ['numeric', ['always', 'auto']],
        ],
        Collator: [
            ['usage', ['sort', 'search']],
            ['localeMatcher', MATCHERS],
            ['collation', TYPE_NAME],
            ['numeric', BOOLEAN],
            ['caseFirst', ['upper', 'lower', 'false']],
            ['sensitivity', ['base', 'accent', 'case', 'variant']],
            ['ignorePunctuation', BOOLEAN],
        ],
    };

    // The options a scene gave, each read once and converted, as the object the host is sent.
    function readOptions(kind, given) {
        let source;
        if (given === undefined) {
            return {};
        } else if (kind === 'ListFormat') {
            // the one constructor that refuses a primitive instead of wrapping it
            if (given === null || (typeof given !== 'object' && typeof given !== 'function')) {
                throw new TypeError('Intl.ListFormat options must be an object');
            }
            source = given;
        } else if (given === null) {
            throw new TypeError(`Intl.${kind} called on null or undefined`);
        } else {
            source = Object(given);
        }
        const options = {};
        for (const [name, type] of OPTIONS[kind]) {
            const value = source[name];
            if (value === undefined) {
                continue;
            }
            if (type === BOOLEAN) {
                options[name] = !!value;
            } else if (type === NUMBER) {
                options[name] = sentNumber(+value);
            } else if (type === TEXT) {
                options[name] = `${value}`;
            } else if (type === TYPE_NAME) {
                const text = `${value}`;
                if (!TYPE_NAME_SHAPE.test(text)) {
                    throw new RangeError(`Invalid ${name} : ${text}`);
                }
                options[name] = text;
            } else if (type === SUBSECONDS) {
                const digits = +value;
                if (!(digits >= 1 && digits <= 3)) {
                    throw new RangeError(`${name} value is out of range.`);
                }
                options[name] = Math.floor(digits);
            } else if (type === GROUPING) {
                // `true` asks for "always", and the strings "true" and "false" for the default
                if (value === true) {
                    options[name] = 'always';
                } else if (!value) {
                    options[name] = false;
                } else {
                    const text = `${value}`;
                    if (text === 'min2' || text === 'auto' || text === 'always') {
                        options[name] = text;
                    } else if (text !== 'true' && text !== 'false') {
                        throw new RangeError(`Value ${text} out of range for Intl.${kind} options property ${name}`);
                    }
                }
            } else {
                const text = `${value}`;
                if (!type.includes(text)) {
                    throw new RangeError(`Value ${text} out of range for Intl.${kind} options property ${name}`);
                }
                options[name] = text;
            }
        }
        return options;
    }

    function numberOptions(given) {
        const options = readOptions('NumberFormat', given);
        if (options.currency !== undefined && !/^[a-z]{3}$/i.test(options.currency)) {
            throw new RangeError(`Invalid currency code : ${options.currency}`);
        }
        if (options.style === 'currency' && options.currency === undefined) {
            throw new TypeError('Currency code is required with currency style.');
        }
        if (options.style === 'unit' && options.unit === undefined) {
            throw new TypeError("Invalid unit argument for Intl.NumberFormat() ''");
        }
        return options;
    }

    const DATE_FIELDS = ['weekday', 'year', 'month', 'day'];
    const TIME_FIELDS = ['dayPeriod', 'hour', 'minute', 'second', 'fractionalSecondDigits'];

    // `required` is which fields count as the scene having chosen some ("date", "time" or
    // "any"), and `defaults` which are added when it chose none ("date", "time" or "all").
    function dateOptions(given, required, defaults) {
        const options = readOptions('DateTimeFormat', given);
        const set = (name) => options[name] !== undefined;
        if (set('dateStyle') || set('timeStyle')) {
            if (DATE_FIELDS.some(set) || TIME_FIELDS.some(set) || set('era') || set('timeZoneName')) {
                throw new TypeError('Invalid option : option');
            } else if (required === 'date' && set('timeStyle')) {
                throw new TypeError('Invalid option : timeStyle');
            } else if (required === 'time' && set('dateStyle')) {
                throw new TypeError('Invalid option : dateStyle');
            }
            return options;
        }
        const chosen = (required !== 'time' && DATE_FIELDS.some(set)) || (required !== 'date' && TIME_FIELDS.some(set));
        if (!chosen) {
            if (defaults !== 'time') {
                options.year = options.month = options.day = 'numeric';
            }
            if (defaults !== 'date') {
                options.hour = options.minute = options.second = 'numeric';
            }
        }
        return options;
    }

    // ---- formatters ----

    // formatter object -> { kind, head, resolved, bound }
    const slots = new WeakMap();

    function describe(value) {
        if (value === null || (typeof value !== 'object' && typeof value !== 'function')) {
            return `${typeof value === 'symbol' ? 'symbol' : value}`;
        }
        return `#<${(value.constructor && value.constructor.name) || 'Object'}>`;
    }

    function slot(self, kind, method) {
        const state = self !== null && typeof self === 'object' ? slots.get(self) : undefined;
        if (!state || state.kind !== kind) {
            throw new TypeError(`Method Intl.${kind}.prototype.${method} called on incompatible receiver ${describe(self)}`);
        }
        return state;
    }

    // Asking for the resolved options is what makes the host check the locales and options, so
    // a constructor throws what the host throws.
    function construct(self, kind, locales, options) {
        const head = formatter(kind, locales, options);
        slots.set(self, { kind, head, resolved: askText(head, 'resolvedOptions', []), bound: undefined });
        return self;
    }

    function hidden(target, properties) {
        for (const key of Reflect.ownKeys(properties)) {
            const property = Object.getOwnPropertyDescriptor(properties, key);
            property.enumerable = false;
            Object.defineProperty(target, key, property);
        }
    }

    // What every formatter has: its tag, `resolvedOptions`, and `supportedLocalesOf`.
    function finish(Constructor, kind, methods) {
        Object.defineProperty(Constructor, 'prototype', { writable: false });
        hidden(Constructor.prototype, methods);
        hidden(Constructor.prototype, {
            resolvedOptions() {
                return parse(slot(this, kind, 'resolvedOptions').resolved);
            },
        });
        Object.defineProperty(Constructor.prototype, Symbol.toStringTag, { value: `Intl.${kind}`, configurable: true });
        hidden(Constructor, {
            supportedLocalesOf(locales) {
                const list = localeList(locales);
                const options = {};
                if (arguments[1] !== undefined) {
                    if (arguments[1] === null) {
                        throw new TypeError('Cannot convert undefined or null to object');
                    }
                    const matcher = Object(arguments[1]).localeMatcher;
                    if (matcher !== undefined) {
                        if (!MATCHERS.includes(`${matcher}`)) {
                            throw new RangeError(`Value ${matcher} out of range for Intl.${kind} options property localeMatcher`);
                        }
                        options.localeMatcher = `${matcher}`;
                    }
                }
                return ask(formatter(kind, list, options), 'supportedLocalesOf', []);
            },
        });
        return Constructor;
    }

    function requireNew(target, kind) {
        if (target === undefined) {
            throw new TypeError(`Constructor Intl.${kind} requires 'new'`);
        }
    }

    // ---- DateTimeFormat ----

    function clippedTime(date) {
        const time = date === undefined ? now() : +date;
        if (!(Math.abs(time) <= 8.64e15)) {
            throw new RangeError('Invalid time value');
        }
        return Math.trunc(time) + 0;
    }

    const NARROW_SPACE = /\u202F/g;
    const plainSpaces = (text) => text.replace(NARROW_SPACE, ' ');

    function DateTimeFormat() {
        const self = new.target === undefined ? Object.create(DateTimeFormat.prototype) : this;
        return construct(self, 'DateTimeFormat', localeList(arguments[0]), dateOptions(arguments[1], 'any', 'date'));
    }

    finish(DateTimeFormat, 'DateTimeFormat', {
        // a function bound to this formatter, the same one each time it is asked for
        get format() {
            const state = slot(this, 'DateTimeFormat', 'format');
            if (!state.bound) {
                state.bound = (date) => plainSpaces(ask(state.head, 'format', [clippedTime(date)]));
            }
            return state.bound;
        },
        formatToParts(date) {
            const parts = ask(slot(this, 'DateTimeFormat', 'formatToParts').head, 'formatToParts', [clippedTime(date)]);
            return parts.map((part) => ({ type: part.type, value: plainSpaces(part.value) }));
        },
    });

    // ---- NumberFormat ----

    function NumberFormat() {
        const self = new.target === undefined ? Object.create(NumberFormat.prototype) : this;
        return construct(self, 'NumberFormat', localeList(arguments[0]), numberOptions(arguments[1]));
    }

    finish(NumberFormat, 'NumberFormat', {
        get format() {
            const state = slot(this, 'NumberFormat', 'format');
            if (!state.bound) {
                state.bound = (value) => ask(state.head, 'format', [sentNumeric(value)]);
            }
            return state.bound;
        },
        formatToParts(value) {
            return ask(slot(this, 'NumberFormat', 'formatToParts').head, 'formatToParts', [sentNumeric(value)]);
        },
    });

    // ---- PluralRules ----

    function PluralRules() {
        requireNew(new.target, 'PluralRules');
        return construct(this, 'PluralRules', localeList(arguments[0]), readOptions('PluralRules', arguments[1]));
    }

    finish(PluralRules, 'PluralRules', {
        select(value) {
            return ask(slot(this, 'PluralRules', 'select').head, 'select', [sentNumber(+value)]);
        },
    });

    // ---- ListFormat ----

    function stringList(list) {
        const strings = [];
        if (list !== undefined) {
            for (const item of list) {
                if (typeof item !== 'string') {
                    throw new TypeError(`Iterable yielded ${typeof item === 'symbol' ? 'a symbol' : item} which is not a string`);
                }
                strings.push(item);
            }
        }
        return strings;
    }

    function ListFormat() {
        requireNew(new.target, 'ListFormat');
        return construct(this, 'ListFormat', localeList(arguments[0]), readOptions('ListFormat', arguments[1]));
    }

    finish(ListFormat, 'ListFormat', {
        format(list) {
            return ask(slot(this, 'ListFormat', 'format').head, 'format', [stringList(list)]);
        },
        formatToParts(list) {
            return ask(slot(this, 'ListFormat', 'formatToParts').head, 'formatToParts', [stringList(list)]);
        },
    });

    // ---- RelativeTimeFormat ----

    const RELATIVE_UNITS = ['second', 'minute', 'hour', 'day', 'week', 'month', 'quarter', 'year'];

    function RelativeTimeFormat() {
        requireNew(new.target, 'RelativeTimeFormat');
        return construct(this, 'RelativeTimeFormat', localeList(arguments[0]), readOptions('RelativeTimeFormat', arguments[1]));
    }

    finish(RelativeTimeFormat, 'RelativeTimeFormat', {
        format(value, unit) {
            const state = slot(this, 'RelativeTimeFormat', 'format');
            const number = +value;
            const given = `${unit}`;
            if (number !== number || number === Infinity || number === -Infinity) {
                throw new RangeError('Value need to be finite number for Intl.RelativeTimeFormat.prototype.format()');
            }
            // a unit may be given in the plural
            const singular = given.endsWith('s') ? given.slice(0, -1) : given;
            if (!RELATIVE_UNITS.includes(singular)) {
                throw new RangeError(`Invalid unit argument for Intl.RelativeTimeFormat.prototype.format() '${given}'`);
            }
            return ask(state.head, 'format', [sentNumber(number), singular]);
        },
    });

    // ---- Collator ----

    // Equal strings are equal in every locale, which saves asking a formatter the host has
    // already accepted.
    function compared(head, left, right) {
        return left === right ? 0 : ask(head, 'compare', [left, right]);
    }

    function Collator() {
        const self = new.target === undefined ? Object.create(Collator.prototype) : this;
        return construct(self, 'Collator', localeList(arguments[0]), readOptions('Collator', arguments[1]));
    }

    finish(Collator, 'Collator', {
        get compare() {
            const state = slot(this, 'Collator', 'compare');
            if (!state.bound) {
                state.bound = (left, right) => compared(state.head, `${left}`, `${right}`);
            }
            return state.bound;
        },
    });

    // ---- Intl ----

    const Intl = {};
    hidden(Intl, {
        DateTimeFormat,
        NumberFormat,
        PluralRules,
        ListFormat,
        RelativeTimeFormat,
        Collator,
        getCanonicalLocales(locales) {
            return ask(formatter('Intl', localeList(locales), {}), 'getCanonicalLocales', []);
        },
    });
    Object.defineProperty(Intl, Symbol.toStringTag, { value: 'Intl', configurable: true });
    Object.defineProperty(globalThis, 'Intl', { value: Intl, writable: true, configurable: true });

    // ---- Number, BigInt ----

    // a scene formats numbers every frame with no arguments, so that request is made once
    const PLAIN_NUMBER = formatter('NumberFormat', [], {});
    const numberValue = Number.prototype.valueOf;

    function numberFormatter(locales, options) {
        return locales === undefined && options === undefined
            ? PLAIN_NUMBER
            : formatter('NumberFormat', localeList(locales), numberOptions(options));
    }

    hidden(Number.prototype, {
        toLocaleString() {
            let value = this;
            if (typeof value !== 'number') {
                try {
                    value = numberValue.call(value);
                } catch (error) {
                    throw new TypeError("Number.prototype.toLocaleString requires that 'this' be a Number");
                }
            }
            return ask(numberFormatter(arguments[0], arguments[1]), 'format', [sentNumber(value)]);
        },
    });

    if (typeof BigInt === 'function') {
        const bigintValue = BigInt.prototype.valueOf;
        hidden(BigInt.prototype, {
            toLocaleString() {
                const value = typeof this === 'bigint' ? this : bigintValue.call(this);
                return ask(numberFormatter(arguments[0], arguments[1]), 'format', [`${value}`]);
            },
        });
    }

    // ---- Date ----

    const dateValue = Date.prototype.getTime;

    function dateText(self, method, locales, options, required, defaults) {
        let time;
        try {
            time = dateValue.call(self);
        } catch (error) {
            throw new TypeError(`Method Date.prototype.${method} called on incompatible receiver ${describe(self)}`);
        }
        if (time !== time) {
            return 'Invalid Date';
        }
        const head = formatter('DateTimeFormat', localeList(locales), dateOptions(options, required, defaults));
        return plainSpaces(ask(head, 'format', [time]));
    }

    hidden(Date.prototype, {
        toLocaleString() {
            return dateText(this, 'toLocaleString', arguments[0], arguments[1], 'any', 'all');
        },
        toLocaleDateString() {
            return dateText(this, 'toLocaleDateString', arguments[0], arguments[1], 'date', 'date');
        },
        toLocaleTimeString() {
            return dateText(this, 'toLocaleTimeString', arguments[0], arguments[1], 'time', 'time');
        },
    });

    // ---- String ----

    const PLAIN_COLLATOR = formatter('Collator', [], {});

    function thisText(self, method) {
        if (self === undefined || self === null) {
            throw new TypeError(`String.prototype.${method} called on null or undefined`);
        }
        return `${self}`;
    }

    function cased(self, method, locales) {
        const text = thisText(self, method);
        if (text === '' && locales === undefined) {
            return text;
        }
        return ask(formatter('String', localeList(locales, true), {}), method, [text]);
    }

    hidden(String.prototype, {
        localeCompare(that) {
            const text = thisText(this, 'localeCompare');
            const other = `${that}`;
            // V8 takes an empty string here, and nowhere else, as no locale at all
            const locales = arguments[1] === '' ? undefined : arguments[1];
            const options = arguments[2];
            if (locales === undefined && options === undefined) {
                return compared(PLAIN_COLLATOR, text, other);
            }
            const head = formatter('Collator', localeList(locales), readOptions('Collator', options));
            return ask(head, 'compare', [text, other]);
        },
        toLocaleLowerCase() {
            return cased(this, 'toLocaleLowerCase', arguments[0]);
        },
        toLocaleUpperCase() {
            return cased(this, 'toLocaleUpperCase', arguments[0]);
        },
    });
})();
