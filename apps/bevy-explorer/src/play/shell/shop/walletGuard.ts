// The buyer's wallet as ONE confirmed in-world purchase may use it. Bound to that purchase's intent (the
// login's account, the settlement chain, the trusted CreditsManager, the items and where their primary
// sales settle), it forwards only what paying those items with one credit takes, and decodes it first:
//
//  - the account and the chain, and a switch to that chain;
//  - the CreditsManager's meta-transaction, in its exact EIP-712 schema (domain name, version, the
//    manager, the chain as the domain's salt; MetaTransaction{nonce, from, functionData}) and nothing
//    more, for the buyer;
//  - or the same call sent directly from the buyer, with no value;
//  - and in both, `useCredits` itself: one credit, no MANA from the wallet, no more spent than the credit
//    holds, no custom call, and an external call to the sales' own venue that mints or accepts exactly the
//    confirmed items for the buyer: each unit once, as many of each as confirmed, nothing else;
//  - paying with Credits and MANA together (`split`), in two separate permissions, each only as a meta-transaction
//    through the fee-free relay (never sent from the wallet: a direct send beside a relayed one whose answer was lost
//    could both land):
//    - `approve`: MANA's approve of exactly the gap the buyer confirmed to the trusted CreditsManager, only while the
//      buyer's own AUTHORIZE runs it, and nothing else (no sale). It needs no record of the purchase kept, and never
//      counts as handed off;
//    - `sale`: the `useCredits` of exactly the credit the node issued (its salt), worth exactly C, crediting at most C,
//      taking exactly the gap G from the wallet, with exactly the external call reviewed (its price and coupon
//      included), and nothing else (no approve).
//
// Before each signature or transaction it reads the wallet's selected account and checks the login is
// still the one confirmed. Anything else is refused before it reaches the wallet.

import { decodeAbiParameters, decodeFunctionData, getAbiItem, toFunctionSelector, type Hex } from 'viem'
import { idToSalt } from '@ui/shop/checkout/purchase/encoding'
import type { Eip1193Provider } from '@ui/data/auth/wallet'
import { COLLECTION_STORE_ABI, CREDITS_MANAGER_ABI, ERC20_ABI, MARKETPLACE_ABI } from '@shop/checkout/chain/abi'
import { requireContracts, type ContractInfo } from '@ui/shop/checkout/chain/contracts'
import { chainIdSalt, DOMAIN_TYPE, metaTxType } from '@ui/shop/checkout/chain/metatx'
import { RefusedBeforeWallet } from '@ui/shop/checkout/chain/wallet'
import { ASSET_TYPE } from '@ui/shop/checkout/purchase/encoding'
import type { ChainId } from '@shop/model/chain'
import { AMOY_ADD_PARAMS } from '@ui/shop/wallet/chain'
import type { TrustedManager } from './config'

/**
 * A refused request, in EIP-1193's terms: 4100 unauthorized, 4200 unsupported. Always refused here, before the wallet is
 * handed anything: a `RefusedBeforeWallet`, which is how the checkout tells it from an answer of the wallet's.
 */
export class WalletRefusal extends RefusedBeforeWallet {
  override name = 'WalletRefusal'
  constructor(
    message: string,
    readonly code: 4100 | 4200
  ) {
    super(message)
  }
}

export interface PurchaseIntent {
  buyer: string
  chainId: number
  manager: TrustedManager
  /** The confirmed units, one entry per unit (two of an item are two entries), contracts lowercase. */
  units: { contract: string; itemId: string }[]
  /** The confirmed sales' venue and call: the CollectionStore's buy, or a marketplace's accept. */
  sale: { venue: string; call: 'storeBuy' | 'accept' | 'acceptWithCoupon' }
  /** False once the login or the wallet changed since the buyer confirmed. */
  current(): boolean
  /** Whether the purchase's progress is kept before signing (`authorized`) or handing off (`handedOff`). */
  durable?(stage: 'authorized' | 'handedOff'): boolean
  /** Paying with Credits and MANA together: the MANA the buyer confirmed for the rest. Absent: Credits alone. */
  split?: SplitTerms
}

/** A purchase paid with Credits and MANA together, as one permission: its approve, or its sale. */
export interface SplitTerms {
  /** The MANA the buyer confirmed paying beyond the credit, in wei (more than zero). */
  gapWei: bigint
  /** `approve`: only MANA's exact approve to the manager; `sale`: only the relayed useCredits bound to `sale`. */
  phase: 'approve' | 'sale'
  /** Whether MANA's approve may go now: only while the buyer's own AUTHORIZE runs it, never on the rails' initiative. */
  mayApprove(): boolean
  /**
   * The sale it binds (phase `sale`): the credit's exact value C, the external call's data as reviewed, and the credit the
   * node issued for it (null until it has, and then nothing may be signed).
   */
  sale?: { creditWei: bigint; callData: Hex; credit(): { id: string } | null }
}

const STORE_BUY = getAbiItem({ abi: COLLECTION_STORE_ABI, name: 'buy' })
const ACCEPT = getAbiItem({ abi: MARKETPLACE_ABI, name: 'accept' })
const ACCEPT_WITH_COUPON = getAbiItem({ abi: MARKETPLACE_ABI, name: 'acceptWithCoupon' })
const SELECTOR = { storeBuy: toFunctionSelector(STORE_BUY), accept: toFunctionSelector(ACCEPT), acceptWithCoupon: toFunctionSelector(ACCEPT_WITH_COUPON) }
const APPROVE = getAbiItem({ abi: ERC20_ABI, name: 'approve' })
const APPROVE_SELECTOR = toFunctionSelector(APPROVE)
const META_TX_TYPE = metaTxType('functionData')
const TX_FIELDS = new Set(['from', 'to', 'data', 'value', 'gas', 'maxFeePerGas', 'maxPriorityFeePerGas'])
/** The external call's own expiry, as the rails set it (a day), with room for a slow clock. */
const MAX_CALL_LIFETIME_S = 2 * 24 * 60 * 60

const lower = (v: unknown): string => (typeof v === 'string' ? v.toLowerCase() : '')
const short = (a: string): string => `${a.slice(0, 6)}…${a.slice(-4)}`
/** Whether `o` is a plain object with exactly `keys`. */
export const sameKeys = (o: unknown, keys: string[]): boolean =>
  o != null && typeof o === 'object' && !Array.isArray(o) && Object.keys(o).length === keys.length && keys.every((k) => k in o)
/** Whether an EIP-712 type lists exactly `expected`'s fields, in order. */
export const sameFields = (fields: unknown, expected: readonly { name: string; type: string }[]): boolean =>
  Array.isArray(fields) &&
  fields.length === expected.length &&
  fields.every((f, i) => sameKeys(f, ['name', 'type']) && (f as { name: string }).name === expected[i].name && (f as { type: string }).type === expected[i].type)

function refuse(why: string): never {
  throw new WalletRefusal(why, 4100)
}

/** Whether `got` names exactly the units of `want`, each as often (in any order). */
export function sameUnits(got: { contract: string; itemId: bigint }[], want: PurchaseIntent['units']): boolean {
  if (want.length === 0 || got.length !== want.length) return false
  const count = new Map<string, number>()
  for (const u of want) count.set(`${u.contract}:${u.itemId}`, (count.get(`${u.contract}:${u.itemId}`) ?? 0) + 1)
  for (const g of got) {
    const key = `${g.contract}:${g.itemId.toString()}`
    const left = count.get(key) ?? 0
    if (left === 0) return false
    count.set(key, left - 1)
  }
  return true
}

/** `useCredits` paying exactly the confirmed units, with one credit and nothing from the wallet. */
export function checkUseCredits(data: unknown, intent: PurchaseIntent, nowSeconds = Math.floor(Date.now() / 1000)): void {
  if (typeof data !== 'string' || !/^0x[0-9a-fA-F]*$/.test(data)) refuse('The Shop only signs its own purchases.')
  let decoded
  try {
    decoded = decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data: data as Hex })
  } catch {
    refuse('The Shop only signs its own purchases.')
  }
  if (decoded.functionName !== 'useCredits') refuse('The Shop only signs its own purchases.')
  const [args] = decoded.args
  if (args.credits.length !== 1 || args.creditsSignatures.length !== 1) refuse('A purchase spends one credit.')
  const split = intent.split
  if (split) {
    if (split.phase !== 'sale' || !split.sale) refuse('The Shop only approves MANA in this step.')
    // Exactly the gap confirmed: never more, and never another figure standing in for it (a zero gap is no split).
    if (split.gapWei <= 0n || args.maxUncreditedValue !== split.gapWei) refuse('The purchase would take other MANA from your wallet than you confirmed.')
    // Exactly the credit the node issued for it, worth exactly its share, crediting no more, for exactly the call reviewed.
    const issued = split.sale.credit()
    const [credit] = args.credits
    if (!issued || lower(credit.salt) !== lower(idToSalt(issued.id))) refuse('The purchase spends another credit than the one issued for it.')
    if (credit.value !== split.sale.creditWei || args.maxCreditedValue !== split.sale.creditWei) refuse('The purchase would spend another share of Credits than you confirmed.')
    if (lower(args.externalCall.data) !== lower(split.sale.callData)) refuse('The purchase is not the one you confirmed.')
  } else if (args.maxUncreditedValue !== 0n) refuse('A Credits purchase takes no MANA from your wallet.')
  if (args.maxCreditedValue > args.credits[0].value) refuse('The purchase would spend more than its credit holds.')
  if (args.customExternalCallSignature !== '0x') refuse('The Shop makes no custom calls.')
  const call = args.externalCall
  if (lower(call.target) !== intent.sale.venue) refuse('The purchase goes somewhere other than the item’s sale.')
  if (call.expiresAt > BigInt(nowSeconds + MAX_CALL_LIFETIME_S)) refuse('The purchase would stay valid too long.')
  if (lower(call.selector) !== SELECTOR[intent.sale.call]) refuse('The purchase is not the item’s sale.')
  const buyer = intent.buyer
  try {
    if (intent.sale.call === 'storeBuy') {
      // One entry per unit, as the rails build it: one id, one price and the buyer as its one beneficiary.
      const [items] = decodeAbiParameters(STORE_BUY.inputs, call.data)
      const ok =
        items.every((i) => i.ids.length === 1 && i.prices.length === 1 && i.beneficiaries.length === 1 && lower(i.beneficiaries[0]) === buyer) &&
        sameUnits(
          items.map((i) => ({ contract: lower(i.collection), itemId: i.ids[0] })),
          intent.units
        )
      if (!ok) refuse('The purchase is not the confirmed item.')
      return
    }
    // One trade per unit, each sending the buyer one collection item.
    const [trades] = intent.sale.call === 'accept' ? decodeAbiParameters(ACCEPT.inputs, call.data) : decodeAbiParameters(ACCEPT_WITH_COUPON.inputs, call.data)
    const ok =
      trades.every((t) => t.sent.length === 1 && t.sent[0].assetType === BigInt(ASSET_TYPE.COLLECTION_ITEM) && lower(t.sent[0].beneficiary) === buyer) &&
      sameUnits(
        trades.map((t) => ({ contract: lower(t.sent[0].contractAddress), itemId: t.sent[0].value })),
        intent.units
      )
    if (!ok) refuse('The purchase is not the confirmed item.')
  } catch (e) {
    if (e instanceof WalletRefusal) throw e
    refuse('The Shop only signs its own purchases.')
  }
}

/** The chain's MANA, from its registry; null where it lists none. */
function manaOf(chainId: number): ContractInfo | null {
  try {
    return requireContracts(chainId as ChainId).mana
  } catch {
    return null
  }
}

/** `0x`, a 4-byte selector and two 32-byte words, in hex. */
const APPROVE_DATA_LENGTH = 2 + 8 + 64 * 2

/** MANA's approve of exactly a split's gap to the trusted CreditsManager, only while the buyer authorizes it. */
function checkSplitApprove(data: unknown, intent: PurchaseIntent): void {
  const split = intent.split
  if (!split) refuse('The Shop only signs its own purchases.')
  if (split.phase !== 'approve') refuse('The Shop doesn’t approve MANA while it buys.')
  // Exactly approve(address, uint256): the selector and two words, no trailing bytes.
  if (typeof data !== 'string' || data.length !== APPROVE_DATA_LENGTH || !/^0x[0-9a-fA-F]*$/.test(data) || lower(data.slice(0, 10)) !== APPROVE_SELECTOR) refuse('The Shop only approves MANA for its own purchases.')
  let spender: string
  let amount: bigint
  try {
    ;[spender, amount] = decodeAbiParameters(APPROVE.inputs, `0x${data.slice(10)}`)
  } catch {
    refuse('The Shop only approves MANA for its own purchases.')
  }
  if (lower(spender) !== intent.manager.address) refuse('The Shop only lets the Credits manager spend your MANA.')
  if (amount !== split.gapWei) refuse('The Shop only approves the MANA you confirmed for this purchase.')
  if (!split.mayApprove()) refuse('MANA is approved only when you authorize it, so nothing was sent.')
}

/** Whether a meta-transaction's domain or a transaction's target is the chain's MANA, for a split only. */
function splitMana(intent: PurchaseIntent, address: unknown): ContractInfo | null {
  if (!intent.split) return null
  const mana = manaOf(intent.chainId)
  return mana && lower(address) === lower(mana.address) ? mana : null
}

/** MANA's own meta-transaction for the buyer: the split's approve, in MANA's exact EIP-712 schema. */
function checkManaMetaTransaction(typed: Record<string, Record<string, unknown>>, mana: ContractInfo, intent: PurchaseIntent): void {
  const { types, domain, primaryType, message } = typed
  const field = mana.metaTx
  const ok =
    field != null &&
    sameKeys(types, ['EIP712Domain', 'MetaTransaction']) &&
    sameFields(types.EIP712Domain, DOMAIN_TYPE) &&
    sameFields(types.MetaTransaction, metaTxType(field)) &&
    sameKeys(domain, ['name', 'version', 'verifyingContract', 'salt']) &&
    domain.name === mana.name &&
    domain.version === mana.version &&
    lower(domain.salt) === lower(chainIdSalt(intent.chainId as ChainId)) &&
    (primaryType as unknown) === 'MetaTransaction' &&
    sameKeys(message, ['nonce', 'from', field]) &&
    /^\d{1,78}$/.test(String(message.nonce)) &&
    lower(message.from) === intent.buyer
  if (!ok) refuse('The Shop only signs its own purchases.')
  checkSplitApprove(message[field!], intent)
}

/**
 * The CreditsManager's meta-transaction for the buyer, exactly as the rails build it, and nothing more.
 * Returns the typed data as checked, for the wallet to sign that and not the text it was read from.
 */
export function checkMetaTransaction(from: unknown, data: unknown, intent: PurchaseIntent): unknown {
  if (lower(from) !== intent.buyer) refuse('The Shop signs only for the account you signed in with.')
  let typed: unknown
  try {
    typed = typeof data === 'string' ? JSON.parse(data) : data
  } catch {
    refuse('The Shop could not read what it was asked to sign.')
  }
  if (!sameKeys(typed, ['types', 'domain', 'primaryType', 'message'])) refuse('The Shop only signs its own purchases.')
  const { types, domain, primaryType, message } = typed as Record<string, Record<string, unknown>>
  const mana = splitMana(intent, (domain as Record<string, unknown> | undefined)?.verifyingContract)
  if (mana) {
    checkManaMetaTransaction(typed as Record<string, Record<string, unknown>>, mana, intent)
    return typed
  }
  const { manager } = intent
  const ok =
    sameKeys(types, ['EIP712Domain', 'MetaTransaction']) &&
    sameFields(types.EIP712Domain, DOMAIN_TYPE) &&
    sameFields(types.MetaTransaction, META_TX_TYPE) &&
    sameKeys(domain, ['name', 'version', 'verifyingContract', 'salt']) &&
    domain.name === manager.name &&
    domain.version === manager.version &&
    lower(domain.verifyingContract) === manager.address &&
    lower(domain.salt) === lower(chainIdSalt(intent.chainId as ChainId)) &&
    (primaryType as unknown) === 'MetaTransaction' &&
    sameKeys(message, ['nonce', 'from', 'functionData']) &&
    /^\d{1,78}$/.test(String(message.nonce)) &&
    lower(message.from) === intent.buyer
  if (!ok) refuse('The Shop only signs its own purchases.')
  checkUseCredits(message.functionData, intent)
  return typed
}

/** The same call sent from the buyer's wallet: to the manager, with no value and no unknown fields. */
export function checkTransaction(tx: unknown, intent: PurchaseIntent): void {
  if (tx == null || typeof tx !== 'object' || Array.isArray(tx) || Object.keys(tx).some((k) => !TX_FIELDS.has(k))) refuse('The Shop only sends its own purchases.')
  const t = tx as { from?: unknown; to?: unknown; data?: unknown; value?: unknown }
  const value = typeof t.value === 'string' || typeof t.value === 'number' || typeof t.value === 'bigint' ? BigInt(t.value) : 0n
  if (lower(t.from) !== intent.buyer || value !== 0n) refuse('The Shop only sends its own purchases.')
  // A split goes only through the relay, its approve and its sale alike: never sent from the wallet.
  if (intent.split) refuse('The Shop sends a purchase with Credits and MANA only through its fee-free relay.')
  if (lower(t.to) !== intent.manager.address) refuse('The Shop only sends its own purchases.')
  checkUseCredits(t.data, intent)
}

/**
 * The wallet's selected account, which must be the buyer's (a managed wallet names its own). `purpose` ends the refusal:
 * what the player is trying to do ("to buy", "to send this gift").
 */
export async function assertWalletAccount(provider: Eip1193Provider, buyer: string, prompt = false, purpose = 'to buy'): Promise<void> {
  let accounts = (await provider.request({ method: 'eth_accounts' })) as unknown
  if (prompt && (!Array.isArray(accounts) || accounts.length === 0)) accounts = await provider.request({ method: 'eth_requestAccounts' })
  const first = Array.isArray(accounts) ? lower(accounts[0]) : ''
  if (first !== buyer) {
    throw new WalletRefusal(`Your wallet is using ${first ? short(first) : 'no account'}. Switch it to ${short(buyer)}, the account you signed in with, ${purpose}.`, 4100)
  }
}

export function guardedProvider(provider: Eip1193Provider, intent: PurchaseIntent): Eip1193Provider {
  const chainHex = `0x${intent.chainId.toString(16)}`
  const stillCurrent = (): void => {
    if (!intent.current()) refuse('Your sign-in changed meanwhile. Open the item again to buy it.')
  }
  /**
   * The login, then the wallet's account (awaited), then the login again: nothing awaits after it. A sale also needs its
   * progress kept (`stage`); a split's approve isn't the sale, and needs none.
   */
  const ready = async (stage: 'authorized' | 'handedOff' | null): Promise<void> => {
    stillCurrent()
    await assertWalletAccount(provider, intent.buyer)
    stillCurrent()
    if (stage && intent.durable && !intent.durable(stage)) refuse("This browser couldn't keep a record of the purchase, so it wasn't sent.")
  }
  return {
    async request({ method, params }) {
      const args = (Array.isArray(params) ? params : []) as unknown[]
      switch (method) {
        case 'eth_accounts':
        case 'eth_requestAccounts':
          await assertWalletAccount(provider, intent.buyer, method === 'eth_requestAccounts')
          return [intent.buyer]
        case 'eth_chainId':
          return provider.request({ method, params })
        // Only to the purchase's own chain, with what this page knows of it: never the caller's endpoints.
        case 'wallet_switchEthereumChain': {
          if (args.length !== 1 || lower((args[0] as { chainId?: unknown } | undefined)?.chainId) !== chainHex) refuse('The Shop only switches your wallet to its own network.')
          return provider.request({ method, params: [{ chainId: chainHex }] })
        }
        case 'wallet_addEthereumChain': {
          if (args.length !== 1 || lower((args[0] as { chainId?: unknown } | undefined)?.chainId) !== chainHex || AMOY_ADD_PARAMS.chainId !== chainHex) {
            refuse('The Shop only adds its own network to your wallet.')
          }
          return provider.request({ method, params: [AMOY_ADD_PARAMS] })
        }
        case 'eth_signTypedData_v4': {
          if (args.length !== 2) refuse('The Shop only signs its own purchases.')
          // What the wallet signs is the data as checked, serialized again: never the original text, which a
          // wallet's own parser might read differently (a repeated key, say).
          const typed = checkMetaTransaction(args[0], args[1], intent)
          const checked = JSON.stringify(typed)
          const approve = splitMana(intent, (typed as { domain: { verifyingContract?: unknown } }).domain.verifyingContract) != null
          await ready(approve ? null : 'authorized')
          // Asked again after the awaits: the buyer's AUTHORIZE may have ended meanwhile.
          if (approve && !intent.split!.mayApprove()) refuse('MANA is approved only when you authorize it, so nothing was sent.')
          return provider.request({ method, params: [args[0], checked] })
        }
        case 'eth_sendTransaction':
          if (args.length !== 1) refuse('The Shop only sends its own purchases.')
          checkTransaction(args[0], intent)
          // Everything before the wallet is handed the transaction: whatever stops it here (a refusal, or a read of the
          // wallet that fails or disconnects), the wallet never got it.
          try {
            // A wallet on another network would spend gas there and leave the purchase pending.
            if (lower(await provider.request({ method: 'eth_chainId' })) !== chainHex) refuse('Your wallet is on another network. Switch it to the Shop’s and try again.')
            await ready('handedOff')
          } catch (e) {
            if (e instanceof RefusedBeforeWallet) throw e
            throw Object.assign(new WalletRefusal("Your wallet didn't answer before the purchase was sent, so nothing was sent. Try again.", 4100), { cause: e })
          }
          return provider.request({ method, params })
        default:
          throw new WalletRefusal(`The Shop doesn't use ${method}.`, 4200)
      }
    },
    // The wallet's own events, for the rails that follow a chain switch.
    ...(provider.on ? { on: provider.on.bind(provider) } : {}),
    ...(provider.removeListener ? { removeListener: provider.removeListener.bind(provider) } : {})
  }
}
