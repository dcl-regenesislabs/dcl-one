import { QueryClient, QueryClientContext, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { shopChainReader } from "./chain/rpc";

import { StandaloneShopQueries, useCheckoutServices } from "@dcl/one-ui/apps/shop/checkout-services";
import { shopClient } from "../api/host";

export { ShopServicesProvider, type ShopServices } from "@dcl/one-ui/apps/shop/checkout-services";

export function useShopServices() {
  return useCheckoutServices(shopClient, shopChainReader);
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
