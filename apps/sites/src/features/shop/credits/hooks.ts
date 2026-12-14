// from: shop@94584a5c:app/src/hooks/useBalance.ts, app/src/hooks/useCreditPacks.ts, app/src/hooks/useManaBalance.ts,
//       app/src/hooks/useManaRate.ts
// The buyer's balances as react-query hooks over the services (checkout/services.tsx). The credit
// balance polls ONLY while credits are held, aimed at the moment they can come back (the server's own
// sweep, 15 s cadence otherwise) and refetched on focus while held; an ordinary session never polls.

import { useQuery } from "@tanstack/react-query";

import { manaBalanceKey, readManaBalanceWei } from "@shop/credits/mana-balance-query";
import { manaRateQueryOptions } from "@dcl/one-ui/apps/shop/checkout/lib/mana-rate";
import { settlementChainId } from "@dcl/one-ui/apps/shop/checkout/chain/config";
import { gaslessEnabled } from "@/data/lib/shop/checkout/chain/config";
import type { ManaWei } from "@shop/model/money";
import type { Session } from "@shop/model/settlement";
import { useShopServices } from "@dcl/one-ui/apps/shop/checkout/services";
import { getUsdBalance, type UsdBalance } from "@shop/credits/credits";
import { creditsBalanceKey, nextBalancePoll } from "@shop/credits/balance-query";
import { CREDIT_PACKS, fetchCreditPacks, type CreditPack } from "@shop/credits/packs";

/** The signed-in account's spendable credits (1 credit = $0.10). */
export function useBalance(address: string | null | undefined) {
  const { client } = useShopServices();
  return useQuery<UsdBalance>({
    queryKey: creditsBalanceKey(address),
    enabled: !!address,
    staleTime: 30_000,
    refetchOnWindowFocus: (query) => !!query.state.data?.held,
    refetchInterval: (query) => nextBalancePoll(query.state.data),
    queryFn: ({ signal }) => getUsdBalance(address!, client, signal),
  });
}

/** A dash when the balance failed to load: a misleading 0 reads as "you have no credits". */
export function balanceLabel(balance: UsdBalance | undefined, isError: boolean): string | number {
  return isError ? "—" : (balance?.credits ?? 0);
}

/** The pack catalogue; always populated (the bundled fallback) so the no-funds pickers never break. */
export function useCreditPacks(): { packs: CreditPack[]; isLoading: boolean; isError: boolean } {
  const { client } = useShopServices();
  const { data, isLoading, isError } = useQuery({
    queryKey: ["shop-credit-packs"],
    queryFn: ({ signal }) => fetchCreditPacks(client, signal),
    staleTime: 5 * 60_000,
    retry: false,
  });
  const packs = data && data.length > 0 ? data : CREDIT_PACKS;
  return { packs, isLoading: isLoading && data === undefined, isError };
}

/** MANA the account holds on one chain (the settlement chain by default), over our RPC. */
export function useManaBalance(address: string | null | undefined, chainId: number = settlementChainId()) {
  const { reader } = useShopServices();
  return useQuery({
    queryKey: manaBalanceKey(address, chainId),
    enabled: !!address,
    staleTime: 30_000,
    queryFn: () => readManaBalanceWei(address!, chainId, reader),
  });
}

/** Whether MANA purchases go through the relay: the services' setting, else the deployment's, as the MANA rail reads it. */
export function manaRelayed(gasless: boolean | undefined): boolean {
  return (gasless ?? gaslessEnabled()) !== false;
}

/**
 * The MANA a buyer is shown, which decides whether it is offered MANA (`offersMana`): a web2 account pays MANA only through
 * the relay (its in-app signer holds no gas), so with the relay off it is shown none, a saved MANA choice included.
 */
export function shownManaBalance(session: Session, balance: bigint | null | undefined, relayed: boolean): ManaWei | null {
  if (balance == null || (session.kind === "web2" && !relayed)) return null;
  return balance as ManaWei;
}

/** The reference MANA/USD rate. */
export function useManaRate(enabled = true) {
  const { reader } = useShopServices();
  return useQuery({ ...manaRateQueryOptions({ reader }), enabled });
}
