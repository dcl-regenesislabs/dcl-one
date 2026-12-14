// Mirrors src/shop/policy.rs `restrictions` and `present`, for PRESENTATION only: the server decides
// and its PurchaseOffer is what the UI renders. The mirror exists so presentPayment can assert that
// the server's answer is consistent with the confirmed rule; it reads the kind and sale the server
// derived, never a client-side "primary" flag.

import type { AssetKind, SaleKind } from "../model/asset";
import { isPolygon, nativeGasRequired, type ChainId } from "../model/chain";
import type { PurchaseOffer } from "../model/purchase";
import { hasWallet, paysManaOn, type Eligibility, type Reason, type Session } from "../model/settlement";

/** The restrictions that make a line MANA only; empty means credits-eligible. */
export function restrictions(kind: AssetKind, sale: SaleKind, chainId: ChainId, bundle: boolean): Reason[] {
  const reasons: Reason[] = [];
  if (kind === "parcel" || kind === "estate" || kind === "rental") reasons.push("landOrRental");
  if (sale === "secondary") reasons.push("secondarySale");
  if (kind === "other") reasons.push("notDecentralandItem");
  if (bundle) reasons.push("bundle");
  const primaryPair =
    (sale === "primaryMint" && (kind === "wearable" || kind === "emote")) ||
    (sale === "primaryNameRegistration" && kind === "name");
  if (reasons.length === 0 && !primaryPair) reasons.push("unsupportedCombination");
  if (reasons.length === 0 && sale === "primaryMint" && !isPolygon(chainId)) reasons.push("creditsChainUnsupported");
  return reasons;
}

/**
 * `relayed`: whether the line's MANA settles through a call an in-app signer's relayed meta-transaction makes (a trade's
 * `accept`, a store's `buy`). The clients send a legacy `executeOrder` or a rental (a `one` call) from the buyer's own
 * wallet, not through the relay, so only a web3 wallet pays its MANA, and with gas wherever it settles. The server works
 * it out from the offer's type and this mirror from the settlement call, which differ on a NAME registration (relayed on
 * the server, a `one` call here): no answer differs, since a registration settles on Ethereum, where a web2 account is
 * asked for a wallet either way. Keep the two in step if that changes.
 */
export function present(restricted: Reason[], session: Session, manaChain: ChainId, relayed = true): Eligibility {
  if (restricted.length === 0) {
    // MANA second wherever the session can pay it (`paysManaOn`): a web3 wallet, or a web2 account on a gasless settlement.
    if (paysManaOn(session, manaChain)) return { allowed: ["credits", "mana"], default: "credits", reasons: ["creditsFirst", "manaSecond"], guidance: null };
    if (session.kind === "signedOut") return { allowed: ["credits"], default: "credits", reasons: ["creditsFirst", "signInForCredits"], guidance: null };
    // a web2 account where MANA needs gas its in-app signer lacks
    return { allowed: ["credits"], default: "credits", reasons: ["creditsFirst"], guidance: null };
  }
  // A MANA-only line asks for a wallet only where the session can't pay MANA (`paysManaOn`): a web3 wallet pays anywhere,
  // a web2 account on a gasless (Polygon) settlement through the relay.
  const guidance = hasWallet(session) || (relayed && paysManaOn(session, manaChain))
    ? null
    : {
        chainId: manaChain,
        // the buyer's own transaction (a route that isn't relayed) needs gas wherever it settles
        nativeGasRequired: nativeGasRequired(manaChain) || !relayed,
        account: session.kind === "web2" ? session.account : null,
      };
  return { allowed: ["mana"], default: "mana", reasons: [...restricted], guidance };
}

/**
 * The sale a line's identity allows: a mint sells a collection item, a registration or a resale an
 * existing (or registrar) token. A server answer that pairs a primary sale with the wrong identity is
 * judged as the secondary sale its identity says it is.
 */
export function identitySale(offer: Pick<PurchaseOffer, "asset" | "kind" | "sale">): SaleKind {
  const form = offer.asset.token.kind;
  if (offer.sale === "primaryMint") return form === "item" ? "primaryMint" : "secondary";
  if (offer.sale === "primaryNameRegistration") {
    return form === "token" && offer.kind === "name" ? "primaryNameRegistration" : "secondary";
  }
  return "secondary";
}

/** The chain a MANA payment settles on: the MANA settlement key's, else the asset's (`policy::eligibility`). */
export function manaChainOf(offer: Pick<PurchaseOffer, "asset" | "settlement">): ChainId {
  return offer.settlement.find((s) => s.method === "mana")?.key.chainId ?? offer.asset.chainId;
}

/** THE rule, as the UI mirrors it for one server-derived line. */
export function ruleFor(
  offer: Pick<PurchaseOffer, "asset" | "kind" | "sale" | "bundle" | "settlement">,
  session: Session,
  /** For an unpriced line (no settlement yet): whether its listing names a relayed route (a trade, a store), not a
   * legacy order or a rental. Unknown counts as the buyer's own wallet's. */
  relayedIfUnpriced = false,
): Eligibility {
  const sale = identitySale(offer);
  const call = offer.settlement.find((s) => s.method === "mana")?.key.call.kind;
  const relayed = call === undefined ? relayedIfUnpriced : call !== "one";
  return present(restrictions(offer.kind, sale, offer.asset.chainId, offer.bundle), session, manaChainOf(offer), relayed);
}
