import { QueryClient, QueryClientContext, QueryClientProvider } from "@tanstack/react-query";

import { standaloneShopQueries, useCheckoutServices } from "@dcl/one-ui/apps/shop/checkout-services";
import { shopClient } from "../api/host";

export { ShopServicesProvider, type ShopServices } from "@dcl/one-ui/apps/shop/checkout-services";

export function useShopServices() {
  return useCheckoutServices(shopClient);
}

export const EnsureQueryClient = standaloneShopQueries(QueryClientContext, QueryClientProvider, () =>
  new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } }),
);
