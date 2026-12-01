// The hold on a split sale whose outcome is unknown (Credits and MANA paying one item together), shared by every surface
// that sends one: the web Shop's dialog (detail/components/CombinedBuy.tsx) and the in-world Shop. It is kept per account
// and item, whatever listing the sale went through, in the storage every tab of this browser shares, so it outlives a tab
// and a restart, and a second sale of the same item waits on it whichever surface sent the first and whichever listing
// the second would go through.
//
// One run at a time per account and line: `claimSplitHold` takes the line's Web Lock (only if free) and reads the record
// inside it. The run holding the claim writes the record before the sale may leave (`writeSplitHold`: a browser that
// cannot keep it does not send), with the sale's terms (`SplitSale`), rewrites it with what it learns, and clears only its
// own attempt's (`clearSplitHold`). A record whose credit is known stays until an execution attributable to those terms,
// or the node's record of that credit, says what became of it (`settleSplitHold`, then `clearSettledSplitHold`): time
// alone never lets it go. Only a record from before credits were kept with it (no credit) is let go once `SPLIT_HOLD_MS`
// has passed.

import type { ShopClient } from "@shop/api/shop";
import { fetchUserPurchases, type PurchaseRecord } from "@shop/credits/credits";
import { createSplitHoldStore } from "@shop/checkout/purchase/splitStore";
import { pageLocalStorage } from "@web-core/pageStorage";
import { SPLIT_EXPIRY_CONFIRM_MS, splitHoldFresh, splitHoldKeeps, type SplitHold } from "@shop/checkout/purchase/splitRecord";
export { SPLIT_HOLD_MS, SPLIT_EXPIRY_CONFIRM_MS, splitHoldLine, splitHoldFresh, splitHoldKeeps, splitHoldCreditOver, splitHoldReleasableAt, splitHoldCheckable, type SplitHold } from "@shop/checkout/purchase/splitRecord";
import type { ChainReader } from "../chain/rpc";
import { splitHoldLockName } from "@shop/checkout/persistenceKeys";
export { splitHoldKey, splitHoldLockName } from "@shop/checkout/persistenceKeys";
import { newAttemptId, webLock } from "@web-core/web-lock";
import { splitExecution, type SplitEvidenceReader } from "./splitEvidence";
import type { ChainId } from "@shop/model/chain";

/** The node's purchase history, read this many lines at a time (its most) while looking for one credit. */
const HISTORY_PAGE = 200;
/** How many pages the lookup reads at most for one credit: well past any buyer's history (10 000 lines). */
export const HISTORY_MAX_PAGES = 50;

/**
 * A purchase history that couldn't be read to the credit or to its end: too many pages, or a server that sends the same
 * page again whatever offset it is asked for. Like a failed read, it says nothing: never "not listed", the hold stays.
 */
export class HistoryUnfinishedError extends Error {
  constructor() {
    super("The purchase history couldn't be read to its end.");
    this.name = "HistoryUnfinishedError";
  }
}
const { readSplitHoldRecord, readSplitHold, readAccountSplitHolds, splitsInFlight, writeSplitHold, clearSplitHold } = createSplitHoldStore(pageLocalStorage);
export { readSplitHoldRecord, readSplitHold, readAccountSplitHolds, splitsInFlight, writeSplitHold, clearSplitHold };

/**
 * What a purchase held back by another item's split (splitsInFlight) tells the buyer, on every surface: that item named
 * when its record names it (`itemName`), so the buyer knows which item's page to check it on; said generically otherwise.
 */
export function splitInFlightMessage(itemName: string | null | undefined): string {
  return itemName
    ? `Your purchase of ${itemName} with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here.`
    : "Another purchase with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here.";
}

/** Of the other items' splits holding a purchase back, the one to tell the buyer about: the first that names its item. */
export function splitToName<T extends { hold: SplitHold }>(others: T[]): T | undefined {
  return others.find((held) => held.hold.itemName) ?? others[0];
}

/** `creditExpiredOnChain` for a hold's credit (none reserved: nothing to prove). */
export async function splitCreditOverOnChain(hold: SplitHold, finalizedTime: (chainId: number) => Promise<number>, now: number = Date.now()): Promise<boolean> {
  if (hold.creditId === null) return false;
  return creditExpiredOnChain(hold.creditExpiresAt, hold.chainId, finalizedTime, now);
}

/** How long one read of the chain's finalized time may take, its body included; past it, it proves nothing. */
export const FINALIZED_TIME_MS = 5_000;

/**
 * The chain's finalized block time (unix seconds) read through `reader`, within `ms`: past it the read is aborted (its
 * `signal`, which the RPC reader passes to its request and its body) and rejects, so it proves no expiry and holds no one
 * up, whether the reader honours the signal or not. A reader without it proves no expiry either, and one that throws at once
 * rejects with that, no deadline left running.
 */
export function readerFinalizedTime(reader: Pick<ChainReader, "finalizedTime">, ms: number = FINALIZED_TIME_MS): (chainId: number) => Promise<number> {
  return (chainId) => {
    if (!reader.finalizedTime) return Promise.reject(new Error("This reader has no chain time"));
    const controller = new AbortController();
    let reading: Promise<number>;
    try {
      reading = reader.finalizedTime(chainId as ChainId, controller.signal);
    } catch (e) {
      return Promise.reject(e);
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const late = new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        controller.abort();
        reject(new Error("The chain's finalized time took too long"));
      }, ms);
    });
    return Promise.race([reading, late]).finally(() => clearTimeout(timer));
  };
}

/**
 * Whether a credit expiring at `expiresAt` (unix seconds) on `chainId` provably can't be spent any more: the chain's
 * finalized block time has reached it (the manager refuses a credit once `block.timestamp >= expiresAt`). The local clock
 * (`now`) only says when that is worth asking; an unknown expiry or chain, or a read that fails, proves nothing.
 */
export async function creditExpiredOnChain(expiresAt: number | null | undefined, chainId: number | null, finalizedTime: (chainId: number) => Promise<number>, now: number = Date.now()): Promise<boolean> {
  if (expiresAt == null || chainId === null || now < expiresAt * 1000) return false;
  try {
    return (await finalizedTime(chainId)) >= expiresAt;
  } catch {
    return false;
  }
}

/** A new run's own id. */
export const newSplitAttempt = newAttemptId;

/**
 * The claim on one account's split of one line. `claimed`: the line was free under its lock, which this run now holds
 * until `release()`, with `attempt` to write its record under. `held`: a split of the line is unsettled (shown, nothing
 * sent; the lock is already let go). `busy`: another window or surface holds the lock. `unguarded`: no Web Locks, so
 * nothing proves a split goes out once, and none is sent.
 */
export type SplitHoldClaim =
  | { kind: "claimed"; attempt: string; release: () => void }
  | { kind: "held"; hold: SplitHold }
  | { kind: "busy" }
  | { kind: "unguarded" };

/** Takes the line's lock (only if free) and reads its record inside it; see `SplitHoldClaim`. */
export async function claimSplitHold(locks: LockManager | null | undefined, account: string, lineId: string): Promise<SplitHoldClaim> {
  if (!locks) return { kind: "unguarded" };
  const release = await webLock(locks, splitHoldLockName(account, lineId));
  if (!release) return { kind: "busy" };
  const hold = readSplitHold(account, lineId);
  if (hold) {
    release();
    return { kind: "held", hold };
  }
  return { kind: "claimed", attempt: newSplitAttempt(), release };
}

/**
 * What became of a held split. `spent`: an execution of exactly its terms mined (complete it). `released`: the node reported
 * its credit EXPIRED, unspent, for the whole grace. `elsewhere`: the node reports its credit SETTLED by an execution that is provably not this split (nothing
 * to complete, and its credit is gone). `expiring`: the node reports it EXPIRED, not yet for the whole grace (the caller
 * notes when that was first seen, `noteSplitHoldExpiry`).
 */
export type SplitSettlement =
  | { kind: "spent"; txHash: string }
  | { kind: "released" }
  | { kind: "elsewhere" }
  | { kind: "expiring" };

/** A chain reader as attribution reads it: one without `transaction` attributes nothing. */
function evidenceOf(reader: ChainReader): SplitEvidenceReader {
  return {
    transaction: (chainId, hash) => (reader.transaction ? reader.transaction(chainId, hash) : Promise.resolve(null)),
    receipt: (chainId, hash) => reader.receipt(chainId, hash),
  };
}

/**
 * The node's record of one credit (listed by its lines, `<salt>:<position>`), read page by page until found or the end:
 * null once the whole history is read without it. One that can't be read to its end (`HISTORY_MAX_PAGES`, or a page that
 * starts where the last one did) throws `HistoryUnfinishedError`, as a failed read does.
 */
export async function findCreditRecord(account: string, creditId: string, client: ShopClient): Promise<PurchaseRecord | null> {
  const found = await findCreditRecords(account, [creditId], client);
  return found.get(creditId.toLowerCase())?.[0] ?? null;
}

/**
 * The node's records of several credits, in one paged pass: every line read of each (`<salt>:<position>`), by its salt
 * (lowercased), in the history's order. It reads on until each credit has a line, `stop` says it has enough, or the history
 * ends; one that can't be read to its end (`HISTORY_MAX_PAGES`, or a page that starts where the last one did) throws
 * `HistoryUnfinishedError`, as a failed read does. A credit with no line read has no entry.
 */
export async function findCreditRecords(
  account: string,
  creditIds: string[],
  client: ShopClient,
  stop?: (found: Map<string, PurchaseRecord[]>) => boolean,
): Promise<Map<string, PurchaseRecord[]>> {
  const salts = new Set(creditIds.map((id) => id.toLowerCase()));
  const found = new Map<string, PurchaseRecord[]>();
  if (salts.size === 0) return found;
  let head: string | null = null;
  for (let skip = 0, page = 0; ; page++) {
    if (page >= HISTORY_MAX_PAGES) throw new HistoryUnfinishedError();
    const { items, total, returned } = await fetchUserPurchases(account, { all: true, first: HISTORY_PAGE, skip }, client);
    for (const item of items) {
      const salt = item.id.split(":")[0]!.toLowerCase();
      if (salts.has(salt)) found.set(salt, [...(found.get(salt) ?? []), item]);
    }
    if (found.size === salts.size || (stop && stop(found))) return found;
    // The same first line again: the server ignored the offset, and reading on would read the same page forever.
    const first = items[0]?.id ?? null;
    if (first !== null && first === head) throw new HistoryUnfinishedError();
    head = first;
    // By the rows the server sent: the ones the decoder drops (a status it does not know) still take their place, and a
    // server that sends fewer than asked starts its next page right after them.
    skip += returned;
    if (returned === 0 || skip >= total) return found;
  }
}

/**
 * What became of a held split, decided only by its terms (the same rules the in-world Shop follows):
 * - its own transaction, read and matched (`splitExecution`): bought completes it;
 * - else the node's record of its credit: SETTLED by an execution of exactly its terms completes it, by the buyer's own
 *   call of that credit on other terms is `elsewhere`; EXPIRED, once the chain's finalized block time has reached the
 *   credit's own expiry too (`creditExpiredOnChain`), releases it once that has been seen for `SPLIT_EXPIRY_CONFIRM_MS`
 *   (`expiring` before);
 * - its own dispatched bytes mined and reverted settle nothing on their own: that invocation failed, but a sibling
 *   invocation of the same terms may have run (the index may not show it yet), and a credit the node retired stays
 *   spendable on chain until it expires. So it is held, as anything else is, until the node's record says one of the above;
 * - anything else (no transaction, one this page can't read, a failed read, a credit still reserved or not listed): null,
 *   still held, however long ago it was sent.
 * A record with a credit and no terms is never settled. One from before credits were kept with it is let go once its hold
 * has run out.
 */
export async function settleSplitHold(
  hold: SplitHold,
  deps: {
    account: string | null;
    reader: ChainReader;
    client: ShopClient;
    now?: number;
    sleep?: (ms: number) => Promise<void>;
    /** The chain's finalized block time; `readerFinalizedTime(reader)` unless given. */
    finalizedTime?: (chainId: number) => Promise<number>;
  },
): Promise<SplitSettlement | null> {
  const now = deps.now ?? Date.now();
  if (!hold.creditId) return splitHoldFresh(hold, now) ? null : { kind: "released" };
  const sale = hold.sale;
  if (!sale) return null;
  const evidence = evidenceOf(deps.reader);
  if (hold.txHash) {
    const own = await splitExecution(evidence, sale, hold.txHash, { sleep: deps.sleep });
    if (own === "bought") return { kind: "spent", txHash: hold.txHash };
    // Its own bytes reverted, another execution, none yet, or one this page can't read: the node's record decides.
  }
  if (!deps.account) return null;
  let credit: PurchaseRecord | null;
  try {
    credit = await findCreditRecord(deps.account, hold.creditId, deps.client);
  } catch {
    return null;
  }
  if (credit?.status === "SETTLED") {
    if (!credit.txHash) return null;
    const spent = await splitExecution(evidence, sale, credit.txHash, { sleep: deps.sleep });
    if (spent === "bought") return { kind: "spent", txHash: credit.txHash };
    if (spent === "other") return { kind: "elsewhere" };
    return null;
  }
  if (credit?.status === "EXPIRED") {
    // The node lists a credit EXPIRED only once the chain, as far as it has read it, is past its expiry. This browser proves
    // that expiry itself too, by the chain's finalized block time (creditExpiredOnChain; the local clock only says when to
    // ask): with no expiry known, no chain time, or a read that fails or runs late, there is no answer. The grace counts
    // only from the first sighting with that proof (`expiryProvenSince`), noted once it holds; a sighting noted before the
    // proof was asked counts for nothing.
    const finalizedTime = deps.finalizedTime ?? readerFinalizedTime(deps.reader);
    if (!(await creditExpiredOnChain(hold.creditExpiresAt, hold.chainId ?? sale.chainId, finalizedTime, now))) return null;
    const seen = expiryProvenSince(hold);
    return seen !== null && now >= seen && now - seen >= SPLIT_EXPIRY_CONFIRM_MS ? { kind: "released" } : { kind: "expiring" };
  }
  return null;
}

/**
 * When its credit was first seen EXPIRED with its expiry proven by the chain's finalized time (`expiryProvenAt`): the only
 * sighting the grace may count from. `expiredSeenAt`, noted before that proof was asked, is none; so is one made before
 * the expiry (or with no expiry known). The next proven sighting takes its place.
 */
function expiryProvenSince(hold: SplitHold): number | null {
  const seen = hold.expiryProvenAt ?? null;
  return seen !== null && hold.creditExpiresAt !== null && seen >= hold.creditExpiresAt * 1000 ? seen : null;
}

/**
 * Notes, under the line's lock and only on the attempt that was read, when its credit was first seen EXPIRED with its expiry
 * proven (`expiryProvenAt`): the grace runs from then, in every tab and surface, and survives a restart. Called once
 * `settleSplitHold` answered `expiring`, so only once the chain's finalized block time proved that expiry; a sighting kept
 * from before the proof was asked (`expiredSeenAt`), or from before the expiry, doesn't count and is replaced. `noted`
 * (or already), `replaced` (another attempt's record is there now, or none), or `busy` (a run holds the line's lock, or
 * there are no Web Locks).
 */
export async function noteSplitHoldExpiry(
  locks: LockManager | null | undefined,
  account: string,
  lineId: string,
  read: SplitHold,
  now: number = Date.now(),
): Promise<"noted" | "replaced" | "busy"> {
  if (expiryProvenSince(read) !== null) return "noted";
  const release = await webLock(locks, splitHoldLockName(account, lineId));
  if (!release) return "busy";
  try {
    const current = readSplitHoldRecord(account, lineId);
    if (!current || current.attempt !== read.attempt || (read.attempt === null && current.at !== read.at)) return "replaced";
    if (expiryProvenSince(current) !== null) return "noted";
    return writeSplitHold(account, lineId, { ...current, expiryProvenAt: now }) ? "noted" : "busy";
  } finally {
    release();
  }
}

/**
 * Applying an outcome settled for `read`. `cleared`: it was still the line's record (the same attempt; for one with no
 * attempt, the same `at`) and is gone, read back. `replaced`: another run settled it and wrote another meanwhile
 * (`current`, kept, or null): the outcome is not applied to that one. `busy`: a run holds the line's lock (or there are no
 * Web Locks), or the storage kept the record when it was removed (`unremoved`: it is still there); try later.
 */
export type SplitHoldClearing = { kind: "cleared" } | { kind: "replaced"; current: SplitHold | null } | { kind: "busy"; unremoved?: true };

/** Clears the settled `read` under the line's lock, only while it is still the record; see `SplitHoldClearing`. */
export async function clearSettledSplitHold(locks: LockManager | null | undefined, account: string, lineId: string, read: SplitHold): Promise<SplitHoldClearing> {
  const release = await webLock(locks, splitHoldLockName(account, lineId));
  if (!release) return { kind: "busy" };
  try {
    const current = readSplitHoldRecord(account, lineId);
    const same = current !== null && current.attempt === read.attempt && (read.attempt !== null || current.at === read.at);
    if (!same) return { kind: "replaced", current: current && splitHoldKeeps(current, Date.now()) ? current : null };
    return clearSplitHold(account, lineId, read.attempt) ? { kind: "cleared" } : { kind: "busy", unremoved: true };
  } finally {
    release();
  }
}
