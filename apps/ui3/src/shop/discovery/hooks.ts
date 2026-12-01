// from: shop@94584a5c:app/src/hooks/useUrlFilters.ts, shop@2d3bf62:app/src/components/CreatorName/CreatorName.tsx, app/src/lib/avatarColor.ts (getDisplayName), app/src/hooks/useScrollTopOnChange.ts, app/src/hooks/useSaleActive.ts,
//       app/src/hooks/useProfile.ts, app/src/hooks/useSeo.ts, app/src/hooks/useCampaign.ts, app/src/hooks/useCampaignContracts.ts

import { useEffect, useMemo, useState, useSyncExternalStore } from "react";

import { applyShopDocumentMeta, type ShopSeoOptions } from "@web-core/shop-document";
import { fetchCommunityProfiles } from "@web-core/catalyst/memberProfiles";
import { shortAddress } from "@shop/model/address";
import { readMirrorFreshness, type IndexFreshness } from "@shop/discovery/freshness";
import { shopCampaignQuery, type Campaign } from "@web-core/shop-campaign";
import { isSaleActive, saleTimeLeft, type SaleInfo } from "@shop/discovery/lib/sale";
import { useShopQuery } from "@dcl/one-ui";
import { cachedProfile, rememberProfiles } from "./lib/profileCache";
import { shopClient } from "../api/host";

export function useSaleActive(sale: SaleInfo): boolean {
  const [now, setNow] = useState(() => Date.now());
  const left = saleTimeLeft(sale.saleEndsAt, now);
  useEffect(() => {
    if (!Number.isFinite(left) || left <= 0) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.min(left + 50, 2_147_000_000));
    return () => clearTimeout(timer);
  }, [left]);
  return isSaleActive(sale, now);
}

const noSubscription = () => () => {};

/**
 * False on the server and during hydration, true after: the profile cache lives in localStorage, which the server
 * cannot read, so reading it any earlier would render different markup on each side.
 */
export function useAfterHydration(): boolean {
  return useSyncExternalStore(noSubscription, () => true, () => false);
}

export type CreatorProfile = { name: string; picture: string | null; claimed: boolean | null };

export function useProfiles(addresses: Array<string | null | undefined>): Record<string, CreatorProfile> {
  const wanted = useMemo(() => [...new Set(addresses.filter((a): a is string => !!a && /^0x[0-9a-fA-F]{40}$/.test(a)).map((a) => a.toLowerCase()))].sort(), [addresses]);
  const { data } = useShopQuery(
    wanted.length ? ["profiles", ...wanted] : null,
    async (signal) => {
      const profiles = await fetchCommunityProfiles(wanted, { signal });
      rememberProfiles(wanted, profiles);
      return profiles;
    },
    { staleMs: 5 * 60_000 },
  );
  // Until this request answers, what this browser already knows: a known name paints at once on a reload.
  const hydrated = useAfterHydration();
  return useMemo(() => {
    if (data) return data;
    if (!hydrated) return {};
    const known: Record<string, CreatorProfile> = {};
    for (const address of wanted) {
      const profile = cachedProfile(address);
      if (profile) known[address] = profile;
    }
    return known;
  }, [data, wanted, hydrated]);
}

export function useProfile(address: string | null | undefined): CreatorProfile | null {
  const profiles = useProfiles(useMemo(() => [address], [address]));
  return address ? (profiles[address.toLowerCase()] ?? null) : null;
}

const PROFILE_BATCH_MS = 10;
let profileQueue: Map<string, Array<{ resolve: (p: CreatorProfile | null) => void; reject: (e: unknown) => void }>> = new Map();
let profileFlush: ReturnType<typeof setTimeout> | null = null;

function batchedProfile(address: string): Promise<CreatorProfile | null> {
  return new Promise((resolve, reject) => {
    const waiters = profileQueue.get(address) ?? [];
    waiters.push({ resolve, reject });
    profileQueue.set(address, waiters);
    profileFlush ??= setTimeout(() => {
      profileFlush = null;
      const batch = profileQueue;
      profileQueue = new Map();
      fetchCommunityProfiles([...batch.keys()]).then(
        (profiles) => {
          rememberProfiles([...batch.keys()], profiles);
          for (const [addr, ws] of batch) for (const w of ws) w.resolve(profiles[addr] ?? null);
        },
        (error) => {
          for (const ws of batch.values()) for (const w of ws) w.reject(error);
        },
      );
    }, PROFILE_BATCH_MS);
  });
}

const creatorAddress = (address: string | null | undefined) => (address && /^0x[0-9a-fA-F]{40}$/.test(address) ? address.toLowerCase() : null);

export function useCreatorProfile(address: string | null | undefined): { profile: CreatorProfile | null; loading: boolean } {
  const addr = creatorAddress(address);
  const { data, isLoading } = useShopQuery(addr ? ["creator-name", addr] : null, () => batchedProfile(addr!), { staleMs: 5 * 60_000 });
  // A profile this browser already resolved stands in while the request revalidates it: no skeleton, no
  // address flipping to a name.
  const hydrated = useAfterHydration();
  const known = data === undefined && hydrated ? cachedProfile(addr) : null;
  return { profile: data ?? known, loading: !!addr && isLoading && data === undefined && !known };
}

export function useCreatorName(address: string | null | undefined): string | undefined {
  const { profile, loading } = useCreatorProfile(address);
  const addr = creatorAddress(address);
  if (!address) return undefined;
  if (!addr) return address;
  if (loading) return undefined;
  const name = profile?.name?.trim();
  if (!name) return shortAddress(addr);
  return name.charAt(0).toUpperCase() + name.slice(1);
}

export function useSeo({ title, description, noindex, image }: ShopSeoOptions): void {
  useEffect(() => applyShopDocumentMeta({ title, description, noindex, image }), [title, description, noindex, image]);
}

export function useCampaign(): { campaign: Campaign | null; isPending: boolean; error: unknown } {
  const { data, isLoading, error } = useShopQuery(...shopCampaignQuery);
  return { campaign: data ?? null, isPending: isLoading, error };
}

export function useListingsFreshness(enabled = true): IndexFreshness | null {
  const { data } = useShopQuery(enabled ? ["trades-mirror"] : null, (signal) => shopClient().market.tradesMirror(undefined, { signal }).then(readMirrorFreshness, () => null), {
    staleMs: 60_000,
  });
  return data ?? null;
}
