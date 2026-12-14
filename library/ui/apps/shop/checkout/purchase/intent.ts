// The purchase a buyer confirms, as the units the wallet's signer holds each call to (`@shop/market/lib/purchaseIntent`).
// Built at the confirmation, from the lines and offers the buyer reviewed there, never from what settlement reads after
// it: a call is signed only for those items, at those terms.

import { lineUnits } from "@shop/cart/partition";
import type { ChainId } from "@shop/model/chain";
import { offerQuote, type CartLine, type PurchaseOffer } from "@shop/model/purchase";
import type { SettlementGroupKey } from "@shop/model/settlement";
import type { PurchaseIntent, PurchaseUnit } from "@shop/market/lib/purchaseIntent";
import { chainContracts } from "../chain/contracts";

/** One settlement group as the buyer reviewed it: its key, and each line with the offer it was shown at. */
export type ReviewedGroup = { key: SettlementGroupKey; priced: readonly { line: CartLine; offer: PurchaseOffer | null }[] };

/** The one line a purchase pays with Credits and MANA together, and the MANA (wei) its wallet pays toward it. */
export type ReviewedSplit = { lineId: string; manaWei: bigint };

/**
 * The units of `group`: each line's quantity of its item, at its offer's quote in the group's method (`split`: the line
 * paid both ways, at its MANA quote). A line its offer can't price, a split line of more than one unit, or a group that
 * settles no store or listing (a legacy order), gives none: nothing of it can be signed for.
 */
export function purchaseUnits(group: ReviewedGroup, split?: ReviewedSplit): PurchaseUnit[] {
  const call = group.key.call.kind;
  if (call === "one") return [];
  const venue = call === "storeBuy" ? "store" : "market";
  return group.priced.flatMap(({ line, offer }) => {
    if (!offer) return [];
    const both = split?.lineId === line.id;
    // A split's gap is one payment from the wallet, for one unit: a split line that settles more gives none.
    if (both && lineUnits(line) !== 1) return [];
    const method = both ? "split" : group.key.method;
    const quote = offerQuote(offer, method === "credits" ? "credits" : "mana");
    if (!quote) return [];
    const { token, contract } = line.asset;
    const unit: PurchaseUnit = {
      venue,
      contract: group.key.contract.toLowerCase(),
      asset: token.kind === "item" ? { kind: "item", contract: contract.toLowerCase(), itemId: BigInt(token.itemId) } : { kind: "token", contract: contract.toLowerCase(), tokenId: BigInt(token.tokenId) },
      method,
      quote,
      usdQuote: offerQuote(offer, "credits"),
      manaQuote: offerQuote(offer, "mana"),
      coupon: offer.coupon ? { couponAddress: offer.coupon.couponAddress.toLowerCase(), discountPpm: offer.coupon.discountPpm } : null,
      bundle: offer.bundle,
      manaFromWallet: both ? split.manaWei : 0n,
    };
    // As many units as the line settles: its quantity for an item, one for a token.
    return Array.from({ length: lineUnits(line) }, () => unit);
  });
}

/**
 * The purchase `account` confirmed on `chainId`: the units of every group that settles there, and the Shop's
 * CreditsManager on that chain, the only one its credits may be spent through.
 */
export function purchaseIntent(account: string, chainId: ChainId, groups: readonly ReviewedGroup[], split?: ReviewedSplit): PurchaseIntent {
  return {
    kind: "purchase",
    account: account.toLowerCase(),
    chainId,
    manager: chainContracts(chainId)?.creditsManager?.address ?? null,
    units: groups.filter((g) => g.key.chainId === chainId).flatMap((g) => purchaseUnits(g, split)),
  };
}
