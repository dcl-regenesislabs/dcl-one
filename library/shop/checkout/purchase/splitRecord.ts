import { assetKey, type AssetId } from "../../model/asset";
import { isSplitSale, type SplitSale } from "./splitSale";

/** How long a record from before credits were kept with it holds; and how long Check again waits on a fresh one. */
export const SPLIT_HOLD_MS = 15 * 60 * 1000;
/**
 * How long a credit the node reports EXPIRED (unspent) must stay so, from when that was first seen, before its split is
 * taken as never gone through: past the index's lag, an expired credit can't be spent. As the in-world Shop waits.
 */
export const SPLIT_EXPIRY_CONFIRM_MS = 15 * 60 * 1000;

/**
 * A split sent and not settled. `attempt`: the run that wrote it, the only one that changes or clears it. `txHash` and
 * `chainId`: the sale's transaction, once one is known. `creditId`: the credit the split reserved. `creditExpiresAt` (unix
 * seconds): when that credit stops being spendable. `sale`: its terms, what an
 * execution must carry to count as this split (none on a record from before they were kept: nothing settles it then).
 * `expiryProvenAt`: when the node was first seen to report its credit EXPIRED with its expiry proven by the chain's
 * finalized block time; the grace counts from it. `expiredSeenAt`: a sighting noted before that proof was asked (judged by
 * the local clock alone), read so a record keeping one still reads, and counted for nothing. `itemName`: the item's name
 * as the buyer saw it, so a purchase this one holds back can say which item to check (none on a record from before it was
 * kept).
 */
export type SplitHold = {
  at: number;
  attempt: string | null;
  txHash: string | null;
  chainId: number | null;
  creditId: string | null;
  creditExpiresAt: number | null;
  sale?: SplitSale | null;
  expiredSeenAt?: number | null;
  expiryProvenAt?: number | null;
  itemName?: string | null;
};

/**
 * What a hold is kept under for one account: the item (`assetKey`), never its listing. The web Shop and the in-world Shop
 * may buy the same item through different listings (a creator's trade, the store's mint); either way it is the same item,
 * and one unsettled split of it holds every other.
 */
export function splitHoldLine(asset: AssetId): string {
  return assetKey(asset);
}

/**
 * A stored record read: null when it isn't one (not a hold's shape); throws when it isn't JSON. `strict`: a field that is
 * there with the wrong type also makes it not one, where the tolerant read takes it as absent. Both read every format a
 * hold was ever written in (a bare timestamp; fields added over time, absent or null on older records).
 */
export function parseSplitHold(raw: string, strict = false): SplitHold | null {
  const parsed = JSON.parse(raw) as unknown;
  if (typeof parsed === "number") return { at: parsed, attempt: null, txHash: null, chainId: null, creditId: null, creditExpiresAt: null };
  const hold = parsed as Partial<SplitHold> | null;
  if (!hold || typeof hold !== "object" || typeof hold.at !== "number") return null;
  if (strict) {
    const fits = (v: unknown, type: "string" | "number") => v === undefined || v === null || typeof v === type;
    const typed =
      fits(hold.attempt, "string") &&
      fits(hold.txHash, "string") &&
      fits(hold.chainId, "number") &&
      fits(hold.creditId, "string") &&
      fits(hold.creditExpiresAt, "number") &&
      fits(hold.expiredSeenAt, "number") &&
      fits(hold.expiryProvenAt, "number") &&
      fits(hold.itemName, "string") &&
      (hold.sale === undefined || hold.sale === null || isSplitSale(hold.sale));
    if (!typed) return null;
  }
  return {
    at: hold.at,
    attempt: typeof hold.attempt === "string" ? hold.attempt : null,
    txHash: typeof hold.txHash === "string" ? hold.txHash : null,
    chainId: typeof hold.chainId === "number" ? hold.chainId : null,
    creditId: typeof hold.creditId === "string" ? hold.creditId : null,
    creditExpiresAt: typeof hold.creditExpiresAt === "number" ? hold.creditExpiresAt : null,
    sale: isSplitSale(hold.sale) ? hold.sale : null,
    expiredSeenAt: typeof hold.expiredSeenAt === "number" ? hold.expiredSeenAt : null,
    expiryProvenAt: typeof hold.expiryProvenAt === "number" ? hold.expiryProvenAt : null,
    itemName: typeof hold.itemName === "string" && hold.itemName.trim() !== "" ? hold.itemName.trim() : null,
  };
}

/** Recorded no later than now and less than `SPLIT_HOLD_MS` ago. */
export const splitHoldFresh = (hold: SplitHold, now: number) => now >= hold.at && now - hold.at < SPLIT_HOLD_MS;
/** The record still holds the item: one whose credit is known until it is settled; one from before, while fresh. */
export const splitHoldKeeps = (hold: SplitHold, now: number) => hold.creditId !== null || splitHoldFresh(hold, now);
/** The split's credit, spent or not, can no longer be spent: only then can the node's record of it settle the split. */
export const splitHoldCreditOver = (hold: SplitHold, now: number) => hold.creditExpiresAt === null || now >= hold.creditExpiresAt * 1000;
/** When a check next has something to do for a split with no hash: its hold and its credit both over. */
export const splitHoldReleasableAt = (hold: SplitHold) => Math.max(hold.at + SPLIT_HOLD_MS, (hold.creditExpiresAt ?? 0) * 1000);

/**
 * Whether a check has something to do now: a transaction to read; or, for a split with no hash to read (an answer lost),
 * its hold and its credit both over, so the node's record of that credit can tell spent from released; or a record from
 * before credits were kept with it whose hold has run out.
 */
export function splitHoldCheckable(hold: SplitHold, now: number = Date.now()): boolean {
  return (!!hold.txHash && hold.chainId !== null) || (!splitHoldFresh(hold, now) && (!!hold.txHash || !hold.creditId || splitHoldCreditOver(hold, now)));
}
