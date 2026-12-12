import { queryOptions, type DehydratedState, type QueryClient } from "@tanstack/react-query";

import { CatalystError, type GetOptions } from "../client";
import { isEnsRealm, parsePosition, type JumpPlaceRecord } from "../jump/jump";
import { loadJumpPlace } from "../jump/place-lookup";
import { fetchEvent, fetchEvents, type Event } from "./events";

/** The /events page's public reads: one key and options factory shared by its loader and its components. */

export const EVENTS_PAGE_STALE_MS = 30_000;
/** Live Now refreshes while the page is open, as the source polls it every minute. */
export const LIVE_NOW_REFRESH_MS = 60_000;

const LIVE_EVENTS_LIMIT = 20;
const UPCOMING_LIMIT = 10;
const UPCOMING_WINDOW_MS = 24 * 60 * 60_000;
/** The source's All Events window: one read of at most 200 active events, bucketed by day on the client; it pages no further. */
export const CALENDAR_LIMIT = 200;
/** A dated read pages one-time events at the list's own maximum. */
export const DATED_PAGE_LIMIT = 500;
/** Recurring events come with every stored date (`with_recurrent_dates`), which the list serves 25 a page. */
export const RECURRING_PAGE_LIMIT = 25;
/** Each later page starts this many rows early: rows that end between two reads shift none past it unread. */
export const PAGE_OVERLAP = 5;
/**
 * The most pages one dated page request reads of each list, so a crafted `?from=&to=` costs the events API at most
 * DATED_MAX_READS + RECURRING_MAX_READS calls (about 1,985 one-time and 165 recurring events). A list with more
 * fails the read, so the page shows the calendar unavailable rather than an incomplete one.
 */
export const DATED_MAX_READS = 4;
export const RECURRING_MAX_READS = 8;
/** Minimum reported players for an event to join Live Now. */
export const DEFAULT_MIN_USERS = 5;

/** A place link names a parcel (`position`) or a World (`world`). */
export type PlaceTarget = { position: [number, number] } | { world: string };

export const eventsPageKeys = {
  all: ["events"] as const,
  live: () => ["events", "live"] as const,
  upcoming: () => ["events", "upcoming"] as const,
  /** `before`: the dated read's exclusive upper bound; the undated read keeps its original key. */
  calendar: (before?: string) => (before ? (["events", "calendar", before] as const) : (["events", "calendar"] as const)),
  detail: (id: string) => ["events", "detail", id] as const,
  place: (target: PlaceTarget) =>
    ["events", "place", "world" in target ? `world:${target.world}` : `position:${target.position.join(",")}`] as const,
};

/** The account-scoped event reads a write can change: My Events and the admin pages' reads. */
const PRIVATE_EVENT_DOMAINS: readonly unknown[] = ["events", "event-admin"];

/**
 * After any event write: the public page's reads and every account's private event reads
 * (`["private", account, "events" | "event-admin", ...]`), which sign-out alone clears.
 */
export function invalidateEventsAfterWrite(client: QueryClient) {
  return Promise.all([
    client.invalidateQueries({ queryKey: eventsPageKeys.all }),
    client.invalidateQueries({
      queryKey: ["private"],
      predicate: ({ queryKey }) => PRIVATE_EVENT_DOMAINS.includes(queryKey[2]),
    }),
  ]).then(() => undefined);
}

export type LiveNowData = { events: Event[] };

/** Public live events with their connected players. */
export async function fetchLiveNow(opts: GetOptions = {}): Promise<LiveNowData> {
  const { data } = await fetchEvents({ list: "live", limit: LIVE_EVENTS_LIMIT, with_connected_users: true }, opts);
  return { events: data.filter((event) => event.live && isPublic(event)) };
}

/** Events starting within the next day, not yet live. */
export async function fetchUpcoming(opts: GetOptions = {}, now = Date.now()): Promise<Event[]> {
  const { data } = await fetchEvents(
    {
      list: "upcoming",
      limit: UPCOMING_LIMIT,
      from: new Date(now).toISOString(),
      to: new Date(now + UPCOMING_WINDOW_MS).toISOString(),
    },
    opts,
  );
  return data.filter((event) => isPublic(event) && !event.live);
}

/**
 * Without a bound, the first CALENDAR_LIMIT active events, as source. With `before` (an instant), every
 * active event whose next occurrence starts before it, each recurring one with all its stored dates, so an
 * occurrence past its next ten still lands on its day.
 */
export async function fetchCalendar(opts: GetOptions = {}, before?: string): Promise<Event[]> {
  if (!before) {
    const { data } = await fetchEvents({ list: "active", limit: CALENDAR_LIMIT }, opts);
    return data.filter(isPublic);
  }
  const [once, recurring] = await Promise.all([
    readEveryPage({ list: "active", to: before, recurrent: false }, DATED_PAGE_LIMIT, DATED_MAX_READS, opts),
    readEveryPage(
      { list: "active", to: before, recurrent: true, with_recurrent_dates: true },
      RECURRING_PAGE_LIMIT,
      RECURRING_MAX_READS,
      opts,
    ),
  ]);
  return [...once, ...recurring].filter(isPublic);
}

/**
 * Every row of a list the API answers with no total: pages until a short one, each later page overlapping
 * the last by PAGE_OVERLAP rows, and rows a page repeats kept once. When `reads` pages are all full it throws,
 * so the page shows the calendar unavailable rather than an incomplete one.
 */
async function readEveryPage(
  params: Omit<Parameters<typeof fetchEvents>[0] & object, "limit" | "offset">,
  limit: number,
  reads: number,
  opts: GetOptions,
): Promise<Event[]> {
  const seen = new Map<string, Event>();
  for (let read = 0; read < reads; read++) {
    const { data, received } = await fetchEvents({ ...params, limit, offset: read * (limit - PAGE_OVERLAP) }, opts);
    for (const event of data) if (!seen.has(event.id)) seen.set(event.id, event);
    if ((received ?? data.length) < limit) return [...seen.values()];
  }
  throw new CatalystError(`more events before ${params.to} than ${reads} pages hold`, "events");
}

/** Null when the events service does not know the id; an outage throws. */
export async function fetchEventDetail(id: string, opts: GetOptions = {}): Promise<Event | null> {
  try {
    const event = await fetchEvent(id, opts);
    return isPublic(event) ? event : null;
  } catch (error) {
    if (error instanceof CatalystError && (error.status === 400 || error.status === 404)) return null;
    throw error;
  }
}

export async function fetchPlaceDetail(target: PlaceTarget, opts: GetOptions = {}): Promise<JumpPlaceRecord | null> {
  return "world" in target
    ? loadJumpPlace({ lookup: undefined, realm: target.world }, opts)
    : loadJumpPlace({ lookup: target.position, realm: undefined }, opts);
}

/** The events API already leaves out unapproved and deleted events; an open modal must not show one either. */
function isPublic(event: Event): boolean {
  if (event.approved === false || event.rejected === true) return false;
  return !event.deleted_by_user && !event.deleted_by_admin;
}

/**
 * The place a page URL names. A bare World name (`brai`) is the `.dcl.eth` name, as older share links
 * carry it; a World wins over a position. Null for a missing or malformed target.
 */
export function readPlaceTarget(params: URLSearchParams): PlaceTarget | null {
  const world = params.get("world")?.trim().toLowerCase();
  if (world) {
    const name = world.endsWith(".eth") ? world : `${world}.dcl.eth`;
    if (isEnsRealm(name)) return { world: name };
  }
  const position = params.get("position")?.trim();
  if (position) {
    const parsed = parsePosition(position);
    if (parsed.isValid) return { position: parsed.coordinates };
  }
  return null;
}

/**
 * The event a page URL names (`?id=` on the events page; a community page names it `?event=`): any
 * non-empty value; the events service decides whether it exists.
 */
export function readEventId(params: URLSearchParams, name = "id"): string | null {
  return params.get(name)?.trim() || null;
}

export const liveNowQuery = () =>
  queryOptions({
    queryKey: eventsPageKeys.live(),
    staleTime: EVENTS_PAGE_STALE_MS,
    queryFn: ({ signal }) => fetchLiveNow({ signal }),
  });

export const upcomingQuery = () =>
  queryOptions({
    queryKey: eventsPageKeys.upcoming(),
    staleTime: EVENTS_PAGE_STALE_MS,
    queryFn: ({ signal }) => fetchUpcoming({ signal }),
  });

export const calendarQuery = (before?: string) =>
  queryOptions({
    queryKey: eventsPageKeys.calendar(before),
    staleTime: EVENTS_PAGE_STALE_MS,
    queryFn: ({ signal }) => fetchCalendar({ signal }, before),
  });

export const eventDetailQuery = (id: string) =>
  queryOptions({
    queryKey: eventsPageKeys.detail(id),
    staleTime: EVENTS_PAGE_STALE_MS,
    queryFn: ({ signal }) => fetchEventDetail(id, { signal }),
  });

export const placeDetailQuery = (target: PlaceTarget) =>
  queryOptions({
    queryKey: eventsPageKeys.place(target),
    staleTime: EVENTS_PAGE_STALE_MS,
    queryFn: ({ signal }) => fetchPlaceDetail(target, { signal }),
  });

/** What the page's first document holds for agents: the live and upcoming events it dehydrated. */
export function eventsAgentData(state: DehydratedState | null | undefined): { live: Event[]; upcoming: Event[] } {
  return {
    live: dehydratedData<LiveNowData>(state, eventsPageKeys.live())?.events ?? [],
    upcoming: dehydratedData<Event[]>(state, eventsPageKeys.upcoming()) ?? [],
  };
}

/** What one of the page's reads answered in its first document; undefined when that read failed or never ran. */
export function dehydratedData<T>(state: DehydratedState | null | undefined, key: readonly unknown[]): T | undefined {
  return state?.queries.find((query) => JSON.stringify(query.queryKey) === JSON.stringify(key))?.state.data as T | undefined;
}

/** The event a `?id=` link opened, when the page's first document dehydrated it, for its agent markdown. */
export function eventsAgentDetail(state: DehydratedState | null | undefined): Event | null {
  const query = state?.queries.find((entry) => entry.queryKey[0] === "events" && entry.queryKey[1] === "detail");
  return (query?.state.data as Event | null | undefined) ?? null;
}
