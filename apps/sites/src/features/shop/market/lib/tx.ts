// from: shop@94584a5c:app/src/lib/tx-confirm.ts, app/src/lib/buy.ts (the direct, wallet-broadcast legs)
// Wallet writes on the Shop's EIP-1193 seam instead of an ethers signer. The wallet broadcasts, so it must
// already be on the transaction's chain: this only CHECKS (`requireChain`), moving the wallet is the
// seller's own click (the network notice's switch button), never a side effect of the action. A receipt
// is read from the target chain's RPC; a mined revert is final, a missing receipt is "pending", never a
// failure to retry around (re-sending could run a transfer or a mint twice).

import { assertReviewLive, type ReviewToken } from "@shop/model/review";
import { encodeFunctionData, type Abi } from "viem";

import type { Eip1193Provider } from "@web-core/auth/eip1193";
import type { ChainId } from "@shop/model/chain";
import { isUserRejection, requireChain } from "@shop/checkout/chain/wallet-network";
import { rpc } from "./rpc";

export class TxRevertedError extends Error {
  override name = "TxRevertedError";
  constructor(readonly txHash: string) {
    super("The transaction was reverted on chain.");
  }
}

/** No receipt yet: the transaction may still mine. Show it as pending, never retry it. */
export class TxPendingError extends Error {
  override name = "TxPendingError";
  constructor(
    readonly txHash: string,
    what: string,
  ) {
    super(`${what} is still pending. It may still complete; check again in a moment.`);
  }
}

export function isTxPending(e: unknown): e is TxPendingError {
  return (e as { name?: string } | null)?.name === "TxPendingError";
}

/** A buy dialog's answer when the sale went out and its wait ran out: it may still complete, and is never sent again. */
export const SALE_STILL_PENDING = "The purchase was sent and is still confirming. It was not sent twice; check your activity in a moment.";

/** A buy dialog's answer when the wait that ran out was the MANA approval's: the sale itself was never sent. */
export const APPROVAL_STILL_PENDING = "Your MANA approval is still confirming, so nothing was bought yet. Close this and buy again once it confirms.";

/** A buy dialog's answer when the MANA approval reverted: the sale was never sent. */
export const APPROVAL_REVERTED = "Your MANA approval failed on-chain, so nothing was bought. Buy again to send a new one.";

/**
 * The wallet is no longer on the account a write was decided for: that write was not signed or sent. `approvalSent`
 * says a MANA approval had already gone out for the purchase it stopped.
 */
export class WalletAccountChangedError extends Error {
  override name = "WalletAccountChangedError";
  readonly approvalSent: boolean;
  constructor(opts: { approvalSent?: boolean } = {}) {
    super(
      opts.approvalSent
        ? "Your MANA approval went out, but your wallet then switched accounts, so the purchase stopped before it was sent and nothing was bought. Switch back to the account you started with and buy again."
        : "Your wallet switched accounts during the purchase. Nothing was sent; switch back to the account you started with and try again.",
    );
    this.approvalSent = !!opts.approvalSent;
  }
}

/** An earlier MANA approval decision for the same account and spender has not ended (a wallet prompt, or its receipt). */
export class ApprovalBusyError extends Error {
  override name = "ApprovalBusyError";
  constructor() {
    super("Another MANA approval for this account is still in progress. Try again after it finishes. This attempt sent nothing.");
  }
}

/** How long one chain read may take before it counts as a failed read. */
export const READ_TIMEOUT_MS = 15_000;

/** A wallet or chain read that did not answer in time: the step waiting on it went no further. */
export class ReadTimeoutError extends Error {
  override name = "ReadTimeoutError";
  constructor() {
    super("Your wallet or the network took too long to answer, so this step was not sent. Try again in a moment.");
  }
}

/** `read`, or a ReadTimeoutError once `ms` have passed without an answer (the read itself is left to finish). */
export function bounded<T>(read: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new ReadTimeoutError()), ms);
  });
  return Promise.race([read, late]).finally(() => clearTimeout(timer));
}

export function isTxReverted(e: unknown): e is TxRevertedError {
  return (e as { name?: string } | null)?.name === "TxRevertedError";
}

/** The wallet declined (4001), or said so in words (EIP-1193 wallets vary). */
export function declined(e: unknown): boolean {
  if (isUserRejection(e)) return true;
  return /user (rejected|denied)/i.test((e as { message?: string } | null)?.message ?? "");
}

/**
 * How a MANA buy (approve, then the sale) that threw ended, for its dialog. `sent` is the sale's hash once its
 * `onSubmitted` had it: only that says the sale went out. A wait that ran out or a revert before it was the MANA
 * approval's. An approval still confirming carries its hash, and a second Buy then would send a second approval,
 * so that answer offers none.
 */
export type PurchaseFailure = { kind: "pending"; txHash: string } | { kind: "approval-pending"; txHash: string } | { kind: "error"; message: string };

export function purchaseFailure(e: unknown, sent: string | null): PurchaseFailure {
  if (isTxPending(e)) return sent ? { kind: "pending", txHash: sent } : { kind: "approval-pending", txHash: e.txHash };
  if (declined(e)) return { kind: "error", message: "You cancelled the request in your wallet. Nothing was bought." };
  if (isTxReverted(e))
    return { kind: "error", message: sent ? "The purchase failed on-chain: the listing may have been sold or cancelled. Nothing was bought." : APPROVAL_REVERTED };
  if (sent) return { kind: "pending", txHash: sent };
  return { kind: "error", message: (e as Error)?.message || "We couldn't complete the purchase. Nothing was bought." };
}

export async function walletAccount(provider: Eip1193Provider): Promise<string> {
  const accounts = (await provider.request({ method: "eth_accounts" })) as string[] | undefined;
  const account = accounts?.[0];
  if (!account) throw new Error("Connect your wallet to continue.");
  return account.toLowerCase();
}

export type WriteCall = {
  chainId: ChainId;
  to: string;
  abi: Abi;
  functionName: string;
  args: readonly unknown[];
  value?: bigint;
  /** The account this call was decided for: another one on the wallet throws WalletAccountChangedError, unprompted. */
  account?: string;
  /** Bound on the wallet's network and account reads before the prompt: a late answer ends the call unprompted. */
  readTimeoutMs?: number;
  /**
   * The buyer's confirmation this call is for (`@shop/model/review`): read after the network and account reads, right
   * before the wallet is asked. Ended, nothing is asked of it (`ReviewEndedError`).
   */
  review: ReviewToken;
};

/** Sends one contract call from the wallet. Throws WrongNetworkError without prompting on another chain. */
export async function sendCall(provider: Eip1193Provider, call: WriteCall): Promise<string> {
  const read = <T>(r: Promise<T>) => (call.readTimeoutMs !== undefined ? bounded(r, call.readTimeoutMs) : r);
  await read(requireChain(provider, call.chainId));
  const from = await read(walletAccount(provider));
  if (call.account && from !== call.account.toLowerCase()) throw new WalletAccountChangedError();
  const data = encodeFunctionData({ abi: call.abi, functionName: call.functionName, args: call.args } as never);
  const tx: Record<string, string> = { from, to: call.to, data };
  if (call.value) tx.value = `0x${call.value.toString(16)}`;
  assertReviewLive(call.review);
  const hash = (await provider.request({ method: "eth_sendTransaction", params: [tx] })) as string;
  if (typeof hash !== "string" || !/^0x[0-9a-fA-F]{64}$/.test(hash)) throw new Error("The wallet did not return a transaction hash.");
  return hash;
}

type Receipt = { status?: string; transactionHash?: string; blockNumber?: string } | null;

export type WaitOptions = {
  timeoutMs?: number;
  pollMs?: number;
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
  /** Bound on each read (READ_TIMEOUT_MS by default): a read that takes longer counts as a failed one. */
  readTimeoutMs?: number;
};

const realSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** Polls the target chain for the receipt. Resolves on success; TxRevertedError on a revert; TxPendingError on timeout. */
export async function waitForReceipt(chainId: ChainId, txHash: string, what = "The transaction", opts: WaitOptions = {}): Promise<string> {
  const timeoutMs = opts.timeoutMs ?? 180_000;
  const pollMs = opts.pollMs ?? 3_000;
  const sleep = opts.sleep ?? realSleep;
  const now = opts.now ?? Date.now;
  const started = now();
  for (;;) {
    let receipt: Receipt = null;
    try {
      receipt = await bounded(rpc<Receipt>(chainId, "eth_getTransactionReceipt", [txHash]), opts.readTimeoutMs ?? READ_TIMEOUT_MS);
    } catch {
      // A failed (or unanswered) read is not a revert: keep waiting until the deadline.
    }
    if (receipt?.status === "0x1") return txHash;
    if (receipt?.status === "0x0") throw new TxRevertedError(txHash);
    if (now() - started >= timeoutMs) throw new TxPendingError(txHash, what);
    await sleep(pollMs);
  }
}

export type TypedData = {
  domain: Record<string, unknown>;
  types: Record<string, readonly { name: string; type: string }[]>;
  primaryType: string;
  message: Record<string, unknown>;
};

function jsonSafe(value: unknown): unknown {
  if (typeof value === "bigint") return value.toString();
  if (Array.isArray(value)) return value.map(jsonSafe);
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, jsonSafe(v)]));
  return value;
}

/**
 * `eth_signTypedData_v4`, with the EIP712Domain type derived from the domain's fields. `review` is read right before the
 * wallet is asked; whatever posts the signature reads it again once it is back.
 */
export async function signTypedData(provider: Eip1193Provider, account: string, data: TypedData, review: ReviewToken): Promise<`0x${string}`> {
  assertReviewLive(review);
  const domainFields: { name: string; type: string }[] = [];
  if ("name" in data.domain) domainFields.push({ name: "name", type: "string" });
  if ("version" in data.domain) domainFields.push({ name: "version", type: "string" });
  if ("chainId" in data.domain) domainFields.push({ name: "chainId", type: "uint256" });
  if ("verifyingContract" in data.domain) domainFields.push({ name: "verifyingContract", type: "address" });
  if ("salt" in data.domain) domainFields.push({ name: "salt", type: "bytes32" });
  const payload = JSON.stringify(
    jsonSafe({ types: { EIP712Domain: domainFields, ...data.types }, domain: data.domain, primaryType: data.primaryType, message: data.message }),
  );
  const signature = (await provider.request({ method: "eth_signTypedData_v4", params: [account, payload] })) as string;
  if (typeof signature !== "string" || !signature.startsWith("0x")) throw new Error("The wallet returned an invalid signature.");
  return signature as `0x${string}`;
}

/** The chain id as a 32-byte salt: the Decentraland contracts' EIP-712 domain carries the chain there. */
export function chainSalt(chainId: ChainId): `0x${string}` {
  return `0x${chainId.toString(16).padStart(64, "0")}`;
}
