import { data as withInit, redirect, type RouterContextProvider } from "react-router";

import { pageLoaderWith } from "@/core/lib/telemetry/page-loader";
import { playUrl } from "@/data/lib/catalyst/bases";
import { CatalystError } from "@/data/lib/catalyst/client";
import { fetchDestinations } from "@/data/lib/catalyst/places/destinations";
import type { Place } from "@/data/lib/catalyst/places/index";
import { isMobileRequest, loadLivePlayers } from "@/data/lib/catalyst/places/live-players.server";
import { loadPlaceTravel, loadWorldScenes } from "@/data/lib/catalyst/places/world-scenes";

// Only the destinations feed carries the current event. A missing decoration must not block travel.
async function withLiveEvent(place: Place, signal: AbortSignal): Promise<Place> {
  try {
    const { data } = await fetchDestinations({ ids: place.id, limit: 1 }, { signal: AbortSignal.any([signal, AbortSignal.timeout(3000)]) });
    const event = data.find((row) => row.id === place.id && row.live);
    if (event) return { ...place, live: true, live_event_name: event.live_event_name };
  } catch {
    signal.throwIfAborted();
  }
  return { ...place, live: false, live_event_name: null };
}

/**
 * The scene page's data for the place `find` reads: travel, players in it now and, for a world, its scenes.
 * `path` is the page's own path; with `id`, a place the API resolves to another id redirects to that id's page.
 */
export async function loadPlaceDetail(request: Request, context: Readonly<RouterContextProvider>, find: (signal: AbortSignal) => Promise<Place | null>, { path, id }: { path: string; id?: string }) {
  const { sid, wrap, data } = await pageLoaderWith(request, context, { variant: "base" }, async () => {
    try {
      return { place: await find(request.signal), unavailable: false };
    } catch (err) {
      return { place: null, unavailable: !(err instanceof CatalystError && err.status === 404) };
    }
  });
  const { place, unavailable } = data;
  const url = new URL(request.url);

  // A derive-era parcel id (the places API resolves it to the row serving that parcel today)
  // gets one canonical URL, so crawlers and bookmarks stop carrying the retired id forward.
  if (id !== undefined && place && place.id !== id) {
    return redirect(`/places/${encodeURIComponent(place.id)}${url.search}`, 301);
  }

  const retryTravel = url.searchParams.get("retry_travel");
  const refreshRealm = retryTravel === "1" || retryTravel === "load";
  const resolvedTravel = place ? await loadPlaceTravel(place, { signal: request.signal, refreshRealm }) : null;
  if (retryTravel === "1") {
    url.searchParams.delete("retry_travel");
    url.searchParams.delete("_routes");
    url.searchParams.delete("_data");
    return redirect(`${path}${url.search}`, 303);
  }
  const travel = resolvedTravel ?? (place ? { playBase: playUrl(), launchError: "Travel is temporarily unavailable. Please retry." } : null);
  const [detail, livePlayers] = await Promise.all([
    place ? withLiveEvent(place, request.signal) : null,
    place ? loadLivePlayers(place, { signal: request.signal }) : 0,
  ]);
  const scenes = place?.world && place.world_name ? await loadWorldScenes(place.world_name, { signal: request.signal }) ?? [] : [];
  const response = wrap(
    { place: detail, sid, unavailable, travel, livePlayers, scenes, mobile: isMobileRequest(request) },
    { status: place ? 200 : unavailable ? 503 : 404 },
  );
  // The layout (live view or the phone's Jump in card) follows the User-Agent: a shared cache keys on it.
  const headers = new Headers(response.init?.headers);
  headers.append("Vary", "User-Agent");
  return withInit(response.data, { ...response.init, headers });
}
