import { type InfiniteData, type QueryClient, type QueryKey, isCancelledError, skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import type { PlaceDetailProps } from "@dcl/one-ui";
import { openSignIn } from "../components/auth/signin-store";
import type { PlaceViewer } from "@web-core/place-view";
import type { AuthIdentity } from "@/data/lib/auth/types";
import { placesKeys, PLACES_STALE_MS } from "@/data/lib/catalyst/places/discover";
import type { DestinationPage } from "@/data/lib/catalyst/places/destinations";
import { loadPlaceRating, loadPlaceViewer, savePlaceFavorite, savePlaceLike } from "@/data/lib/catalyst/places/interactions";
import { profileKeys } from "@/data/lib/profile/queries";

async function refreshApproval(client: QueryClient, id: string, account: string) {
  const lists = [placesKeys.live(), placesKeys.mine(account), placesKeys.favourites(account)];
  const catalogueKeys = [placesKeys.browseFeed, ...lists];
  if (!catalogueKeys.some((key) => client.getQueryCache().findAll({ queryKey: key }).some((entry) => entry.state.data !== undefined))) return;
  const queryKey = ["places", "approval", id];
  // The write returns raw counts. Only the catalogue knows the rate for qualifying votes.
  await client.cancelQueries({ queryKey, exact: true });
  let rate: number | null;
  try {
    rate = await client.fetchQuery({ queryKey, queryFn: ({ signal }) => loadPlaceRating(id, signal), staleTime: 0, retry: false });
  } catch (error) {
    if (isCancelledError(error)) return;
    // Keep the last known rate until the catalogue next refreshes after a failed read.
    for (const key of catalogueKeys) void client.invalidateQueries({ queryKey: key, refetchType: "none" });
    return;
  }
  function update(page: DestinationPage): DestinationPage {
    if (!page.data.some((row) => row.id === id && row.like_rate !== rate)) return page;
    return { ...page, data: page.data.map((row) => row.id === id ? { ...row, like_rate: rate } : row) };
  }
  function updateCache(key: QueryKey, data: DestinationPage | InfiniteData<DestinationPage>) {
    const state = client.getQueryState(key);
    client.setQueryData(key, data, { updatedAt: state?.dataUpdatedAt });
    if (state?.isInvalidated) void client.invalidateQueries({ queryKey: key, exact: true, refetchType: "none" });
  }
  for (const [key, feed] of client.getQueriesData<InfiniteData<DestinationPage>>({ queryKey: placesKeys.browseFeed })) {
    if (!feed) continue;
    const pages = feed.pages.map(update);
    if (pages.some((page, index) => page !== feed.pages[index])) {
      updateCache(key, { ...feed, pages });
    }
  }
  for (const key of lists) {
    const page = client.getQueryData<DestinationPage>(key);
    if (!page) continue;
    const next = update(page);
    if (next !== page) updateCache(key, next);
  }
}

export function usePlaceViewer(identity: AuthIdentity | null, id: string | undefined, reached = true) {
  const client = useQueryClient();
  const key = placesKeys.viewer(identity?.signer, id ?? "");
  const query = useQuery({
    queryKey: key,
    queryFn: identity && id ? ({ signal }) => loadPlaceViewer(identity, id, signal) : skipToken,
    enabled: Boolean(identity && id && reached),
    staleTime: PLACES_STALE_MS,
  });
  async function write(change: { liked: boolean | null } | { favorite: boolean }) {
    if (!identity || !id) throw new Error("Sign in to update this place.");
    const account = identity.signer;
    if ("liked" in change) {
      await savePlaceLike(identity, id, change.liked);
      void refreshApproval(client, id, account);
    } else {
      await savePlaceFavorite(identity, id, change.favorite);
      void client.invalidateQueries({ queryKey: placesKeys.favourites(account) });
      void client.invalidateQueries({ queryKey: profileKeys.myFavoritePlaces(account) });
    }
    // A detail-page action can finish while a stale viewer read is still in flight.
    await client.cancelQueries({ queryKey: key, exact: true });
    const known = client.getQueryData<PlaceViewer>(key);
    if (known) client.setQueryData(key, { ...known, ...change });
    else void client.invalidateQueries({ queryKey: key, exact: true });
  }
  return { query, write };
}

function signInFirst(): Promise<never> {
  openSignIn();
  return Promise.reject(new Error("Sign in to rate or save places."));
}

/** Both Places detail entries read and write for the currently connected account. */
export function usePlaceDetailViewer(signer: AuthIdentity | null, id: string | undefined): Pick<PlaceDetailProps, "account" | "viewer" | "viewerLoading" | "onViewerRetry" | "onLike" | "onFavorite"> {
  const { query, write } = usePlaceViewer(signer, id);
  return {
    viewer: query.data ?? null,
    viewerLoading: query.isFetching,
    onViewerRetry: query.isError && !query.isFetching ? () => void query.refetch() : undefined,
    account: signer?.signer ?? null,
    onLike: (_, liked) => signer ? write({ liked }) : signInFirst(),
    onFavorite: (_, favorite) => signer ? write({ favorite }) : signInFirst(),
  };
}
