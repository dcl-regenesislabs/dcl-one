import { DAY_PARAM, MAX_DAY_OFFSET } from "./view";

/**
 * All Events links use a calendar date in the viewer's zone. Links with a legacy range or day offset still work.
 */
export const DATE_PARAM = "date";
/** Maximum number of days the responsive calendar can show at once. */
export const MAX_DAY_COLUMNS = 5;
/** How many days a dated read covers at a time, in blocks counted from `READ_BLOCK_ORIGIN`. */
export const DATE_READ_BLOCK_DAYS = 14;
const READ_BLOCK_ORIGIN = "1970-01-01";
export const FROM_PARAM = "from";
export const TO_PARAM = "to";

/** Two calendar dates as YYYY-MM-DD, both included. */
export type DateRange = { start: string; end: string };

const DAY_MS = 86_400_000;
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

/** A real calendar date as YYYY-MM-DD, or null ("2026-02-30" is not one). */
function calendarDate(value: string | null): string | null {
  if (!value || !DATE_RE.test(value)) return null;
  const at = Date.parse(`${value}T00:00:00Z`);
  return Number.isNaN(at) || new Date(at).toISOString().slice(0, 10) !== value ? null : value;
}

export function addDays(date: string, days: number): string {
  return new Date(Date.parse(`${date}T00:00:00Z`) + days * DAY_MS).toISOString().slice(0, 10);
}

/** Whole days from `from` to `to` (negative when `to` is earlier). */
export function daysBetween(from: string, to: string): number {
  return Math.round((Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / DAY_MS);
}

/** The first visible day in a single-day link, when the calendar offers it. */
function selectedDate(params: URLSearchParams, min: string, max: string): string | null {
  const date = calendarDate(params.get(DATE_PARAM));
  return date && date >= min && date <= max ? date : null;
}

/**
 * The viewer's starting day: from their today to a year ahead. `calendarBound` accepts a wider window on purpose
 * (from UTC's yesterday, the earliest today of any zone), so the server's read also covers a viewer west of UTC
 * whose today is still UTC's yesterday; on the UTC server such a date reads as the default view until hydration.
 */
export function readStartDate(params: URLSearchParams, today: string): string | null {
  return selectedDate(params, today, addDays(today, MAX_DAY_OFFSET));
}

/**
 * The range a URL asks for, fitted to the days the page offers (today to a year ahead): a start before
 * today becomes today, an end past the last day becomes the last day. Null when either bound is missing
 * or not a calendar date, when the start is after the end, or when the whole range is already over.
 */
export function readDateRange(params: URLSearchParams, today: string): DateRange | null {
  const from = calendarDate(params.get(FROM_PARAM));
  const to = calendarDate(params.get(TO_PARAM));
  if (!from || !to || from > to || to < today) return null;
  const last = addDays(today, MAX_DAY_OFFSET);
  if (from > last) return null;
  return { start: from < today ? today : from, end: to > last ? last : to };
}

/** The pager's bounds, in whole days after today: the range's, else the page's whole year. */
export function dayBounds(range: DateRange | null, today: string): { min: number; max: number } {
  return range ? { min: daysBetween(today, range.start), max: daysBetween(today, range.end) } : { min: 0, max: MAX_DAY_OFFSET };
}

/**
 * The calendar read's upper bound for the URL's range, the same in every zone, so the server's read is the one
 * the page asks for after hydration. The range is fitted to the widest days any zone offers: from UTC's
 * yesterday (the earliest today of any zone) to a year after UTC's tomorrow (the latest). Undefined for no range.
 */
export function calendarBound(params: URLSearchParams, now: number): string | undefined {
  const utcToday = new Date(now).toISOString().slice(0, 10);
  const last = addDays(utcToday, MAX_DAY_OFFSET + 1);
  const start = selectedDate(params, addDays(utcToday, -1), last);
  // SSR and every viewport share a query that covers even the widest row from this starting day. The bound
  // steps in fixed blocks of days, so paging the pager inside a block keeps the same read.
  if (start) {
    const end = addDays(start, MAX_DAY_COLUMNS - 1);
    // Blocks are counted from a fixed day, so the key does not move when UTC's day changes.
    const block = Math.ceil((daysBetween(READ_BLOCK_ORIGIN, end) + 1) / DATE_READ_BLOCK_DAYS) * DATE_READ_BLOCK_DAYS;
    const blockEnd = addDays(READ_BLOCK_ORIGIN, block - 1);
    return rangeUpperBound({ start, end: blockEnd > last ? last : blockEnd });
  }
  const from = calendarDate(params.get(FROM_PARAM));
  const to = calendarDate(params.get(TO_PARAM));
  if (!from || !to || from > to || to < addDays(utcToday, -1) || from > last) return undefined;
  return rangeUpperBound({ start: from, end: to > last ? last : to });
}

/**
 * The exclusive upper bound sent to the events API for a range: two days after its last date at UTC
 * midnight, past that date's end in every zone, so the key does not depend on the viewer's zone. The API
 * compares it with each event's next start, and every later occurrence starts after that, so no event
 * with an occurrence in the range is left out. A lower bound would drop recurring and running events.
 */
export function rangeUpperBound(range: DateRange): string {
  return `${addDays(range.end, 2)}T00:00:00.000Z`;
}

/** A pager step in date mode: like a selection, but it stays on the dated read even when it lands on today. */
export function withPagedDate(params: URLSearchParams, date: string, today: string): URLSearchParams {
  const out = withStartDate(params, date, today);
  out.set(DATE_PARAM, date);
  return out;
}

/** A selection replaces a legacy range and pager position, preserving unrelated query parameters. */
export function withStartDate(params: URLSearchParams, date: string, today: string): URLSearchParams {
  const out = new URLSearchParams(params);
  out.delete(FROM_PARAM);
  out.delete(TO_PARAM);
  out.delete(DAY_PARAM);
  if (date === today) out.delete(DATE_PARAM);
  else out.set(DATE_PARAM, date);
  return out;
}
