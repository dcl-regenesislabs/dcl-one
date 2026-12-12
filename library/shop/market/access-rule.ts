// The Marketplace's rule, without React: who has it (market/access.tsx) and which cart lines are its. Kept apart so a
// host's own pages (sites) can apply it without the Shop's components.
import { assetKindOf } from "../discovery/cardPrice";
import type { CartLine } from "../model/purchase";
import { isPolygon } from "../model/chain";
import type { Session } from "../model/settlement";

/** Access stays pending while the wallet or flag could still change the answer. */
export type MarketplaceAccess = "pending" | "on" | "off";

/**
 * Who a Marketplace feature is for, with its rollout flag on:
 * - `everyone`: what only reads (rankings, accounts, shared favorites lists, LAND's page) and transferring what one owns;
 * - `mana`: what shows or spends MANA on Polygon (resales, offers): a web3 wallet session, or a web2 account holding
 *   Polygon MANA it can spend through the relay (`manaHeld`). A web2 account without MANA keeps the Credits Shop;
 * - `web3`: what a web3 wallet alone can do: anything on Ethereum, which needs gas a web2 account cannot pay, and
 *   selling, accepting an offer and managing LAND.
 */
export type MarketplaceAudience = "everyone" | "mana" | "web3";

export function marketplaceAccess(
  flag: boolean | null,
  wallet: { session: Session; resolving: boolean; manaHeld?: boolean | null },
  offered: boolean,
  audience: MarketplaceAudience,
): MarketplaceAccess {
  if (!offered || flag === false) return "off";
  if (wallet.resolving) return "pending";
  // A session that can never qualify is off at once, without waiting for the flag.
  const kind = wallet.session.kind;
  const broad = audience === "everyone" || kind === "web3";
  if (!broad && (audience !== "mana" || kind !== "web2" || wallet.manaHeld === false)) return "off";
  if (flag === null) return "pending";
  if (broad) return "on";
  // A web2 account's MANA still being read is pending, not none: a gate holding the page then waits one balance read
  // instead of sending a holder away. A failed read is a `false` (mana-held.tsx), and inline actions hide while pending.
  return wallet.manaHeld === true ? "on" : wallet.manaHeld === null ? "pending" : "off";
}

/** A cart line the Marketplace sells: a resale (an existing token, LAND and NAME resale included) or a rental. A
 * collection item's mint and a NAME registration are the Shop's own. */
export function needsMarketplace(line: CartLine): boolean {
  if (line.listing.rentalId) return true;
  if (line.asset.token.kind === "item") return false;
  return !(assetKindOf(line.display.category ?? "") === "name" && !!line.listing.name);
}

/** The listings a visitor is offered: every kind with the Marketplace, creators' primary sales only without it. */
export function listingTypeFor(marketplace: boolean): "primary" | undefined {
  return marketplace ? undefined : "primary";
}

/** Whether a listing row is a resale (a token someone owns), which only the Marketplace sells. */
export function isResale(row: { tokenId?: string | null; listingType?: string | null }): boolean {
  return !!row.tokenId || row.listingType === "secondary";
}

/**
 * The session the Marketplace sees: a web3 kind it may not use counts as web2 here. That is one the host only guessed
 * (a sign-in it never recorded, such as one shared from another site), or one with no wallet here to sign as it.
 * Signing elsewhere still uses the host's kind.
 */
export function marketplaceSession(session: Session, web3Usable: boolean): Session {
  return session.kind === "web3" && !web3Usable ? { kind: "web2", account: session.wallet } : session;
}

/** Who may buy a Marketplace cart line: a Polygon resale spends Polygon MANA (`mana`); a rental, or anything on
 * Ethereum, needs a web3 wallet. */
export function lineAudience(line: CartLine): MarketplaceAudience {
  return line.listing.rentalId || !isPolygon(line.asset.chainId) ? "web3" : "mana";
}

/** Whether a token's transfer is relayed, so a web2 account's in-app signer may sign it: a Polygon collection's
 * wearable or emote. Anything else sends a transaction, which needs a web3 wallet's gas. */
export function relayedTransfer(token: { chainId: number; category: string }): boolean {
  return isPolygon(token.chainId) && (token.category === "wearable" || token.category === "emote");
}

/** Whether a bid on this asset is relayed, so a web2 account's in-app signer may place or cancel it: a Polygon bid, an
 * off-chain trade whose MANA approval is a meta-transaction. An Ethereum bid needs a web3 wallet's gas. */
export function relayedBid(asset: { chainId: number }): boolean {
  return isPolygon(asset.chainId);
}
