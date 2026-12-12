import { useMemo } from "react";
import { Outlet, useMatches } from "react-router";
import { RemoteFlagsProvider } from "@dcl/one-ui/apps/shop/remote-flags";

import { readDappsFlags } from "@/data/lib/feature-flags.browser";
import type { ShopPageData } from "@/data/lib/shop/pages";

import SitesShopFrame from "../shop/host";
import { primeShopPageData } from "../shop/page";

// The Shop's Inter (shop@3a322cf9 app/index.html loads Inter v20 from Google Fonts in its head), preloaded so
// the first paint and every capture use Inter, not a system fallback, while the Shop's CSS is on its way.
// Only the Latin subset, one variable file for every weight: the other scripts load later, and only for text
// that needs them.
export const links = () => [
  { rel: "preload", as: "font", type: "font/woff2", crossOrigin: "anonymous" as const, href: "/fonts/Inter-v20-latin.woff2" },
];

// The web frame owns the session and consumes the flags that its active page loaded.
export default function ShopLayout() {
  const data = useMatches().at(-1)?.loaderData as ShopPageData | null | undefined;
  // Primed above the frame, not in the page: the chrome's campaign tab reads this document's answers on the server
  // and while hydrating, never the previous document's or an empty cache. Idempotent per loader answer.
  primeShopPageData(data);
  const { featureFlags, featureFlagVariants } = data ?? {};
  const answer = useMemo(
    () => (featureFlags ? { flags: featureFlags, variants: featureFlagVariants ?? {} } : null),
    [featureFlags, featureFlagVariants],
  );
  return (
    <RemoteFlagsProvider answer={answer} reader={readDappsFlags}>
      <SitesShopFrame>
        <Outlet />
      </SitesShopFrame>
    </RemoteFlagsProvider>
  );
}
