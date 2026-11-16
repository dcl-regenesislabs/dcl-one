// PROOF OF CONCEPT. The web host of the interpreter guest's `Intl`, which carries no locale
// data and asks its host instead (the requests are written down at the top of
// wasm-guests/js-guest/src/intl.js). A browser has an `Intl` of its own, so every request is
// answered with that. The native host answers the same requests from ICU4X (crates/intl_host).
//
// `answer(request)` takes one request as JSON text and gives the result as JSON text, or
// throws what `Intl` threw: src/inner/op_wrappers/guest.rs reads the error's `name` and
// `message`.

// The methods a request may name. Anything else is refused, so a request cannot reach other
// properties of a formatter.
const METHODS = {
  DateTimeFormat: ["resolvedOptions", "format", "formatToParts"],
  NumberFormat: ["resolvedOptions", "format", "formatToParts"],
  PluralRules: ["resolvedOptions", "select"],
  ListFormat: ["resolvedOptions", "format", "formatToParts"],
  RelativeTimeFormat: ["resolvedOptions", "format"],
  Collator: ["resolvedOptions", "compare"],
  String: ["toLocaleLowerCase", "toLocaleUpperCase"],
  Intl: ["getCanonicalLocales"],
};

// The formatters made so far, by the text of their kind, locales and options, the one used
// longest ago first. A scene that makes formatters without end costs this many. A scene has a
// worker to itself, so these are one scene's.
const KEPT = 64;
const formatters = new Map();

function formatterFor(kind, locales, options) {
  const key = kind + JSON.stringify(locales) + JSON.stringify(options);
  let formatter = formatters.get(key);
  if (formatter) {
    formatters.delete(key);
  } else {
    formatter = new Intl[kind](locales, options);
    if (formatters.size >= KEPT) {
      formatters.delete(formatters.keys().next().value);
    }
  }
  formatters.set(key, formatter);
  return formatter;
}

export function answer(request) {
  const { kind, locales, options, method, args } = JSON.parse(request);
  const known = Object.prototype.hasOwnProperty.call(METHODS, kind) ? METHODS[kind] : [];
  let result;
  if (kind === "Intl" && method === "getCanonicalLocales") {
    result = Intl.getCanonicalLocales(locales);
  } else if (kind === "TimeZone" && method === "offset") {
    // not of `Intl`: seconds east of UTC here at an instant, by which the guest's own `Date`
    // reads local time
    result = Math.round(new Date(Number(args[0])).getTimezoneOffset() * -60);
  } else if (kind === "String" && known.includes(method)) {
    result = String(args[0])[method](locales);
  } else if (known.includes("resolvedOptions") && method === "supportedLocalesOf") {
    result = Intl[kind].supportedLocalesOf(locales, options);
  } else if (known.includes(method)) {
    result = formatterFor(kind, locales, options)[method](...args);
  } else {
    throw new TypeError(`no Intl request ${kind} ${method}`);
  }
  return JSON.stringify(result);
}
