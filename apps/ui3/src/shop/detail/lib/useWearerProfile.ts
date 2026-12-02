// The profile a preview dresses: one cache entry per wearer, shared by the item page and the cart's fitting room, so a
// shopper's profile is fetched once. The key and freshness live only here, so every reader keeps hitting that entry.

import { fetchProfile } from "../../../data/catalyst/profile";
import { type QueryResult, useShopQuery } from "../../discovery/query";

export type WearerProfile = Awaited<ReturnType<typeof fetchProfile>>;

/** Reads `wearer`'s profile (a wallet address or a default profile name); nothing while `wearer` is null or `enabled` is false. */
export function useWearerProfile(wearer: string | null, enabled = true): QueryResult<WearerProfile> {
  return useShopQuery(wearer && enabled ? ["wearer-profile", wearer] : null, (signal) => fetchProfile(wearer!, { signal }), { staleMs: 5 * 60_000 });
}
