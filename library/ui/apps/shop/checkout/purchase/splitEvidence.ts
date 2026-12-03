// What the chain says about ONE purchase paid with Credits and MANA together (a split), the web Shop's or /play's. Its terms are kept
// before its sale is signed (the buyer, the chain, the CreditsManager, the credit the node issued, the credit's exact
// value C, the MANA gap G and the external call as reviewed), and an execution counts as this purchase only when it
// carries exactly those terms: the buyer's meta-transaction to that manager, spending that credit, crediting C, taking G
// from the wallet, for that call. Exact sizing proves the amount, not which item a credit bought, so neither a successful
// receipt for a hash the relay answered nor the credit's SETTLED record is enough on its own: the transaction itself is
// read and matched. A revert is narrower still: it proves only that THAT invocation failed, so it counts as this purchase's
// only for the exact bytes this surface dispatched (`envelope`); the same terms signed again, or sent with another
// external-call salt, are another invocation, which a revert of one says nothing about.

import { decodeFunctionData, keccak256, type Hex } from 'viem'
import { CREDITS_MANAGER_ABI, OFFCHAIN_META_TX_ABI } from '@shop/checkout/chain/abi'
import { defaultSleep, type TxReceipt } from '../chain/rpc'
import type { SplitSale } from '@shop/checkout/purchase/splitSale'
export { isSplitSale, type SplitSale } from '@shop/checkout/purchase/splitSale'
import { idToSalt } from './encoding'

/**
 * The two chain reads attribution needs: a transaction's target and input (and its sender, when the reader has it), and
 * its receipt (null when unknown).
 */
export interface SplitEvidenceReader {
  transaction(chainId: number, hash: string): Promise<SplitTransaction | null>
  receipt(chainId: number, hash: string): Promise<TxReceipt | null>
}

/**
 * A transaction as attribution reads it. `from` is only needed for a useCredits the buyer's wallet sent itself (the web
 * Shop's fallback when the relay proved it sent nothing); a relayed one names its buyer inside the call.
 */
export type SplitTransaction = { to: string | null; input: Hex; from?: string | null }

/**
 * - `bought`: a mined, successful execution of exactly this purchase;
 * - `reverted`: the very bytes this purchase dispatched (`SplitSale.envelope`), mined and reverted: that invocation failed
 *   (the same execution may still run in another transaction: what the node's record of the credit says comes first).
 *   Only the in-world Shop acts on it (an own revert there waits on the node's record by name); the web Shop's
 *   `settleSplitHold` holds it as it holds `unknown`. The envelope is kept on both surfaces so that both can tell it;
 * - `other`: the buyer's useCredits spending this very credit, alone or in a batch, on other terms (another venue,
 *   function, call, share or gap), mined and successful: the credit went into another purchase;
 * - `foreign`: provably not this purchase (its hash is no sale's own), and nothing of where this credit went: a useCredits
 *   by another account or of other credits (a record that points at it is wrong, not proof), or the buyer's call of this
 *   credit on other terms that isn't seen to succeed (reverted, it spent nothing; not mined yet, it proves nothing);
 * - `unreadable`: a transaction read, whose wrapper or target this page can't read as a useCredits at the manager (a smart
 *   wallet's call to itself, a bundle through an EntryPoint): its destination alone says nothing about where the credit
 *   went, so it is no answer either way, as `unknown` is; a caller may tell the two apart (a Credits part's node record);
 * - `unknown`: nothing that says either way: no transaction or receipt yet, a read that failed, or a revert of these terms
 *   in bytes other than the ones dispatched (or with none kept to compare).
 */
export type SplitOutcome = 'bought' | 'reverted' | 'other' | 'foreign' | 'unreadable' | 'unknown'

/** A Credits part's sale as kept before it was signed (no MANA gap): the same terms a split's are read by. */
export type CreditSale = SplitSale

const lower = (v: unknown): string => (typeof v === 'string' ? v.toLowerCase() : '')

/** The identity of dispatched bytes (`SplitSale.envelope`): their keccak256, the same on every surface. */
export function splitEnvelope(dispatched: Hex): Hex {
  return keccak256(dispatched)
}

/**
 * What `tx` says of the sale: `match` (the buyer's useCredits at the sale's manager carrying exactly its terms, relayed or
 * sent by the buyer's own wallet), `other` (the buyer's useCredits spending this very credit, alone or in a batch, on
 * other terms: the credit went into something else), `foreign` (a useCredits by another account or of other credits: not
 * this sale, and nothing of where its credit went) or `unreadable` (another target or wrapper, calldata this page can't
 * decode, or a direct call whose sender the reader didn't give).
 */
export function readSale(tx: SplitTransaction, sale: SplitSale): 'match' | 'other' | 'foreign' | 'unreadable' {
  if (lower(tx.to) !== lower(sale.manager)) return 'unreadable'
  let user: string
  let inner: Hex
  try {
    const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: tx.input })
    if (meta.functionName !== 'executeMetaTransaction') return 'unreadable'
    user = meta.args[0] as string
    inner = meta.args[1] as Hex
  } catch {
    // Not relayed: the call itself, sent by the wallet that pays, which is the transaction's sender.
    if (!tx.from) return 'unreadable'
    user = tx.from
    inner = tx.input
  }
  let args
  try {
    const call = decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data: inner })
    if (call.functionName !== 'useCredits') return 'unreadable'
    ;[args] = call.args
  } catch {
    return 'unreadable'
  }
  const salt = lower(idToSalt(sale.creditId))
  if (lower(user) !== lower(sale.buyer) || !args.credits.some((c) => lower(c.salt) === salt)) return 'foreign'
  const creditWei = BigInt(sale.creditWei)
  const call = args.externalCall
  const [credit] = args.credits
  const same =
    args.credits.length === 1 &&
    credit !== undefined &&
    credit.value === BigInt(sale.creditValueWei ?? sale.creditWei) &&
    args.maxCreditedValue === creditWei &&
    args.maxUncreditedValue === BigInt(sale.gapWei) &&
    args.customExternalCallSignature === '0x' &&
    lower(call.target) === lower(sale.target) &&
    lower(call.selector) === lower(sale.selector) &&
    lower(call.data) === lower(sale.callData)
  return same ? 'match' : 'other'
}

/** Whether `tx` is the buyer's relayed useCredits at the sale's manager, carrying exactly the sale's terms. */
export function carriesSale(tx: SplitTransaction, sale: SplitSale): boolean {
  return readSale(tx, sale) === 'match'
}

/** How long the one second look at a transaction waits, when its receipt is read and the transaction itself isn't yet. */
export const SPLIT_TX_RETRY_MS = 1_000

/**
 * What the transaction at `hash` says about the sale (see SplitOutcome). A read that fails is `unknown`, never `other`. A
 * node that serves a receipt a moment before the transaction it is for gets one more look, `SPLIT_TX_RETRY_MS` later
 * (`sleep` stands in for the wait in tests), so a mined purchase isn't left confirming for that alone.
 */
export async function splitExecution(
  evidence: SplitEvidenceReader,
  sale: SplitSale,
  hash: string,
  opts: { sleep?: (ms: number) => Promise<void> } = {}
): Promise<SplitOutcome> {
  let receipt: TxReceipt | null
  let tx: SplitTransaction | null
  try {
    ;[receipt, tx] = await Promise.all([evidence.receipt(sale.chainId, hash), evidence.transaction(sale.chainId, hash)])
  } catch {
    return 'unknown'
  }
  if (!tx && receipt) {
    await (opts.sleep ?? defaultSleep)(SPLIT_TX_RETRY_MS)
    tx = await evidence.transaction(sale.chainId, hash).catch(() => null)
  }
  if (!tx) return 'unknown'
  const read = readSale(tx, sale)
  if (read === 'unreadable') return 'unreadable'
  if (read === 'foreign') return 'foreign'
  // Its credit spent on another purchase needs that call to have run: a receipt that it succeeded. Without one, it is only
  // not this sale.
  if (read === 'other') return receipt?.status === 'success' ? 'other' : 'foreign'
  if (!receipt) return 'unknown'
  // A success carrying the terms is the purchase, whatever bytes carried it; a revert is only that invocation's.
  if (receipt.status === 'success') return 'bought'
  return sale.envelope !== undefined && lower(splitEnvelope(tx.input)) === lower(sale.envelope) ? 'reverted' : 'unknown'
}
