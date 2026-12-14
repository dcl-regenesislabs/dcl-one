import { useQuery } from "@tanstack/react-query";

import { transakAvailabilityQuery } from "@/data/lib/shop/transak";

/** Whether this node sells MANA by card: `pending` until it answers, then `on` or `off`. */
export type BuyManaByCard = "pending" | "on" | "off";

/**
 * Whether a Buy MANA button may open the card dialog. Until the node answers yes, the button falls back to the wallets
 * page, so a node that can't sell by card (or a read that failed) never shows a dialog that cannot work.
 */
export function useBuyManaByCard(): BuyManaByCard {
  const { data } = useQuery(transakAvailabilityQuery());
  return data === undefined ? "pending" : data ? "on" : "off";
}
