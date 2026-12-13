import { useEffect, useMemo, useRef, useState, useSyncExternalStore, type MouseEvent } from "react";
import { dehydrate, HydrationBoundary, QueryClient } from "@tanstack/react-query";
import { useNavigate, useSearchParams, useRouteLoaderData } from "react-router";

import SitesLayout from "@/features/components/chrome/SitesLayout";
import {
  ExploreBand,
  type ExploreBandLabels,
  JumpInModal,
  PlacesLiveNow as LiveNow,
  PlacesLoadMore as LoadMore,
  PlaceGrid,
  PlacesMessage,
  PlacesPage,
  Toast,
  type PlaceCardData,
  type PlaceCardLabels,
} from "@dcl/one-ui";
import { remoteFlag, remoteFlagsPrimed, remoteFlagVariant } from "@dcl/one-ui/apps/shop/remote-flags";
import { remoteFlagOn, remoteFlagVariantIn } from "@shop/discovery/lib/rolloutFlags";

import { QUERY_CLIENT_CONFIG } from "@/core/lib/query/defaults";
import { sidLoader } from "@/core/lib/telemetry/page-loader";
import { usePageView } from "@/core/lib/telemetry/page-view";
import type { StoryId } from "@/core/lib/telemetry/story-id";
import { track } from "@/core/lib/telemetry/track";
import type { AgentMarkdownHandle } from "@/data/lib/agent/markdown";
import { useAuth } from "@/data/lib/auth/context";
import { withDeadline } from "@/data/lib/request-deadline";
import { readJumpTarget } from "@/data/lib/catalyst/jump/jump";
import { loadJumpPlace } from "@/data/lib/catalyst/jump/place-lookup";
import type { Destination } from "@/data/lib/catalyst/places/destinations";
import {
  browsePlacesQuery,
  CATEGORY_OPTIONS,
  effectiveSearch,
  liveFeedQuery,
  LIVE_NOW_LIMIT,
  liveMinUsersFrom,
  parseCategory,
  parseSection,
  type DiscoverCategory,
  type ExploreSection,
} from "@/data/lib/catalyst/places/discover";
import { primeDappsFlags } from "@/data/lib/feature-flags.browser";
import { dappsFlagsAnswer, isUnread } from "@/data/lib/feature-flags.server";
import { openSignIn } from "@/features/components/auth/signin-store";
import { detectPlatform, type DetectedPlatform } from "@/features/download/options";
import { modalPlace, placeCard, placeJumpIn, type CreatorProfiles } from "@/features/places/cards";
import { PlaceCardActions, type ActionNotice } from "@/features/places/PlaceCardActions";
import { PLACES_PAGE_VIEW } from "@/features/places/page-view";
import { useBrowsePlaces, useLiveRail, useMemberPlaces, usePlaceCreators } from "@/features/places/hooks";

import { PLACES_SECTION, destinationMeta, parcelCard, sectionCard, worldCard } from "../lib/destination-meta";
import { absoluteUrl, publicBase } from "../lib/social-meta";
import type { Route } from "./+types/places";

const STORY: StoryId = "misc/browse-places";
const SEARCH_DEBOUNCE_MS = 300;
const MAX_SEARCH_SUGGESTIONS = 5;
/** Placeholder cards while a section loads: one row on the widest grid. */
const SKELETONS = 4;

const CATEGORY_LABELS: Record<DiscoverCategory, string> = {
  all: "Any Category",
  featured: "Featured",
  social: "Social",
  music: "Music",
  art: "Art",
  game: "Game",
  fashion: "Fashion",
  education: "Education",
  shop: "Shop",
  sports: "Sports",
  business: "Business",
};
const CATEGORIES = CATEGORY_OPTIONS.map((value) => ({ value, label: CATEGORY_LABELS[value] }));

const CARD_LABELS: PlaceCardLabels = { by: "By", jumpIn: "Jump in", featured: "Featured", live: "Live" };
const BAND_LABELS: ExploreBandLabels = {
  sections: { all: "Explore all", favourites: "Favourites", my: "My places" },
  sectionsGroup: "Places sections",
  search: "Search places",
  searchPlaceholder: "Search places",
  clearSearch: "Clear search",
  category: "Category",
  filters: "Filters",
  closeFilters: "Close",
  removeFilter: (category) => `Remove filter: ${category}`,
};
const MODAL_LABELS = {
  close: "Close",
  jumpIn: "Jump in",
  copyLink: "Copy link",
  copied: "Copied!",
  by: "By",
  whatToExpect: "What to expect",
};
const COPY = {
  live: "Live Now",
  empty: "No places match your filters.",
  emptyFavourites: "You haven't favourited any places yet.",
  emptyMine: "You haven't published any places yet.",
  signInFavourites: "Sign in and favourite places to find them here.",
  signInMine: "Sign in to see the places you created.",
  signIn: "Sign In",
  error: "Something went wrong loading places.",
  retry: "Retry",
  loading: "Loading places…",
  loadingMore: "Loading more places…",
  loadMore: "Load more places",
};

export function meta({ loaderData, matches }: Route.MetaArgs) {
  const share = loaderData && "share" in loaderData && !loaderData.unavailable ? loaderData.share : null;
  return destinationMeta(share?.card ?? sectionCard(PLACES_SECTION), { url: absoluteUrl(publicBase(matches), share?.path ?? "/places") });
}

export const handle = { agentMarkdown: "placesIndex" } satisfies AgentMarkdownHandle;

type View = { section: ExploreSection; category: DiscoverCategory; search: string };

function readView(params: URLSearchParams): View {
  return {
    section: parseSection(params.get("tab")),
    category: parseCategory(params.get("category")),
    search: effectiveSearch(params.get("search")),
  };
}

/** Search collapses Live Now; a category or a member section leaves it in place (source, 2026-10-13). */
function showsLive(view: View): boolean {
  return view.section !== "all" || !view.search;
}

async function selectedPlace(request: Request) {
  const input = new URL(request.url).searchParams;
  const positions = input.getAll("position");
  const worlds = input.getAll("world");
  if (positions.length + worlds.length !== 1) return null;
  const value = (positions[0] ?? worlds[0])?.trim();
  if (!value) return null;
  const key = worlds.length ? "world" : "position";
  const target = readJumpTarget(new URLSearchParams({ [key]: value }));
  if (!target.validPosition || !target.validRealm || (key === "world" && !target.realm)) return null;
  if (target.realm && (target.realm.length > 255 || target.realm.split(".").some((label) => !label))) return null;
  try {
    // A share preview must not hold up a healthy catalogue during an outage.
    const row = await withDeadline((signal) => loadJumpPlace(target, { signal }), 1000, request.signal);
    if (!row) return null;
    const position = target.coordinates.join(",");
    const card = target.realm ? worldCard(target.realm, row) : parcelCard(position, row);
    return { card, path: "/places?" + new URLSearchParams({ [key]: target.realm ?? position }) };
  } catch (error) {
    if (request.signal.aborted) throw error;
    console.warn("Places share lookup failed");
    return null;
  }
}

/**
 * The first document: Explore all's first page is required (an unavailable catalogue answers 503 with
 * the page's error state), Live Now is optional. Member sections need the visitor's signature, so the
 * browser reads them.
 */
export async function loader({ request, context }: Route.LoaderArgs) {
  const { sid, wrap } = sidLoader(request, context);
  const view = readView(new URL(request.url).searchParams);
  const client = new QueryClient(QUERY_CLIENT_CONFIG);
  let unavailable = false;
  // Live Now's head count, from the rollout flags this server holds. Null when the service has not answered yet
  // (the "all off" stand-in is not a read): the rail keeps every scene, and the browser reads the flags later.
  const minUsers = dappsFlagsAnswer().then(
    (answer) =>
      isUnread(answer) ? null : liveMinUsersFrom((flag) => remoteFlagOn(answer, flag), (flag) => remoteFlagVariantIn(answer, flag)),
    () => null,
  );
  const reads = Promise.all([
    selectedPlace(request),
    view.section === "all"
      ? client.fetchInfiniteQuery(browsePlacesQuery(view)).catch(() => {
          // A visitor who left aborted the read: that is not an outage.
          if (!request.signal.aborted) unavailable = true;
        })
      : undefined,
    showsLive(view) ? client.prefetchQuery(liveFeedQuery()) : undefined,
  ]);
  // The query functions read their own signal; cancelling the queries aborts it, and so the upstream reads.
  const cancel = () => void client.cancelQueries();
  if (request.signal.aborted) cancel();
  else request.signal.addEventListener("abort", cancel, { once: true });
  let share: Awaited<ReturnType<typeof selectedPlace>>;
  try {
    [share] = await reads;
  } finally {
    request.signal.removeEventListener("abort", cancel);
  }
  const dehydratedState = dehydrate(client);
  client.clear();
  return wrap(
    { sid, share, platform: detectPlatform(request.headers.get("user-agent")), dehydratedState, unavailable, liveMinUsers: await minUsers },
    { status: unavailable ? 503 : 200 },
  );
}

/** Jump In's target depends on the visitor's device. */
export function headers() {
  return { Vary: "User-Agent" };
}

/**
 * Live Now's head count this document knows: the server's answer it rendered, or a browser read that succeeded.
 * A document rendered before the server had read the flags knows none, so its first client navigation reads them.
 */
let knownMinUsers: number | null = null;
/** One browser read of this server's rollout flags per document that never had the server's answer. */
let flagsRead: Promise<number | null> | null = null;

/**
 * Client navigations fetch the feeds through the browser cache; the server loader runs for the first document only.
 * Live Now's head count is the one this document already knows (the server's, kept at hydration), so a filter change
 * never waits on the flags. A document that never had it reads this server's flags (/internal/feature-flags) once; a
 * failed read keeps the last known value, which is 0 (every scene) when there was none.
 */
export async function clientLoader(): Promise<{ liveMinUsers: number }> {
  if (knownMinUsers !== null) return { liveMinUsers: knownMinUsers };
  flagsRead ??= primeDappsFlags().then(() => (remoteFlagsPrimed() ? liveMinUsersFrom(remoteFlag, remoteFlagVariant) : null));
  const read = await flagsRead;
  if (read !== null) knownMinUsers = read;
  return { liveMinUsers: knownMinUsers ?? 0 };
}

/** Forgets the head count and the flags read this document holds (tests). */
export function resetPlacesFlagsRead(): void {
  knownMinUsers = null;
  flagsRead = null;
}

const subscribeHydration = () => () => {};

export default function Places({ loaderData }: Route.ComponentProps) {
  const server = loaderData && "dehydratedState" in loaderData ? loaderData : undefined;
  const serverMinUsers = server?.liveMinUsers;
  // Effects run only in the browser, so the module keeps this document's value and never a server request's.
  useEffect(() => {
    if (typeof serverMinUsers === "number") knownMinUsers = serverMinUsers;
  }, [serverMinUsers]);
  return (
    <HydrationBoundary state={server?.dehydratedState}>
      <PlacesExplorer
        loaderSid={server?.sid}
        loaderPlatform={server?.platform}
        unavailable={server?.unavailable ?? false}
        liveMinUsers={loaderData?.liveMinUsers ?? 0}
      />
    </HydrationBoundary>
  );
}

type ExplorerProps = { loaderSid?: string; loaderPlatform?: DetectedPlatform; unavailable: boolean; liveMinUsers: number };

function PlacesExplorer({ loaderSid, loaderPlatform, unavailable, liveMinUsers }: ExplorerProps) {
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  const view = readView(params);
  const rawSearch = params.get("search") ?? "";
  const hydrated = useSyncExternalStore(
    subscribeHydration,
    () => true,
    () => false,
  );
  const [platform] = useState<DetectedPlatform>(
    () => loaderPlatform ?? (typeof navigator === "undefined" ? { kind: "unknown" } : detectPlatform(navigator.userAgent)),
  );
  const root = useRouteLoaderData<{ sid: string | null }>("root");
  const sid = loaderSid ?? root?.sid ?? "";

  const auth = useAuth();
  const identity = auth.isConnected ? auth.identity : null;
  const [notice, setNotice] = useState<(ActionNotice & { id: number }) | null>(null);
  const nextNotice = useRef(0);
  function showNotice(message: ActionNotice) {
    setNotice({ ...message, id: ++nextNotice.current });
  }
  const renderActions = (card: PlaceCardData, reached: boolean, knownFavorite = false) => (
    <PlaceCardActions key={identity?.signer.toLowerCase() ?? "guest"} card={card} identity={identity} reached={reached} knownFavorite={knownFavorite} onNotice={showNotice} />
  );

  // A document the server answered 503 shows the error at once for the view it was asked for; Retry, not
  // hydration, reads that feed again, and any other category or search reads normally.
  const viewKey = `${view.section}|${view.category}|${view.search}`;
  const [heldKey, setHeldKey] = useState(unavailable ? viewKey : null);
  const held = heldKey === viewKey;
  useEffect(() => {
    if (heldKey !== null && heldKey !== viewKey) setHeldKey(null);
  }, [heldKey, viewKey]);
  const browse = useBrowsePlaces({ category: view.category, search: view.search }, view.section === "all" && !held);
  const live = useLiveRail(showsLive(view), liveMinUsers);
  const member = useMemberPlaces(view.section, hydrated ? identity : null);

  const liveRail = showsLive(view) ? live.rail : [];
  const liveLoading = showsLive(view) && live.isPending;
  // Under a category the grid is the complete filtered result, so Live Now takes nothing out of it.
  const exploreRows = useMemo(() => {
    if (view.category !== "all") return browse.rows;
    const shown = new Set(liveRail.map((place) => place.id));
    return browse.rows.filter((place) => !shown.has(place.id));
  }, [browse.rows, liveRail, view.category]);
  const sectionRows = view.section === "all" ? exploreRows : member.rows;
  const visible = useMemo(() => [...liveRail, ...sectionRows], [liveRail, sectionRows]);
  const creatorGroups = useMemo(
    () => [liveRail, ...(view.section === "all" ? browse.pageRows : [member.rows])],
    [liveRail, view.section, browse.pageRows, member.rows],
  );
  const profiles = usePlaceCreators(creatorGroups);

  const places = useMemo(() => new Map(visible.map((place) => [place.id, place])), [visible]);
  const toCards = (rows: readonly Destination[], creators: CreatorProfiles) => rows.map((place) => placeCard(place, platform, creators));
  const liveCards = toCards(liveRail, profiles);
  const sectionCards = toCards(sectionRows, profiles);

  const [modal, setModal] = useState<{ place: Destination; card: PlaceCardData } | null>(null);

  usePageView(PLACES_PAGE_VIEW);

  // Analytics: one list view per filter set, as the previous page reported it.
  const viewed = useRef<string | null>(null);
  const listKey = `${view.category}|${view.search}`;
  useEffect(() => {
    if (!sid || view.section !== "all" || !browse.data || viewed.current === listKey) return;
    viewed.current = listKey;
    track(
      "place_list_viewed",
      { count: browse.rows.length, category: view.category === "all" ? null : view.category, search: view.search || null },
      { sid, story: STORY },
    );
  }, [sid, listKey, view.section, view.category, view.search, browse.data, browse.rows.length]);

  // Search types into the field at once and reaches the URL (and the feed) once typing pauses.
  const [searchInput, setSearchInput] = useState(rawSearch);
  const searchResultsReady = view.search && view.search === effectiveSearch(searchInput) && !held;

  const lastPushed = useRef(rawSearch);
  useEffect(() => {
    // Back and forward bring another search: the field follows the URL.
    if (rawSearch !== lastPushed.current) {
      lastPushed.current = rawSearch;
      setSearchInput(rawSearch);
    }
  }, [rawSearch]);
  useEffect(() => {
    if (searchInput === lastPushed.current) return;
    const timer = setTimeout(() => {
      lastPushed.current = searchInput;
      setParams(
        (previous) => {
          const next = new URLSearchParams(previous);
          if (searchInput.trim()) next.set("search", searchInput);
          else next.delete("search");
          return next;
        },
        { replace: true, preventScrollReset: true },
      );
    }, SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [searchInput, setParams]);

  const setParam = (key: string, value: string | null) =>
    setParams(
      (previous) => {
        const next = new URLSearchParams(previous);
        if (value) next.set(key, value);
        else next.delete(key);
        return next;
      },
      { preventScrollReset: true },
    );

  // A tab switch can shrink the page under the toolbar; bring it back under the navbar when it moved away.
  const band = useRef<HTMLDivElement>(null);
  const switched = useRef(false);
  useEffect(() => {
    if (!switched.current || !band.current) return;
    switched.current = false;
    const clearance = window.innerWidth >= 1024 ? 100 : 72;
    const top = band.current.getBoundingClientRect().top;
    if (top >= 0 && top <= clearance + 40) return;
    const reduce = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
    band.current.scrollIntoView?.({ behavior: reduce ? "auto" : "smooth", block: "start" });
  }, [view.section]);

  /** Cards are plain links: a plain click stays in the app; modified and middle clicks keep the browser's behavior. */
  type Opens = "busy-navigates" | "modal" | "page";
  const open = (card: PlaceCardData, event: MouseEvent<HTMLAnchorElement>, opens: Opens) => {
    if (sid) track("place_card_clicked", { place_id: card.id }, { sid, story: STORY });
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const place = places.get(card.id);
    const inPlace = opens === "modal" || (opens === "busy-navigates" && (place?.user_count ?? 0) === 0);
    if (place && inPlace && platform.kind !== "mobile") setModal({ place, card });
    else void navigate(card.href, { state: { fromPlaces: true } });
  };
  // On desktop, as source: an empty Explore card opens JUMP IN in place and a busy one the place page;
  // Favourites and My places always open JUMP IN (source reads their rows as empty); Live Now cards always
  // open the place page. On a phone every card opens the place page.
  const onOpen = (card: PlaceCardData, event: MouseEvent<HTMLAnchorElement>) => open(card, event, "busy-navigates");
  const onOpenMember = (card: PlaceCardData, event: MouseEvent<HTMLAnchorElement>) => open(card, event, "modal");
  const onOpenLive = (card: PlaceCardData, event: MouseEvent<HTMLAnchorElement>) => open(card, event, "page");
  const jumpIn = (place: Destination | undefined, event: MouseEvent<HTMLAnchorElement>) => {
    const handler = place ? placeJumpIn(place, platform).onJumpIn : undefined;
    handler?.(event);
  };
  const onJumpIn = (card: PlaceCardData, event: MouseEvent<HTMLAnchorElement>) => jumpIn(places.get(card.id), event);

  const status = view.section === "all" ? browseStatus() : memberStatus();
  function browseStatus(): string {
    // The next page announces itself from the grid's sentinel.
    return !held && browse.isPending ? COPY.loading : "";
  }
  function memberStatus(): string {
    return identity && member.isPending ? COPY.loading : "";
  }

  return (
    <SitesLayout active="explore" shadeOnScroll>
      <PlacesPage
        title="Places"
        status={status}
        live={
          liveLoading || liveCards.length ? (
            <LiveNow
              title={COPY.live}
              cards={liveCards}
              skeletons={liveLoading ? LIVE_NOW_LIMIT : 0}
              cardLabels={CARD_LABELS}
              labels={{ previous: "Previous live places", next: "More live places", goTo: (n, title) => `Show ${title} (${n})` }}
              renderActions={renderActions}
              onOpen={onOpenLive}
              onJumpIn={onJumpIn}
            />
          ) : null
        }
      >
        <ExploreBand
          ref={band}
          section={view.section}
          onSection={(section) => {
            switched.current = true;
            setParam("tab", section === "all" ? null : section);
          }}
          suggestions={{ places: searchResultsReady ? sectionCards.slice(0, MAX_SEARCH_SUGGESTIONS) : [], onOpen: onOpenLive }}
          search={searchInput}
          onSearch={setSearchInput}
          category={view.category}
          categories={CATEGORIES}
          onCategory={(value) => setParam("category", value === "all" ? null : value)}
          allCategory="all"
          labels={BAND_LABELS}
        >
          {view.section === "all" ? exploreResults() : memberResults()}
        </ExploreBand>
      </PlacesPage>
      <Toast role="status" aria-label="Place action confirmation" variant="confirmation" messageKey={notice?.id} onClose={() => setNotice(null)}>
        {notice && !notice.error && <span key={notice.id}>{notice.message}</span>}
      </Toast>
      <Toast role="alert" aria-label="Place action error" variant="error" messageKey={notice?.id} onClose={() => setNotice(null)}>
        {notice?.error && <span key={notice.id}>{notice.message}</span>}
      </Toast>
      {modal ? (
        <JumpInModal
          place={modalPlace(modal.place, modal.card, window.location.origin)}
          labels={MODAL_LABELS}
          onClose={() => setModal(null)}
          onJumpIn={(event) => jumpIn(modal.place, event)}
        />
      ) : null}
    </SitesLayout>
  );

  function exploreResults() {
    if (held) {
      return <PlacesMessage tone="alert" message={COPY.error} action={{ label: COPY.retry, onClick: () => setHeldKey(null) }} />;
    }
    if (browse.isError && !browse.data) {
      return <PlacesMessage tone="alert" message={COPY.error} action={{ label: COPY.retry, onClick: () => void browse.refetch() }} />;
    }
    if (browse.isPending) return <PlaceGrid cards={[]} skeletons={SKELETONS} labels={CARD_LABELS} label={BAND_LABELS.sections.all} />;
    // Judged before Live Now's deduplication: a first page Live Now holds entirely is not an empty result.
    if (!browse.rows.length && !browse.hasNextPage) return <PlacesMessage message={COPY.empty} />;
    return (
      <>
        <PlaceGrid cards={sectionCards} labels={CARD_LABELS} label={BAND_LABELS.sections.all} renderActions={renderActions} onOpen={onOpen} onJumpIn={onJumpIn} />
        {browse.isFetchNextPageError ? (
          <PlacesMessage tone="alert" message={COPY.error} action={{ label: COPY.retry, onClick: () => void browse.fetchNextPage() }} />
        ) : (
          <LoadMore
            hasMore={browse.hasNextPage}
            loading={browse.isFetchingNextPage}
            onLoadMore={() => void browse.fetchNextPage()}
            loadingLabel={COPY.loadingMore}
            loadMoreLabel={COPY.loadMore}
          />
        )}
      </>
    );
  }

  function memberResults() {
    const favourites = view.section === "favourites";
    const label = BAND_LABELS.sections[view.section];
    if (!hydrated) return <PlaceGrid cards={[]} skeletons={SKELETONS} labels={CARD_LABELS} label={label} />;
    if (!identity) {
      return (
        <PlacesMessage
          message={favourites ? COPY.signInFavourites : COPY.signInMine}
          action={{ label: COPY.signIn, onClick: () => openSignIn() }}
        />
      );
    }
    if (member.isError) {
      return <PlacesMessage tone="alert" message={COPY.error} action={{ label: COPY.retry, onClick: () => void member.refetch() }} />;
    }
    if (member.isPending) return <PlaceGrid cards={[]} skeletons={SKELETONS} labels={CARD_LABELS} label={label} />;
    if (!sectionCards.length) return <PlacesMessage message={favourites ? COPY.emptyFavourites : COPY.emptyMine} />;
    return <PlaceGrid cards={sectionCards} labels={CARD_LABELS} label={label} renderActions={(card, reached) => renderActions(card, reached, favourites)} onOpen={onOpenMember} onJumpIn={onJumpIn} />;
  }
}
