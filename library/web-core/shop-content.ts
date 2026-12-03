import { catalystBase } from "./catalyst/client";

/** The document can select a content peer per network. Unknown networks use the current node. */
export function shopPeers(): { byNetwork: Partial<Record<string, string>>; base: string } {
  const byNetwork = typeof window === "undefined" ? undefined : (window as Window & { __SHOP_PEERS__?: Partial<Record<string, string>> }).__SHOP_PEERS__;
  return { byNetwork: byNetwork ?? {}, base: catalystBase() };
}
