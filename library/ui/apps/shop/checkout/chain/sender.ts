// Which way a call on a chain may leave: the fee-free relay runs calls on the chain this deployment settles on (Polygon,
// or Amoy on a test deployment) and on no other. A call anywhere else (an Ethereum or Sepolia sale, its approval) is
// sent by a wallet that pays its own gas, from the chain it runs on, or not at all.

import type { WalletKind } from "../../session";
import { canPayGasItself } from "@shop/checkout/lib/wallet-kind";
import { gaslessEnabled, settlementChainId } from "./config";

/**
 * Whether `chainId` is off the relay's chain (an Ethereum or Sepolia sale): the relay never runs a call there, whatever
 * gasless is set to. Not the same as the relay not running on the chain it settles on (gasless off, `relayRuns`).
 */
export function offRelayChain(chainId: number): boolean {
  return chainId !== settlementChainId();
}

/** Whether the relay runs a call on `chainId`: gasless on (`gasless`, else this deployment's setting) and the chain it settles on. */
export function relayRuns(chainId: number, gasless: boolean = gaslessEnabled()): boolean {
  return gasless && !offRelayChain(chainId);
}

/** A call off the relay's chain that no one here may send: refused before anything was signed or sent for it. */
export class NoSenderError extends Error {
  override name = "NoSenderError";
}

/**
 * Throws `NoSenderError` unless a call on `chainId` has a way out for this caller, before anything is signed for it (its
 * approval included). On the relay's chain nothing changes here. Off it, the relay never runs it: a relay-only caller (the
 * in-world Shop's) sends nothing, and neither does a wallet that can't pay its own gas (a managed one, or of no known kind).
 */
export function assertSender(opts: { chainId: number; walletKind: WalletKind | null | undefined; relayOnly?: boolean }): void {
  if (!offRelayChain(opts.chainId)) return;
  if (opts.relayOnly) throw new NoSenderError("This goes only through the fee-free relay, which doesn't run on this network, so nothing was sent.");
  if (!canPayGasItself(opts.walletKind)) throw new NoSenderError("On this network only a wallet that pays its own network fee can send this, so nothing was sent.");
}

export function isNoSender(e: unknown): e is NoSenderError {
  return e instanceof NoSenderError || (e as { name?: string } | null)?.name === "NoSenderError";
}
