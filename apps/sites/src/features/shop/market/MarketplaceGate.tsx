import type { ReactNode } from "react";
import { Navigate } from "react-router";
import { shopPath } from "@shop/route-pages";
import { useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import type { MarketplaceAudience } from "@shop/market/access-rule";

/**
 * A Marketplace page for `audience` (market/access-rule.ts): nothing while pending, the Shop's overview when it is off
 * for this visitor.
 */
export function MarketplaceGate({ audience, children }: { audience: MarketplaceAudience; children: ReactNode }) {
  const access = useMarketplaceAccess(audience);
  if (access === "pending") return null;
  if (access === "off") return <Navigate to={shopPath("overview")} replace />;
  return <>{children}</>;
}
