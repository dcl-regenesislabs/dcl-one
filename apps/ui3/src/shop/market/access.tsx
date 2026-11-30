// Who sees the Marketplace inside the Shop: resales, bids, LAND, NAME resale, listing and selling, an item's owners
// and sales, favorites lists. Only a web3 wallet session (MetaMask and the like) while the `shop-marketplace-features`
// rollout is on, and only on a node that offers resales at all (the host's `secondarySales` capability). A web2
// (managed) session never sees them: those features pay in MANA and need a wallet the buyer holds. This only decides
// what is drawn: the APIs behind it are public, and the lock is the node's shop service refusing those calls under the
// same flag, so the flag is turned on only where the node does.

import { hostOr } from "../discovery/flags";
import { REMOTE_FLAG, useRemoteFlagState } from "../discovery/lib/remoteFlags";
import { useShopCapabilities } from "../seller/lib/featureFlags";
import { useShopWallet } from "../wallet/context";
import { marketplaceAccess, marketplaceSession, type MarketplaceAccess } from "@shop/market/access-rule";

export { marketplaceAccess, needsMarketplace, type MarketplaceAccess } from "@shop/market/access-rule";

export function useMarketplaceAccess(): MarketplaceAccess {
  // A host (the native shop, a journey) may declare the switch itself; the web3 session is still required.
  const flag = hostOr("marketplaceFeatures", useRemoteFlagState(REMOTE_FLAG.marketplaceFeatures));
  const wallet = useShopWallet();
  const caps = useShopCapabilities();
  const session = marketplaceSession(wallet.session, wallet.host?.web3Usable !== false);
  return marketplaceAccess(flag, { session, resolving: wallet.resolving }, caps.secondarySales);
}

/** Whether to draw a Marketplace feature now. Fails closed while the answer is pending. */
export function useMarketplace(): boolean {
  return useMarketplaceAccess() === "on";
}
