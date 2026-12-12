import { parseEvmAddress } from "../../model/address";
import { fetchCatalogItems, fetchShopItems, type EmoteAttributeFilters, type ShopSort } from "../api";
import { CATEGORIES, SUBCAT_MAP } from "./categories";
import type { FilterParams, FilterStatus } from "./urlFilters";

export type SortOption = { key: string; label: string; server: ShopSort };

export const SORTS: SortOption[] = [
  { key: "newest", label: "filterBar.sortNewest", server: "newest" },
  { key: "price-asc", label: "filterBar.sortCheapest", server: "cheapest" },
  { key: "price-desc", label: "filterBar.sortMostExpensive", server: "most_expensive" },
  { key: "name", label: "filterBar.sortName", server: "name" },
];

export const RELEVANCE_SORT: SortOption = { key: "relevance", label: "filterBar.sortRelevance", server: "relevance" };

export const DEALS_SORTS: SortOption[] = [{ key: "discount", label: "filterBar.sortBiggestDiscount", server: "discount" }, ...SORTS];

export type { FilterStatus } from "./urlFilters";
export const STATUSES: FilterStatus[] = ["all", "on_sale", "not_for_sale"];

export const ITEMS_PAGE_SIZE = 48;

export function itemsPageIndex(params: FilterParams): number {
  const value = params.get("page");
  if (value === null || !/^[1-9][0-9]*$/.test(value)) return 0;
  const index = Number(value) - 1;
  return Number.isSafeInteger(index * ITEMS_PAGE_SIZE) ? index : 0;
}

export function itemsPageRequest(key: readonly unknown[] | null, page: number) {
  const skip = page * ITEMS_PAGE_SIZE;
  return { key: key && skip ? [...key, skip] : key, skip };
}

export type ItemsGridScope = {
  contracts?: string[];
  /** Single items (`<contract>-<itemId>`) the page lists besides its contracts' items; only the listings feed takes them. */
  itemIds?: string[];
  hideNames?: boolean;
  lockStatus?: FilterStatus;
  /** Whether resales may show (market/access.tsx); off, the grid lists primary sales only, as the old shop. */
  marketplace?: boolean;
};

export const defaultStatusFor = (searching: boolean): FilterStatus => (searching ? "all" : "on_sale");
export const defaultSortFor = (searching: boolean, deals: boolean): string => (searching ? "relevance" : deals ? "discount" : "newest");

export function itemsQuery(searchParams: FilterParams): { rawQuery: string; q: string } {
  const rawQuery = (searchParams.get("q") ?? "").trim();
  return { rawQuery, q: rawQuery.toLowerCase() };
}

export function itemsFilterDefaults(q: string, dealsRequested: boolean) {
  return {
    category: "all",
    status: defaultStatusFor(!!q) as string,
    subCategory: null as string | null,
    rarities: [] as string[],
    bodyShape: "all",
    listingType: "all",
    priceMin: "",
    priceMax: "",
    smart: false,
    deals: false,
    creators: [] as string[],
    collection: "",
    ...EMOTE_FILTER_DEFAULTS,
    sort: defaultSortFor(!!q, dealsRequested),
  };
}

/** The emote attributes in a browse page's URL state (`emotePlayMode`, `emoteSound`, `emoteProps`). */
export const EMOTE_FILTER_DEFAULTS = { emotePlayMode: "all", emoteSound: false, emoteProps: false };
export type EmoteFilterState = typeof EMOTE_FILTER_DEFAULTS;

/** The emote attributes of a filter state, sent only while browsing emotes. */
export function emoteAttributes(category: string, state: EmoteFilterState): EmoteAttributeFilters {
  if (category !== "emote") return {};
  const emotePlayMode = state.emotePlayMode === "simple" || state.emotePlayMode === "loop" ? state.emotePlayMode : undefined;
  return { emotePlayMode, emoteHasSound: state.emoteSound || undefined, emoteHasGeometry: state.emoteProps || undefined };
}

export type ItemsFilterState = ReturnType<typeof itemsFilterDefaults>;

export const dealsRequestedIn = (searchParams: FilterParams, creatorSales: boolean): boolean => creatorSales && searchParams.get("deals") === "true";

export function itemsGrid(filterState: ItemsFilterState, q: string, creatorSales: boolean, { contracts, itemIds, hideNames = false, lockStatus, marketplace = false }: ItemsGridScope = {}) {
  const { subCategory, rarities, priceMin, priceMax, smart, sort } = filterState;
  const defaultStatus = defaultStatusFor(!!q);
  const bodyShape = ["male", "female", "unisex"].includes(filterState.bodyShape) ? filterState.bodyShape : "all";
  // Without the Marketplace there is no listing-type choice: a `?listingType=` in the URL selects nothing, and the
  // reads ask for primary sales only.
  const listingType = marketplace && (filterState.listingType === "primary" || filterState.listingType === "secondary") ? filterState.listingType : undefined;
  const deals = creatorSales && filterState.deals;
  const offered = CATEGORIES.map((c) => c.key).filter((key) => !(hideNames && key === "names"));
  const category = offered.includes(filterState.category) ? filterState.category : "all";
  const status: FilterStatus = lockStatus ?? (STATUSES.includes(filterState.status as FilterStatus) ? (filterState.status as FilterStatus) : defaultStatus);
  const selectsNothing = contracts !== undefined && contracts.length === 0 && !itemIds?.length;
  // A deal is a discount on a listing, so every deal is on sale: Deals reads the listings feed whatever Status says,
  // which matters while searching, where Status defaults to All (upstream's shop#575). The full catalogue cannot
  // filter by discount, so routing there dropped the filter. Deals with Not for Sale selects nothing.
  const dealsNotForSale = deals && status === "not_for_sale";
  const isUnified = status === "on_sale" || deals;
  const min = priceMin && !Number.isNaN(Number(priceMin)) ? Number(priceMin) : undefined;
  const max = priceMax && !Number.isNaN(Number(priceMax)) ? Number(priceMax) : undefined;
  const wearableCategories = subCategory ? SUBCAT_MAP[subCategory] : undefined;
  const wearableGenders = category !== "emote" && bodyShape !== "all" ? [bodyShape] : undefined;
  const sortOptions = [...(q ? [RELEVANCE_SORT] : []), ...(deals ? DEALS_SORTS : SORTS)];
  const sortOption = sortOptions.find((s) => s.key === sort) ?? sortOptions[0]!;
  const emote = emoteAttributes(category, filterState);
  // The creators and collection pickers; a page already scoped to its contracts (an event) offers neither.
  const creators = contracts ? [] : [...new Set(filterState.creators.map(parseEvmAddress).filter((a): a is NonNullable<typeof a> => !!a))];
  const collection = contracts ? null : parseEvmAddress(filterState.collection);
  const selectedContracts = contracts ?? (collection ? [collection] : undefined);

  const unifiedFilters = {
    category,
    rarities: rarities.length ? rarities : undefined,
    wearableCategories,
    wearableGenders,
    minPriceCredits: min,
    maxPriceCredits: max,
    search: q || undefined,
    sortBy: sortOption.server,
    isSmart: smart || undefined,
    onSale: true,
    discounted: deals || undefined,
    listingType: (marketplace ? listingType : "primary") as "primary" | "secondary" | undefined,
    contractAddresses: selectedContracts?.length ? selectedContracts : undefined,
    // The feed unions them with the contracts' items.
    itemIds: itemIds?.length ? itemIds : undefined,
    creators: creators.length ? creators : undefined,
    ...emote,
  };
  const catalogFilters = {
    category,
    rarities: rarities.length ? rarities : undefined,
    wearableCategories,
    wearableGenders,
    search: q || undefined,
    sortBy: sortOption.server,
    isWearableSmart: smart || undefined,
    isOnSale: status === "not_for_sale" ? false : undefined,
    // Nothing not for sale has a price, so the range applies to the other statuses only.
    minPriceCredits: status === "not_for_sale" ? undefined : min,
    maxPriceCredits: status === "not_for_sale" ? undefined : max,
    contractAddresses: selectedContracts?.length ? selectedContracts : undefined,
    creators: creators.length ? creators : undefined,
    ...emote,
  };
  // The rollout is part of each page's identity: a page read with creator sales off has its sales stripped (and a
  // catalogue page no overlay), so it must not be the answer once they are on, nor the other way round.
  const key = category === "names" || selectsNothing || dealsNotForSale ? null : isUnified ? ["shop-items", { ...unifiedFilters, creatorSales }] : ["catalog-items", { ...catalogFilters, creatorSales }];
  const fetchPage = (skip: number, opts: Parameters<typeof fetchShopItems>[1]) =>
    isUnified ? fetchShopItems({ ...unifiedFilters, first: ITEMS_PAGE_SIZE, skip }, opts) : fetchCatalogItems({ ...catalogFilters, first: ITEMS_PAGE_SIZE, skip }, opts);
  return { defaultStatus, deals, category, status, isUnified, min, max, bodyShape, listingType, wearableGenders, emote, creators, collection, sortOptions, sortOption, key, fetchPage };
}
