// The node's Transak card on-ramp, as the Sites read it: whether it sells MANA by card, and what a delivery refreshes.

import { queryOptions, type QueryClient } from "@tanstack/react-query";
import { isShopApiError } from "@shop/api/client";
import { MANA_BALANCE_QUERY_KEY } from "@shop/credits/mana-balance-query";

import { accountKeys } from "../account/queries";
import type { WalletNetwork } from "../account/wallet";
import { sitesUnsignedShopClient } from "../auth/shop-client";

export const transakKeys = {
  availability: () => ["transak", "availability"] as const,
};

/** A node's Transak setup changes only with a deploy. */
export const TRANSAK_AVAILABILITY_STALE_MS = 10 * 60_000;

/**
 * Asks the node whether its Transak on-ramp is set up, with no side effect. An unsigned order read is refused with 401
 * before Transak is called when it is, and answers 503 (the six `TRANSAK_*` settings unset) when it isn't
 * (services/catalyst/shop/src/market/transak.rs, `order`). An older node without the route answers 404, which also
 * means no. Any other failure (a network error, a 5xx, a 429) is no answer: it throws, so the read is tried again
 * instead of keeping "no" for ten minutes.
 */
export async function probeBuyManaByCard(signal?: AbortSignal): Promise<boolean> {
  try {
    await sitesUnsignedShopClient().onramp.transakOrder("availability", { signal });
    return false;
  } catch (error) {
    if (isShopApiError(error) && error.status === 401) return true;
    if (isShopApiError(error) && (error.status === 503 || error.status === 404)) return false;
    throw error;
  }
}

export const transakAvailabilityQuery = () =>
  queryOptions({
    queryKey: transakKeys.availability(),
    queryFn: ({ signal }) => probeBuyManaByCard(signal),
    staleTime: TRANSAK_AVAILABILITY_STALE_MS,
    retry: 2,
  });

/**
 * After Transak delivered MANA to `account` on `network`: the header's MANA balances, and the wallets page's balance and
 * transfers for that network.
 */
export function invalidateAfterManaDelivered(queryClient: Pick<QueryClient, "invalidateQueries">, account: string, network: WalletNetwork): void {
  void queryClient.invalidateQueries({ queryKey: [MANA_BALANCE_QUERY_KEY] });
  void queryClient.invalidateQueries({ queryKey: accountKeys.manaBalance(account, network) });
  void queryClient.invalidateQueries({ queryKey: accountKeys.manaTransfers(account, network) });
}
