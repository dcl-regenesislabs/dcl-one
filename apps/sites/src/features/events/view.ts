import {
  genesisPlazaUrl as plazaThumbnail,
  eventText,
  type EventsLocale,
  type SitesEventCardCreator as EventCardCreator,
  type UpcomingEventCardProps,
} from "@dcl/one-ui";

import { eventOccurrence, type Event } from "@/data/lib/catalyst/places/events";
import {
  eventRealm,
  FOUNDATION_CONTACT_NAME,
  googleCalendarUrl,
  isEnsRealm,
  jumpTravelHref,
  parsePosition,
} from "@/data/lib/catalyst/jump/jump";
import type { JumpPlaceRecord } from "@/data/lib/catalyst/jump/jump";
import { DEFAULT_MIN_USERS, type LiveNowData } from "@/data/lib/catalyst/places/events-page";
import { ETH_ADDRESS_RE, shortAddress } from "@/data/lib/catalyst/format/address";
import type { Place } from "@/data/lib/catalyst/schema";
import type { CreatorProfiles } from "@/data/lib/catalyst/social/creator-profiles";
import { formatDate, formatTime, type Zone } from "../components/event-schedule";

/**
 * The /events page's view model: API records mapped to the card and modal props of
 * `@dcl/one-ui/apps/sites/events`. Times format in a given zone: the server renders UTC and the page
 * switches to the viewer's zone once it hydrates (`timeZone: undefined`).
 */

export const EVENTS_PATH = "/events";
export const EVENT_ID_PARAM = "id";
export const PLACE_POSITION_PARAM = "position";
export const PLACE_WORLD_PARAM = "world";
export const TAB_PARAM = "tab";
export const DAY_PARAM = "day";

const MINUTE = 60_000;
const DAY_MS = 86_400_000;

/** A travel target: a Genesis City parcel, or a World (with its scene parcel). */
export type Target = { coordinates: [number, number]; realm?: string };

export function eventTarget(event: Event): Target {
  const x = event.x ?? event.position?.[0] ?? 0;
  const y = event.y ?? event.position?.[1] ?? 0;
  return { coordinates: [x, y], realm: eventRealm(event) };
}

export function placeTarget(place: Pick<Place, "base_position" | "world" | "world_name">): Target {
  const worldName = place.world_name?.toLowerCase();
  return {
    coordinates: parsePosition(place.base_position).coordinates,
    realm: place.world && isEnsRealm(worldName) ? worldName : undefined,
  };
}

export function playHref(target: Target): string {
  return jumpTravelHref(target);
}

function profileHref(address: string): string {
  return `/profile/${encodeURIComponent(address.toLowerCase())}`;
}

/** The URL that opens an event's detail on this page, keeping the page's other parameters. */
export function eventHref(id: string, current = ""): string {
  const params = new URLSearchParams(current);
  params.delete(PLACE_POSITION_PARAM);
  params.delete(PLACE_WORLD_PARAM);
  params.set(EVENT_ID_PARAM, id);
  return `${EVENTS_PATH}?${params}`;
}

/** The URL that opens a place's detail: a World by name, else its parcel. */
export function placeHref(target: Target, current = ""): string {
  const params = new URLSearchParams(current);
  params.delete(EVENT_ID_PARAM);
  params.delete(PLACE_POSITION_PARAM);
  params.delete(PLACE_WORLD_PARAM);
  if (target.realm) params.set(PLACE_WORLD_PARAM, target.realm);
  else params.set(PLACE_POSITION_PARAM, target.coordinates.join(","));
  return `${EVENTS_PATH}?${params}`;
}

/** The page URL without any open detail. */
export function closedHref(current: string): string {
  const params = new URLSearchParams(current);
  params.delete(EVENT_ID_PARAM);
  params.delete(PLACE_POSITION_PARAM);
  params.delete(PLACE_WORLD_PARAM);
  const query = params.toString();
  return query ? `${EVENTS_PATH}?${query}` : EVENTS_PATH;
}

/** What links share: a live event opens its jump page, a later one this page's detail, as source. */
export function eventPageShareUrl(origin: string, event: Pick<Event, "id" | "live">): string {
  const url = new URL(event.live ? "/jump/events" : EVENTS_PATH, origin);
  url.searchParams.set(EVENT_ID_PARAM, event.id);
  return url.toString();
}

/**
 * An event cover as the page renders it. The API names an uploaded poster under its public base, which is
 * http on a local or preview node, and the library's images take only root-relative paths and https: an
 * http cover on the page's own origin (`pageOrigin`, the origin the browser loaded the page from) becomes
 * its path. Anything else, https covers included, is unchanged and left to the library's check.
 */
export function eventImage(image: string | null | undefined, pageOrigin: string): string | null {
  if (!image || !pageOrigin) return image ?? null;
  try {
    const url = new URL(image);
    // A path starting `//` would read as another host once the origin is dropped.
    if (url.protocol !== "http:" || url.origin !== new URL(pageOrigin).origin || url.pathname.startsWith("//")) return image;
    return `${url.pathname}${url.search}${url.hash}`;
  } catch {
    return image;
  }
}

export function placeShareUrl(origin: string, target: Target): string {
  return new URL(placeHref(target), origin).toString();
}

/** The face a batched profile read found for this wallet, when it found one. */
function faceOf(address: string | undefined, profiles: CreatorProfiles): { avatarUrl?: string } {
  const avatarUrl = address ? profiles[address.toLowerCase()]?.avatarUrl : undefined;
  return avatarUrl ? { avatarUrl } : {};
}

export function eventCreator(
  event: Pick<Event, "user" | "user_name">,
  profiles: CreatorProfiles = {},
  locale: EventsLocale = "en",
): EventCardCreator {
  const address = event.user && ETH_ADDRESS_RE.test(event.user) ? event.user : undefined;
  return {
    name: event.user_name || (address ? shortAddress(address) : eventText(locale, "Unknown")),
    href: address ? profileHref(address) : undefined,
    ...faceOf(address, profiles),
  };
}

export function placeCreator(
  place: Pick<JumpPlaceRecord, "owner" | "contact_name">,
  profiles: CreatorProfiles = {},
  locale: EventsLocale = "en",
): EventCardCreator {
  const owner = place.owner && ETH_ADDRESS_RE.test(place.owner) ? place.owner : undefined;
  const name = place.contact_name || (owner ? shortAddress(owner) : place.owner) || eventText(locale, "Unknown");
  // The Foundation keeps its logo, as source does for Genesis Plaza.
  if (name === FOUNDATION_CONTACT_NAME) return { name, href: owner ? profileHref(owner) : undefined, foundation: true };
  return { name, href: owner ? profileHref(owner) : undefined, ...faceOf(owner, profiles) };
}

/** The wallets behind a list of events' and places' by-lines, for one batched profile read. */
export function creatorWallets(items: readonly ({ user?: string | null } | { owner: string | null })[]): string[] {
  return items
    .map((item) => ("owner" in item ? item.owner : item.user) ?? "")
    .filter((value) => ETH_ADDRESS_RE.test(value));
}

/** Distinct wallets in the event's scene now; undefined when the record does not say. */
export function eventUsers(event: Pick<Event, "connected_addresses">): number | undefined {
  return event.connected_addresses
    ? new Set(event.connected_addresses.map((address) => address.toLowerCase())).size
    : undefined;
}

export function usersLabel(count: number, locale: EventsLocale = "en"): string {
  return eventText(locale, "{count} online", { count });
}

/**
 * Genesis Plaza, Live Now's place when no event qualifies: the Foundation's, on parcel 0,0. Its player
 * count is not read, so the card shows none.
 */
export const GENESIS_PLAZA: Place = {
  id: "genesis-plaza",
  title: "Genesis Plaza",
  description: null,
  image: plazaThumbnail,
  owner: null,
  positions: ["0,0"],
  base_position: "0,0",
  updated_at: null,
  created_at: null,
  contact_name: FOUNDATION_CONTACT_NAME,
  categories: [],
  highlighted: false,
  highlighted_image: null,
  user_count: null,
  user_visits: 0,
  favorites: 0,
  likes: 0,
  like_rate: null,
  world: false,
  world_name: null,
};

/** Active events ranked by reported presence. A zero minimum also admits events without a count. */
export function liveNowItems(data: LiveNowData, minUsers = DEFAULT_MIN_USERS): { event: Event; users: number | undefined }[] {
  return data.events
    .map((event) => ({ event, users: eventUsers(event) }))
    .filter(({ users }) => minUsers <= 0 || (users !== undefined && users >= minUsers))
    .sort((a, b) => (b.users ?? -1) - (a.users ?? -1));
}

/** A calendar day in a zone, as YYYY-MM-DD. */
/** One formatter per zone: building one costs far more than formatting with it, and a calendar formats thousands. */
const dayKeyFormats = new Map<Zone, Intl.DateTimeFormat>();

export function dayKey(instant: Date | number, timeZone: Zone): string {
  let format = dayKeyFormats.get(timeZone);
  if (!format) {
    format = new Intl.DateTimeFormat("en-CA", { timeZone, year: "numeric", month: "2-digit", day: "2-digit" });
    dayKeyFormats.set(timeZone, format);
  }
  return format.format(instant);
}

/** The `count` calendar days from `offset` days after today, in the zone. */
export function visibleDays(now: number, timeZone: Zone, offset: number, count: number): { key: string; date: Date }[] {
  const [year, month, day] = dayKey(now, timeZone).split("-").map(Number);
  return Array.from({ length: count }, (_, i) => {
    const date = new Date(Date.UTC(year!, month! - 1, day! + offset + i));
    return { key: date.toISOString().slice(0, 10), date };
  });
}

/** "Today", "Tomorrow", else "Fri, Nov 13", as source's date bar. */
export function dayLabel(date: Date, offset: number, locale: EventsLocale = "en"): string {
  if (offset === 0) return eventText(locale, "Today");
  if (offset === 1) return eventText(locale, "Tomorrow");
  return date.toLocaleDateString(locale, { weekday: "short", month: "short", day: "numeric", timeZone: "UTC" });
}

export function dayFullLabel(date: Date, locale: EventsLocale = "en"): string {
  return date.toLocaleDateString(locale, {
    weekday: "long",
    month: "long",
    day: "numeric",
    year: "numeric",
    timeZone: "UTC",
  });
}

/** Source's Upcoming label: "Starts in 8 mins", "Today 5:00 PM", "Tomorrow 1:00 AM", else the time. */
export function relativeStart(iso: string, now: number, timeZone: Zone, locale: EventsLocale = "en"): string {
  const start = Date.parse(iso);
  const diff = start - now;
  if (diff <= 0) return formatTime(iso, timeZone, locale);
  const minutes = Math.round(diff / MINUTE);
  if (minutes < 60) return eventText(locale, minutes === 1 ? "Starts in {count} min" : "Starts in {count} mins", { count: minutes });
  const day = dayKey(start, timeZone);
  if (day === dayKey(now, timeZone)) return eventText(locale, "Today {time}", { time: formatTime(iso, timeZone, locale) });
  if (day === dayKey(now + DAY_MS, timeZone)) return eventText(locale, "Tomorrow {time}", { time: formatTime(iso, timeZone, locale) });
  return `${formatDate(iso, timeZone, locale)} ${formatTime(iso, timeZone, locale)}`;
}

export type Occurrence = { event: Event; start: string; finish: string | undefined; live: boolean };

/**
 * The event's occurrences inside the visible days: every listed date of a recurring event, else its
 * next start. Occurrences that already ended are left out, as source drops them from Today.
 */
export function occurrences(event: Event, now: number, within?: { from: number; to: number }): Occurrence[] {
  const { start, finish } = eventOccurrence(event);
  const duration = start && finish ? Date.parse(finish) - Date.parse(start) : undefined;
  const dates = event.recurrent && event.recurrent_dates?.length ? event.recurrent_dates : start ? [start] : [];
  const out: Occurrence[] = [];
  for (const date of dates) {
    const at = Date.parse(date);
    if (Number.isNaN(at) || (within && (at < within.from || at >= within.to))) continue;
    const end = duration !== undefined && duration > 0 ? at + duration : undefined;
    if (end !== undefined && end < now) continue;
    const live = date === start ? event.live : end !== undefined && at <= now && now <= end;
    out.push({
      event,
      start: new Date(at).toISOString(),
      finish: end === undefined ? undefined : new Date(end).toISOString(),
      live,
    });
  }
  return out;
}

/** Occurrences grouped by the given day keys, each day in start order. */
export function bucketByDay(
  events: readonly Event[],
  days: readonly string[],
  now: number,
  timeZone: Zone,
): Occurrence[][] {
  const index = new Map(days.map((key, i) => [key, i]));
  const buckets: Occurrence[][] = days.map(() => []);
  if (days.length === 0) return buckets;
  // A day starts at most 14 hours before its UTC midnight and ends at most 12 after the next: a day around the
  // days is enough margin, so a recurring event's dates far from them are never formatted.
  const keys = [...days].sort();
  const within = {
    from: Date.parse(`${keys[0]}T00:00:00Z`) - DAY_MS,
    to: Date.parse(`${keys[keys.length - 1]}T00:00:00Z`) + 2 * DAY_MS,
  };
  for (const event of events) {
    for (const occurrence of occurrences(event, now, within)) {
      const i = index.get(dayKey(Date.parse(occurrence.start), timeZone));
      if (i !== undefined) buckets[i]!.push(occurrence);
    }
  }
  for (const bucket of buckets) bucket.sort((a, b) => Date.parse(a.start) - Date.parse(b.start));
  return buckets;
}

export function calendarHref(
  event: Event,
  shareUrl: string,
  occurrence?: { start: string; finish?: string },
  locale: EventsLocale = "en",
): string | undefined {
  const { start, finish } = occurrence ?? eventOccurrence(event);
  return (
    googleCalendarUrl(
      {
        title: event.name ?? eventText(locale, "Untitled event"),
        description: event.description ?? undefined,
        startAt: start ?? null,
        finishAt: finish ?? null,
      },
      shareUrl,
    ) ?? undefined
  );
}

export function locationLabel(target: Target, sceneName?: string | null): string {
  if (target.realm) return target.realm;
  const coords = `(${target.coordinates.join(",")})`;
  return sceneName ? `${sceneName} ${coords}` : coords;
}

/**
 * Where an old What's On or events-site link lands: this page with the link's query, and a
 * `/whats-on/<id>` detail path as the event the page opens (`?id=`).
 */
export function legacyEventsHref(url: URL, eventId?: string): string {
  const params = new URLSearchParams(url.search);
  if (eventId) params.set(EVENT_ID_PARAM, eventId);
  const query = params.toString();
  return query ? `${EVENTS_PATH}?${query}` : EVENTS_PATH;
}

/**
 * A deeper What's On path. The moderation and edit links the events service still sends (Slack
 * notices) keep their target: `/whats-on/admin/*` is `/events/admin/*` and `/whats-on/edit-hangout/:id`
 * is `/events/edit-event/:id`; anything else lands on this page. The query is kept either way.
 */
export function legacyWhatsOnHref(url: URL, splat: string): string {
  const segments = splat.split("/").filter(Boolean);
  if (segments[0] === "admin" && segments.length > 1) {
    return `${EVENTS_PATH}/admin/${segments.slice(1).map(encodeURIComponent).join("/")}${url.search}`;
  }
  if (segments[0] === "edit-hangout" && segments.length === 2) {
    return `${EVENTS_PATH}/edit-event/${encodeURIComponent(segments[1]!)}${url.search}`;
  }
  return legacyEventsHref(url);
}

/** All Events pages up to a year ahead. */
export const MAX_DAY_OFFSET = 365;

/** The All Events day offset in the URL: whole days from today, never negative, at most a year. */
export function readDayOffset(params: URLSearchParams): number {
  const value = Number(params.get(DAY_PARAM) ?? 0);
  return Number.isSafeInteger(value) && value > 0 ? Math.min(value, MAX_DAY_OFFSET) : 0;
}

/**
 * An event as an Upcoming card: title, cover, host, relative start and the calendar link (left out
 * while the origin is unknown, as on a server render). The caller adds how it opens and Remind me.
 */
export function upcomingCardProps(
  event: Event,
  ctx: { href: string; now: number; zone: Zone; origin: string; pageOrigin: string; profiles: CreatorProfiles; locale?: EventsLocale },
): UpcomingEventCardProps {
  const locale = ctx.locale ?? "en";
  const start = event.next_start_at ?? event.start_at;
  return {
    id: event.id,
    title: event.name ?? eventText(locale, "Untitled event"),
    image: eventImage(event.image, ctx.pageOrigin),
    href: ctx.href,
    creator: eventCreator(event, ctx.profiles, locale),
    time: start ? { label: relativeStart(start, ctx.now, ctx.zone, locale), dateTime: start } : { label: eventText(locale, "Soon") },
    calendarHref: ctx.origin ? calendarHref(event, eventPageShareUrl(ctx.origin, event), undefined, locale) : undefined,
  };
}
