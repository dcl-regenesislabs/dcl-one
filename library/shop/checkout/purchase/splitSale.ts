import type { Hex } from "viem";

/**
 * A sale paid with Credits as kept before it was signed: what an execution must carry to count as this purchase. A split's
 * (Credits and MANA together), or a Credits part's whose credits pay it all (`CreditSale`, with `creditValueWei`).
 */
export interface SplitSale {
  buyer: string
  chainId: number
  manager: string
  /** The credit the node issued for it (its id, whose salt the call spends). */
  creditId: string
  /** The credit's exact value C and the MANA gap G, in wei. */
  creditWei: string
  gapWei: string
  /**
   * The credit's own value, in wei, where it isn't the signed cap `creditWei`: a Credits group paid by its credits (one
   * credit, the node's value with its headroom, under the cap the node signed). A split's credit is exactly its cap.
   */
  creditValueWei?: string
  /** The external call as reviewed: its venue (`target`), its function (`selector`) and its data (price, coupon, buyer). */
  target: string
  selector: Hex
  callData: Hex
  /**
   * The identity of what was dispatched (`splitEnvelope` of its exact bytes), kept before they left: the relayed execution
   * as signed (the `data` the relay sends to the manager, `transactionData.params[1]`), or the useCredits call the
   * buyer's wallet was handed. Only a revert of these very bytes is this sale's; none kept, no revert is.
   */
  envelope?: Hex
  /** Its line in the hold the web Shop and /play share (shop/checkout/purchase/splitHold), and the attempt it wrote there. */
  hold?: { line: string; attempt: string }
  /**
   * When the issued credit stops being spendable (unix seconds), kept with its terms before anything was sent, so finding
   * the sale out never depends on another record. None on a sale kept before it was: no expiry of its own to prove.
   */
  creditExpiresAt?: number
}

/** Whether a structurally valid shape for a split sale (a ledger record read back, say). */
export function isSplitSale(v: unknown): v is SplitSale {
  if (!v || typeof v !== 'object') return false
  const s = v as Record<string, unknown>
  const hex = (x: unknown): boolean => typeof x === 'string' && /^0x[0-9a-fA-F]*$/.test(x)
  const digits = (x: unknown): boolean => typeof x === 'string' && /^\d+$/.test(x)
  return (
    hex(s.buyer) &&
    typeof s.chainId === 'number' &&
    Number.isSafeInteger(s.chainId) &&
    hex(s.manager) &&
    typeof s.creditId === 'string' &&
    s.creditId.length > 0 &&
    digits(s.creditWei) &&
    digits(s.gapWei) &&
    (s.creditValueWei === undefined || digits(s.creditValueWei)) &&
    hex(s.target) &&
    hex(s.selector) &&
    hex(s.callData) &&
    (s.envelope === undefined || (typeof s.envelope === 'string' && /^0x[0-9a-fA-F]{64}$/.test(s.envelope))) &&
    (s.hold === undefined ||
      (typeof s.hold === 'object' && s.hold !== null && typeof (s.hold as Record<string, unknown>).line === 'string' && typeof (s.hold as Record<string, unknown>).attempt === 'string')) &&
    (s.creditExpiresAt === undefined || (typeof s.creditExpiresAt === 'number' && Number.isSafeInteger(s.creditExpiresAt)))
  )
}
