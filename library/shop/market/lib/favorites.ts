// from: shop@94584a5c:app/src/lib/favorites.ts; marketplace@f3956826:webapp/src/modules/vendor/decentraland/favorites/api.ts,
//       webapp/src/modules/favorites/sagas.ts
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.
//
// Favorites ("picks") and the lists they live in, over /shop-api/v1/{lists,picks}. The default list is
// one well-known row shared by every account, with picks scoped per user server-side; the Marketplace's
// own lists are private or shared. Privacy is enforced twice: the server answers a private list only to
// its owner or a grantee, and the UI renders a list's name, description and picks only when
// `canViewList` says so, whatever the server returned (a private list is never rendered to another
// account). Picks are keyed by the marketplace item id `<contract>-<itemId>`, never a trade id.

import type { FavoriteList } from "@catalyst-api/market/FavoriteList";
import type { ListPickItem } from "@catalyst-api/market/ListPickItem";
import { isShopApiError } from "../../api/client";
import { type ShopClient } from "../../api/shop";
import { sameAddress } from "../../model/address";

/** The global default "Favorites" list (seeded in the marketplace-server DB; same id everywhere). */
export const DEFAULT_LIST_ID = "70ab6873-4a03-4eb2-b331-4b8be0e0b8af";

export type { FavoriteList, ListPickItem };

type Envelope<T> = { ok: boolean; message?: string; data: T };
type Page<T> = { results: T[]; total: number; page?: number; pages?: number; limit?: number };

function unwrap<T>(body: unknown, what: string): T {
  const b = body as Envelope<T> | null;
  if (!b || typeof b !== "object" || !("ok" in b)) return body as T;
  if (!b.ok) throw new Error(`${what}: ${b.message ?? "not ok"}`);
  return b.data;
}

/** Upstream `favoriteKey`: the favorites key of an item, or null when it has none (a token-only row). */
export function favoriteKey(item: { contractAddress?: string | null; itemId?: string | null }): string | null {
  if (!item.contractAddress || !item.itemId) return null;
  return `${item.contractAddress.toLowerCase()}-${item.itemId}`;
}

const PAGE_SIZE = 100;

/** Upstream `fetchFavoriteIds`: every favorited item id of the signed-in account's default list, newest first. */
export async function fetchFavoriteIds(client: ShopClient, listId = DEFAULT_LIST_ID): Promise<string[]> {
  const ids: string[] = [];
  for (let offset = 0; ; offset += PAGE_SIZE) {
    const page = unwrap<Page<ListPickItem>>(await client.lists.picks(listId, { limit: PAGE_SIZE, offset }), "fetchFavoriteIds");
    ids.push(...page.results.map((r) => r.itemId));
    if (ids.length >= page.total || page.results.length === 0) return ids;
  }
}

/** Upstream `setFavorite`: pick or unpick an item on the default list. */
export async function setFavorite(client: ShopClient, itemKey: string, faved: boolean): Promise<void> {
  await bulkPick(client, itemKey, faved ? [DEFAULT_LIST_ID] : [], faved ? [] : [DEFAULT_LIST_ID]);
}

/** marketplace BULK_PICK: pick into some lists and unpick from others in one request. */
export async function bulkPick(client: ShopClient, itemKey: string, pickedFor: string[], unpickedFrom: string[]): Promise<{ pickedByUser: boolean }> {
  const body = {
    pickedFor: pickedFor.length > 0 ? pickedFor : undefined,
    unpickedFrom: unpickedFrom.length > 0 ? unpickedFrom : undefined,
  };
  return unwrap(await client.lists.pickUnpick(itemKey, body), "bulkPick");
}

export type FavoriteStats = { count: number; pickedByUser: boolean };

export async function readFavoriteStats(client: ShopClient, itemIds: string[], address: string): Promise<Map<string, FavoriteStats>> {
  const query: Record<string, string | string[]> = { itemId: itemIds };
  if (address) query.checkingUserAddress = address;
  const rows = unwrap<{ itemId: string; count: number; pickedByUser?: boolean }[]>(await client.lists.picksStats(query), "fetchFavoriteStats");
  return new Map(rows.map((r) => [r.itemId, { count: r.count, pickedByUser: !!r.pickedByUser }]));
}

export type ListsSortBy = "name" | "createdAt" | "updatedAt";

/** marketplace FETCH_LISTS: the signer's lists (the default list first), optionally marking `itemId`'s membership. */
export async function fetchLists(
  client: ShopClient,
  opts: { first?: number; skip?: number; sortBy?: ListsSortBy; sortDirection?: "asc" | "desc"; itemId?: string } = {},
): Promise<{ results: FavoriteList[]; total: number }> {
  const page = unwrap<Page<FavoriteList>>(
    await client.lists.lists({ limit: opts.first, offset: opts.skip, sortBy: opts.sortBy, sortDirection: opts.sortDirection, itemId: opts.itemId }),
    "fetchLists",
  );
  return { results: page.results, total: page.total };
}

export class ListNotAvailableError extends Error {
  override name = "ListNotAvailableError";
  constructor(readonly listId: string) {
    super("This list is private or does not exist.");
  }
}

/**
 * Whether `viewer` may see `list`: a public list is anyone's to read; a private one only its owner's or a
 * grantee's (the server marks the grant with `permission`). The default list is only ever the viewer's own.
 */
export function canViewList(list: Pick<FavoriteList, "isPrivate" | "userAddress" | "permission" | "isDefaultList">, viewer: string | null): boolean {
  if (list.isDefaultList) return !!viewer;
  if (!list.isPrivate) return true;
  if (!viewer) return false;
  return sameAddress(list.userAddress, viewer) || list.permission === "view" || list.permission === "edit";
}

export function canEditList(list: Pick<FavoriteList, "userAddress" | "permission" | "isDefaultList">, viewer: string | null): boolean {
  if (!viewer || list.isDefaultList) return false;
  return sameAddress(list.userAddress, viewer) || list.permission === "edit";
}

/**
 * marketplace GET_LIST: one list, for `viewer`. A private list the viewer cannot see, a 401/403 or a 404 all
 * surface as ListNotAvailableError, the same answer, so a probe cannot tell a private list from none.
 */
export async function getList(client: ShopClient, listId: string, viewer: string | null): Promise<FavoriteList> {
  let list: FavoriteList;
  try {
    list = unwrap<FavoriteList>(await client.lists.list(listId), "getList");
  } catch (e) {
    if (isShopApiError(e) && (e.status === 404 || e.status === 405 || e.status === 501) && viewer) {
      const own = await ownList(client, listId, viewer);
      if (own) return own;
    }
    if (isShopApiError(e) && (e.status === 401 || e.status === 403 || e.status === 404)) throw new ListNotAvailableError(listId);
    throw e;
  }
  if (!list || !canViewList(list, viewer)) throw new ListNotAvailableError(listId);
  return list;
}

/**
 * The signer's own list by id, from the signed `GET /v1/lists` (scoped to its signer). A node without the
 * single-list route (v2 today) still shows its owner their list this way; nobody else's list can surface.
 */
async function ownList(client: ShopClient, listId: string, viewer: string): Promise<FavoriteList | null> {
  try {
    const { results } = await fetchLists(client, { first: 100 });
    return results.find((l) => l.id === listId && !l.isDefaultList && sameAddress(l.userAddress, viewer)) ?? null;
  } catch {
    return null;
  }
}

/** A list's picks, fetched only after the list itself was authorized for the viewer. */
export async function fetchListPicks(
  client: ShopClient,
  list: FavoriteList,
  viewer: string | null,
  opts: { first?: number; skip?: number } = {},
): Promise<{ results: ListPickItem[]; total: number }> {
  if (!canViewList(list, viewer)) throw new ListNotAvailableError(list.id);
  const page = unwrap<Page<ListPickItem>>(await client.lists.picks(list.id, { limit: opts.first, offset: opts.skip }), "fetchListPicks");
  return { results: page.results, total: page.total };
}

export type ListDraft = { name: string; description?: string; isPrivate: boolean };

export const LIST_NAME_MAX = 32;
export const LIST_DESCRIPTION_MAX = 100;

/** The form's refusals before anything is sent (the marketplace's CreateOrEditListModal limits). */
export function validateListDraft(draft: ListDraft): "nameRequired" | "nameTooLong" | "descriptionTooLong" | null {
  const name = draft.name.trim();
  if (!name) return "nameRequired";
  if (name.length > LIST_NAME_MAX) return "nameTooLong";
  if ((draft.description ?? "").length > LIST_DESCRIPTION_MAX) return "descriptionTooLong";
  return null;
}

/** marketplace CREATE_LIST: the wire field is `private`. */
export async function createList(client: ShopClient, draft: ListDraft): Promise<FavoriteList> {
  return unwrap(await client.lists.create({ name: draft.name.trim(), private: draft.isPrivate, description: draft.description }), "createList");
}

/** marketplace UPDATE_LIST: name, description, private/shared. */
export async function updateList(client: ShopClient, listId: string, draft: Partial<ListDraft>): Promise<FavoriteList> {
  return unwrap(
    await client.lists.update(listId, { name: draft.name?.trim(), private: draft.isPrivate, description: draft.description }),
    "updateList",
  );
}

/** marketplace DELETE_LIST (after DELETE_LIST_START's confirmation). The default list cannot be deleted. */
export async function deleteList(client: ShopClient, listId: string): Promise<void> {
  if (listId === DEFAULT_LIST_ID) throw new Error("The default list cannot be deleted.");
  unwrap(await client.lists.remove(listId), "deleteList");
}

/** Who saved an item (public: the service lists the addresses). */
export async function fetchWhoPicked(client: ShopClient, itemKey: string, opts: { first?: number; skip?: number } = {}): Promise<{ addresses: string[]; total: number }> {
  const page = unwrap<Page<{ userAddress: string }>>(await client.lists.itemPicks(itemKey, { limit: opts.first, offset: opts.skip }), "fetchWhoPicked");
  return { addresses: page.results.map((p) => p.userAddress), total: page.total };
}

/** The shareable link of a list (only meaningful for a public one). */
export function listPath(listId: string): string {
  return `/shop/my-favorites/${encodeURIComponent(listId)}`;
}
