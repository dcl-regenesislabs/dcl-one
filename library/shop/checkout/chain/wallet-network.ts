// from: shop@94584a5c:app/src/lib/network.ts, app/src/hooks/useWalletChain.ts
// The wallet's network: reading it, and changing it only when the buyer asked for that. Built on
// the shared EIP-1193 provider contract. `requestChainSwitch` must
// run inside the buyer's own click: wallets refuse `wallet_*` requests they cannot attribute to a
// gesture (-32006 / 4100), and a declined switch (4001) is an answer, not an error to retry around.

import { CHAIN, chainLabel } from "../../model/chain";

export type WalletRequests = { request(args: { method: string; params?: unknown[] }): Promise<unknown> };

export const USER_REJECTED = 4001;
const UNKNOWN_CHAIN = 4902;

/** Amoy is not in most wallets by default, so switching to it can need an add first (EIP-3085). */
export const AMOY_ADD_PARAMS = {
  chainId: "0x13882",
  chainName: "Polygon Amoy",
  nativeCurrency: { name: "POL", symbol: "POL", decimals: 18 },
  // A wallet keeps this as its Amoy endpoint and sends through it, so it must accept writes and fee history:
  // Decentraland's relay is read-only.
  rpcUrls: ["https://polygon-amoy-bor-rpc.publicnode.com"],
  blockExplorerUrls: ["https://amoy.polygonscan.com"],
};

export class WrongNetworkError extends Error {
  override name = "WrongNetworkError";
  constructor(
    readonly current: number,
    readonly required: number,
  ) {
    super(`Wallet is on ${chainLabel(current)}, but this runs on ${chainLabel(required)}`);
  }
}

export function isWrongNetworkError(e: unknown): e is WrongNetworkError {
  return e instanceof WrongNetworkError || (e as { name?: string } | null)?.name === "WrongNetworkError";
}

export function isUserRejection(e: unknown): boolean {
  return (e as { code?: unknown } | null)?.code === USER_REJECTED;
}

/** The chain the wallet is on right now (`eth_chainId`, never a cached network). Throws on a bad answer. */
export async function readChainId(provider: WalletRequests): Promise<number> {
  const raw = (await provider.request({ method: "eth_chainId" })) as string | number;
  const parsed = typeof raw === "string" ? Number.parseInt(raw, 16) : Number(raw);
  if (!Number.isSafeInteger(parsed) || parsed <= 0) throw new Error(`Wallet answered eth_chainId with an unusable value: ${String(raw)}`);
  return parsed;
}

/** Refuses to continue unless the wallet is already on `chainId`. Never prompts, never switches. */
export async function requireChain(provider: WalletRequests, chainId: number): Promise<void> {
  const current = await readChainId(provider);
  if (current !== chainId) throw new WrongNetworkError(current, chainId);
}

/** Asks the wallet to change networks. Call ONLY from the buyer's click. */
export async function requestChainSwitch(provider: WalletRequests, chainId: number): Promise<void> {
  try {
    await provider.request({ method: "wallet_switchEthereumChain", params: [{ chainId: `0x${chainId.toString(16)}` }] });
  } catch (e) {
    if ((e as { code?: number }).code === UNKNOWN_CHAIN && chainId === CHAIN.AMOY) {
      await provider.request({ method: "wallet_addEthereumChain", params: [AMOY_ADD_PARAMS] });
      return;
    }
    throw e;
  }
}

/**
 * Did the WALLET refuse the request as unauthorized (-32006 / 4100, or an HTTP 401 inside a provider
 * error)? Never a contract problem, though providers dress it up as a revert. Matched on codes only,
 * walking the nested errors wallets stack up; a message match would also catch our own API's 401s.
 */
export function isWalletUnauthorizedError(e: unknown, depth = 0): boolean {
  if (!e || typeof e !== "object" || depth > 4) return false;
  const err = e as { code?: unknown; data?: { httpStatus?: number }; error?: unknown; cause?: unknown };
  if (err.code === -32006 || err.code === 4100) return true;
  if (err.data?.httpStatus === 401) return true;
  return isWalletUnauthorizedError(err.error, depth + 1) || isWalletUnauthorizedError(err.cause, depth + 1);
}

/**
 * What an account is by the bytecode a node read for it: `eoa` only for exactly `0x`, `contract` for one or more whole bytes
 * of hex, and `unknown` for anything else (a failed read, half a byte, not hex at all). Every reader of an account's kind
 * goes through this one classification, so an answer is never a contract in one place and inconclusive in another.
 * An EIP-7702 delegated account (`0xef0100` and an address) is a contract here, on purpose: its sends may run through its
 * delegate as a call to itself, so it is followed as a smart wallet is (fails safe), never kept by a call it may not carry.
 */
export function accountCodeKind(code: unknown): "eoa" | "contract" | "unknown" {
  if (code === "0x") return "eoa";
  return typeof code === "string" && /^0x(?:[0-9a-fA-F]{2})+$/.test(code) ? "contract" : "unknown";
}
