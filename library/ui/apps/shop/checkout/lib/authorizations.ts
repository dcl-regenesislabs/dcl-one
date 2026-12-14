// from: shop@94584a5c:app/src/lib/authorizations.ts; marketplace@f3956826:webapp/src/components/SettingsPage/SettingsPage.tsx
//       (the MANA/NFT approvals a buyer and seller hold). Marketplace UI: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.
import { ReviewEndedError, type ReviewToken } from "@shop/model/review";
import { decodeFunctionResult, encodeFunctionData, maxUint256, type Hex } from "viem";

import type { Eip1193Provider } from "../../../../../web-core/auth/eip1193";
import type { ChainId } from "@shop/model/chain";
import type { WalletKind } from "../../session";
import { COLLECTION_MINTER_ABI, ERC20_ABI, ERC721_ABI } from "@shop/checkout/chain/abi";
import { rpcUrl } from "../chain/config";
import { assertSender, relayRuns } from "../chain/sender";
import { COLLECTION_V2_DOMAIN, requireContracts } from "../chain/contracts";
import { decodeExecuteMetaTransaction, isSignatureDeclined, NonceMovedError, provedNotSent, readMetaTxNonce, relayMetaTransaction, relaySignedMetaTransaction, type MetaTxTarget } from "../chain/metatx";
import { shopChainReader, waitForReceipt, type ChainReader } from "../chain/rpc";
import { isWalletRefusal, sendAndConfirm, TxPendingError, TxRevertedError, type SendOptions } from "../chain/wallet";
import { readChainId as activeChainId } from "@shop/checkout/chain/wallet-network";
import { pageLocalStorage } from "../../../../../web-core/pageStorage";
import { createPendingGrantStore, PENDING_GRANT_HOLD_MS, type PendingGrant } from "@shop/checkout/pendingGrant";
export { PENDING_GRANT_HOLD_MS } from "@shop/checkout/pendingGrant";
import { directGrantKey, exactGrantLock } from "@shop/checkout/persistenceKeys";
export { exactGrantLock } from "@shop/checkout/persistenceKeys";
import { newAttemptId, pageLocks, webLock } from "../../../../../web-core/web-lock";
import { canPayGasItself, showsWalletConfirmations } from "@shop/checkout/lib/wallet-kind";

export enum AuthorizationKind {
  Allowance = "allowance",
  Approval = "approval",
  Minter = "minter",
}

export type ShopAuthorization = {
  kind: AuthorizationKind;
  contractAddress: string;
  spenderAddress: string;
  chainId: ChainId;
};

export type ShopAuthorizationDescriptor = ShopAuthorization & { id: string; group: "buying" | "selling" | "minting" | "bidding" | "renting" };

export function readProvider(): ChainReader {
  return shopChainReader();
}

export async function getAuthorizationStatus(auth: ShopAuthorization, owner: string, requiredWei?: bigint, reader: ChainReader = readProvider()): Promise<boolean> {
  switch (auth.kind) {
    case AuthorizationKind.Allowance: {
      const data = encodeFunctionData({ abi: ERC20_ABI, functionName: "allowance", args: [owner as Hex, auth.spenderAddress as Hex] });
      const allowance = decodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", data: await reader.call(auth.chainId, auth.contractAddress, data) });
      return requiredWei == null || requiredWei <= 0n ? allowance > 0n : allowance >= requiredWei;
    }
    case AuthorizationKind.Approval: {
      const data = encodeFunctionData({ abi: ERC721_ABI, functionName: "isApprovedForAll", args: [owner as Hex, auth.spenderAddress as Hex] });
      return decodeFunctionResult({ abi: ERC721_ABI, functionName: "isApprovedForAll", data: await reader.call(auth.chainId, auth.contractAddress, data) });
    }
    case AuthorizationKind.Minter: {
      try {
        const data = encodeFunctionData({ abi: COLLECTION_MINTER_ABI, functionName: "globalMinters", args: [auth.spenderAddress as Hex] });
        return decodeFunctionResult({ abi: COLLECTION_MINTER_ABI, functionName: "globalMinters", data: await reader.call(auth.chainId, auth.contractAddress, data) });
      } catch {
        return false;
      }
    }
  }
}

/**
 * The call that grants or revokes `auth`. An allowance is granted in full (`maxUint256`) unless `amount` names it: an
 * ERC-20 `approve` sets the allowance to that value, it does not add to it.
 */
export function encodeAuthorizationCall(auth: ShopAuthorization, active: boolean, amount?: bigint): Hex {
  switch (auth.kind) {
    case AuthorizationKind.Allowance:
      return encodeFunctionData({ abi: ERC20_ABI, functionName: "approve", args: [auth.spenderAddress as Hex, active ? (amount ?? maxUint256) : 0n] });
    case AuthorizationKind.Approval:
      return encodeFunctionData({ abi: ERC721_ABI, functionName: "setApprovalForAll", args: [auth.spenderAddress as Hex, active] });
    case AuthorizationKind.Minter:
      return encodeFunctionData({ abi: COLLECTION_MINTER_ABI, functionName: "setMinters", args: [[auth.spenderAddress as Hex], [active]] });
  }
}

export function metaTxTargetFor(auth: ShopAuthorization): MetaTxTarget | null {
  if (auth.kind === AuthorizationKind.Allowance) {
    const mana = requireContracts(auth.chainId).mana;
    return mana.metaTx ? { address: mana.address, chainId: auth.chainId, name: mana.name, version: mana.version, metaTx: mana.metaTx } : null;
  }
  return { address: auth.contractAddress.toLowerCase(), chainId: auth.chainId, ...COLLECTION_V2_DOMAIN, metaTx: "functionSignature" };
}

const WALLET_METHODS = new Set(["eth_signTypedData_v4", "eth_signTypedData", "eth_sign", "personal_sign", "eth_requestAccounts", "eth_accounts", "eth_chainId"]);

export function metaTxProviderShim(wallet: Eip1193Provider, chainId: ChainId, fetchImpl: typeof fetch = (...a) => fetch(...a)): Eip1193Provider {
  let id = 1;
  return {
    async request({ method, params }) {
      if (WALLET_METHODS.has(method)) return wallet.request({ method, params });
      const url = rpcUrl(chainId);
      if (!url) throw new Error(`No RPC is configured for chain ${chainId}`);
      const res = await fetchImpl(url, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: id++, method, params: params ?? [] }),
      });
      const body = (await res.json()) as { result?: unknown; error?: { message?: string } };
      if (body.error) throw new Error(body.error.message ?? `${method} failed`);
      return body.result;
    },
  };
}

export type AuthorizationContext = {
  provider: Eip1193Provider;
  account: string;
  walletKind: WalletKind | null;
  reader?: ChainReader;
  relayerUrl?: string;
  fetchImpl?: typeof fetch;
  /** The browser's Web Locks an exact grant runs under (the page's by default; null: none). */
  locks?: LockManager | null;
  /** The caller already holds the exact grant's lock (`exactGrantLock`): a sale holds it across its own dispatch. */
  grantLockHeld?: boolean;
  /**
   * The buyer's confirmation the grant is for (`@shop/model/review`): its dialog may close, or its listing change, while
   * the wallet asks. Read before the wallet is asked, once the approve is signed and before it is recorded or sent (or
   * handed to the wallet to send), and before a recorded exact one is sent again: ended, nothing is recorded or sent
   * (`ReviewEndedError`), and a recorded one is left as it is.
   */
  review: ReviewToken;
};

async function onChain(provider: Eip1193Provider, chainId: number): Promise<boolean> {
  try {
    return (await activeChainId(provider)) === chainId;
  } catch {
    return false;
  }
}

/**
 * A finite grant whose relayed approve may still land: the relay lost its answer (or the receipt is not in yet). Granting
 * again from the wallet could land beside it, the purchase spend that allowance, and the late relayed approve restore it;
 * so no grant goes out until it resolves.
 */
export class AuthorizationPendingError extends Error {
  constructor(message = "The MANA approval was sent and is still confirming.") {
    super(message);
    this.name = "AuthorizationPendingError";
  }
}

export function isAuthorizationPending(e: unknown): e is AuthorizationPendingError {
  return e instanceof AuthorizationPendingError;
}

/** Pending for another window: it holds the exact grant's lock, and this one asked the wallet nothing. */
export class GrantInProgressElsewhereError extends AuthorizationPendingError {
  constructor() {
    super("A MANA approval is already in progress in another window. Try again in a moment.");
    this.name = "GrantInProgressElsewhereError";
  }
}

/** The grant could not be recorded before it left, so it was not sent. */
export class GrantNotRecordedError extends Error {
  constructor() {
    super("Your browser couldn't keep a record of this approval, so it wasn't sent.");
    this.name = "GrantNotRecordedError";
  }
}

/** The purchase the approval was for was cancelled before it went out: nothing was recorded or sent. */
export class GrantCancelledError extends ReviewEndedError {
  /** `message`: why, when the caller knows better than "cancelled" (another purchase holding it, say). */
  constructor(message = "The approval was cancelled, so nothing was sent.") {
    super(message);
    this.name = "GrantCancelledError";
  }
}

/**
 * An exact grant that can never run any more (the token's nonce passed the one it signed) and left the allowance short of
 * its amount: another call took that nonce, or the approve didn't take. Its record is gone, so trying again signs anew.
 */
export class GrantNotInEffectError extends Error {
  constructor() {
    super("The approval didn't take effect. Try again.");
    this.name = "GrantNotInEffectError";
  }
}

/**
 * An exact grant that can never run any more (its nonce passed) whose allowance couldn't be read afterwards: whether it is
 * in place is unknown. Its record is gone, so trying again reads the allowance anew and grants only if it falls short.
 */
export class GrantUncheckedError extends Error {
  constructor() {
    super("We couldn't check whether the approval took effect. Try again in a moment.");
    this.name = "GrantUncheckedError";
  }
}

/** An exact grant needs what makes it go out once: the relay (its nonce reconciles a lost answer) and Web Locks. */
export class ExactGrantUnavailableError extends Error {
  constructor(message = "The MANA approval can't be sent from here right now, so nothing was sent. Try again later.") {
    super(message);
    this.name = "ExactGrantUnavailableError";
  }
}

/**
 * Off the relay's chain an allowance that can't be read is never taken for enough (it may be short): nothing is asked for
 * or sent for the sale.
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
 * A direct approval this account handed its wallet, in any tab of this browser, whose outcome isn't known: the wallet
 * hasn't answered, it answered with an error that doesn't prove nothing was sent, or it sent one that hasn't mined. It may
 * still land, so no other one goes out beside it: a late one could restore an allowance a sale has spent since, or one the
 * buyer revoked. `sent`: it has a hash. `prompt`: none, and the wallet may still hold its prompt. `unknown`: none, past the
 * longest a wallet keeps a prompt (`DIRECT_GRANT_HOLD_MS`), so nothing here can tell whether it left the wallet.
 */
export class DirectGrantInFlightError extends AuthorizationPendingError {
  constructor(readonly state: "sent" | "prompt" | "unknown") {
    super(
      state === "sent"
        ? "Your earlier MANA approval was sent and is still confirming. Try again once it lands: no second approval goes out until then."
        : state === "prompt"
          ? "Your wallet may still be handling an earlier MANA approval. Answer it there, then try again: no second approval goes out until then."
          : "We can't tell whether your earlier MANA approval left your wallet, so no second one goes out. If your wallet shows it, try again once it lands.",
    );
    this.name = "DirectGrantInFlightError";
  }
}

/**
 * The wallet was handed a direct approval and its outcome isn't known yet: it answered with an error that doesn't prove
 * nothing was sent (`sent` false), or it sent it and no receipt was read (`sent` true). It may still land; the sale was not
 * submitted. Until its outcome is known the next attempt is refused (`DirectGrantInFlightError`).
 */
export class DirectGrantUnsettledError extends AuthorizationPendingError {
  constructor(readonly sent: boolean) {
    super(
      sent
        ? "Your MANA approval was sent but hasn't confirmed yet, so nothing was bought. It may still go through: try again once it lands."
        : "Your wallet didn't say whether it sent the MANA approval, so nothing was bought. It may still go through: check your wallet before trying again.",
    );
    this.name = "DirectGrantUnsettledError";
  }
}

/**
 * This browser's record of an earlier direct approval can't be read, or isn't one it wrote: it may hold an approval that
 * can still land, so nothing is sent and the record is left as it is.
 */
export class DirectGrantRecordError extends Error {
  constructor() {
    super("We couldn't read this browser's record of an earlier MANA approval, so nothing was sent.");
    this.name = "DirectGrantRecordError";
  }
}

/**
 * How long a wallet may still hold the prompt of a direct approval handed over with no hash back (unanswered, the page
 * closed meanwhile, or an error that doesn't prove it wasn't sent): past the 15 minutes a WalletConnect request lives
 * (`wc_sessionRequest`). It changes only what the buyer is told (`DirectGrantInFlightError`): elapsed time proves nothing
 * about whether the approval left the wallet, so it never lets another one go out.
 */
export const DIRECT_GRANT_HOLD_MS = 20 * 60_000;

/**
 * A direct approval handed to the wallet: `hash` once the wallet answered with one, and `nonce`, the sender's, once the
 * chain showed that transaction from this account (nodes forget a replaced one, so it is kept when first seen).
 */
type DirectGrant = { at: number; attempt: string; hash?: string; nonce?: string };

type DirectGrantRead = { state: "none" } | { state: "held"; grant: DirectGrant } | { state: "unreadable" };

const TX_HASH = /^0x[0-9a-f]{64}$/i;
const NONCE = /^(0|[1-9][0-9]*)$/;

/** None stored, one held, or one that can't be read or isn't a record this code wrote (never taken for none). */
function readDirectGrant(key: string): DirectGrantRead {
  let raw: string | null;
  try {
    const storage = pageLocalStorage();
    if (!storage) return { state: "unreadable" };
    raw = storage.getItem(key);
  } catch {
    return { state: "unreadable" };
  }
  if (raw === null) return { state: "none" };
  try {
    const g = JSON.parse(raw) as Record<string, unknown> | null;
    if (!g || typeof g !== "object" || typeof g.at !== "number" || typeof g.attempt !== "string") return { state: "unreadable" };
    if (g.hash !== undefined && (typeof g.hash !== "string" || !TX_HASH.test(g.hash))) return { state: "unreadable" };
    if (g.nonce !== undefined && (typeof g.nonce !== "string" || !NONCE.test(g.nonce) || g.hash === undefined)) return { state: "unreadable" };
    return { state: "held", grant: { at: g.at, attempt: g.attempt, ...(g.hash ? { hash: g.hash as string } : {}), ...(g.nonce ? { nonce: g.nonce as string } : {}) } };
  } catch {
    return { state: "unreadable" };
  }
}

/** Whether the record was kept (written and read back): the approval is handed over only once it is. */
function writeDirectGrant(key: string, grant: DirectGrant): boolean {
  try {
    const storage = pageLocalStorage();
    if (!storage) return false;
    const value = JSON.stringify(grant);
    storage.setItem(key, value);
    return storage.getItem(key) === value;
  } catch {
    return false;
  }
}

/** Clears `attempt`'s record, and nothing else: another attempt's, or one that can't be read, stays. */
function clearDirectGrant(key: string, attempt: string): void {
  try {
    const read = readDirectGrant(key);
    if (read.state === "held" && read.grant.attempt === attempt) pageLocalStorage()?.removeItem(key);
  } catch {
    // It stays: a record left behind holds the next approval, and is never lost.
  }
}

/**
 * The nonce `held`'s transaction was sent at: the one recorded, or, while the chain still knows it, the one it shows,
 * bound to that hash, this account and this chain (and recorded). Null when nothing shows it.
 */
async function sentNonce(key: string, held: DirectGrant & { hash: string }, auth: ShopAuthorization, account: string, reader: ChainReader): Promise<bigint | null> {
  if (held.nonce !== undefined) return BigInt(held.nonce);
  const tx = await reader.transactionSender?.(auth.chainId, held.hash).catch(() => null);
  if (!tx || tx.from !== account.toLowerCase() || (tx.chainId !== null && tx.chainId !== auth.chainId)) return null;
  const read = readDirectGrant(key);
  if (read.state === "held" && read.grant.attempt === held.attempt && read.grant.hash === held.hash) writeDirectGrant(key, { ...read.grant, nonce: tx.nonce.toString() });
  return tx.nonce;
}

/**
 * Whether `held`'s transaction can no longer land: its receipt (mined or reverted), or this account's mined nonce past the
 * one it was sent at (a wallet's cancel or speed-up used it). A failed read, a transaction the chain doesn't show, or a
 * nonce it never showed prove nothing: it may still land.
 */
async function directGrantSettled(key: string, held: DirectGrant & { hash: string }, auth: ShopAuthorization, account: string, reader: ChainReader): Promise<boolean> {
  if (await reader.receipt(auth.chainId, held.hash).catch(() => null)) return true;
  const nonce = await sentNonce(key, held, auth, account, reader);
  if (nonce === null || !reader.minedTransactionCount) return false;
  const mined = await reader.minedTransactionCount(auth.chainId, account).catch(() => null);
  return mined !== null && mined > nonce;
}

/**
 * A sale's own approval off the relay's chain (an Ethereum sale's), from the buyer's wallet: exactly `cap`, the most the
 * sale can pull (`@shop/checkout/lib/allowance`), never in full and never relayed. An allowance that already covers `cap`
 * is used as it is, with nothing sent. The wallet sends it (`sendAndConfirm` checks its chain and never switches it), the
 * review read right before it is handed over: ended by then, nothing is sent (`GrantCancelledError`).
 *
 * All of it runs under the exact grant's Web Lock (`exactGrantLock`, as `grantExactly`), from the first read to the
 * outcome's record, so two windows never both find no record and both send; without Web Locks nothing is sent. Once the
 * wallet holds the prompt it may send it whatever happens here, so it is recorded first, and until its outcome is known no
 * other direct approval to the same spender goes out from this browser (`DirectGrantInFlightError`): only the wallet
 * turning it down, its receipt, or its sender's nonce mined past it (`directGrantSettled`) releases it, never time. A
 * first failure whose outcome isn't known says so (`DirectGrantUnsettledError`). Never retried here.
 */
export async function grantDirect(opts: DirectGrantOptions): Promise<void> {
  return asGrantCancelled(async () => {
    const { auth, cap } = opts;
    if (auth.kind !== AuthorizationKind.Allowance || cap <= 0n) throw new Error("A direct grant is a positive MANA allowance");
    assertSender({ chainId: auth.chainId, walletKind: opts.walletKind });
    return underGrantLock(opts, () => grantDirectHeld(opts));
  });
}

/** `wait`: how long it waits for the receipt (`sendAndConfirm`'s default unless set). */
type DirectGrantOptions = AuthorizationContext & { auth: ShopAuthorization; cap: bigint; wait?: SendOptions["wait"] };

async function grantDirectHeld(opts: DirectGrantOptions): Promise<void> {
  const { auth, cap, provider, account } = opts;
  const reader = opts.reader ?? readProvider();
  const covered = () =>
    getAuthorizationStatus(auth, account, cap, reader).catch(() => {
      throw new AllowanceUnreadError();
    });
  if (await covered()) return;
  const key = directGrantKey(auth, account);
  const read = readDirectGrant(key);
  if (read.state === "unreadable") throw new DirectGrantRecordError();
  if (read.state === "held") {
    const held = read.grant;
    if (!held.hash) throw new DirectGrantInFlightError(Date.now() - held.at < DIRECT_GRANT_HOLD_MS ? "prompt" : "unknown");
    if (!(await directGrantSettled(key, { ...held, hash: held.hash }, auth, account, reader))) throw new DirectGrantInFlightError("sent");
    clearDirectGrant(key, held.attempt);
    if (await covered()) return;
  }
  const attempt = newAttemptId();
  let handedOver = false;
  let hash: Hex | null = null;
  try {
    await sendAndConfirm({
      provider,
      reader,
      chainId: auth.chainId,
      from: account,
      to: auth.contractAddress,
      data: encodeAuthorizationCall(auth, true, cap),
      what: "The authorization",
      review: opts.review,
      wait: opts.wait,
      // Kept before the wallet is asked: should this page close with the prompt open, the next approval waits for it.
      onHandoff: () => {
        if (!writeDirectGrant(key, { at: Date.now(), attempt })) throw new GrantNotRecordedError();
        handedOver = true;
      },
      // A hash this browser fails to keep leaves the record as it was: held, with no hash.
      onBroadcast: (txHash) => {
        hash = txHash;
        writeDirectGrant(key, { at: Date.now(), attempt, hash: txHash });
      },
    });
    clearDirectGrant(key, attempt);
  } catch (e) {
    if (!handedOver) throw e;
    // Turned down in the wallet: nothing went out.
    if (hash === null && isWalletRefusal(e)) {
      clearDirectGrant(key, attempt);
      throw e;
    }
    // Anything else may still land and stays held: one with a hash until its receipt (a revert's included) or its nonce
    // passed is read on the next attempt. Its nonce is read now, while the chain still shows it.
    if (e instanceof TxRevertedError) throw e;
    if (hash !== null) await sentNonce(key, { at: 0, attempt, hash }, auth, account, reader);
    throw new DirectGrantUnsettledError(hash !== null);
  }
}

const NO_LOCKS = "This browser can't make sure the MANA approval is sent only once, so it wasn't sent.";

const { readPendingGrant, writePendingGrant, replacePendingGrant, clearPendingGrant } = createPendingGrantStore(pageLocalStorage, signedCallMatches);
export { readPendingGrant };

/** Whether a recorded call is `account`'s relayed approve of the recorded amount to `auth`'s spender, at `auth`'s token. */
function signedCallMatches(grant: PendingGrant, auth: ShopAuthorization, account: string): boolean {
  const target = metaTxTargetFor(auth);
  if (!target || grant.to.toLowerCase() !== target.address.toLowerCase()) return false;
  const call = decodeExecuteMetaTransaction(target.metaTx, grant.data);
  return !!call && call.from === account.toLowerCase() && call.functionData.toLowerCase() === encodeAuthorizationCall(auth, true, BigInt(grant.amount)).toLowerCase();
}

/** Whether a recorded grant can still run: while the target's nonce has not passed the one it signed. A failed read is no answer. */
async function pendingGrantOpen(grant: PendingGrant, account: string, reader: ChainReader, target: MetaTxTarget | null): Promise<boolean> {
  try {
    return !target || (await readMetaTxNonce(reader, target, account)) <= BigInt(grant.nonce);
  } catch {
    return true;
  }
}

/**
 * Whether a sale may spend an exact allowance of `amount` now: no exact grant this browser recorded to `auth` can still
 * run (a late one would restore the allowance after the sale), and the allowance covers it. A failed read is a no.
 */
export async function exactAllowanceReady(auth: ShopAuthorization, account: string, amount: bigint, reader: ChainReader = readProvider()): Promise<boolean> {
  const pending = readPendingGrant(auth, account);
  if (pending && (await pendingGrantOpen(pending, account, reader, metaTxTargetFor(auth)))) return false;
  return getAuthorizationStatus(auth, account, amount, reader).catch(() => false);
}

/** Runs `run` under the exact grant's lock, unless the caller holds it: none to take (or no Web Locks) sends nothing. */
async function underGrantLock<T>(opts: AuthorizationContext & { auth: ShopAuthorization }, run: () => Promise<T>): Promise<T> {
  if (opts.grantLockHeld) return run();
  const locks = opts.locks === undefined ? pageLocks() : opts.locks;
  if (!locks) throw new ExactGrantUnavailableError(NO_LOCKS);
  const release = await webLock(locks, exactGrantLock(opts.auth, opts.account));
  if (!release) throw new GrantInProgressElsewhereError();
  try {
    return await run();
  } finally {
    release();
  }
}

/**
 * Grants exactly `amount` (the CreditsManager's gap), never beside another exact grant that may still run: a sale could
 * spend one allowance and a late approve restore it. Everything happens under the grant's Web Lock (`exactGrantLock`),
 * taken before the wallet is asked anything, so two windows never both find no record and both send.
 *
 * A recorded grant is reconciled first, by the target's nonce: past the one it signed it can never run, and its record
 * goes. While it can, nothing new is signed and the allowance does not matter (another grant may cover it, and spending
 * that leaves the recorded one to land after the sale): for the same amount, past `PENDING_GRANT_HOLD_MS`, that same signed
 * execution goes to the relay again (whichever of its sends runs, it runs once); otherwise `AuthorizationPendingError`.
 *
 * A new grant goes through the relay only, recorded before it may leave (one this browser cannot record is not sent,
 * `GrantNotRecordedError`). The wallet never sends one: its approve consumes no meta-transaction nonce, so nothing would
 * reconcile it. Without the relay, or when it proves nothing was sent, nothing goes out (`ExactGrantUnavailableError`, or
 * the relay's own refusal). A successful receipt for the hash the relay answered retires no record on its own: the record
 * goes once the target's nonce has passed the one it signed, and the allowance then says whether the grant is in place.
 */
async function grantExactly(opts: AuthorizationContext & { auth: ShopAuthorization; amount: bigint }): Promise<void> {
  return underGrantLock(opts, () => grantExactlyHeld(opts));
}

async function grantExactlyHeld(opts: AuthorizationContext & { auth: ShopAuthorization; amount: bigint }): Promise<void> {
  const { auth, amount, provider, account } = opts;
  const reader = opts.reader ?? readProvider();
  const target = metaTxTargetFor(auth);
  const pending = readPendingGrant(auth, account);
  // A recorded approve that may still run, which a new one at its very nonce replaces (see below).
  let supersede: PendingGrant | null = null;
  if (pending) {
    if (await pendingGrantOpen(pending, account, reader, target)) {
      // Only the relay moves its nonce: without it nothing can, so this says so rather than "still confirming".
      if (!relayRuns(auth.chainId) || !target) throw new ExactGrantUnavailableError();
      if (Date.now() - pending.at < PENDING_GRANT_HOLD_MS) throw new AuthorizationPendingError();
      // Past the hold, the same terms send that same signed call again. Other terms sign a new approve, for this amount,
      // at the recorded one's own nonce: whichever of the two runs, the other never can, so the old amount is never sent
      // for another gap, and a lost approve never keeps this account waiting.
      if (BigInt(pending.amount) === amount) {
        // A cancelled purchase sends nothing, not even again: the recorded approve stays as it is, to reconcile later.
        if (!opts.review.live()) throw new GrantCancelledError();
        return resendPendingGrant(opts, pending, reader);
      }
      supersede = pending;
    } else {
      clearPendingGrant(auth, account, pending);
    }
  }
  if (!supersede && (await getAuthorizationStatus(auth, account, amount, reader))) return;
  if (!relayRuns(auth.chainId) || !target) throw new ExactGrantUnavailableError();
  const attempt = newAttemptId();
  const functionData = encodeAuthorizationCall(auth, true, amount);
  const sent: { grant: PendingGrant | null } = { grant: null };
  try {
    const { txHash } = await relayMetaTransaction({
      provider,
      reader,
      target,
      from: account,
      functionData,
      relayerUrl: opts.relayerUrl,
      fetchImpl: opts.fetchImpl,
      review: opts.review,
      // A replacement is signed only at the replaced one's own nonce, read as exactly that before the wallet is asked.
      ...(supersede ? { exactNonce: BigInt(supersede.nonce) } : {}),
      onSignedCall: ({ to, data, nonce }) => {
        // Signed, not yet recorded or sent: a purchase cancelled meanwhile leaves no record and sends nothing.
        if (!opts.review.live()) throw new GrantCancelledError();
        // Never over another attempt's record (one written by a window without the lock): this one is not sent.
        if (readPendingGrant(auth, account)?.attempt !== supersede?.attempt) throw new AuthorizationPendingError();
        const grant: PendingGrant = { at: Date.now(), attempt, amount: amount.toString(), to, data, nonce: nonce.toString() };
        if (!writePendingGrant(auth, account, grant)) throw new GrantNotRecordedError();
        sent.grant = grant;
      },
    });
    const receipt = await waitForReceipt(reader, auth.chainId, txHash);
    if (!receipt) throw new TxPendingError(txHash, "The authorization");
    if (receipt.status === "reverted") throw new TxRevertedError(receipt, "The authorization");
    await confirmGrant(opts, sent.grant!, amount, reader, target);
  } catch (e) {
    throw await settleFailedGrant(opts, e, sent.grant, supersede, reader, target);
  }
}

/**
 * What a send of an exact grant that failed with `e` leaves recorded, and the error it ends with. `sent`: its record, once
 * written before it left (none: it never got that far). `supersede`: the recorded approve it was to replace, at the same
 * nonce. With the grant's other record rules (`replacePendingGrant`, `confirmGrant`), all of them here.
 */
async function settleFailedGrant(
  opts: AuthorizationContext & { auth: ShopAuthorization },
  e: unknown,
  sent: PendingGrant | null,
  supersede: PendingGrant | null,
  reader: ChainReader,
  target: MetaTxTarget | null,
): Promise<unknown> {
  const { auth, account } = opts;
  // The nonce moved (or reads inconsistent) before a replacement was signed: nothing was asked, the replaced one stays.
  if (e instanceof NonceMovedError) return new AuthorizationPendingError();
  if (sent && !provedNotSent(e)) {
    // Already settled by `confirmGrant` (still confirming, or past its nonce and not in place): as it said.
    if (e instanceof TxPendingError || e instanceof GrantNotInEffectError || e instanceof GrantUncheckedError) return e;
    if (!(e instanceof TxRevertedError)) return new AuthorizationPendingError();
    // A reverted receipt for the hash the relay answered proves nothing on its own: that hash may be another
    // transaction's, and a reverted execution spends no nonce, so this signed approve may still run. Its record stays
    // while its nonce can still be used (or can't be read); only once that nonce has passed can it never run.
    if (await pendingGrantOpen(sent, account, reader, target)) return new AuthorizationPendingError();
  }
  // Never sent (declined, refused before it left, or marked as not sent), or reverted with its nonce passed: its record
  // goes, and nothing goes in its place. One it was to replace goes back in its place, in one write, since that one may
  // still run; should that write fail, the replacement's record stays, at the same nonce, and the sale still waits on it.
  if (supersede && sent) replacePendingGrant(auth, account, sent, supersede);
  else clearPendingGrant(auth, account, sent);
  return e;
}

/**
 * Settles a recorded grant whose send the relay answered and whose receipt for that hash succeeded. That is not proof on
 * its own (the relay may answer another hash; a reader may lag): the record goes only once the token's nonce has passed
 * the one it signed, and then the allowance says whether the grant is in place. While the nonce is still usable, or can't
 * be read, it stays recorded (`AuthorizationPendingError`); past it with the allowance read short, it didn't take effect
 * (`GrantNotInEffectError`), and the next try grants anew; with the allowance unread, that is unknown (`GrantUncheckedError`).
 */
async function confirmGrant(opts: AuthorizationContext & { auth: ShopAuthorization }, grant: PendingGrant, amount: bigint, reader: ChainReader, target: MetaTxTarget | null): Promise<void> {
  const { auth, account } = opts;
  if (await pendingGrantOpen(grant, account, reader, target)) throw new AuthorizationPendingError();
  clearPendingGrant(auth, account, grant);
  let inPlace: boolean;
  try {
    inPlace = await getAuthorizationStatus(auth, account, amount, reader);
  } catch {
    throw new GrantUncheckedError();
  }
  if (!inPlace) throw new GrantNotInEffectError();
}

/** The recorded approve, sent again exactly as signed. Its record goes as a first send's does (`confirmGrant`). */
async function resendPendingGrant(opts: AuthorizationContext & { auth: ShopAuthorization }, grant: PendingGrant, reader: ChainReader): Promise<void> {
  const { auth, account } = opts;
  try {
    const txHash = await relaySignedMetaTransaction({ from: account, to: grant.to, data: grant.data, relayerUrl: opts.relayerUrl, fetchImpl: opts.fetchImpl, review: opts.review });
    const receipt = await waitForReceipt(reader, auth.chainId, txHash);
    if (!receipt) throw new TxPendingError(txHash, "The authorization");
    if (receipt.status === "reverted") throw new TxRevertedError(receipt, "The authorization");
    await confirmGrant(opts, grant, BigInt(grant.amount), reader, metaTxTargetFor(auth));
  } catch (e) {
    // Refused, reverted (its nonce may be spent already) or lost: still reconciled by its nonce on the next try. Settled
    // by `confirmGrant` (still confirming, or past its nonce and not in place): as it said.
    throw e instanceof TxPendingError || e instanceof GrantNotInEffectError || e instanceof GrantUncheckedError ? e : new AuthorizationPendingError();
  }
}

/** `amount`: an allowance granted at exactly that value instead of in full (see `encodeAuthorizationCall`, `grantExactly`). */
/**
 * Sets `auth` on or off. A grant whose review ended before it was signed or sent (`ReviewToken`) throws
 * `GrantCancelledError`: nothing of it was recorded or sent.
 */
export async function setAuthorization(opts: AuthorizationContext & { auth: ShopAuthorization; active: boolean; amount?: bigint }): Promise<void> {
  return asGrantCancelled(() => setAuthorizationNow(opts));
}

async function setAuthorizationNow(opts: AuthorizationContext & { auth: ShopAuthorization; active: boolean; amount?: bigint }): Promise<void> {
  const { auth, active, provider, account } = opts;
  if (opts.amount !== undefined && (auth.kind !== AuthorizationKind.Allowance || opts.amount <= 0n || !active)) {
    throw new Error("An exact amount is granted only as a positive MANA allowance");
  }
  if (opts.amount !== undefined) return grantExactly({ ...opts, amount: opts.amount });
  const reader = opts.reader ?? readProvider();
  const functionData = encodeAuthorizationCall(auth, active, opts.amount);
  const target = metaTxTargetFor(auth);
  // Off the relay's chain (an Ethereum approval), only a wallet that pays its own gas sends it: anything else, nothing.
  assertSender({ chainId: auth.chainId, walletKind: opts.walletKind });
  if (target && relayRuns(auth.chainId)) {
    try {
      const { txHash } = await relayMetaTransaction({
        provider,
        reader,
        target,
        from: account,
        functionData,
        relayerUrl: opts.relayerUrl,
        fetchImpl: opts.fetchImpl,
        // Read before the wallet is asked and again once it has signed, before the relay: a purchase gone meanwhile sends
        // no approval for it.
        review: opts.review,
      });
      const receipt = await waitForReceipt(reader, auth.chainId, txHash);
      if (!receipt) throw new TxPendingError(txHash, "The authorization");
      if (receipt.status === "reverted") throw new TxRevertedError(receipt, "The authorization");
      return;
    } catch (e) {
      if (isSignatureDeclined(e) || e instanceof TxPendingError || e instanceof ReviewEndedError) throw e;
      // Unlike a purchase, this falls back to the wallet even when the relay may have sent the
      // call (`relayer-unreachable`): the same change applied twice leaves it applied once, so the
      // cost is a second prompt and its gas, and a web3 buyer can still approve or revoke while the
      // relay is down. The risk taken: the relayed call may still land later, after the wallet sent
      // the opposite change meanwhile (the wallet's own transaction does not consume the
      // meta-transaction nonce). A late relayed grant turns back on an authorization revoked since,
      // and a late relayed revoke turns off one granted again since. Accepted, not handled.
      const fallback = canPayGasItself(opts.walletKind) && (await onChain(provider, auth.chainId));
      if (!fallback) throw e;
    }
  }
  await sendAndConfirm({
    provider,
    reader,
    chainId: auth.chainId,
    from: account,
    to: auth.contractAddress,
    data: functionData,
    what: "The authorization",
    // Read right before the wallet is asked to send it: a purchase gone by now isn't approved for.
    review: opts.review,
  });
}

/**
 * Grants `auth` unless it already covers `requiredWei`. With `exact`, an allowance short of `requiredWei` is set to exactly
 * `requiredWei`, never more (the spender that pulls a credits + MANA gap), and only once no recorded exact grant can still
 * run (`grantExactly`); otherwise it is granted in full.
 */
export async function ensureAuthorization(opts: AuthorizationContext & { auth: ShopAuthorization; requiredWei?: bigint; exact?: boolean }): Promise<void> {
  return asGrantCancelled(() => ensureAuthorizationNow(opts));
}

async function ensureAuthorizationNow(opts: AuthorizationContext & { auth: ShopAuthorization; requiredWei?: bigint; exact?: boolean }): Promise<void> {
  if (opts.exact && (opts.requiredWei === undefined || opts.requiredWei <= 0n)) {
    throw new Error("An exact allowance needs a positive amount");
  }
  const { exact, requiredWei, ...rest } = opts;
  // Exact: a recorded grant is reconciled before the allowance is read (one another grant covers does not retire it).
  if (exact) return grantExactly({ ...rest, amount: requiredWei! });
  const authorized = await getAuthorizationStatus(opts.auth, opts.account, requiredWei, opts.reader ?? readProvider());
  if (authorized) return;
  await setAuthorizationNow({ ...rest, active: true });
}

/** A review that ended inside a grant (read by the relay or the wallet's send) is the grant's cancellation, as its callers say it. */
async function asGrantCancelled<T>(run: () => Promise<T>): Promise<T> {
  try {
    return await run();
  } catch (e) {
    throw e instanceof ReviewEndedError && !(e instanceof GrantCancelledError) ? new GrantCancelledError() : e;
  }
}

export function needsApprovalStep(walletKind: WalletKind | null | undefined, isAuthorized: boolean): boolean {
  return showsWalletConfirmations(walletKind) && !isAuthorized;
}

export function getManaSpendingAuthorization(chainId: ChainId, spenderAddress: string): ShopAuthorization {
  return { kind: AuthorizationKind.Allowance, contractAddress: requireContracts(chainId).mana.address, spenderAddress: spenderAddress.toLowerCase(), chainId };
}

