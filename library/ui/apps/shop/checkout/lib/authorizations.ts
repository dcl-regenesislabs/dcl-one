// from: shop@94584a5c:app/src/lib/authorizations.ts; marketplace@f3956826:webapp/src/components/SettingsPage/SettingsPage.tsx
//       (the MANA/NFT approvals a buyer and seller hold). Marketplace UI: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.
import { ReviewEndedError, type ReviewToken } from "@shop/model/review";
import { decodeFunctionResult, encodeFunctionData, maxUint256, type Hex } from "viem";

import type { Eip1193Provider } from "../../../../../web-core/auth/eip1193";
import type { ChainId } from "@shop/model/chain";
import type { WalletKind } from "../../session";
import { COLLECTION_MINTER_ABI, ERC20_ABI, ERC721_ABI } from "@shop/checkout/chain/abi";
import { gaslessEnabled, rpcUrl } from "../chain/config";
import { assertSender, relayRuns } from "../chain/sender";
import { COLLECTION_V2_DOMAIN, requireContracts } from "../chain/contracts";
import { decodeExecuteMetaTransaction, GaslessUnavailableError, isSignatureDeclined, NonceMovedError, provedNotSent, readMetaTxNonce, relayMetaTransaction, relaySignedMetaTransaction, type MetaTxTarget } from "../chain/metatx";
import { shopChainReader, waitForReceipt, type ChainReader } from "../chain/rpc";
import { sendAndConfirm, TxPendingError, TxRevertedError } from "../chain/wallet";
import { readChainId as activeChainId } from "@shop/checkout/chain/wallet-network";
import { pageLocalStorage } from "../../../../../web-core/pageStorage";
import { createPendingGrantStore, PENDING_GRANT_HOLD_MS, type PendingGrant } from "@shop/checkout/pendingGrant";
export { PENDING_GRANT_HOLD_MS } from "@shop/checkout/pendingGrant";
import { exactGrantLock } from "@shop/checkout/persistenceKeys";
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

/** What `owner` lets `auth`'s spender move of its token now (an allowance's `auth`). */
export async function readAllowance(auth: ShopAuthorization, owner: string, reader: ChainReader = readProvider(), signal?: AbortSignal): Promise<bigint> {
  return decodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", data: await reader.call(auth.chainId, auth.contractAddress, allowanceData(auth, owner), signal) });
}

/** `readAllowance` as of block `block` (the reader's `callAt`): a reader that can't pin a call fails the read. */
export async function readAllowanceAt(auth: ShopAuthorization, owner: string, reader: ChainReader, block: bigint, signal?: AbortSignal): Promise<bigint> {
  if (!reader.callAt) throw new Error("This reader can't read as of a block");
  return decodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", data: await reader.callAt(auth.chainId, auth.contractAddress, allowanceData(auth, owner), block, signal) });
}

function allowanceData(auth: ShopAuthorization, owner: string): Hex {
  return encodeFunctionData({ abi: ERC20_ABI, functionName: "allowance", args: [owner as Hex, auth.spenderAddress as Hex] });
}

export async function getAuthorizationStatus(auth: ShopAuthorization, owner: string, requiredWei?: bigint, reader: ChainReader = readProvider()): Promise<boolean> {
  switch (auth.kind) {
    case AuthorizationKind.Allowance: {
      const allowance = await readAllowance(auth, owner, reader);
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
  /** Relayed grants on or off for this caller (its rail's `gasless`); unset, this deployment's setting. */
  gasless?: boolean;
  /**
   * A grant only through the relay, never sent from the wallet instead (its rail's `relayOnly`: the in-world Shop's,
   * whose sale goes only through the relay, so an approve its wallet paid for could buy nothing the relay won't carry).
   * Another chain, the relay off or no meta-transaction to send: nothing is signed or sent. A relay that refuses it, or
   * whose answer is lost: that error, and the wallet is never asked to send it.
   */
  relayOnly?: boolean;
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
export async function underGrantLock<T>(opts: AuthorizationContext & { auth: ShopAuthorization }, run: () => Promise<T>): Promise<T> {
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
      if (!relayRuns(auth.chainId, opts.gasless ?? gaslessEnabled()) || !target) throw new ExactGrantUnavailableError();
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
  if (!relayRuns(auth.chainId, opts.gasless ?? gaslessEnabled()) || !target) throw new ExactGrantUnavailableError();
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
  // Off the relay's chain (an Ethereum approval), only a wallet that pays its own gas sends it (a relay-only caller's,
  // none): anything else, nothing.
  assertSender({ chainId: auth.chainId, walletKind: opts.walletKind, relayOnly: opts.relayOnly });
  // Where the relay sends it: none off the relay's chain, with the relay off, or for a token with no meta-transaction.
  const relayed = target !== null && relayRuns(auth.chainId, opts.gasless ?? gaslessEnabled()) ? target : null;
  // Relay only, and no relay to run it: nothing is signed, and the wallet never sends it instead.
  if (opts.relayOnly && relayed === null) throw new GaslessUnavailableError("Fee-free approvals are off, so nothing was sent.", "disabled");
  if (relayed !== null) {
    try {
      const { txHash } = await relayMetaTransaction({
        provider,
        reader,
        target: relayed,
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
      // Relay only: refused, lost or reverted, it is never sent from the wallet instead.
      if (opts.relayOnly) throw e;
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
export async function asGrantCancelled<T>(run: () => Promise<T>): Promise<T> {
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

