import { QueryClient, QueryClientContext, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { shopChainReader } from "@/data/lib/shop/checkout/chain/rpc";

import { StandaloneShopQueries, useCheckoutServices } from "@dcl/one-ui/apps/shop/checkout-services";
import { sitesShopClient } from "@/data/lib/auth/shop-client";

export { ShopServicesProvider, type ShopServices } from "@dcl/one-ui/apps/shop/checkout-services";

export function useShopServices() {
  return useCheckoutServices(sitesShopClient, shopChainReader);
}

function createStandaloneQueryClient() {
  return new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } });
}

export function EnsureQueryClient({ children }: { children: ReactNode }) {
  return (
    <StandaloneShopQueries context={QueryClientContext} provider={QueryClientProvider} createClient={createStandaloneQueryClient}>
      {children}
    </StandaloneShopQueries>
  );
}
