import { QueryClient, QueryClientContext, QueryClientProvider } from "@tanstack/react-query";

import { standaloneShopQueries, useCheckoutServices } from "@dcl/one-ui/apps/shop/checkout-services";
import { sitesShopClient } from "@/data/lib/auth/shop-client";

export { ShopServicesProvider, type ShopServices } from "@dcl/one-ui/apps/shop/checkout-services";

export function useShopServices() {
  return useCheckoutServices(sitesShopClient);
}

export const EnsureQueryClient = standaloneShopQueries(QueryClientContext, QueryClientProvider, () =>
  new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } }),
);
