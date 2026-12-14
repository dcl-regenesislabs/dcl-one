// The names the results bar's chips show for creators and a collection in the URL.
import { shortAddress } from "@shop/model/address";
import { fetchCollection } from "@shop/discovery/api";
import { useProfiles } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { useShopQuery } from "@dcl/one-ui";
import { shopReads } from "@/data/lib/shop/reads";

/** Picked creators' names, falling back to the short address while (or if) a profile has none. */
export function useCreatorNames(addresses: string[]): Record<string, string> {
  const profiles = useProfiles(addresses);
  return Object.fromEntries(addresses.map((a) => [a, profiles[a.toLowerCase()]?.name || shortAddress(a)]));
}

/** The picked collection's name (the collection page's cache entry), the short address until it loads. */
export function useCollectionName(contractAddress: string | null): string | null {
  const meta = useShopQuery(contractAddress ? ["collection-meta", contractAddress] : null, (signal) => fetchCollection(contractAddress!, shopReads(signal)), { staleMs: 5 * 60_000 });
  if (!contractAddress) return null;
  return meta.data?.name || shortAddress(contractAddress);
}
