import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { useLocation, useNavigate, useSearchParams } from "react-router";
import { useQuery } from "@tanstack/react-query";

import {
  AllEvents,
  type AllEventsDay,
  PlaceDetailModal,
  EventsPage,
  HostBanner,
  EventsLiveNow as LiveNow,
  Upcoming,
  type ExperienceCardProps,
  type JumpIn,
  type LiveEventCardProps,
  type LivePlaceCardProps,
  type UpcomingEventCardProps,
  useEventsCopy,
} from "@dcl/one-ui";

import { useAuth } from "@/data/lib/auth/context";
import { siteUrl } from "@/data/lib/catalyst/bases";
import type { JumpPlaceRecord } from "@/data/lib/catalyst/jump/jump";
import { eventOccurrence } from "@/data/lib/catalyst/places/events";
import type { AuthIdentity } from "@/data/lib/auth/types";
import {
  calendarQuery,
  DEFAULT_MIN_USERS,
  eventDetailQuery,
  liveNowQuery,
  LIVE_NOW_REFRESH_MS,
  placeDetailQuery,
  readEventId,
  readPlaceTarget,
  upcomingQuery,
} from "@/data/lib/catalyst/places/events-page";
import { track } from "@/core/lib/telemetry/track";
import type { StoryId } from "@/core/lib/telemetry/story-id";
import { openSignIn } from "../components/auth/signin-store";
import { useSignInRequired } from "../components/auth/useSignInRequired";
import type { DetectedPlatform } from "../download/options";
import { EventDetail, eventJumpIn, isPlainClick, remindControl } from "./EventDetail";
import { useCreatorProfiles } from "./useCreatorProfiles";
import { REMIND_FAILED, useEventReminders } from "./useEventReminders";
import { myEventCards, myEventsQuery } from "./my-events";
import type { CreatorProfiles } from "@/data/lib/catalyst/social/creator-profiles";
import { formatHomeStarted } from "../home/locale";
import { formatTime, type Zone } from "../components/event-schedule";
import {
  bucketByDay,
  creatorWallets,
  calendarHref,
  closedHref,
  DAY_PARAM,
  dayKey,
  EVENTS_PATH,
  dayFullLabel,
  dayLabel,
  eventCreator,
  eventHref,
  eventImage,
  eventPageShareUrl,
  eventTarget,
  eventUsers,
  liveNowItems,
  upcomingCardProps,
  locationLabel,
  placeCreator,
  placeHref,
  placeShareUrl,
  placeTarget,
  readDayOffset,
  GENESIS_PLAZA,
  relativeStart,
  TAB_PARAM,
  usersLabel,
  visibleDays,
  type Target,
} from "./view";
import {
  addDays,
  calendarBound,
  DATE_PARAM,
  dayBounds,
  daysBetween,
  MAX_DAY_COLUMNS,
  readDateRange,
  readStartDate,
  withPagedDate,
  withStartDate,
} from "./date-range";
import { EventsDatePicker } from "./EventsDatePicker";

const STORY: StoryId = "admin/whats-on";
const LEARN_MORE_PATH = "/blog/about-decentraland/how-to-make-and-run-an-event-in-decentraland";
const CREATE_HREF = "/events/new-event";
/** The All Events section, which arriving at My Events scrolls to. */
const ALL_EVENTS_ID = "all-events";

export type EventsViewProps = {
  sid: string;
  platform: DetectedPlatform;
  /** The public origin share links and calendar entries point at. */
  origin: string;
  /** The origin the browser loaded the page from: the request's on the server, the window's in the browser. */
  pageOrigin: string;
  /** The loader's clock and its required-data outcome; null after a client navigation. */
  initial: { now: number; unavailable: boolean } | null;
};

/** As many day columns as the calendar's measured width fits; the pager steps by the same count. */
export function columnsFor(viewport: number, available = viewport): number {
  const maximum = viewport >= 1536 ? MAX_DAY_COLUMNS : viewport >= 768 ? 4 : 1;
  // Narrow EventCards shrink their side padding to 8px. Three 48px controls, two 12px gaps,
  // 16px of card padding and a 20px column inset need 204px. Keep 4px of extra room.
  const columnWidth = 208;
  const gap = 16;
  return Math.max(1, Math.min(maximum, Math.floor((available + gap) / (columnWidth + gap))));
}

/** The server renders UTC at its own clock and a width guess; the page moves to the viewer's after hydration. */
function useViewer(initialNow: number, platform: DetectedPlatform) {
  const calendarRef = useRef<HTMLElement>(null);
  const [zone, setZone] = useState<Zone>("UTC");
  const [now, setNow] = useState(initialNow);
  const [measuredColumns, setColumns] = useState<number | null>(null);
  const columns = measuredColumns ?? (platform.kind === "mobile" ? 1 : 4);
  useLayoutEffect(() => {
    setZone(undefined);
    setNow(Date.now());
    const section = calendarRef.current;
    const update = () => setColumns(columnsFor(window.innerWidth, section?.clientWidth || window.innerWidth));
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
    if (section) observer?.observe(section);
    update();
    window.addEventListener("resize", update);
    const tick = setInterval(() => setNow(Date.now()), 60_000);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", update);
      clearInterval(tick);
    };
  }, []);
  const layout = columns === 1 ? "list" : measuredColumns === null ? "responsive" : "columns";
  return { zone, now, columns, layout, calendarRef } as const;
}

export function EventsView({ sid, platform, origin, pageOrigin, initial }: EventsViewProps) {
  const { locale, text } = useEventsCopy();
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  const location = useLocation();
  const search = params.toString();
  const { identity } = useAuth();
  const { zone, now, columns, layout, calendarRef } = useViewer(initial?.now ?? Date.now(), platform);

  const live = useQuery({ ...liveNowQuery(), refetchInterval: LIVE_NOW_REFRESH_MS });
  const upcoming = useQuery(upcomingQuery());
  // A `?from=&to=` range shows the viewer's days (UTC's on the server render, the zone's after hydration), and
  // its read is keyed the same in every zone.
  const today = dayKey(now, zone);
  const start = readStartDate(params, today);
  const range = start ? null : readDateRange(params, today);
  // A range already over in the viewer's zone reads the undated calendar, though another zone's would bound it.
  // Pager steps inside one read block keep the same key, so they show the cached days without a new read.
  const calendar = useQuery(calendarQuery(start || range ? calendarBound(params, now) : undefined));

  const eventId = readEventId(params);
  const placeTargetParam = eventId ? null : readPlaceTarget(params);
  const detail = useQuery({ ...eventDetailQuery(eventId ?? ""), enabled: Boolean(eventId) });
  const place = useQuery({
    ...placeDetailQuery(placeTargetParam ?? { position: [0, 0] }),
    enabled: Boolean(placeTargetParam),
  });

  const jumpIn = useCallback((target: Target): JumpIn => eventJumpIn(target, platform), [platform]);

  const open = useCallback(
    (href: string, eventIdForTelemetry?: string) => (event: MouseEvent<HTMLAnchorElement>) => {
      if (!isPlainClick(event)) return;
      event.preventDefault();
      if (eventIdForTelemetry && sid)
        track("lp_event_card_clicked", { event_id: eventIdForTelemetry }, { sid, story: STORY });
      void navigate(href, {
        preventScrollReset: true,
        state: { eventsDetailFromList: true },
      });
    },
    [navigate, sid],
  );

  const close = useCallback(() => {
    if (location.state?.eventsDetailFromList === true) {
      void navigate(-1);
      return;
    }
    void navigate(closedHref(search), { replace: true, preventScrollReset: true });
  }, [location.state, navigate, search]);

  // A link to an event or place the catalogue does not know closes, as source; an outage keeps the URL.
  const missing =
    (eventId && detail.isSuccess && detail.data === null) ||
    (placeTargetParam && place.isSuccess && place.data === null);
  useEffect(() => {
    if (missing) close();
  }, [missing, close]);

  // All Events: the visible days and their occurrences, inside the range when the URL names one.
  const bounds = dayBounds(range, today);
  const offset = start ? daysBetween(today, start) : Math.min(bounds.max, Math.max(bounds.min, readDayOffset(params)));
  // Without a range the pager is the page's own: a full row of days, up to an offset of a year.
  const dayCount = range ? Math.min(columns, bounds.max - offset + 1) : columns;
  const days = useMemo(() => visibleDays(now, zone, offset, dayCount), [now, zone, offset, dayCount]);
  const buckets = useMemo(
    () =>
      bucketByDay(
        calendar.data ?? [],
        days.map((day) => day.key),
        now,
        zone,
      ),
    [calendar.data, days, now, zone],
  );

  const upcomingEvents = useMemo(() => upcoming.data ?? [], [upcoming.data]);
  const mine = useMyEventsTab(identity);
  const reminders = useEventReminders(identity, () => openSignIn());

  const notice = reminders.failed ? text(REMIND_FAILED) : undefined;

  const minUsers = Number(params.get("minUsers"));
  const liveItems = useMemo(
    () =>
      live.data
        ? liveNowItems(live.data, Number.isFinite(minUsers) && params.has("minUsers") ? minUsers : DEFAULT_MIN_USERS)
        : [],
    [live.data, minUsers, params],
  );
  // One batched profile read per section, each asking only for wallets an earlier section did not.
  const creatorGroups = useMemo(
    () => [
      creatorWallets(liveItems.map(({ event }) => event)),
      creatorWallets(detail.data ? [detail.data] : place.data ? [place.data] : []),
    ],
    [liveItems, detail.data, place.data],
  );
  const profiles = useCreatorProfiles(creatorGroups);
  // Count once both reads settle, so a client navigation never reports the empty first render.
  useViewedOnce(sid, !live.isPending && !upcoming.isPending, liveItems.length, upcomingEvents.length, offset);
  const liveCards: LiveEventCardProps[] = liveItems.map(({ event, users }) => {
    const href = eventHref(event.id, search);
    const { start } = eventOccurrence(event);
    const startTime = start ? Date.parse(start) : NaN;
    return {
      id: event.id,
      title: event.name ?? text("Untitled event"),
      image: eventImage(event.image, pageOrigin),
      href,
      onOpen: open(href, event.id),
      users,
      usersLabel: users === undefined ? undefined : usersLabel(users, locale),
      creator: eventCreator(event, profiles, locale),
      time:
        start && startTime <= now
          ? { label: formatHomeStarted(locale, Math.floor((now - startTime) / 60_000)), dateTime: start }
          : undefined,
      jumpIn: jumpIn(eventTarget(event)),
    };
  });

  // Genesis Plaza takes the rail whenever the settled live read shows nothing: no qualifying event, or the
  // read failed. It waits for the first read to settle, so it never flashes before live events; it is not a live item.
  const plazaTarget = placeTarget(GENESIS_PLAZA);
  const plazaHref = placeHref(plazaTarget, search);
  const fallbackCard: LivePlaceCardProps | undefined =
    !live.isPending && !liveItems.length
      ? {
          id: GENESIS_PLAZA.id,
          title: GENESIS_PLAZA.title ?? text("Untitled place"),
          image: GENESIS_PLAZA.image,
          href: plazaHref,
          onOpen: open(plazaHref),
          creator: placeCreator(GENESIS_PLAZA, profiles, locale),
          jumpIn: jumpIn(plazaTarget),
        }
      : undefined;

  const upcomingCards: UpcomingEventCardProps[] = upcomingEvents.map((event) => {
    const href = eventHref(event.id, search);
    return {
      ...upcomingCardProps(event, { href, now, zone, origin, pageOrigin, profiles, locale }),
      onOpen: open(href, event.id),
      remind: remindControl(reminders.get(event.id)),
    };
  });

  // The calendar read carries no occupancy, so a live day card takes its count from the live read.
  const liveUsers = useMemo(
    () => new Map((live.data?.events ?? []).map((event) => [event.id, eventUsers(event)])),
    [live.data],
  );

  const allDays: AllEventsDay[] = days.map((day, i) => ({
    key: day.key,
    label: dayLabel(day.date, offset + i, locale),
    fullLabel: dayFullLabel(day.date, locale),
    isToday: offset + i === 0,
    cards: (buckets[i] ?? []).map((occurrence): ExperienceCardProps => {
      const { event } = occurrence;
      const href = eventHref(event.id, search);
      const users = occurrence.live ? (eventUsers(event) ?? liveUsers.get(event.id)) : undefined;
      return {
        id: `${event.id}@${occurrence.start}`,
        title: event.name ?? text("Untitled event"),
        image: eventImage(event.image, pageOrigin),
        href,
        onOpen: open(href, event.id),
        users,
        usersLabel: users === undefined ? undefined : usersLabel(users, locale),
        creator: eventCreator(event, profiles, locale),
        live: occurrence.live,
        time: {
          label: occurrence.live
            ? formatHomeStarted(locale, Math.max(0, Math.floor((now - Date.parse(occurrence.start)) / 60_000)))
            : columns === 1
              ? relativeStart(occurrence.start, now, zone, locale)
              : formatTime(occurrence.start, zone, locale),
          dateTime: occurrence.start,
        },
        remind: occurrence.live ? undefined : remindControl(reminders.get(event.id)),
        calendarHref: calendarHref(event, eventPageShareUrl(origin, event), occurrence, locale),
        jumpIn: occurrence.live ? jumpIn(eventTarget(event)) : undefined,
      };
    }),
  }));

  const setDayOffset = (next: number) =>
    setParams(
      (prev) => {
        if (start) return withPagedDate(prev, addDays(today, next), today);
        const out = new URLSearchParams(prev);
        // A date already past for this viewer is not their date mode: drop it with the step.
        out.delete(DATE_PARAM);
        if (next > 0) out.set(DAY_PARAM, String(next));
        else out.delete(DAY_PARAM);
        return out;
      },
      { preventScrollReset: true },
    );

  const myCards = useMemo(
    () =>
      identity && mine.events ? myEventCards(mine.events, { signer: identity.signer, now, zone, pageOrigin, profiles, locale }) : [],
    [identity, mine.events, now, zone, pageOrigin, profiles, locale],
  );

  // The loader's failure stands for its own read only: a range chosen later is loading until its read settles.
  const calendarStatus = calendar.data
    ? "ready"
    : calendar.isError || (initial?.unavailable && !calendar.isFetching)
      ? "unavailable"
      : "loading";

  return (
    <EventsPage
      title={text("Events")}
      notice={notice}
      dialog={
        <>
          {eventId && detail.data ? (
            <EventDetail
              mobileNavigation
              sid={sid}
              event={detail.data}
              zone={zone}
              origin={origin}
              pageOrigin={pageOrigin}
              jumpIn={jumpIn}
              reminder={detail.data.live ? undefined : reminders.get(detail.data.id)}
              profiles={profiles}
              desktopDetailClose="cover"
              onClose={close}
            />
          ) : null}
          {placeTargetParam && place.data ? (
            <PlaceDetail
              place={place.data}
              parcel={"position" in placeTargetParam ? placeTargetParam.position : undefined}
              origin={origin}
              jumpIn={jumpIn}
              profiles={profiles}
              onClose={close}
            />
          ) : null}
        </>
      }
    >
      <LiveNow cards={liveCards} fallback={fallbackCard} loading={live.isPending} />
      <Upcoming cards={upcomingCards} />
      <AllEvents
        sectionRef={calendarRef}
        id={ALL_EVENTS_ID}
        days={allDays}
        layout={layout}
        canGoBack={offset > bounds.min}
        canGoForward={range ? offset + dayCount - 1 < bounds.max : offset < bounds.max}
        onPrevious={() => setDayOffset(Math.max(bounds.min, offset - columns))}
        onNext={() => setDayOffset(Math.min(bounds.max, offset + columns))}
        views={
          identity
            ? {
                active: mine.active ? "my" : "all",
                hrefs: { all: EVENTS_PATH, my: `${EVENTS_PATH}?${TAB_PARAM}=my` },
                onFollow: (_view, event) => {
                  if (!isPlainClick(event)) return;
                  event.preventDefault();
                  // The tabs swap the section in place, as source: the page keeps its scroll.
                  void navigate(event.currentTarget.getAttribute("href") ?? EVENTS_PATH, {
                    preventScrollReset: true,
                  });
                },
              }
            : undefined
        }
        mine={{
          cards: myCards,
          status: mine.status,
          createHref: CREATE_HREF,
          onRetry: mine.retry,
        }}
        status={calendarStatus}
        onRetry={() => void calendar.refetch()}
        controls={mine.active ? undefined : (
          <EventsDatePicker
            today={today}
            value={days[0]?.key ?? today}
            onSelect={(date) => setParams((prev) => withStartDate(prev, date, today), { preventScrollReset: true })}
          />
        )}
      />
      <HostBanner createHref={CREATE_HREF} learnMoreHref={siteUrl(LEARN_MORE_PATH)} />
    </EventsPage>
  );
}

function PlaceDetail({
  place,
  parcel,
  origin,
  jumpIn,
  profiles,
  onClose,
}: {
  profiles: CreatorProfiles;
  place: JumpPlaceRecord;
  /** The parcel the link asked for: a scene spans several, and its base is only one of them. */
  parcel?: [number, number];
  origin: string;
  jumpIn: (target: Target) => JumpIn;
  onClose: () => void;
}) {
  const { locale, text } = useEventsCopy();
  const base = placeTarget({ base_position: place.base_position, world: place.world, world_name: place.world_name });
  const target = parcel && !base.realm ? { coordinates: parcel } : base;
  return (
    <PlaceDetailModal
      title={place.title || target.realm || text("Untitled place")}
      image={place.image}
      creator={placeCreator(place, profiles, locale)}
      location={{ label: locationLabel(target), world: Boolean(target.realm) }}
      description={place.description ?? undefined}
      users={place.user_count ?? undefined}
      jumpIn={jumpIn(target)}
      shareUrl={placeShareUrl(origin, target)}
      desktopDetailClose="cover"
      onClose={onClose}
    />
  );
}

/**
 * `?tab=my`, as source: a signed-out visitor is sent to sign in and back; a member who signs out while
 * on it falls back to All Events. Arriving at it scrolls to the section once the member's events load.
 */
function useMyEventsTab(identity: AuthIdentity | null) {
  const [params, setParams] = useSearchParams();
  const wanted = params.get(TAB_PARAM) === "my";
  const [hadIdentity, setHadIdentity] = useState(false);
  useSignInRequired(wanted && !hadIdentity, Boolean(identity));
  useEffect(() => {
    if (identity) setHadIdentity(true);
    // Once the tab is dropped after a sign-out, a later link to it asks to sign in again.
    else if (!wanted) setHadIdentity(false);
    else if (hadIdentity)
      setParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          next.delete(TAB_PARAM);
          return next;
        },
        { replace: true, preventScrollReset: true },
      );
  }, [identity, wanted, hadIdentity, setParams]);

  const active = wanted && Boolean(identity);
  const query = useQuery({ ...myEventsQuery(identity), enabled: active });

  const scrolled = useRef(false);
  const settled = active && !query.isPending;
  useEffect(() => {
    if (!active) {
      scrolled.current = false;
      return;
    }
    if (!settled || scrolled.current) return;
    scrolled.current = true;
    const reduce = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
    document.getElementById(ALL_EVENTS_ID)?.scrollIntoView?.({ behavior: reduce ? "auto" : "smooth", block: "start" });
  }, [active, settled]);

  return {
    active,
    events: active ? query.data : undefined,
    status: query.data ? ("ready" as const) : query.isError ? ("unavailable" as const) : ("loading" as const),
    retry: () => void query.refetch(),
  };
}

/** One view event per day window the visitor looks at, as the What's On feed reported per filter. */
function useViewedOnce(sid: string, settled: boolean, liveCount: number, upcomingCount: number, offset: number) {
  const last = useRef<number | null>(null);
  useEffect(() => {
    if (!sid || !settled || last.current === offset) return;
    last.current = offset;
    track(
      "lp_whatson_viewed",
      { live_count: liveCount, upcoming_count: upcomingCount, filter: offset ? `day+${offset}` : null, search: null },
      { sid, story: STORY },
    );
  }, [sid, settled, liveCount, upcomingCount, offset]);
}
