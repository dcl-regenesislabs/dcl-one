// from: shop@94584a5c:app/src/hooks/{useStore,useCreatorSales,useImportable}.ts,
//       shop@053885fd:app/src/hooks/useStoreStats.ts, app/src/pages/MyStore.tsx (useSalesPage, the owners, royalties
//       and rates reads)
// The seller pages' reads, as react-query hooks over the seller libraries. Builder reads are signed with
// the session's own identity (the host's), never another account's.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useMemo } from "react";

import { type ShopSigner } from "@shop/api/signer";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { fetchFavoriteStats } from "../market/lib/favoriteStats";
import { fetchPublishableItems } from "@shop/market/publishableInventory";
import { builderInventoryReads } from "./lib/builder";
import { fetchCollectionSaleState, type CollectionSaleState, type PublishableItem } from "@shop/market/collections";
import { fetchCreatorSales } from "./lib/coupons";
import { fetchImportable } from "./lib/import";
import { countSales, fetchSalesPage, fetchSalesSummary, fetchSellerSales, weiOf, type SaleRow } from "@shop/market/sales";
import { fetchManaUsdRates, type RateBook } from "@shop/market/manaUsd";
import { fetchRoyalties, fetchTopOwners, TopOwnersUnavailableError, type TopOwnersSort } from "@shop/market/storeAudience";
import { comparisonRange, resolveRange, type CompareMode, type ResolvedRange } from "@shop/market/storeRange";
import type { ColumnSort } from "@shop/market/tableSort";
import { toSaleableCollections } from "@shop/market/saleableCollections";
import { collectorsOf, daysSinceLastSale, deltaOf, deltaOfWei, topBuyers } from "@shop/market/storeMetrics";
import { buildStoreStats, type StoreStats } from "@shop/market/storeStats";
import { fetchPublicCatalogue, withMissingCollections } from "@shop/market/storeCatalogue";
import { fetchStore } from "./lib/store";
import { identitySigner } from "@web-core/auth/shopRequest";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";

/** The Shop signer for the signed-in account's own identity; null when signed out or expired. */
export function useSellerSigner(): ShopSigner | null {
  const { host } = useShopWallet();
  return useMemo(() => identitySigner(host?.identity ?? null), [host?.identity]);
}

export function useStore(address?: string | null) {
  return useQuery({ queryKey: ["store", address?.toLowerCase()], enabled: !!address, staleTime: 5 * 60_000, queryFn: () => fetchStore(address!) });
}

export function useCreatorSales(address: string | null | undefined, enabled = true) {
  return useQuery({
    queryKey: ["creator-sales", address?.toLowerCase()],
    queryFn: () => fetchCreatorSales(address!),
    enabled: !!address && enabled,
    staleTime: 30_000,
    refetchInterval: 60_000,
    retry: false,
  });
}

export function useImportable(address: string | null | undefined) {
  return useQuery({ queryKey: ["importable", address], queryFn: () => fetchImportable(address!), enabled: !!address, staleTime: 5 * 60_000, retry: false });
}

export type StorePeriod = "7d" | "30d" | "all";
const EMPTY_SAVES = new Map<string, number>();
const PUBLIC_CATALOGUE_TIMEOUT_MS = 6_000;
const EMPTY_ROWS: SaleRow[] = [];

/** A plain period as the range the reads take, pinned to today's day boundaries. */
export function periodRange(period: StorePeriod, now = Date.now()): ResolvedRange {
  return resolveRange({ key: period }, now);
}

/**
 * Upstream `useStoreStats`: the reads the store dashboard runs over a period, composed into one figure set, and
 * the same figures one period earlier so every one of them can say which way it is going.
 */
export function useStoreStats(address: string | null, range: ResolvedRange) {
  const signer = useSellerSigner();
  const { days, from, to: now } = range;
  const period = [from ?? null, now];

  const sales = useQuery({ queryKey: ["store-sales", address, ...period], enabled: !!address, queryFn: () => fetchSellerSales({ seller: address!, from, to: now }, {}, shopClient()) });
  const summary = useQuery({ queryKey: ["store-summary", address, ...period], enabled: !!address, retry: false, queryFn: () => fetchSalesSummary({ seller: address!, from, to: now }, shopClient()) });
  // Skipped for all time, which has nothing before it to compare against.
  const before = comparisonRange(range, "previous");
  const previous = useQuery({
    queryKey: ["store-summary-previous", address, ...period],
    enabled: !!address && before != null,
    retry: false,
    queryFn: () => fetchSalesSummary({ seller: address!, from: before!.from, to: before!.to }, shopClient()),
  });
  const mints = useQuery({ queryKey: ["store-mints", address, ...period], enabled: !!address, queryFn: () => countSales({ seller: address!, from, to: now, type: "mint" }, shopClient()) });
  const builderCatalogue = useQuery({
    queryKey: ["store-catalogue", address],
    enabled: !!address && !!signer,
    queryFn: () => fetchPublishableItems(address!, builderInventoryReads({ signer: signer!, includeSoldOut: true })),
  });
  // Fail-soft and bounded: the Builder's catalogue is enough to run the page, this only fills the collections it
  // missed, so a slow or failing feed must not hold the page or replace it with an error.
  const publicCatalogue = useQuery({
    queryKey: ["store-public-catalogue", address],
    enabled: !!address && !!signer,
    retry: false,
    // The deadline cancels the read itself, not only the wait for it: a late page must not start the next one.
    queryFn: async ({ signal }) => {
      const deadline = new AbortController();
      const timer = setTimeout(() => deadline.abort(), PUBLIC_CATALOGUE_TIMEOUT_MS);
      const stop = () => deadline.abort();
      signal.addEventListener("abort", stop);
      try {
        return await fetchPublicCatalogue(address!, shopClient(), deadline.signal);
      } catch {
        // A failure anywhere cancels what is still in flight before the timer goes.
        deadline.abort();
        return [] as PublishableItem[];
      } finally {
        clearTimeout(timer);
        signal.removeEventListener("abort", stop);
      }
    },
  });
  const catalogue = useMemo(() => {
    if (!builderCatalogue.data || publicCatalogue.isPending) return { data: undefined };
    return { data: withMissingCollections(builderCatalogue.data, publicCatalogue.data ?? []) };
  }, [builderCatalogue.data, publicCatalogue.isPending, publicCatalogue.data]);
  const addresses = useMemo(() => [...new Set((catalogue.data ?? []).map((item) => item.contractAddress))], [catalogue.data]);
  const saleState = useQuery({
    queryKey: ["store-sale-state", address, addresses],
    enabled: addresses.length > 0,
    queryFn: async () => {
      const settled = await Promise.allSettled(addresses.map((ca) => fetchCollectionSaleState(ca, shopClient())));
      const states: Record<string, CollectionSaleState> = {};
      const unreadable = new Set<string>();
      settled.forEach((result, i) => {
        const ca = addresses[i]!;
        if (result.status === "rejected") {
          unreadable.add(ca.toLowerCase());
          return;
        }
        for (const [itemId, state] of Object.entries(result.value)) states[`${ca}-${itemId}`] = state;
      });
      return { states, unreadable };
    },
  });
  const saves = useQuery({
    queryKey: ["store-saves", addresses, (catalogue.data ?? []).length],
    enabled: (catalogue.data ?? []).length > 0,
    queryFn: async () => {
      const keys = (catalogue.data ?? []).map((item) => `${item.contractAddress.toLowerCase()}-${item.blockchainItemId}`);
      const settled = await Promise.allSettled(keys.map(async (key) => [key, (await fetchFavoriteStats(key)).count] as const));
      const counts = new Map<string, number>();
      for (const outcome of settled) if (outcome.status === "fulfilled") counts.set(outcome.value[0], outcome.value[1]);
      return counts;
    },
  });

  const stats = useMemo<StoreStats | null>(() => {
    if (!catalogue.data) return null;
    return buildStoreStats({
      rows: sales.data?.rows ?? [],
      total: sales.data?.total ?? 0,
      truncated: !!sales.data?.truncated,
      mints: mints.data ?? 0,
      summary: summary.data ?? null,
      catalogue: catalogue.data,
      saleState: saleState.data?.states ?? {},
      unreadable: saleState.data?.unreadable,
      days,
      now,
    });
  }, [catalogue.data, sales.data, mints.data, summary.data, saleState.data, days, now]);

  // Only the Builder's collections: one it did not return has none of the Builder state a discount needs.
  const saleable = useMemo(() => toSaleableCollections(builderCatalogue.data ?? [], saleState.data?.states), [builderCatalogue.data, saleState.data]);

  const trend = useMemo(() => {
    const rows = sales.data?.rows ?? [];
    const against = previous.data;
    return {
      collectors: collectorsOf(rows),
      buyers: topBuyers(rows),
      quietDays: daysSinceLastSale(rows, now),
      sold: against && summary.data ? deltaOf(summary.data.total, against.total) : null,
      earnings: against && summary.data ? deltaOfWei(weiOf(summary.data.earnedWei), weiOf(against.earnedWei)) : null,
      royalties: against && summary.data ? deltaOf(summary.data.royalties.resales, against.royalties.resales) : null,
    };
  }, [sales.data, summary.data, previous.data, now]);

  return {
    stats,
    trend,
    saves: saves.data ?? EMPTY_SAVES,
    /** The period's own sales rows, for the chart: the same read the tables are built from. */
    sales: { rows: sales.data?.rows ?? EMPTY_ROWS, truncated: !!sales.data?.truncated, isFetching: sales.isFetching },
    /** The previous window's earnings in dollars, for the delta when the page is written in dollars. */
    previousEarnedUsd: previous.data?.earnedUsd != null ? Number(previous.data.earnedUsd) : null,
    saleable,
    catalogue: catalogue.data ?? null,
    /** The Builder's own items: the only ones with an established write target (issue, list, reward). */
    builderCatalogue: builderCatalogue.data ?? null,
    saleState: saleState.data?.states ?? {},
    needsSigner: !signer,
    // The summary counts, so the page does not declare itself ready on the row-derived fallback and then rewrite
    // every headline figure a beat later; its error does not, since the rows still make a working page.
    isLoading: builderCatalogue.isLoading || (!!builderCatalogue.data && publicCatalogue.isPending) || sales.isLoading || summary.isLoading,
    error: builderCatalogue.error ?? sales.error ?? null,
    refetch: () => {
      void builderCatalogue.refetch();
      void publicCatalogue.refetch();
      void sales.refetch();
      void summary.refetch();
      void saleState.refetch();
    },
  };
}

/**
 * Keeps the previous page on screen while the next one of the same list loads, so a paged table does not blink
 * empty. A list for another account or period starts empty instead: its old rows would sit under the new period.
 * The first `listKeyLength` entries of a query key name the list; the rest only the page.
 */
function samePagedList<T>(listKeyLength: number) {
  return (previous: T | undefined, previousQuery: { queryKey: readonly unknown[] } | undefined, queryKey: readonly unknown[]): T | undefined =>
    previousQuery && previousQuery.queryKey.slice(0, listKeyLength).every((part, i) => part === queryKey[i]) ? previous : undefined;
}

/** One page of the seller's sales over a period, how many pages there are, and whether the read is still out or failed. */
export function useStoreSalesPage(address: string | null, range: ResolvedRange, page: number, perPage: number) {
  const queryKey = ["store-sales-page", address, range.from ?? null, range.to, perPage, page] as const;
  const keep = samePagedList<Awaited<ReturnType<typeof fetchSalesPage>>>(5);
  const query = useQuery({
    queryKey,
    enabled: !!address,
    placeholderData: (previous, previousQuery) => keep(previous, previousQuery, queryKey),
    queryFn: () => fetchSalesPage({ seller: address!, from: range.from, to: range.to }, { first: perPage, skip: page * perPage }, shopClient()),
  });
  const total = query.data?.total ?? 0;
  return {
    rows: query.data?.rows ?? EMPTY_ROWS,
    total,
    pages: Math.ceil(total / perPage),
    isPending: query.isPending,
    isError: query.isError,
    refetch: () => void query.refetch(),
  };
}

/** The sales of the window the chart compares the period against; null while there is none. */
export function useStoreComparison(address: string | null, range: ResolvedRange, mode: CompareMode, enabled = true) {
  const against = comparisonRange(range, mode);
  const query = useQuery({
    queryKey: ["store-sales-compare", address, against?.from ?? null, against?.to ?? null],
    enabled: enabled && !!address && !!against,
    queryFn: () => fetchSellerSales({ seller: address!, from: against!.from, to: against!.to }, {}, shopClient()),
  });
  return query.data ? { rows: query.data.rows, truncated: query.data.truncated, isFetching: query.isFetching } : null;
}

const EMPTY_RATES: RateBook = new Map();

/**
 * The daily closes behind every dollar figure, read only once the creator asks for dollars, and wide enough for the
 * chart's year-over-year line; the server has nothing before the feed started in July 2021.
 */
export function useManaUsdRates(range: ResolvedRange, enabled: boolean) {
  const from = (range.from ?? Date.parse("2021-07-08T00:00:00Z")) - Math.max(400, (range.days ?? 0) + 31) * 86_400_000;
  const query = useQuery({
    queryKey: ["mana-usd-rates", from, range.to],
    enabled,
    staleTime: 60 * 60_000,
    queryFn: () => fetchManaUsdRates(from, range.to, shopClient()),
  });
  return { book: query.data ?? EMPTY_RATES, isFetching: query.isFetching, isError: query.isError };
}

/** Who holds the store's items now, ranked and paged on the server; the list can run to thousands. */
export function useTopOwners(address: string | null, sort: ColumnSort<TopOwnersSort>, page: number, perPage: number, enabled = true) {
  return useQuery({
    queryKey: ["store-top-owners", address, sort.key, sort.dir, page, perPage],
    enabled: enabled && !!address,
    // Holders change slowly, and the server caches them for ten minutes anyway.
    staleTime: 5 * 60_000,
    placeholderData: keepPreviousData,
    retry: (count, error) => !(error instanceof TopOwnersUnavailableError) && count < 1,
    queryFn: () => fetchTopOwners(address!, { sortBy: sort.key, orderDirection: sort.dir, first: perPage, skip: page * perPage }, shopClient()),
  });
}

/** Each resale of the creator's items in the period and the royalty it paid, read only once the list is opened. */
export function useStoreRoyalties(address: string | null, range: ResolvedRange, page: number, perPage: number, enabled: boolean) {
  const queryKey = ["store-royalties", address, range.from ?? null, range.to, perPage, page] as const;
  const keep = samePagedList<Awaited<ReturnType<typeof fetchRoyalties>>>(5);
  return useQuery({
    queryKey,
    enabled: enabled && !!address,
    placeholderData: (previous, previousQuery) => keep(previous, previousQuery, queryKey),
    queryFn: () => fetchRoyalties({ creator: address!, from: range.from, to: range.to, first: perPage, skip: page * perPage }, shopClient()),
  });
}
