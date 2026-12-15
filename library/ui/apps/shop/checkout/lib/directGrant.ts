// An Ethereum sale's own MANA approval (`grantDirect`), off the relay's chain: from the buyer's wallet, exactly the most
// the sale can pull, never in full and never relayed, and never a second one while an earlier one may still land (a late
// one could restore an allowance a sale has spent since, or one the buyer revoked).

import type { Hex } from "viem";

import { directGrantKey, exactGrantLock } from "@shop/checkout/persistenceKeys";
import { pageLocalStorage } from "../../../../../web-core/pageStorage";
import { newAttemptId, pageLocks, webLock } from "../../../../../web-core/web-lock";
import { defaultSleep, type ChainReader, type TxReceipt } from "../chain/rpc";
import { gasTokenSymbol } from "@shop/model/chain";
import { assertReviewLive, type ReviewToken } from "@shop/model/review";
import { assertSender } from "../chain/sender";
import { isWalletRefusal, RefusedBeforeWallet, sendAndConfirm, TxRevertedError, type SendOptions } from "../chain/wallet";
import {
  asGrantCancelled,
  AuthorizationKind,
  AuthorizationPendingError,
  encodeAuthorizationCall,
  GrantNotRecordedError,
  readAllowance,
  readAllowanceAt,
  readProvider,
  underGrantLock,
  type AuthorizationContext,
  type ShopAuthorization,
} from "./authorizations";

/**
 * Off the relay's chain an allowance that can't be read is never taken for enough (it may be short): nothing is asked for
 * or sent. Nor is one no read showed as recent as what released a held approval.
 */
export class AllowanceUnreadError extends Error {
  constructor() {
    super("We couldn't read your MANA approval, so nothing was sent.");
    this.name = "AllowanceUnreadError";
  }
}

/**
 * Off the relay's chain a sale spends only what the buyer's wallet already allowed at its step (`grantDirect`): short or
 * unread right before the sale, nothing is bought, and no second or wider approval is asked for in its place.
 */
export class AllowanceShortError extends Error {
  constructor() {
    super("The approval hasn't taken effect yet, so nothing was bought.");
    this.name = "AllowanceShortError";
  }
}

/**
 * Off the relay's chain, a sale whose allowance no read answered right before it: nothing was sent for it. An approval may
 * already be on its way, so it is never told as short.
 */
export class SaleAllowanceUnreadError extends Error {
  constructor() {
    super("We couldn't check your MANA allowance, so the purchase wasn't submitted.");
    this.name = "SaleAllowanceUnreadError";
  }
}

/**
 * Why this browser's record of a direct approval can't be read: `storage`, the site's storage itself can't be read (none to
 * read, or a read that throws), whatever the reason; `malformed`, what it holds isn't a record this code wrote. Either may
 * hide a held clearing: storage that can no longer be read may still hold one recorded before.
 */
export type DirectGrantUnreadable = "storage" | "malformed";

const STORAGE_UNREAD = "This browser couldn't read this site's storage, where it keeps track of your earlier MANA approvals";
const RECORD_UNREAD = "This browser's record of an earlier MANA approval couldn't be read";

/**
 * Off the relay's chain, a sale stopped before its wallet was asked, with nothing sent for it or marked submitted. `reset`:
 * this browser handed the wallet a clearing of the same approval whose outcome isn't known; sent from the same account, it
 * would mine first and leave the sale nothing to spend. `storage` and `malformed`: this browser's record of one can't be
 * read (`DirectGrantUnreadable`), so one may be held. `busy`: another window is approving or buying with the same approval.
 * `unlocked`: this browser has no Web Locks to keep another window from changing that approval during the sale.
 */
export class DirectSaleHeldError extends Error {
  constructor(readonly reason: "reset" | DirectGrantUnreadable | "busy" | "unlocked") {
    super(
      reason === "reset"
        ? "Your earlier request to clear your MANA approval may still go through, and this purchase would fail after it, so it wasn't submitted. Try again: the approval step checks how that request ended first."
        : reason === "storage"
          ? `${STORAGE_UNREAD}, so the purchase wasn't submitted. Check that your browser lets this site store data, then try again.`
          : reason === "malformed"
          ? `${RECORD_UNREAD}, so the purchase wasn't submitted.`
          : reason === "busy"
            ? "Another window is approving or buying with your MANA right now, so this purchase wasn't submitted. Try again once it's done."
            : "This browser can't keep other windows from changing your MANA approval during the purchase, so it wasn't submitted. Try again in an up-to-date browser.",
    );
    this.name = "DirectSaleHeldError";
  }
}

/**
 * Which approval of a direct grant something is about. Ethereum's MANA (zeppelin-solidity 1.2.0's `StandardToken`) refuses
 * to change one non-zero allowance into another, so a short one is first cleared (`reset`, an approve of zero), and only
 * then is exactly the cap approved (`cap`).
 */
export type DirectGrantLeg = "reset" | "cap";

const CLEARING = "your request to clear your earlier MANA approval";

/**
 * A direct approval this account handed its wallet, in any tab of this browser, whose outcome isn't known: the wallet
 * hasn't answered, it answered with an error that doesn't prove nothing was sent, or it sent one that hasn't mined. It may
 * still land, so no other one goes out beside it. `sent`: it has a hash. `prompt`: none, and the wallet may still hold its
 * prompt. `unknown`: none, past the longest a wallet keeps a prompt (`DIRECT_GRANT_HOLD_MS`). Without a hash nothing here
 * can ever tell how it ended. Beside a held cap an allowance that covers a purchase is still used as it is; beside a held
 * clearing (`reset`) it isn't, since the clearing would mine before the sale, so that one holds even a purchase the
 * allowance covers.
 */
export class DirectGrantInFlightError extends AuthorizationPendingError {
  constructor(
    readonly state: "sent" | "prompt" | "unknown",
    readonly leg: DirectGrantLeg = "cap",
  ) {
    super(
      leg === "reset"
        ? state === "sent"
          ? `${capitalized(CLEARING)} was sent, and this browser can't tell yet how it ended, so it won't send a new approval. If it went through, your approval is now zero.`
          : state === "prompt"
            ? `Your wallet may still be showing ${CLEARING}, and this browser can't tell how it ends, so it won't send a new approval. If you confirm it there, your approval becomes zero.`
            : `This browser can't tell whether ${CLEARING} left your wallet, so it won't send a new approval. If it went through, your approval is now zero.`
        : state === "sent"
          ? "Your earlier MANA approval was sent, and this browser can't tell yet how it ended, so it won't send another one. If it went through, you can still buy while it covers the price."
          : state === "prompt"
            ? "Your wallet may still be showing an earlier MANA approval, and this browser can't tell how it ends, so it won't send another one. If you confirm it there, you can buy while it covers the price."
            : "This browser can't tell whether your earlier MANA approval left your wallet, so it won't send another one. If it went through, you can still buy while it covers the price.",
    );
    this.name = "DirectGrantInFlightError";
  }
}

/**
 * The wallet was handed a direct approval and its outcome isn't known yet: it answered with an error that doesn't prove
 * nothing was sent (`sent` false), or it sent it and no receipt was read (`sent` true). It may still land; nothing after it
 * went out, and the sale was not submitted. Until its outcome is known the next attempt is refused
 * (`DirectGrantInFlightError`).
 */
export class DirectGrantUnsettledError extends AuthorizationPendingError {
  constructor(
    readonly sent: boolean,
    readonly leg: DirectGrantLeg = "cap",
  ) {
    super(
      leg === "reset"
        ? sent
          ? `${capitalized(CLEARING)} was sent but hasn't confirmed yet, so no new approval was sent and nothing was bought.`
          : `Your wallet didn't say whether it sent ${CLEARING}, so no new approval was sent and nothing was bought. If it went through, your approval is now zero.`
        : sent
          ? "Your MANA approval was sent but hasn't confirmed yet, so nothing was bought. It may still go through: try again once it lands."
          : "Your wallet didn't say whether it sent the MANA approval, so nothing was bought. It may still go through: check your wallet before trying again.",
    );
    this.name = "DirectGrantUnsettledError";
  }
}

/**
 * A direct approval the page didn't hand to the wallet, with nothing recorded or sent for it: its network fee, estimated
 * right before (`feePreflight`), didn't check out. `short`: the account's balance as of a recent block is below the node's
 * gas estimate for that exact call times the node's gas price. `estimate`: the node couldn't estimate that call (it would
 * fail as of that block, or no estimate came in time). `unread`: the balance, the price or a recent enough block couldn't
 * be read. `cleared`: a clearing of the earlier approval mined in this same attempt, before this one was checked. A check
 * that passes doesn't guarantee the wallet's own fee, which the wallet sets.
 */
export class NetworkFeeError extends Error {
  constructor(
    readonly reason: "short" | "estimate" | "unread",
    readonly leg: DirectGrantLeg,
    readonly cleared: boolean,
    chainId: number,
  ) {
    const gas = gasTokenSymbol(chainId as Parameters<typeof gasTokenSymbol>[0]);
    const which = cleared ? "the new approval's" : "this approval's";
    const what = reason === "short"
      ? `your wallet doesn't hold enough ${gas} for ${which} estimated network fee`
      : reason === "estimate"
        ? `the network couldn't estimate ${which} fee`
        : `we couldn't check ${which} estimated network fee against your ${gas}`;
    super(
      cleared
        ? `Your earlier MANA approval was cleared, but ${what}, so the new one wasn't sent.${reason === "short" ? "" : " Try again."}`
        : `${capitalized(what)}, so it wasn't sent.${reason === "short" ? "" : " Try again."}`,
    );
    this.name = "NetworkFeeError";
  }
}

/**
 * This browser's record of an earlier direct approval can't be read, or isn't one it wrote (`DirectGrantUnreadable`): it
 * may hold an approval that can still land, so nothing is sent and the record is left as it is.
 */
export class DirectGrantRecordError extends Error {
  constructor(readonly reason: DirectGrantUnreadable) {
    super(reason === "storage" ? `${STORAGE_UNREAD}, so no new approval was sent. Check that your browser lets this site store data, then try again.` : `${RECORD_UNREAD}, so no new approval was sent.`);
    this.name = "DirectGrantRecordError";
  }
}

/** The wallet answered a send with something that isn't a transaction hash: nothing can be read for it, and it may have gone out. */
class WalletHashError extends Error {
  override name = "WalletHashError";
}

/**
 * How long a wallet may still hold the prompt of a direct approval handed over with no hash back (unanswered, the page
 * closed meanwhile, or an error that doesn't prove it wasn't sent): past the 15 minutes a WalletConnect request lives
 * (`wc_sessionRequest`). It changes only what the buyer is told (`DirectGrantInFlightError`): elapsed time proves nothing
 * about whether the approval left the wallet, so it never lets another one go out.
 */
export const DIRECT_GRANT_HOLD_MS = 20 * 60_000;

/**
 * How a sent approval's nonce is looked for, beside its receipt's wait: from the moment its hash is kept, every `everyMs`
 * for up to `forMs`, each read given up after `readMs`. The reads on the next attempt, and after a wait that ended with no
 * receipt, are given up after `readMs` too.
 */
export type NonceLookup = { everyMs: number; forMs: number; readMs: number };

const NONCE_LOOKUP: NonceLookup = { everyMs: 1_000, forMs: 30_000, readMs: 5_000 };

/**
 * How many times, and how far apart, an allowance is read as of the node's newest block while no read reaches what it must
 * (`releasedAllowance`, `freshAllowance`).
 */
const FRESH_READS = 5;
const FRESH_GAP_MS = 1_000;

/**
 * A direct approval handed to the wallet, and which one (`leg`): `hash` once the wallet answered with one, and `nonce`, the
 * sender's, once the chain showed that transaction from this account (nodes forget a replaced one, so it is kept when
 * first seen).
 */
type DirectGrant = { at: number; attempt: string; leg: DirectGrantLeg; hash?: string; nonce?: string };

/**
 * What this browser keeps of a scope's direct approvals: nothing, one handed over whose outcome isn't known (`held`), or
 * one that can't be read. Beside either of the first two, `floor`: the newest block a direct approval of the scope, or a
 * sale spending it, was confirmed at (0n with none), kept once nothing is held (a settled record: `{ floor }` alone), so
 * no later decision reads the allowance as of a block before it.
 */
type DirectGrantRead = { state: "none"; floor: bigint } | { state: "held"; grant: DirectGrant; floor: bigint } | { state: "unreadable"; reason: DirectGrantUnreadable };

const MALFORMED = { state: "unreadable", reason: "malformed" } as const;

const TX_HASH = /^0x[0-9a-f]{64}$/i;
/** A nonce or a block number, as a record keeps it. */
const DECIMAL = /^(0|[1-9][0-9]*)$/;

function isTxHash(value: unknown): value is Hex {
  return typeof value === "string" && TX_HASH.test(value);
}

function capitalized(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/**
 * None stored (or only a floor), one held, or one that can't be read or isn't a record this code wrote (never taken for
 * none).
 */
function readDirectGrant(key: string): DirectGrantRead {
  let raw: string | null;
  try {
    const storage = pageLocalStorage();
    if (!storage) return { state: "unreadable", reason: "storage" };
    raw = storage.getItem(key);
  } catch {
    return { state: "unreadable", reason: "storage" };
  }
  if (raw === null) return { state: "none", floor: 0n };
  try {
    const g = JSON.parse(raw) as Record<string, unknown> | null;
    if (!g || typeof g !== "object") return MALFORMED;
    if (g.floor !== undefined && (typeof g.floor !== "string" || !DECIMAL.test(g.floor))) return MALFORMED;
    const floor = g.floor === undefined ? 0n : BigInt(g.floor);
    // Settled: nothing handed over is held, and the floor alone is kept.
    if (g.at === undefined && g.attempt === undefined && g.leg === undefined && g.hash === undefined && g.nonce === undefined) {
      return g.floor === undefined ? MALFORMED : { state: "none", floor };
    }
    if (typeof g.at !== "number" || typeof g.attempt !== "string") return MALFORMED;
    if (g.leg !== "reset" && g.leg !== "cap") return MALFORMED;
    if (g.hash !== undefined && !isTxHash(g.hash)) return MALFORMED;
    if (g.nonce !== undefined && (typeof g.nonce !== "string" || !DECIMAL.test(g.nonce) || g.hash === undefined)) return MALFORMED;
    const grant: DirectGrant = { at: g.at, attempt: g.attempt, leg: g.leg, ...(g.hash ? { hash: g.hash as string } : {}), ...(g.nonce ? { nonce: g.nonce as string } : {}) };
    return { state: "held", grant, floor };
  } catch {
    return MALFORMED;
  }
}

/**
 * What this browser holds of a direct approval of `auth`'s token, chain and spender from `account`: nothing, one whose
 * outcome isn't known (and which, `leg`), or a record that can't be read, which may hold either. `floor`: the newest block
 * this browser saw one of them, or a sale spending it, confirmed at (`directAllowance` reads no older one).
 */
export type DirectGrantHold = { state: "none"; floor: bigint } | { state: "held"; leg: DirectGrantLeg; floor: bigint } | { state: "unreadable"; reason: DirectGrantUnreadable };

export function directGrantHold(auth: ShopAuthorization, account: string): DirectGrantHold {
  const read = readDirectGrant(directGrantKey(auth, account));
  return read.state === "held" ? { state: "held", leg: read.grant.leg, floor: read.floor } : read;
}

/**
 * Right before a sale off the relay's chain is handed to the wallet: a clearing of its approval this browser holds, or a
 * record of one it can't read, stops it (`DirectSaleHeldError`). A held cap doesn't: it can only set the cap.
 */
export function assertDirectSaleClear(auth: ShopAuthorization, account: string): void {
  const hold = directGrantHold(auth, account);
  if (hold.state === "unreadable") throw new DirectSaleHeldError(hold.reason);
  if (hold.state === "held" && hold.leg === "reset") throw new DirectSaleHeldError("reset");
}

/** Whether `record` was kept (written and read back). */
function writeRecord(key: string, record: object): boolean {
  try {
    const storage = pageLocalStorage();
    if (!storage) return false;
    const value = JSON.stringify(record);
    storage.setItem(key, value);
    return storage.getItem(key) === value;
  } catch {
    return false;
  }
}

function withFloor(record: object, floor: bigint): object {
  return floor > 0n ? { ...record, floor: floor.toString() } : record;
}

/**
 * Whether the record was kept (written and read back), with the floor already kept or `floor`, whichever is newer: the
 * approval is handed over only once it is. `floor`: the newest block this attempt proved, which a floor that failed to be
 * kept (`settleDirectGrant`) would otherwise lose once this record replaces the one that held its evidence. A record that
 * can't be read is never written over, and one that isn't written leaves the one before it as it was.
 */
function writeDirectGrant(key: string, grant: DirectGrant, floor = 0n): boolean {
  const read = readDirectGrant(key);
  return read.state !== "unreadable" && writeRecord(key, withFloor(grant, read.floor > floor ? read.floor : floor));
}

/** Clears `attempt`'s record, and nothing else: another attempt's, or one that can't be read, stays, and so does the floor. */
function clearDirectGrant(key: string, attempt: string): void {
  try {
    const read = readDirectGrant(key);
    if (read.state !== "held" || read.grant.attempt !== attempt) return;
    if (read.floor > 0n) writeRecord(key, { floor: read.floor.toString() });
    else pageLocalStorage()?.removeItem(key);
  } catch {
    // It stays: a record left behind holds the next approval, and is never lost.
  }
}

/**
 * `attempt`'s approval can no longer land, as of block `block` (its receipt's, or the one its release was proved at): its
 * record gives way to the floor, `block` unless the floor is already past it, in one write. One that isn't kept leaves the
 * record held, so the next attempt proves it again: the evidence never goes before the floor is kept.
 */
function settleDirectGrant(key: string, attempt: string, block: bigint): void {
  const read = readDirectGrant(key);
  if (read.state !== "held" || read.grant.attempt !== attempt) return;
  writeRecord(key, { floor: (read.floor > block ? read.floor : block).toString() });
}

/**
 * A sale of this scope was confirmed at `block`: the floor becomes `block` unless it is already past it, a held record kept
 * as it is. A record that can't be read is left as it is.
 */
export function raiseDirectFloor(auth: ShopAuthorization, account: string, block: bigint): void {
  const key = directGrantKey(auth, account);
  const read = readDirectGrant(key);
  if (read.state === "unreadable" || read.floor >= block) return;
  writeRecord(key, read.state === "held" ? withFloor(read.grant, block) : { floor: block.toString() });
}

/**
 * A sale of this scope seen confirmed at `block` once its own wait had ended (`watchGroup`): the floor is raised as
 * `raiseDirectFloor` does, under the approval's Web Lock (`exactGrantLock`) and never without it, since a window holding it
 * may be replacing the record. Free, at once. Held (another window's approval or sale), it is queued behind that window,
 * never taken from it, and runs once it lets the lock go, reading the record again then: nothing here waits on another
 * window's wallet prompt. Without Web Locks, or should the queued request fail or the page close first, the floor stays
 * where it was. It never rejects.
 */
export async function raiseDirectFloorLocked(auth: ShopAuthorization, account: string, block: bigint, locks?: LockManager | null): Promise<void> {
  const manager = locks === undefined ? pageLocks() : locks;
  if (!manager) return;
  const name = exactGrantLock(auth, account);
  const release = await webLock(manager, name);
  if (release) {
    try {
      raiseDirectFloor(auth, account, block);
    } finally {
      release();
    }
    return;
  }
  void manager.request(name, () => raiseDirectFloor(auth, account, block)).catch(() => {});
}

/**
 * `read`, given up after `ms` or once `signal` aborts, a read that ignores its signal included: null then, as for a failed
 * read (it proves nothing).
 */
async function bounded<T>(read: (signal: AbortSignal) => Promise<T>, ms: number, signal?: AbortSignal): Promise<T | null> {
  if (signal?.aborted) return null;
  const ctrl = new AbortController();
  const stop = () => ctrl.abort();
  const timer = setTimeout(stop, ms);
  signal?.addEventListener("abort", stop);
  try {
    const given = new Promise<null>((resolve) => ctrl.signal.addEventListener("abort", () => resolve(null), { once: true }));
    return await Promise.race([read(ctrl.signal).catch(() => null), given]);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
    ctrl.abort();
  }
}

/**
 * The nonce `held`'s transaction was sent at: the one recorded, or, while the chain still shows it, the one it shows, bound
 * to that hash, this account and this chain, and recorded only on that same attempt and hash. Null when nothing shows it.
 */
async function sentNonce(
  key: string,
  held: { attempt: string; hash: string; nonce?: string },
  auth: ShopAuthorization,
  account: string,
  reader: ChainReader,
  readMs: number,
  signal?: AbortSignal,
): Promise<bigint | null> {
  if (held.nonce !== undefined) return BigInt(held.nonce);
  if (!reader.transactionSender) return null;
  const tx = await bounded((s) => reader.transactionSender!(auth.chainId, held.hash, s), readMs, signal);
  if (!tx || tx.from !== account.toLowerCase() || (tx.chainId !== null && tx.chainId !== auth.chainId)) return null;
  const read = readDirectGrant(key);
  if (read.state === "held" && read.grant.attempt === held.attempt && read.grant.hash === held.hash) writeDirectGrant(key, { ...read.grant, nonce: tx.nonce.toString() });
  return tx.nonce;
}

/**
 * Looks for a sent approval's nonce from the moment its hash is kept, beside its receipt's wait (`sentNonce`): a speed-up
 * or a cancel in the wallet can make nodes forget the original long before that wait ends. It ends once the nonce is seen
 * or its time is up; the stop it returns ends it at once, a read in flight included, so nothing it reads lands after its
 * approval's outcome.
 */
function watchNonce(key: string, held: { attempt: string; hash: string }, auth: ShopAuthorization, account: string, reader: ChainReader, lookup: NonceLookup): () => void {
  const ctrl = new AbortController();
  const until = Date.now() + lookup.forMs;
  void (async () => {
    while (!ctrl.signal.aborted && Date.now() < until) {
      if ((await sentNonce(key, held, auth, account, reader, lookup.readMs, ctrl.signal)) !== null) return;
      await defaultSleep(lookup.everyMs, ctrl.signal).catch(() => undefined);
    }
  })();
  return () => ctrl.abort();
}

/**
 * What a held approval's evidence came to: it may still land, it can't but nothing read proved it, or it can't and left
 * `allowance`, both as of `block`.
 */
type Release = { state: "held" } | { state: "unread" } | { state: "released"; allowance: bigint; block: bigint };

/**
 * Whether `held`'s transaction can no longer land, and what it, or what replaced it, left: both as of one block H, the
 * node's newest, never before the scope's `floor`. Its receipt (mined or reverted) proves it once H is at or past the
 * receipt's block. Without one, this
 * account's mined count as of H past the nonce it was sent at proves it (a wallet's cancel or speed-up used it), and a
 * count as of H not past it leaves it `held` at once. The allowance is then read as of H too. A node behind the approval
 * answers what it replaced, and a read at "latest" or at another block proves no order with what released it, so none is
 * taken however many agree. A head, count or allowance that can't be read is tried again with a new H, up to
 * `FRESH_READS` tries with `FRESH_GAP_MS` between them, each read bounded on its own: `unread` then. A receipt that can't
 * be read, a transaction the chain doesn't show, a nonce it never showed, or a reader that can't read as of a block prove
 * nothing: `held` (`unread` once a receipt proved it).
 */
async function releasedAllowance(
  key: string,
  held: DirectGrant & { hash: string },
  auth: ShopAuthorization,
  account: string,
  reader: ChainReader,
  lookup: NonceLookup,
  sleep: (ms: number) => Promise<void>,
  floor: bigint,
): Promise<Release> {
  const receipt = await bounded((s) => reader.receipt(auth.chainId, held.hash, s), lookup.readMs);
  const nonce = receipt ? null : await sentNonce(key, held, auth, account, reader, lookup.readMs);
  if (!reader.blockNumber || !reader.callAt || (!receipt && (nonce === null || !reader.minedTransactionCount))) return { state: receipt ? "unread" : "held" };
  for (let read = 0; read < FRESH_READS; read++) {
    if (read > 0) await sleep(FRESH_GAP_MS);
    const head = await bounded((s) => reader.blockNumber!(auth.chainId, s), lookup.readMs);
    if (head === null || head < floor || (receipt && head < receipt.blockNumber)) continue;
    if (nonce !== null) {
      const mined = await bounded((s) => reader.minedTransactionCount!(auth.chainId, account, head, s), lookup.readMs);
      if (mined === null) continue;
      if (mined <= nonce) return { state: "held" };
    }
    const allowance = await bounded((s) => readAllowanceAt(auth, account, reader, head, s), lookup.readMs);
    if (allowance !== null) return { state: "released", allowance, block: head };
  }
  return { state: "unread" };
}

/**
 * The allowance as of a block no older than `floor`, once: the node's newest block H, and the allowance as of H once H is
 * at or past `floor`, each read bounded to `readMs`. Null when either can't be read, H is behind `floor`, or the reader
 * can't read as of a block. With no floor (0n: no direct approval of this scope, nor a sale spending it, confirmed in this
 * browser) it is read at "latest", as it always was, bounded to `readMs` all the same: a read that hangs is no answer,
 * never zero nor a short allowance, and holds no lock past it.
 */
async function allowanceSince(auth: ShopAuthorization, account: string, reader: ChainReader, floor: bigint, readMs: number): Promise<bigint | null> {
  if (floor === 0n) return bounded((s) => readAllowance(auth, account, reader, s), readMs);
  if (!reader.blockNumber || !reader.callAt) return null;
  const head = await bounded((s) => reader.blockNumber!(auth.chainId, s), readMs);
  if (head === null || head < floor) return null;
  return bounded((s) => readAllowanceAt(auth, account, reader, head, s), readMs);
}

/**
 * `allowanceSince`, tried up to `FRESH_READS` times `FRESH_GAP_MS` apart while no read reaches the floor: null once none
 * did. A node behind it would answer what an approval since replaced, however many times it is asked. With no floor it is
 * read once, as it always was.
 */
async function freshAllowance(
  auth: ShopAuthorization,
  account: string,
  reader: ChainReader,
  floor: bigint,
  readMs: number,
  sleep: (ms: number) => Promise<void>,
): Promise<bigint | null> {
  const tries = floor === 0n ? 1 : FRESH_READS;
  for (let read = 0; read < tries; read++) {
    if (read > 0) await sleep(FRESH_GAP_MS);
    const allowance = await allowanceSince(auth, account, reader, floor, readMs);
    if (allowance !== null) return allowance;
  }
  return null;
}

/**
 * Off the relay's chain, the allowance a sale's planning decides on: as of a block no older than `floor`
 * (`directGrantHold`), up to `FRESH_READS` tries (one with no floor). Null when no read reached it.
 */
export function directAllowance(
  auth: ShopAuthorization,
  account: string,
  reader: ChainReader,
  floor: bigint,
  sleep: (ms: number) => Promise<void> = (ms) => defaultSleep(ms),
): Promise<bigint | null> {
  return freshAllowance(auth, account, reader, floor, NONCE_LOOKUP.readMs, sleep);
}

/** One read of `directAllowance` (`allowanceSince`), for a sale's own reads right before it: null when it didn't reach `floor`. */
export function directAllowanceOnce(auth: ShopAuthorization, account: string, reader: ChainReader, floor: bigint): Promise<bigint | null> {
  return allowanceSince(auth, account, reader, floor, NONCE_LOOKUP.readMs);
}

/**
 * `wait`: how long it waits for each receipt (`sendAndConfirm`'s default unless set). `onLeg`: told which approval the
 * wallet is about to be asked for, right before each, once its fee checked out. `onCleared`: told once a clearing of the
 * earlier approval mined, whatever follows. `lookup`: the nonce lookup's timing (`NONCE_LOOKUP` unless set).
 */
export type DirectGrantOptions = AuthorizationContext & {
  auth: ShopAuthorization;
  cap: bigint;
  wait?: SendOptions["wait"];
  onLeg?: (leg: DirectGrantLeg) => void;
  onCleared?: () => void;
  lookup?: Partial<NonceLookup>;
};

/**
 * Whether the account can pay `data`'s estimated network fee (to `auth`'s token, from `account`), checked before the
 * wallet is asked, as of one block H, the node's newest, never before `floor` (so after a clearing it is the state that
 * clearing left): the balance as of H is read first (zero is short with no estimate), then the node's gas estimate for
 * that exact call as of H and its gas price, and the balance must reach estimate × price (equal is enough). A head behind
 * the floor, or a read that fails or doesn't answer within `readMs`, is tried again with a new H, up to `FRESH_READS`
 * tries `FRESH_GAP_MS` apart. Short, or with no such read, it throws `NetworkFeeError`, and nothing is recorded or sent.
 * The wallet still sets its own fee: this only keeps a known shortfall, or a call the node says would fail, from reaching
 * a wallet that might answer it with an error that proves nothing (and so leave the approval held).
 */
async function feePreflight(
  auth: ShopAuthorization,
  account: string,
  data: Hex,
  reader: ChainReader,
  floor: bigint,
  readMs: number,
  sleep: (ms: number) => Promise<void>,
  review: ReviewToken,
  refused: (reason: "short" | "estimate" | "unread") => NetworkFeeError,
): Promise<void> {
  const { blockNumber, balanceAt, estimateGasAt, gasPrice } = reader;
  if (!blockNumber || !balanceAt || !estimateGasAt || !gasPrice) throw refused("unread");
  let failed: "estimate" | "unread" = "unread";
  for (let read = 0; read < FRESH_READS; read++) {
    if (read > 0) await sleep(FRESH_GAP_MS);
    // Ended meanwhile: no more reads, and it is told as ended, not as a fee that didn't check out.
    assertReviewLive(review);
    const head = await bounded((s) => blockNumber.call(reader, auth.chainId, s), readMs);
    if (head === null || head < floor) continue;
    const balance = await bounded((s) => balanceAt.call(reader, auth.chainId, account, head, s), readMs);
    if (balance === null) continue;
    if (balance === 0n) throw refused("short");
    const gas = await bounded((s) => estimateGasAt.call(reader, auth.chainId, { from: account, to: auth.contractAddress, data }, head, s), readMs);
    if (gas === null) {
      failed = "estimate";
      continue;
    }
    const price = await bounded((s) => gasPrice.call(reader, auth.chainId, s), readMs);
    if (price === null) continue;
    if (balance < gas * price) throw refused("short");
    return;
  }
  throw refused(failed);
}

/**
 * A sale's own approval off the relay's chain (an Ethereum sale's), from the buyer's wallet: exactly `cap`, the most the
 * sale can pull (`@shop/checkout/lib/allowance`), never in full and never relayed. An allowance that already covers `cap`
 * is used as it is, with nothing sent, unless a clearing this browser holds may still mine before the sale: that one is
 * reconciled first, as any held approval, and the allowance it left decides. A zero one gets one approval of the cap. A short one other than zero is cleared
 * first, an approve of zero, since Ethereum's MANA refuses to change one non-zero allowance into another: the cap goes out
 * only once that clearing mined successfully, and a clearing turned down, reverted or of unknown outcome ends it there.
 * The wallet sends each (`sendAndConfirm` checks its chain and never switches it), the review read right before each is
 * handed over: ended by then, nothing more is sent (`GrantCancelledError`).
 *
 * All of it runs under the exact grant's Web Lock (`exactGrantLock`, as `grantExactly`), from the first read to the last
 * outcome's record, so two windows never both find no record and both send, and nothing goes out between the two; without
 * Web Locks nothing is sent. Once the wallet holds a prompt it may send it whatever happens here, so each is recorded
 * first, and until its outcome is known no other direct approval to the same spender goes out from this browser
 * (`DirectGrantInFlightError`): only the wallet turning it down, its receipt, or its sender's nonce mined past it
 * releases it, never time, and only as of a block that also gives the allowance it left (`releasedAllowance`): with no
 * such read the record stays and nothing is sent (`AllowanceUnreadError`). A first failure whose outcome isn't known says
 * so (`DirectGrantUnsettledError`). Never retried here.
 *
 * Each approval's receipt, and each release, keeps the block it was confirmed or proved at as the scope's floor once its
 * record goes (`settleDirectGrant`), and every allowance it decides on is read as of a block no older than that floor
 * (`freshAllowance`): a node behind an approval this browser saw confirmed would answer what it replaced, and a clearing
 * or a cap sent on that would revert or undo it.
 */
export async function grantDirect(opts: DirectGrantOptions): Promise<void> {
  return asGrantCancelled(async () => {
    const { auth, cap } = opts;
    if (auth.kind !== AuthorizationKind.Allowance || cap <= 0n) throw new Error("A direct grant is a positive MANA allowance");
    assertSender({ chainId: auth.chainId, walletKind: opts.walletKind });
    return underGrantLock(opts, () => grantDirectHeld(opts));
  });
}

async function grantDirectHeld(opts: DirectGrantOptions): Promise<void> {
  const { auth, cap, account } = opts;
  const reader = opts.reader ?? readProvider();
  const lookup = { ...NONCE_LOOKUP, ...opts.lookup };
  const key = directGrantKey(auth, account);
  const sleep = opts.wait?.sleep ?? ((ms: number) => defaultSleep(ms));
  const read = readDirectGrant(key);
  // A record that can't be read may hold a clearing, which no allowance proves absent or settled.
  if (read.state === "unreadable") throw new DirectGrantRecordError(read.reason);
  // A clearing held with no hash can't be released here (nothing names its transaction), and no allowance is used beside
  // a held clearing: it is told as it is, before any read. A held cap still reads, since a covering allowance is used.
  if (read.state === "held" && read.grant.leg === "reset" && !read.grant.hash) {
    throw new DirectGrantInFlightError(Date.now() - read.grant.at < DIRECT_GRANT_HOLD_MS ? "prompt" : "unknown", "reset");
  }
  let current = await freshAllowance(auth, account, reader, read.floor, lookup.readMs, sleep);
  if (current === null) throw new AllowanceUnreadError();
  /**
   * The newest block an approval of this scope is known confirmed or released at: the stored floor to begin with (a
   * clearing an earlier attempt saw mine keeps its block there), raised by what this attempt proves. Every read this
   * attempt decides on, the fee checks included, is as of a block no older than it.
   */
  let proven = read.floor;
  // Beside a held cap (its record left as it is) a covering allowance is used as it is. Beside a held clearing it isn't:
  // sent from this account, the clearing would mine before the sale.
  if (current >= cap && !(read.state === "held" && read.grant.leg === "reset")) return;
  if (read.state === "held") {
    const held = read.grant;
    if (!held.hash) throw new DirectGrantInFlightError(Date.now() - held.at < DIRECT_GRANT_HOLD_MS ? "prompt" : "unknown", held.leg);
    const release = await releasedAllowance(key, { ...held, hash: held.hash }, auth, account, reader, lookup, sleep, read.floor);
    if (release.state === "held") throw new DirectGrantInFlightError("sent", held.leg);
    if (release.state === "unread") throw new AllowanceUnreadError();
    // It can no longer land, which says nothing of what it, or what replaced it, left: the allowance read as of the block
    // that proved it decides, and only then does the record give way to that block as the floor.
    settleDirectGrant(key, held.attempt, release.block);
    proven = release.block;
    current = release.allowance;
    if (current >= cap) return;
  }
  // Each approval's record carries the newest block this attempt proved, kept before the wallet is asked: should that
  // block's own floor have failed to be kept, the record it replaces held the only evidence of it.
  let cleared = false;
  if (current > 0n) {
    const block = await sendLeg(opts, reader, key, "reset", lookup, proven, sleep, false);
    if (block > proven) proven = block;
    cleared = true;
    opts.onCleared?.();
  }
  await sendLeg(opts, reader, key, "cap", lookup, proven, sleep, cleared);
}

/**
 * Hands one approval to the wallet (`reset`: zero; `cap`: exactly the cap) and waits for its receipt, recorded before the
 * wallet is asked, with `floor` (the newest block its attempt proved) unless the one kept is newer. Its network fee is
 * checked first (`feePreflight`, as of a block no older than `floor`, for the exact call the wallet gets): refused there,
 * nothing is recorded, announced (`onLeg`) or sent, and the floor and any earlier evidence stay as they are. It resolves, with its
 * receipt's block, only on a successful receipt, its record then giving way to that block as the floor
 * (`settleDirectGrant`). Turned down in the wallet, its record
 * goes and the refusal is thrown; a revert is thrown as it is. Anything else may still land and stays held
 * (`DirectGrantUnsettledError`), its nonce looked for from the moment its hash is kept (`watchNonce`) and once more after.
 */
async function sendLeg(
  opts: DirectGrantOptions,
  reader: ChainReader,
  key: string,
  leg: DirectGrantLeg,
  lookup: NonceLookup,
  floor: bigint,
  sleep: (ms: number) => Promise<void>,
  cleared: boolean,
): Promise<bigint> {
  const { auth, cap, provider, account } = opts;
  const data = leg === "reset" ? encodeAuthorizationCall(auth, false) : encodeAuthorizationCall(auth, true, cap);
  await feePreflight(auth, account, data, reader, floor, lookup.readMs, sleep, opts.review, (reason) => new NetworkFeeError(reason, leg, cleared, auth.chainId));
  // Ended while the fee was checked: nothing is announced or sent (`sendAndConfirm` reads it again right before handoff).
  assertReviewLive(opts.review);
  const attempt = newAttemptId();
  let handedOver = false;
  let hash: Hex | null = null;
  let stopLookup = () => {};
  let confirmedAt = 0n;
  opts.onLeg?.(leg);
  try {
    await sendAndConfirm({
      provider,
      reader,
      chainId: auth.chainId,
      from: account,
      to: auth.contractAddress,
      data,
      what: "The authorization",
      review: opts.review,
      wait: opts.wait,
      // Kept before the wallet is asked: should this page close with the prompt open, the next approval waits for it.
      onHandoff: () => {
        if (!writeDirectGrant(key, { at: Date.now(), attempt, leg }, floor)) throw new GrantNotRecordedError();
        handedOver = true;
      },
      onBroadcast: (txHash: unknown) => {
        // Nothing can be read for an answer that isn't a hash, and it may have gone out: held as handed over, with no hash.
        if (!isTxHash(txHash)) throw new WalletHashError();
        hash = txHash;
        // A hash this browser fails to keep leaves the record as it was: held, with no hash.
        if (writeDirectGrant(key, { at: Date.now(), attempt, leg, hash: txHash })) stopLookup = watchNonce(key, { attempt, hash: txHash }, auth, account, reader, lookup);
      },
      onConfirmed: (receipt: TxReceipt) => {
        confirmedAt = receipt.blockNumber;
      },
    });
    stopLookup();
    settleDirectGrant(key, attempt, confirmedAt);
    return confirmedAt;
  } catch (e) {
    stopLookup();
    if (!handedOver) throw e;
    // Turned down in the wallet, or refused by the page's own guard before the wallet got it (that class alone says so):
    // nothing went out. The guard's error goes on as it is, not as the buyer's.
    if (hash === null && (isWalletRefusal(e) || e instanceof RefusedBeforeWallet)) {
      clearDirectGrant(key, attempt);
      throw e;
    }
    // A revert stays held until its receipt is read on the next attempt. Anything else may still land, an error the wallet
    // returned with no hash as much as a reply that was lost (no generic wallet error proves nothing was broadcast), and
    // with no hash it stays held for good: the fee check above keeps the common shortfall from getting here, never more.
    // A hash's nonce is read once more, in case the lookup missed it while the chain still shows it.
    if (e instanceof TxRevertedError) throw e;
    if (hash !== null) await sentNonce(key, { attempt, hash }, auth, account, reader, lookup.readMs);
    throw new DirectGrantUnsettledError(hash !== null, leg);
  }
}
