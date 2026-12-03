import type { ReactNode } from "react";
import { Navigate } from "react-router";
import { shopPath } from "@shop/route-pages";
import { useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";

/** A Marketplace page: nothing while pending, the Shop's overview when it is off for this visitor. */
export function MarketplaceGate({ children }: { children: ReactNode }) {
  const access = useMarketplaceAccess();
  if (access === "pending") return null;
  if (access === "off") return <Navigate to={shopPath("overview")} replace />;
  return <>{children}</>;
}
