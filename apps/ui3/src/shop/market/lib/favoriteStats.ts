// from: shop@94584a5c:app/src/lib/favorites.ts; marketplace@f3956826:webapp/src/modules/vendor/decentraland/favorites/api.ts,
//       webapp/src/modules/favorites/sagas.ts
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import type { ShopClient } from "@shop/api/shop";
import { readFavoriteStats, type FavoriteStats } from "@shop/market/lib/favorites";
import { shopClient } from "../../api/host";

const STATS_BATCH_MS = 10;
const STATS_BATCH_SIZE = 50;
type StatsWaiter = { resolve: (stats: FavoriteStats) => void; reject: (error: unknown) => void };
const statsPending = new Map<string, Map<string, StatsWaiter[]>>();
let statsFlush: ReturnType<typeof setTimeout> | null = null;
let statsClient: ShopClient | undefined;

/**
 * Upstream `fetchFavoriteStats`: how many accounts saved an item and whether `address` did. Asks made in
 * one short window leave as one `GET /v1/picks/stats` per 50 keys; a missing row means zero saves.
 */
export function fetchFavoriteStats(itemKey: string, address?: string | null, c?: ShopClient): Promise<FavoriteStats> {
  statsClient = c ?? statsClient;
  const group = address?.toLowerCase() ?? "";
  return new Promise<FavoriteStats>((resolve, reject) => {
    let keys = statsPending.get(group);
    if (!keys) {
      keys = new Map();
      statsPending.set(group, keys);
    }
    const waiters = keys.get(itemKey) ?? [];
    waiters.push({ resolve, reject });
    keys.set(itemKey, waiters);
    statsFlush ??= setTimeout(() => void flushFavoriteStats(), STATS_BATCH_MS);
  });
}

async function flushFavoriteStats(): Promise<void> {
  statsFlush = null;
  const groups = [...statsPending];
  statsPending.clear();
  const c = statsClient;
  statsClient = undefined;
  await Promise.all(
    groups.flatMap(([address, keys]) => {
      const all = [...keys.keys()];
      const chunks: string[][] = [];
      for (let i = 0; i < all.length; i += STATS_BATCH_SIZE) chunks.push(all.slice(i, i + STATS_BATCH_SIZE));
      return chunks.map(async (chunk) => {
        try {
          const byId = await readFavoriteStats(c ?? shopClient(), chunk, address);
          for (const key of chunk) keys.get(key)?.forEach((w) => w.resolve(byId.get(key) ?? { count: 0, pickedByUser: false }));
        } catch (error) {
          for (const key of chunk) keys.get(key)?.forEach((w) => w.reject(error));
        }
      });
    }),
  );
}
