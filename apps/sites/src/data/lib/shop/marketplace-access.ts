// Whether Sites chrome can offer Marketplace links, using the same session and rollout rules as Shop.
import { useSyncExternalStore } from "react";

import { hostOr } from "@dcl/one-ui/apps/shop/flags";
import { REMOTE_FLAG, useRemoteFlagState } from "@dcl/one-ui/apps/shop/remote-flags";
import { marketplaceAccess } from "@shop/market/access-rule";
import { SIGNED_OUT } from "@shop/model/settlement";
import { useShopCapabilities } from "@dcl/one-ui/apps/shop/capabilities";

import { useAuth } from "../auth/index";
import { readDappsFlags } from "../feature-flags.browser";

const noSubscription = () => () => {};

export function useMarketplaceHere(chromeSigner: string | null): boolean {
  const { identity: authIdentity } = useAuth();
  const identity = authIdentity?.signer.toLowerCase() === chromeSigner?.toLowerCase() ? authIdentity : null;
  // The session is this browser's: unknown on the server and until hydration.
  const hydrated = useSyncExternalStore(noSubscription, () => true, () => false);
  const enabled = hydrated && identity !== null;
  // These pages are not the Shop's, so nothing primed the flags: the service would tell this site's own Referer that
  // every flag is off, so the library reads them from this server, as a client navigation into the Shop does.
  const flag = hostOr("marketplaceFeatures", useRemoteFlagState(REMOTE_FLAG.marketplaceFeatures, enabled, readDappsFlags));
  const caps = useShopCapabilities();
  // Its only Marketplace link is LAND's page, which is for everyone (market/access-rule.ts `everyone`): any signed-in
  // visitor, whatever wallet. The flags are read for a signed-in visitor only, so an anonymous page load asks nothing more.
  return enabled && marketplaceAccess(flag, { session: SIGNED_OUT, resolving: !hydrated }, caps.secondarySales, "everyone") === "on";
}
