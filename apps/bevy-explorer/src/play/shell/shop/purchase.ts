// The web shell's side of the in-world Shop purchase (library/ui/apps/shop/shopProtocol). The HUD asks to buy items (one,
// or its cart's); this reads their listings, the server's offers and the buyer's Credits balance itself,
// shows the buyer the design's dialog over the app (./overlay), and on BUY ITEM settles the purchase
// through the web Shop's own checkout (cart partition, review, the per-group executor and its rails), with
// the wallet the host injected, bound to the confirmed purchase (./walletGuard). The buyer is the root
// signer of the login this shell holds; the HUD never names it.
//
// The checkout partitions the items into groups, each one transaction paid with one credit (the store's
// mints together, a marketplace's trades together). Each group is an operation of its own, run one after
// another under the one confirmation: kept per buyer (./ledger) with its own checkout, its state going to
// the HUD as `bevy-shell:shop` events and answering shop.status. A purchase handed off to the wallet or the
// relay is never failed or retried by a timeout: it stays pending and is watched (the executor's
// watchGroup: its receipt, or the server's record of its credit) until it settles, across dialogs and
// reloads. Buying an item again while one of it is unresolved shows that one instead.

import { NO_REVIEW } from '@shop/model/review'
import { fetchProfile, profileFaceUrl } from '@web-core/catalyst/profile'
import type { Eip1193Provider } from '@web-core/auth/eip1193'
import { createShopClient, type ShopClient } from '@shop/api/shop'
import { purchaseOfferSource, type OfferSource } from '@shop/checkout/offer-source'
import { type ShopSigner } from '@shop/api/signer'
import { partitionCart, type CartGroup } from '@shop/cart/partition'
import { planCartSplit } from '@shop/cart/splitPlan'
import { readCartStamp } from '@shop/cart/inWorld'
import type { CartAddInput, CartStore } from '@shop/cart/store'
import { shopChainReader, type ChainReader } from '@dcl/one-ui/apps/shop/checkout/chain/rpc'
import { liveResolvers, reviewCart, type SettlementResolvers } from '@dcl/one-ui/apps/shop/checkout/purchase/cart'
import { purchaseIntent } from '@dcl/one-ui/apps/shop/checkout/purchase/intent'
import { confirmIntent, intentProvider } from '@shop/market/lib/intentProvider'
import type { Hex } from 'viem'
import { releaseAuthorizing, runGroup, splitPriceOf, watchGroup, type AuthorizationDispatch, type CheckoutDeps, type GroupResult, type SplitPlan } from '@dcl/one-ui/apps/shop/checkout/purchase/executor'
import type { BuiltUseCredits } from '@dcl/one-ui/apps/shop/checkout/purchase/credits'
import { buildAcceptCalldata, buildAcceptWithCouponCalldata, buildStoreBuyCalldata } from '@dcl/one-ui/apps/shop/checkout/purchase/encoding'
import { purchaseTargetFor } from '@dcl/one-ui/apps/shop/checkout/purchase/cart'
import { claimSplitHold, clearSettledSplitHold, clearSplitHold, creditExpiredOnChain, findCreditRecord, findCreditRecords, readAccountSplitHolds, readSplitHoldRecord, splitCreditOverOnChain, splitHoldLine, splitInFlightMessage, splitsInFlight, splitToName, writeSplitHold, type SplitHold, type SplitHoldClearing } from '@dcl/one-ui/apps/shop/checkout/purchase/splitHold'
import { AuthorizationPendingError, ensureAuthorization, exactAllowanceReady, exactGrantLock, ExactGrantUnavailableError, getManaSpendingAuthorization, GrantCancelledError, GrantNotInEffectError, GrantNotRecordedError, GrantUncheckedError } from '@dcl/one-ui/apps/shop/checkout/lib/authorizations'
import { pageLocks, webLock as lockIfFree } from '@web-core/web-lock'
import type { RailContext } from '@dcl/one-ui/apps/shop/checkout/purchase/rail'
import { createSpendGuard } from '@shop/checkout/purchase/spend-guard'
import { getUsdBalance, type PurchaseRecord, type UsdBalance } from '@shop/credits/credits'
import { fetchShopItems } from '@shop/discovery/api'
import { isResale } from '@shop/market/access-rule'
import { ethereumChainId, gaslessEnabled, settlementChainId } from '@dcl/one-ui/apps/shop/checkout/chain/config'
import { rpcReader } from '@dcl/one-ui/apps/shop/land/evm'
import { readBannedNames } from '../../../../../sites/src/features/shop/names/reads'
import { checkNameAvailability } from '@shop/names/name'
import { quoteNameCredits } from '@shop/names/api'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import { primeRemoteFlags, readRemoteFlags, remoteFlag } from '@dcl/one-ui/apps/shop/remote-flags'
import { parseEvmAddress } from '@shop/model/address'
import { CHAIN, chainLabel, type ChainId } from '@shop/model/chain'
import { isRejection } from '@shop/checkout/lib/errors'
import { readManaBalanceWei } from '@dcl/one-ui/apps/shop/checkout/lib/mana'
import { REMOTE_FLAG } from '@shop/discovery/lib/rolloutFlags'
import { requestChainSwitch } from '@shop/checkout/chain/wallet-network'
import { itemAsset } from '@shop/model/asset'
import { creditsCeil, creditsFloor, manaForRemainder, subCents, wholeCreditsFloor, type ManaWei, type UsdCents } from '@shop/model/money'
import type { CartLine, GroupProgress, GroupStatus, PurchaseOffer, PurchaseState } from '@shop/model/purchase'
import type { Session } from '@shop/model/settlement'
import { loginExpired, rootAddress, type StoredLogin } from '@explorer-core/features/auth/sso'
import { shopStepLeave, type ShopPaymentMethod, type ShopPurchaseItem, type ShopPurchaseStep, type ShopPaymentProgress } from '@dcl/one-ui/apps/shop/ui'
import { manaGuardedProvider, type ManaPurchaseIntent, type ManaSaleTerms } from './manaGuard'
import { SEND_MS } from './manaPurchase'
import { boundedReader, createManaEvidence, EVIDENCE_READ_MS, type ManaEvidence } from './manaEvidence'
import { checkoutSiteUrl } from '../../lib/baseDomain'
import {
  parseBuyRequest,
  parseOperationRef,
  shopBusy,
  SHOP_EVENT,
  SHOP_METHODS,
  SHOP_PROTOCOL,
  balanceManaAsk,
  isTerminal,
  MAX_PURCHASE_UNITS,
  sameItem,
  unitsOf,
  TERMINAL_STATES,
  type ShopBalance,
  type ShopManaBalance,
  type ShopBuyRequest,
  type ShopCapabilities,
  type ShopOperation,
  type ShopOperationEvent,
  type ShopItemOperation,
  type ShopLine,
  type ShopNamesMode,
  type ShopOperationState,
  type ShopWalletKind,
  parseCartAck,
  type ShopCartReceipt
} from '@dcl/one-ui/apps/shop/shopProtocol'
import { withUtm } from '@explorer-core/lib/utm'
import { trustedCreditsManager, type TrustedManager } from './config'
import { cartOwed, createLedger, partOver, planOver, STORAGE_REFUSED, type CartSplitPart, type CartSplitPartView, type CartSplitReceipt, type CartSplitRecord, type OperationRecord } from './ledger'
import { readShellBalance, signedInBuyer } from './balance'
import { authorizeFailure, createManaFlow, MANA_AFTER_PENDING_PART, MANA_BALANCE_TIMEOUT_MS, MANA_REST_CANCELLED_PART, MANA_REST_UNHELD_PART, noManaSpent, type ManaQuoted, type ManaSale } from './manaFlow'
import { mayHoldMana, seesCartSplit, seesMana, seesSplit } from './manaGate'
import { splitEnvelope, splitExecution, type SplitSale } from '@dcl/one-ui/apps/shop/checkout/purchase/splitEvidence'
import type { ShellCommerceAnalytics } from '@explorer-core/features/shop/commerceAnalytics'
import { createPurchaseAnalytics } from './purchaseAnalytics'
import { createLiveNamePurchase, productionNameManaBuild } from './nameManaPurchase'
import { nameSnapshot } from './nameManaJournal'
import { createNamePurchase, nameBuild, namesModeFor, type NameStanding } from './namePurchase'
import { assertWalletAccount, guardedProvider, WalletRefusal, type PurchaseIntent } from './walletGuard'
import { hostApiOptions } from '../../shop/api/host'
import { loginSigner } from '../loginSigner'
import { webLock } from '../webLock'
import { hostOr, shopFlags } from '@dcl/one-ui/apps/shop/flags'

/** The buyer's wallet, as the page hosting the shell resolves it (Sites: its sign-in session). */
export interface ShellShopWallet {
  /** How `account` signs here: an in-app (managed) wallet, a browser (web3) wallet, or neither. */
  kind(account: string): ShopWalletKind | null
  /** That wallet as an EIP-1193 provider for `account`, or null when it can't sign for it. */
  provider(account: string): Eip1193Provider | null
  /** Whether `account` may use the Marketplace: a web3 wallet recorded as its sign-in, here to sign. Absent: never. */
  marketplace?(account: string): boolean
  /** Same selected provider in a qualified direct EOA mode on Ethereum mainnet. */
  directNameSender?(account: string, chain: 1): Eip1193Provider | null
}

/** The dialog's item without its glyph: the overlay draws the category's. */
export type ShellPurchaseItem = Omit<ShopPurchaseItem, 'categoryIcon'> & { category?: string }
type WithItems<S> = S extends { items: ShopPurchaseItem[] } ? Omit<S, 'items'> & { items: ShellPurchaseItem[] } : S
export type ShellPurchaseView = WithItems<ShopPurchaseStep>

export interface ShellPurchaseHandlers {
  onClose: () => void
  onConfirm?: () => void
  onEndCheckout?: () => void
  onBuyCredits?: () => void
  onBackpack?: () => void
  /** A simulated NAME's success: see it over the avatar. */
  onPreview?: () => void
  onRetry?: () => void
  /** SWITCH TO … AND RETRY: move the wallet to the failed step's network, then try again. */
  onSwitchNetwork?: () => void
  onSignIn?: () => void
  /** BUY on Choose your payment method, with the row picked. */
  onPay?: (method: ShopPaymentMethod) => void
  /** AUTHORIZE (or TRY AGAIN) on Authorize MANA. */
  onAuthorize?: () => void
  /** CHECK AGAIN on a purchase still being confirmed. */
  onCheckAgain?: () => void
}

/** Draws the dialog over the app, or takes it away. */
export interface ShellShopUi {
  /** `opening.pointer`: the dialog opens from a pointer press in the app, so its first focus isn't rung. */
  show(view: ShellPurchaseView, handlers: ShellPurchaseHandlers, opening?: { pointer: boolean }): void
  hide(): void
}

/** An operation the dialog can be up for: an item purchase's or a NAME's. */
export interface DialogOwner {
  state: ShopOperationState
}

/**
 * The one dialog over the app, which the item purchases and BUY NAME share. It is up for one operation at
 * a time: whoever shows a step owns it, only its owner takes it away, and an operation that lost it (its
 * dialog cancelled, or replaced by another's) shows nothing more, however late its answers come.
 */
export interface DialogSlot {
  show(owner: DialogOwner, view: ShellPurchaseView, handlers: ShellPurchaseHandlers, opening?: { pointer: boolean }): void
  /** Points the dialog at `owner` without drawing: its next step draws it (a fresh attempt taking over). */
  hand(owner: DialogOwner): void
  hide(owner: DialogOwner): void
  holds(owner: DialogOwner): boolean
  holder(): DialogOwner | null
  /** What it shows now, for whom: the step last drawn, while its owner still holds it. */
  shown(): { owner: DialogOwner; view: ShellPurchaseView; handlers: ShellPurchaseHandlers; opening?: { pointer: boolean } } | null
  /** A purchase is open in it: its operation is still being reviewed or processed. */
  open(): boolean
}

export function createDialogSlot(ui: ShellShopUi): DialogSlot {
  let holder: DialogOwner | null = null
  let drawn: ReturnType<DialogSlot['shown']> = null
  return {
    show(owner, view, handlers, opening) {
      holder = owner
      drawn = { owner, view, handlers, ...(opening ? { opening } : {}) }
      ui.show(view, handlers, opening)
    },
    hand(owner) {
      holder = owner
    },
    hide(owner) {
      if (holder !== owner) return
      holder = null
      drawn = null
      ui.hide()
    },
    holds: (owner) => holder === owner,
    holder: () => holder,
    shown: () => (drawn && drawn.owner === holder ? drawn : null),
    open: () => holder != null && (holder.state === 'reviewing' || holder.state === 'processing')
  }
}

/** A split whose credit the node says another transaction spent: not this item, and not Credits to give back. */
const SPLIT_SPENT_ELSEWHERE = "This purchase's Credits were spent by another transaction, so this item wasn't bought here."
/**
 * A Credits part whose credit was recorded spent in a transaction this page can't read as its purchase (`unverified`): what
 * it bought, and, from the cart, that it stays there.
 */
const unverifiedMessage = (op: Pick<OperationRecord, 'items' | 'cart' | 'cartSplit'>): string => {
  const several = op.items.reduce((n, l) => n + l.quantity, 0) > 1
  // Bought from the cart: the cart's own operation, or a part of its plan.
  const fromCart = op.cart === true || op.cartSplit !== undefined
  return `Your Credits were recorded as spent, but we couldn't verify the purchase of ${several ? 'these items' : 'this item'}.${fromCart ? (several ? ' They stay in your cart until it can be verified.' : ' It stays in your cart until it can be verified.') : ''}`
}
const SPLIT_SPENT_ELSEWHERE_PART = 'its Credits were spent by another transaction, so it wasn’t bought here.'
const SPLIT_APPROVING_ELSEWHERE = 'A purchase with Credits and MANA, or its MANA approval, is in progress in another window. Nothing was charged here.'
const SPLIT_ITEM_HELD = 'A purchase of this item with Credits and MANA is still confirming. Nothing was charged here.'
/** The buyer's other purchases with Credits and MANA can't be read here, so nothing proves none may spend the allowance. */
const SPLIT_UNCHECKABLE = "This browser can't read your other purchases with Credits and MANA right now, so nothing was charged here."

/**
 * An exact approval's own outcome, worded for the buyer (shop/checkout/lib/authorizations): shown as it says, never as a
 * generic failure. Above all an unchecked one, whose approve may well be in place.
 */
const saysItself = (e: unknown): e is Error =>
  e instanceof GrantNotInEffectError ||
  e instanceof GrantUncheckedError ||
  e instanceof GrantCancelledError ||
  e instanceof GrantNotRecordedError ||
  e instanceof ExactGrantUnavailableError ||
  // Still confirming, or running in another window (its subclass).
  e instanceof AuthorizationPendingError

/** What a wallet asks its owner to approve: a signature, a transaction, a network to move to. */
const WALLET_PROMPTS = new Set(['eth_signTypedData_v4', 'eth_signTypedData_v3', 'eth_signTypedData', 'eth_sendTransaction', 'personal_sign', 'eth_sign', 'wallet_switchEthereumChain', 'wallet_addEthereumChain'])

/**
 * `wallet` as `owner`'s purchase uses it: while a self-custody wallet asks the buyer to sign or send, the dialog
 * says to confirm in the wallet, with the covered step's own way out (its CANCEL, and Escape), then shows the step it
 * showed before, unless a newer step replaced the prompt meanwhile. The request, its answer and its refusal pass through untouched. An in-app wallet signs without asking,
 * so it is returned as it is; so is a request while `owner` isn't the one shown.
 */
export function promptingWallet(slot: DialogSlot, owner: DialogOwner, wallet: Eip1193Provider, kind: ShopWalletKind): Eip1193Provider {
  if (kind !== 'web3') return wallet
  return {
    request: async (args) => {
      const before = WALLET_PROMPTS.has(args.method) ? slot.shown() : null
      if (!before || before.owner !== owner) return wallet.request(args)
      // The step it covers keeps its way out (CANCEL on Authorize MANA): a wallet that never answers can't trap the buyer.
      const close = shopStepLeave(before.view)
      const asking: ShellPurchaseView = close ? { step: 'wallet', close } : { step: 'wallet' }
      slot.show(owner, asking, { onClose: close ? before.handlers.onClose : () => {} }, before.opening)
      try {
        return await wallet.request(args)
      } finally {
        if (slot.shown()?.view === asking) slot.show(owner, before.view, before.handlers, before.opening)
      }
    },
    ...(wallet.on ? { on: wallet.on.bind(wallet) } : {}),
    ...(wallet.removeListener ? { removeListener: wallet.removeListener.bind(wallet) } : {})
  }
}

type Resolved = Parameters<typeof runGroup>[2]

/** What the purchase reads and runs, injectable for tests. */
export interface ShellShopServices {
  client(signer: () => ShopSigner | null): ShopClient
  fetchItem(contract: string, itemId: string, client: ShopClient): Promise<CatalogItem | null>
  offers(client: ShopClient): OfferSource
  balance(account: string, client: ShopClient): Promise<UsdBalance>
  resolvers(client: ShopClient): SettlementResolvers
  reader(): ChainReader
  /** The creator-sales rollout, which the listing reads from its module (see library/ui/apps/shop/flagsQuery). */
  primeFlags(): Promise<void>
  run(deps: CheckoutDeps, group: CartGroup, resolved: Resolved): Promise<GroupResult>
  watch(deps: CheckoutDeps, progress: GroupProgress): Promise<GroupResult>
  /** The server's record of the operation's own credits: settled, expired unused, or still open. */
  creditRecord(buyer: string, creditIds: string[], client: ShopClient): Promise<'settled' | 'expired' | 'open'>
  /** The node's record of one credit (its `<salt>:<line>` rows), searched through every page; null when none lists it. */
  creditRecordOf(buyer: string, creditId: string, client: ShopClient): Promise<PurchaseRecord | null>
  /** The creator's display name, read here (its profile), never taken from the app. */
  creatorName(address: string): Promise<string | null>
  /** The creator's profile picture, read here (its profile), or null while it has none. */
  creatorFace(address: string): Promise<string | null>
  /**
   * Takes the operation's lock for this page (Web Locks), held until the returned release or until the
   * page goes; null when another live page holds it (or, with `wait`, once it lets go). A page touches
   * only operations it holds.
   */
  claim(id: string, wait?: boolean): Promise<(() => void) | null>
  /** The CreditsManager this deployment trusts on a chain (./config). */
  manager(chainId: number): TrustedManager | null
  /** The wallet bound to one confirmed purchase (./walletGuard). */
  guard(provider: Eip1193Provider, intent: PurchaseIntent): Eip1193Provider
  /** The rails' relay and wait settings (tests point them at fakes). */
  rail(): Pick<RailContext, 'relayerUrl' | 'fetchImpl' | 'gasless' | 'wait'>
  storage(): Storage | null
  sleep(ms: number): Promise<void>
  now(): number
  newId(): string
  /** The web Shop's credit packs, for BUY CREDITS. */
  creditsUrl(): string
  /** A NAME's price (the credits quote of its 100 MANA) in US cents, or null while none can be given. */
  namePrice(client: ShopClient): Promise<UsdCents | null>
  /** Whether a NAME is free to register, taken, or on the banned list. */
  nameStanding(name: string): Promise<NameStanding>
  /** How this build buys NAMEs on the chains the page settles on now, or null where it doesn't (./namePurchase). */
  namesMode(): ShopNamesMode | null
  /** Whether the purchase dialog may offer paying in MANA (`shop-mana-in-world`: the host's word, else the flags file). */
  manaInWorld(): boolean
  /** `dapps-shop-credits-mana-split`, from the flags file only (no host declares it): Credits and MANA together. */
  creditsManaSplit(): boolean
  /** `dapps-shop-credits-mana-cart-split`, from the flags file only: Credits and MANA together for a cart (./manaGate). */
  creditsManaCartSplit(): boolean
  /** This page's Web Locks (null without them): a split and its exact MANA approval run in one window at a time. */
  locks(): LockManager | null
  /** The buyer's MANA on a chain, in wei. */
  manaBalance(buyer: string, chainId: number): Promise<bigint>
  /** The wallet bound to one confirmed purchase paid in MANA (./manaGuard). */
  manaGuard(provider: Eip1193Provider, intent: ManaPurchaseIntent): Eip1193Provider
  /** What the chain says about a MANA sale (./manaEvidence). */
  manaEvidence(): ManaEvidence
  /** How long a MANA sale's relay request (`sendMs`) and each of its chain reads (`readMs`) may take before they give way. */
  manaTimeouts(): { sendMs: number; readMs: number }
  /** How long a cart's next MANA sale waits for the one before it, on chain but not final, to be bought with its receipt kept. */
  cartPartWaitMs(): number
}

export interface ShellShopDeps {
  /** The login the shell holds and signs with (shell/login.ts), key included. */
  login(): StoredLogin | null
  wallet: ShellShopWallet | null
  ui: ShellShopUi
  /** To the app frame. */
  post(event: ShopOperationEvent): void
  /** Opens a page in a new tab (BUY CREDITS, where `buyCredits` opens nothing). */
  openExternal(url: string): void
  /** Opens the shell's own Buy Credits dialog, once the purchase's is closed; false when it can't open now. */
  buyCredits?(source?: 'checkout' | 'cart_checkout'): boolean
  analytics?: ShellCommerceAnalytics
  /** Leaves for the sign-in, as the HUD's own sign-in does. */
  signIn(): void
  /** Whether another dialog (Donate's) is up over the app: a purchase waits its turn. */
  otherDialogOpen?(): boolean
  services?: Partial<ShellShopServices>
}

const FLAGS_TIMEOUT_MS = 3000
/** How long BUY NAME waits on each of its reads (the price, the banned list, the registrar). */
const NAME_READ_TIMEOUT_MS = 10_000
/** How long a page reads an unsettled purchase often (backing off); then every WATCH_SLOW_MS. */
const WATCH_FOR_MS = 30 * 60_000
/** How often a purchase still unsettled after WATCH_FOR_MS is read again. */
const WATCH_SLOW_MS = 5 * 60_000
const WATCH_BACKOFF_MS = [5_000, 10_000, 20_000, 40_000, 60_000]
/**
 * How long after it was recorded bought a cart's part paid by both may leave the cart on its own (its receipt's `auto`);
 * past it, only the buyer settles it from the cart. The HUD keeps its markers twice as long.
 */
export const RECEIPT_AUTO_MS = 7 * 24 * 60 * 60_000
/** How many times BUY asks for the buyer's admission lock (another tab admitting or closing a plan) before it gives way. */
const ADMIT_TRIES = 20
/** How long a part's unkept receipt waits before it is tried again. */
const RECEIPT_RETRY_MS = 5_000
/** What an operation holds only on the page running it: never written to storage (keep), and kept when storage is read again. */
const PAGE_ONLY_KEYS = ['store', 'watching', 'unwatchWallet', 'input', 'release', 'foreign', 'expiredSince', 'checkout', 'manaRetry', 'manaSending', 'manaShown', 'receiptUnkept', 'receiptRetry', 'restartedAs'] as const satisfies readonly Exclude<keyof Operation, keyof OperationRecord>[]
// Every field an operation has beyond its record is listed above, or this fails to compile, so none is written to storage unseen.
const PAGE_ONLY_COMPLETE: [Exclude<Exclude<keyof Operation, keyof OperationRecord>, (typeof PAGE_ONLY_KEYS)[number]>] extends [never] ? true : never = true
void PAGE_ONLY_COMPLETE
const PAGE_ONLY: ReadonlySet<keyof Operation> = new Set<keyof Operation>(PAGE_ONLY_KEYS)
/** A minute: past the watch's first few looks (WATCH_BACKOFF_MS), long after a sale on chain usually turns final. */
const CART_PART_WAIT_MS = 60_000


/**
 * The operation's Web Lock, held until the returned release, or until the page goes (the browser lets a
 * closed or crashed page's locks go). Taken only if free, null when another page holds it; with `wait`,
 * queued until that page lets go. Without Web Locks nothing proves this page is the only one running the
 * purchase, so the answer is null: no purchase runs.
 */
export function claimLock(locks: LockManager | undefined, id: string, wait = false): Promise<(() => void) | null> {
  return webLock(locks, `dcl-inworld-shop:operation:${id}`, wait)
}
/**
 * What the node's record says of a group's credits, read in one paged pass over the history for all of them
 * (findCreditRecords: each by its salt among its lines, `<salt>:<line>`), which stops at the first line SETTLED:
 * `settled` once any line of any of them was spent, `expired` once every one is listed and every line read of it is
 * EXPIRED, else `open` (one not listed yet, or still reserved: the watcher reads again). A read that fails throws.
 */
export async function creditRecordOutcome(buyer: string, creditIds: string[], client: ShopClient): Promise<'settled' | 'expired' | 'open'> {
  if (creditIds.length === 0) return 'open'
  const spent = (lines: PurchaseRecord[]) => lines.some((line) => line.status === 'SETTLED')
  const found = await findCreditRecords(buyer, creditIds, client, (byCredit) => [...byCredit.values()].some(spent))
  if ([...found.values()].some(spent)) return 'settled'
  return creditIds.every((id) => {
    const lines = found.get(id.toLowerCase()) ?? []
    return lines.length > 0 && lines.every((line) => line.status === 'EXPIRED')
  })
    ? 'expired'
    : 'open'
}

/** A credit the server reports expired and unused, with no receipt for the hash, is read again this much later
 *  before the purchase is taken as never gone through: past the index's lag, an expired credit can't be spent. */
const EXPIRY_CONFIRM_MS = 15 * 60_000
/**
 * How often, and how far apart, a lock this page itself may just have let go is asked for again (the exact approval's on
 * AUTHORIZE again, an item's after its hold was read or cleaned up): the browser frees a Web Lock a turn later, so one
 * immediate try finds it taken.
 */
const RELOCK_TRIES = 5
const RELOCK_RETRY_MS = 50
/** `take` again while it answers `busy`, up to `tries` times: for a lock this page may have just let go. */
async function relock<T>(take: () => Promise<T>, busy: (got: T) => boolean, tries = RELOCK_TRIES): Promise<T> {
  for (let i = 1; ; i++) {
    const got = await take()
    if (!busy(got) || i >= tries) return got
    await new Promise((resolve) => setTimeout(resolve, RELOCK_RETRY_MS))
  }
}
/** A hold's cleanup that only found its lock taken: worth another try, unlike a removal that didn't stick. */
const lockBusy = (cleared: SplitHoldClearing): boolean => cleared.kind === 'busy' && !cleared.unremoved
/** How far each checkout state is along, to tell the newer of two copies when their clocks tie. */
const RANK: Record<GroupStatus, number> = { idle: 0, authorizing: 1, submitted: 2, pending: 3, confirmed: 4, failed: 4, expired: 4 }

function defaultStorage(): Storage | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null
  } catch {
    return null
  }
}

/**
 * The listing BUY settles an item through, read as the in-world grid reads its card: the unified feed grouped by item,
 * whose one row per network is the server's pick (a native trade first, then the lowest price, a trade before a store
 * mint). So BUY settles the listing the card shows, a creator's MANA-priced (legacy) trade included, which the listings
 * feed alone lacks. Never a resale. Only the settlement chain's row: an in-world line names its item by contract and item
 * ID, and Ethereum and Polygon contracts can share an address. A failed read (the feed needs a current MANA/USD rate)
 * rejects: it is not "not on sale".
 */
export async function fetchBuyListing(contract: string, itemId: string, client: ShopClient, creatorSales: () => boolean, chainId: ChainId = settlementChainId()): Promise<CatalogItem | null> {
  const { items } = await fetchShopItems({ contractAddress: contract, itemId, listingType: 'primary', first: 5 }, { client, creatorSales })
  const row = items.find((r) => r.chainId === chainId)
  return row && !isResale(row) ? row : null
}

/**
 * Creators' profiles, read once per page for both their name and their picture; a read that failed is tried again. Kept
 * for the page's life on purpose: a name and a picture only label the dialog (nothing is charged from them), they
 * change rarely, and a page opened again reads them afresh.
 */
const creatorProfiles = new Map<string, ReturnType<typeof fetchProfile>>()
const creatorProfile = (address: string): ReturnType<typeof fetchProfile> => {
  let read = creatorProfiles.get(address)
  if (!read) {
    read = fetchProfile(address, { signal: AbortSignal.timeout(3000) }).catch(() => null)
    creatorProfiles.set(address, read)
    void read.then((avatar) => {
      if (!avatar) creatorProfiles.delete(address)
    })
  }
  return read
}

const LIVE: ShellShopServices = {
  client: (signer) => createShopClient(hostApiOptions({ signer })),
  // The creator-sales switch as this document holds it, asked when the listing is mapped, as the read did itself.
  fetchItem: (contract, itemId, client) => fetchBuyListing(contract, itemId, client, () => shopFlags().creatorSales),
  offers: (client) => purchaseOfferSource(client),
  balance: (account, client) => getUsdBalance(account, client),
  resolvers: (client) => liveResolvers(client),
  reader: () => shopChainReader(),
  primeFlags: async () => {
    // With the variants: priming without them would drop an address list for the rest of the document.
    const { flags, variants } = await readRemoteFlags(AbortSignal.timeout(FLAGS_TIMEOUT_MS))
    primeRemoteFlags(flags, variants)
  },
  run: runGroup,
  watch: watchGroup,
  creditRecord: (buyer, creditIds, client) => creditRecordOutcome(buyer, creditIds, client),
  // Paged by the rows the server sent (shop/checkout/purchase/splitHold), as the web Shop reads the same record.
  creditRecordOf: (buyer, creditId, client) => findCreditRecord(buyer, creditId, client),
  creatorName: async (address) => {
    const avatar = await creatorProfile(address)
    const name = avatar?.name?.trim()
    return name ? name.charAt(0).toUpperCase() + name.slice(1) : null
  },
  creatorFace: async (address) => profileFaceUrl(await creatorProfile(address)),
  claim: (id, wait) => claimLock(typeof navigator !== 'undefined' ? navigator.locks : undefined, id, wait),
  manager: (chainId) => trustedCreditsManager(chainId),
  guard: guardedProvider,
  rail: () => ({}),
  storage: defaultStorage,
  sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  now: () => Date.now(),
  newId: () => crypto.randomUUID(),
  // The site whose node the checkout reads its balance from, whatever deployment the Explorer selected.
  creditsUrl: () => withUtm(checkoutSiteUrl('/shop/credits')),
  namePrice: async (client) => {
    const quote = await quoteNameCredits(client, AbortSignal.timeout(NAME_READ_TIMEOUT_MS))
    return 'quoted' in quote ? quote.quoted : null
  },
  nameStanding: async (name) => {
    const banned = await readBannedNames(AbortSignal.timeout(NAME_READ_TIMEOUT_MS))
    if (banned.some((b) => b.toLowerCase() === name.toLowerCase())) return 'banned'
    // On the chain the gate checked (namesModeFor), never another the land override names.
    const chainId = ethereumChainId()
    return (await checkNameAvailability(name, { signal: AbortSignal.timeout(NAME_READ_TIMEOUT_MS), reader: rpcReader(chainId), chainId })) === 'available' ? 'available' : 'taken'
  },
  namesMode: () => namesModeFor(nameBuild(), { settles: settlementChainId(), ethereum: ethereumChainId() }),
  manaInWorld: () => hostOr('manaInWorld', remoteFlag(REMOTE_FLAG.manaInWorld)) === true,
  creditsManaSplit: () => remoteFlag(REMOTE_FLAG.creditsManaSplit) === true,
  creditsManaCartSplit: () => remoteFlag(REMOTE_FLAG.creditsManaCartSplit) === true,
  locks: pageLocks,
  manaBalance: (buyer, chainId) => readManaBalanceWei(buyer, chainId, boundedReader(shopChainReader(), MANA_BALANCE_TIMEOUT_MS)),
  manaGuard: manaGuardedProvider,
  manaEvidence: () => createManaEvidence({ reader: shopChainReader() }),
  manaTimeouts: () => ({ sendMs: SEND_MS, readMs: EVIDENCE_READ_MS }),
  cartPartWaitMs: () => CART_PART_WAIT_MS
}


/** A watcher signs nothing: the wallet is never asked while a purchase is only followed. */
const NO_WALLET: Eip1193Provider = {
  request: async () => {
    throw new WalletRefusal('Nothing is signed while a purchase is followed.', 4200)
  }
}

/** One login, as signed: a new sign-in (or its renewal) is another, even for the same account. */
const loginKey = (login: StoredLogin): string => `${rootAddress(login.identity).toLowerCase()}|${login.identity.ephemeralIdentity.address.toLowerCase()}|${login.identity.expiration}`

/** The web Shop's cart input for a listing (discovery/components/AssetCard's cartInputFor), for an item. */
function cartInput(item: CatalogItem): CartAddInput | null {
  const contract = parseEvmAddress(item.contractAddress)
  if (!contract || item.itemId == null) return null
  let asset
  try {
    asset = itemAsset(item.chainId, contract, item.itemId)
  } catch {
    return null
  }
  return {
    asset,
    listing: { ...(item.tradeId ? { tradeId: item.tradeId } : {}), ...(item.acquisition ? { acquisition: item.acquisition } : {}) },
    display: {
      name: item.name,
      thumbnail: item.thumbnail || undefined,
      category: item.category,
      ...(item.wearableCategory ? { wearableCategory: item.wearableCategory } : {}),
      rarity: item.rarity,
      creator: item.creator || undefined,
      urn: item.urn
    },
    provenance: { source: 'in_world_shop' },
    available: item.available ?? null
  }
}

function shortAddress(address: string): string {
  return address.length > 10 ? `${address.slice(0, 6)}…${address.slice(-4)}` : address
}

/** One checkout group of a quote: its cart lines and offers, what it buys, and one display per unit. */
export interface QuotePart {
  group: CartGroup
  priced: { line: CartLine; offer: PurchaseOffer }[]
  items: ShopLine[]
  displays: ShellPurchaseItem[]
}

/**
 * One item paid with Credits and MANA together: `creditsCents` (whole credits, `credits` of them) from the balance, and
 * `manaWei` for the rest, rounded up, as the web Shop splits it.
 */
export interface SplitQuote {
  creditsCents: UsdCents
  credits: number
  manaWei: ManaWei
}

/**
 * The split one item's terms allow, or null: the balance holds some whole credits but fewer than the price, and the
 * buyer's MANA covers the rest. `quotedCents`: the item's price as the server quoted it; `priceWei`: the same item in MANA.
 */
export function splitQuoteFor(quotedCents: UsdCents, balanceCents: UsdCents, priceWei: ManaWei, manaBalance: bigint): SplitQuote | null {
  const leg = wholeCreditsFloor(balanceCents)
  if (leg <= 0 || leg >= quotedCents) return null
  const rest = subCents(quotedCents, leg)
  const manaWei = rest == null ? null : manaForRemainder(rest, quotedCents, priceWei)
  if (manaWei == null || manaWei <= 0n || manaWei > manaBalance) return null
  return { creditsCents: leg, credits: creditsFloor(leg), manaWei }
}

/** A split as it runs: the item's line resolved for settlement, the credit asked for, and the MANA gap the buyer pays. */
interface SplitRun {
  resolved: Resolved
  plan: SplitPlan
  gapWei: bigint
  /** The credit's exact value C, and the external call as reviewed (venue, function, data): what the sale is bound to. */
  creditWei: bigint
  target: string
  selector: Hex
  callData: Hex
  /** Lets go of the exact approval's lock and the item's hold, held from the last allowance read through the sale's outcome. */
  release: () => void
  /** The item's line in the hold the web Shop and /play share, and this attempt's id there. */
  hold: { line: string; attempt: string }
}

/** What the buyer is shown agreeing to: the session it was read for and the quoted terms. */
export interface Quote {
  login: string
  buyer: string
  kind: ShopWalletKind
  session: Session
  client: ShopClient
  /** The groups, in the order they run; none when the Credits can't buy it (and MANA can: `mana`). */
  parts: QuotePart[]
  /** Every unit, in the request's order. */
  items: ShellPurchaseItem[]
  /** Whole credits, all groups together. */
  total: number
  balance: number
  /** Paying in MANA, when the dialog offers it (readQuote). */
  mana?: ManaQuote
  /** The Credits balance couldn't be read (`balance` is 0 then): the Credits can't pay, and MANA does. */
  creditsUnread?: true
  /** Credits and MANA together, where offered (splitQuoteFor): what the balance pays and what MANA pays of the rest. */
  split?: SplitQuote
  /**
   * A cart paid with Credits and MANA together, where offered (`dapps-shop-credits-mana-cart-split`): the lines Credits pay
   * whole, at most one line both pay, and the lines MANA pays, each part its own purchase (CartSplitQuote).
   */
  cartSplit?: CartSplitQuote
  /** Set when the wallet changed account or went away after the terms were shown. */
  stale?: string
}

/**
 * One sale of a purchase paid in Polygon MANA: its group, and the sale built from the group's lines as the chain and the
 * server read them when the terms were read (the guard binds exactly this).
 */
export interface ManaQuotePart {
  part: QuotePart
  terms: ManaSaleTerms
  fingerprint: string
  /** The group's MANA, in wei. */
  price: bigint
}

/**
 * Paying in Polygon MANA, as the buyer is shown it: one sale per group (a cart of the Collection Store's mints and a
 * Marketplace's trades is two), in the order they run, and the buyer's MANA against all of them.
 */
export interface ManaQuote {
  parts: ManaQuotePart[]
  /** Every group's MANA together, in wei. */
  price: bigint
  balance: bigint
  pays: boolean
}

/**
 * A cart paid with Credits and MANA together, as the buyer is shown it and as it runs: first the line both pay (`split`:
 * its group, the whole credits L its Credits part takes and the MANA gap G its sale moves on top, and its MANA price P),
 * then the groups Credits pay whole (`credits`), then the MANA sales (`mana`, possibly none). Each part is a purchase of
 * its own, and the next starts only once the one before it is on chain as itself.
 */
export interface CartSplitQuote {
  split: { part: QuotePart; terms: SplitQuote; priceWei: bigint } | null
  credits: QuotePart[]
  mana: ManaQuote
  /** What the plan takes from the Credits balance: every Credits group's charge and the split's L, in cents (whole credits). */
  creditsCents: UsdCents
  /** The same, in whole credits, as shown. */
  creditsTotal: number
  /** What the plan takes in MANA: every MANA sale and the split's gap G, in wei. */
  manaTotal: bigint
}

/** A group's run, as the checkout around it reads it. */
type PartOutcome =
  | { kind: 'confirmed' }
  | { kind: 'pending' }
  /**
   * Nothing of the group was handed off, or its transaction reverted. `message` says it as a purchase of
   * its own; `part`, as one transaction of a checkout. `retry`: how it may start again. `switchTo`: the
   * network the buyer's own wallet can send it from, once it is moved there.
   */
  | { kind: 'failed'; message: string; part: string; retry: 'cancelled' | 'failed' | null; topUp?: number; switchTo?: number; authUnknown?: true }

/**
 * A Credits or split part of a cart paid with Credits and MANA together, as runPart runs it: its credit asked for under the
 * plan's id for it (`operationId`), each request about to be posted and the credit issued kept by the plan first (false:
 * not posted, or released), and, once the part's own record holds its sale's bytes, the plan's word that it may have gone.
 */
interface MixedPart {
  operationId: string
  /** Which of the checkout's payments it is, as its step says (paying by both). */
  progress?: ShopPaymentProgress
  /**
   * Whether a part a smart wallet sends as a call to itself goes, followed as any Credits purchase (a cart paid by Credits
   * alone, as it always was), or doesn't (paying by both: it couldn't be told as itself, and the MANA after it would wait).
   */
  smartWalletGoes: boolean
  onAuthorizeDispatch: (request: AuthorizationDispatch) => boolean
  onAuthorized: (credit: { id: string; expiresAt: number }) => boolean
  onHandedOff: () => boolean
}

const NOT_BOUGHT = "This purchase didn't go through. Nothing was bought."
const NO_TAB_LOCK = "This browser can't keep the purchase to this tab, so it can't run here. You can still buy it on the website."
/** A credit asked for whose answer was never read (GroupResult `authUnknown`): nothing went, and the Credits may be held a while. */
const AUTH_UNKNOWN = "We couldn't confirm whether Credits were reserved for this purchase. Nothing was sent or bought; if Credits were reserved, they come back on their own."
/** The same, as one transaction of a checkout. */
const AUTH_UNKNOWN_PART = 'whether Credits were reserved for one of its transactions couldn’t be confirmed; nothing of it was sent or bought.'
// A cart's checkout, whichever way it pays (settleCart).
const CART_RELOAD = 'Reload the Shop to buy from your cart. Nothing was charged.'
const CART_ONE_WINDOW = "This browser can't keep a purchase from your cart to one window, so nothing was charged. You can still buy it on the website."
const CART_SPLIT_BUSY = 'Another window is starting a purchase from your cart. Nothing was charged; try again in a moment.'
const CART_SPLIT_RUNNING = 'A purchase from your cart is still running in another window. Nothing was charged here.'
const CART_SPLIT_PENDING = 'An earlier purchase from your cart is still being confirmed. Check it in your purchases before buying the rest. Nothing was charged.'
const CART_SPLIT_CART_OWED = 'Your cart still has to take out what an earlier purchase bought. Open your cart and confirm it, then buy the rest. Nothing was charged.'
const CART_SPLIT_UNRESOLVED =
  "An earlier purchase from your cart didn't finish, and we couldn't confirm whether Credits were reserved for it. If they were, they come back on their own. Try again to close it and buy what's left in your cart; it can't spend anything more. Nothing was charged."
const CART_SPLIT_UNREADABLE = "This browser couldn't read its record of an earlier purchase from your cart, so nothing was charged. Try again in a moment."
const CART_UNREADABLE = "This browser couldn't read your cart, so nothing was charged. Open your cart again to buy it."
const CART_CHANGED = 'Your cart changed since these terms were shown. Open your cart again to buy what’s left. Nothing was charged.'
/** How a checkout says the rest stopped because the sign-in or the wallet changed. */
const CART_STOPPED_PART = 'the rest wasn’t sent because your sign-in or wallet changed; it’s still in your cart.'
/** A part bought whose record this browser couldn't keep yet: it is tried again, and nothing more is sent meanwhile. */
const RECEIPT_UNKEPT = "This purchase went through, but this browser couldn't save its record yet. Keep this window open while it tries again; nothing more will be charged."
const RECEIPT_UNKEPT_PART = 'one of its transactions went through, but this browser couldn’t save its record yet, so the rest wasn’t sent; it’s still in your cart. Keep this window open while it tries again.'
const CART_SPLIT_OFF = 'Paying with Credits and MANA together isn’t available right now. Nothing was charged.'
const CART_SPLIT_REPLACED = 'The earlier purchase is closed and can’t spend anything more. Open your cart again to buy what’s left. Nothing was charged.'
/** How a checkout says the rest stopped because the way it pays was turned off, or the sign-in or the wallet changed. */
const CART_SPLIT_STOPPED_PART = 'the rest wasn’t sent because paying with Credits and MANA together isn’t available right now; it’s still in your cart.'
/** How a checkout says this page couldn't hold a MANA part's own operation. */
/** A part's refusal, as one transaction of a checkout: nothing of it went. */
const noneSpentPart = (message: string): string => {
  const said = message.trim()
  return /nothing was (charged|bought)/i.test(said) ? said : `${said}${/[.!?]$/.test(said) ? '' : '.'} Nothing was charged for it.`
}
/** How a checkout says one of its transactions ended. */
const NEVER_WENT = 'one of its transactions never went out.'
const PART_FAILED = 'one of its transactions didn’t go through.'
/** How a checkout says the rest waited for a part still being confirmed. */
const AFTER_PENDING_PART = 'the rest wasn’t sent while an earlier part was still being confirmed.'
// Over the terms read anew after the node refused a split's Credits part (a 402), so the buyer knows why Buy Item is back.
/** The split again, with another Credits part. */
const SPLIT_UPDATED = 'Your Credits balance changed, so the split was updated.'
/** The same split again: nothing it shows changed. */
const SPLIT_REFUSED = 'The Credits payment couldn’t be authorized. Please review your payment options.'
/** No split any more: one way pays alone, or none does. */
const SPLIT_GONE = 'The Credits payment couldn’t be authorized, so paying with Credits and MANA together is no longer available.'

/**
 * What Buy Item says over the terms read anew after the node refused `refused`'s Credits part: the balance changed only
 * where the new split's Credits part did; where only its MANA did, or nothing, it says just that the Credits weren't
 * authorized, as the step shows the rest.
 */
export function splitRefusedNotice(refused: SplitQuote, now: SplitQuote | undefined): string {
  if (!now) return SPLIT_GONE
  return now.creditsCents !== refused.creditsCents ? SPLIT_UPDATED : SPLIT_REFUSED
}
// A reverted transaction's credits are retired, not handed back: they come back with the expiry sweep (as the
// checkout's own reverted failure says), so the copy never claims they were returned.
const REVERTED_PART = 'one of its transactions failed on-chain; the Credits it held come back on their own.'
const REVERTED_ALONE = 'The transaction failed on-chain. Nothing was bought; the Credits it held come back on their own.'
/**
 * The buyer's own wallet would send the purchase, on another network than the one it is on. A self-custody
 * wallet holding the fee money is offered the switch: saying that the fee-free way is unavailable when it was
 * tried first, plainly on a checkout that only sends from the wallet. Any other wallet is told the purchase didn't
 * go out: a managed one, never told of networks or fees, and one short of the fee money, or whose balance can't be
 * read in time. When the relay said why the fee-free way couldn't run (its daily limits: the failure's
 * `feeFreeNote`), that reason is said in place of "Fee-free checkout is unavailable right now".
 */
const switchAfterFeeFree = (chainId: number, note?: string): string =>
  `${note ?? 'Fee-free checkout is unavailable right now.'} You can switch to ${chainLabel(chainId)} and pay the network fee with your wallet. Nothing was bought.`
const switchDirect = (chainId: number): string => `Your wallet is on another network. Switch it to ${chainLabel(chainId)} to send this purchase. Nothing was bought.`
const FEE_FREE_UNAVAILABLE = 'Fee-free checkout is unavailable right now. Nothing was bought. Try again later.'
const NOT_SENT_LATER = 'This purchase couldn’t go out. Nothing was bought. Try again later.'
/**
 * The least of the network's own currency (0.05) a wallet holds to be offered the switch, as the web Shop offers its
 * fee-paying fallback. A threshold for the offer, not an estimate of the fee, which varies: an estimate reverts for
 * reasons that aren't the fee.
 */
const FEE_OFFER_FLOOR_WEI = 50_000_000_000_000_000n
/** How long the balance read may take before the offer is left out: it decides an offer, never the purchase. */
export const FEE_BALANCE_TIMEOUT_MS = 4000
/** How long after its latest send a MANA sale not yet on chain may be retried (./manaFlow). */
export { RETRY_AFTER_MS } from './manaFlow'

/**
 * A confirmed purchase of several groups, as its dialog shows them together: still in progress while any
 * of its operations is, successful once every group was bought, and partly bought if any wasn't. Each
 * operation keeps its own record, lock and watch; this is only what the dialog makes of them.
 */
export interface Checkout {
  ops: Operation[]
  /** Every unit, in the request's order. */
  displays: ShellPurchaseItem[]
  /** How many groups it has: fewer operations than that, and the rest never started. */
  parts: number
  cart: boolean
  /** Why each part of it that wasn't bought wasn't, in the order they ended. */
  failures: string[]
  /** Paid in MANA: what wasn't bought is said to have spent none. */
  mana?: true
  /** The part handed off and not shown on chain that held the rest: while it is set, a step in progress says so. */
  heldBy?: Operation
}

/** An operation and, while its dialog is up, what it shows. */
export type Operation = OperationRecord & {
  store?: CartStore
  watching?: boolean
  unwatchWallet?: () => void
  input?: ShopBuyRequest['input']
  /** This page's hold on the operation (its Web Lock), released once it settles. */
  release?: () => void
  /** Held by another live page: shown, never changed here. */
  foreign?: boolean
  /** When its credit was first read as expired and unused with no receipt for its hash. */
  expiredSince?: number
  /** The checkout of several groups it is one of. */
  checkout?: Checkout
  /** Paid in MANA: the chain, read last, left its nonce unused with none of its sends on its way (RETRY may open). */
  manaRetry?: boolean
  /** Paid in MANA: one of its sends is being signed or sent by this page right now. */
  manaSending?: boolean
  /** Paid in MANA: what its Purchase in progress shows now. */
  manaShown?: 'check' | 'retry' | 'signin' | 'capped'
  /**
   * A part of a cart's plan found bought whose receipt this page couldn't keep yet: it stays unsettled (nothing is said bought,
   * nothing after it starts) and the receipt is tried again (receiptKept), from what the part already holds, never sending again.
   */
  receiptUnkept?: boolean
  /** A try of its receipt is waiting. */
  receiptRetry?: boolean
  /** Ended because the buyer started it again from its dialog (TRY AGAIN, a changed price): the operation that carries it on. */
  restartedAs?: string
}

/** A part of a cart's plan, run by its own operation for a known buyer. */
type BoundPart = Operation & { buyer: string; cartSplit: { planId: string; part: number } }
const boundPart = (op: Operation): op is BoundPart => op.cartSplit != null && !!op.buyer

export interface ShellShop {
  /** Answers a `shop.*` request from the app frame. */
  request(method: string, params: unknown): Promise<unknown>
  /** Whether the Shop's dialog is up over the app. */
  dialogOpen(): boolean
}

export function createShellShop(deps: ShellShopDeps): ShellShop {
  const svc: ShellShopServices = { ...LIVE, ...deps.services }
  /** Whether MANA purchases go through the relay (the services' setting, else the deployment's), as quoteMana reads it. */
  const relayed = (): boolean => svc.rail().gasless ?? gaslessEnabled()
  const analytics = createPurchaseAnalytics(deps.analytics, svc.now)
  const ledger = createLedger(svc.storage)
  const operations = new Map<string, Operation>()
  /** The dialog over the app, shared with BUY NAME. */
  const slot = createDialogSlot(deps.ui)
  /** The item operation whose dialog is up; none while it is up for a NAME. */
  const dialogOp = (): Operation | null => {
    const held = slot.holder() as Operation | null
    return held != null && operations.get(held.id) === held ? held : null
  }
  /** A purchase is being opened (its records read, its lock taken): one at a time. */
  let starting = false
  /** A confirmed purchase is running its groups: nothing else opens meanwhile. */
  let running = false
  /** Restores run one after another, so one page never asks twice for a lock it is taking. */
  let restoring: Promise<void> = Promise.resolve()
  /** Other tabs' operations whose lock this page is queued for. */
  const awaiting = new Set<string>()
  /** The plans whose run lock this page holds now (a plan it runs, or one whose part's receipt it writes, or retires). */
  const heldRuns = new Set<string>()

  const snapshot = (op: Operation): ShopItemOperation => {
    const receipt = cartReceiptOf(op)
    return {
      v: SHOP_PROTOCOL,
      operation: op.id,
      buyer: op.buyer,
      // A kept receipt proves the part bought, whatever its record last said (a page that went between the two writes).
      state: receipt ? 'succeeded' : op.state,
      items: op.items,
      // A part of a plan leaves the cart by its receipt alone: never said as a cart purchase, whatever an older copy held.
      ...(op.cart && !op.cartSplit ? { cart: true as const } : {}),
      ...(receipt ? { cartReceipt: receipt } : {}),
      ...(op.next ? { next: op.next } : {}),
      // A checkout of several says Go to backpack once, on its last part, for all of them: it names them, so whoever follows
      // another part (the passport's BUY, answered with the part holding its item) takes the step as its own.
      ...(op.next && op.checkout && op.checkout.ops.length > 1 && op.checkout.ops[op.checkout.ops.length - 1] === op ? { parts: op.checkout.ops.map((part) => part.id) } : {}),
      ...(op.txHash !== undefined ? { txHash: op.txHash } : {}),
      ...(op.restartedAs ? { restartedAs: op.restartedAs } : {})
    }
  }
  /**
   * A cart's part paid by both, bought: how it leaves the cart (ShopCartReceipt). It says whether the cart already answered
   * for it (`acked`), and whether it may still leave the cart on its own (`auto`: within RECEIPT_AUTO_MS of being recorded
   * bought, on a clock not behind that); past it, the buyer settles it from the cart. Every source says the same: the
   * operation's events and shop.status alike. It is said only from its kept receipt (exactly its lines, and when it was
   * recorded bought), while its plan is there and not retired, and never where the cart's word for it can't be read
   * (ledger.deliverable): a plan let go of says nothing, from any page, however long it was open.
   */
  const cartReceiptOf = (op: Operation): ShopCartReceipt | null => {
    if (!op.cartSplit || !op.buyer) return null
    const said = ledger.deliverable(op.buyer, op.id, op.cartSplit.planId)
    return said ? receiptFor(op.buyer, said.receipt, said.acked) : null
  }
  const receiptFor = (buyer: string, kept: CartSplitReceipt, acked: boolean): ShopCartReceipt => {
    const now = svc.now()
    return { buyer, operation: kept.operation, items: kept.items, boughtAt: kept.boughtAt, acked, auto: now >= kept.boughtAt && now - kept.boughtAt <= RECEIPT_AUTO_MS }
  }
  /**
   * A bought part whose operation's record is gone (an older build pruned it) but whose receipt is kept: said as its
   * succeeded operation, with its receipt, so the cart still takes it out and answers for it.
   */
  const receiptOnly = (buyer: string, kept: CartSplitReceipt): ShopItemOperation | null => {
    const said = ledger.deliverable(buyer, kept.operation, kept.planId)
    return said ? { v: SHOP_PROTOCOL, operation: kept.operation, buyer, state: 'succeeded', items: said.receipt.items, cartReceipt: receiptFor(buyer, said.receipt, said.acked) } : null
  }
  /**
   * What the app is told of `op`. Where this page's copy doesn't carry the receipt that a kept, deliverable one says (a tab that
   * read the operation before it became a plan's part, its lock not taken since; a part whose record is gone or older than its
   * receipt), the receipt decides: bought, with exactly its lines, and never as a cart purchase.
   */
  const told = (op: Operation): ShopItemOperation => {
    const own = snapshot(op)
    if (own.cartReceipt || !op.buyer) return own
    const kept = ledger.receipt(op.buyer, op.id)
    return (kept ? receiptOnly(op.buyer, kept) : null) ?? own
  }
  const keep = (op: Operation): boolean => {
    // Only the page holding an operation writes it while it is unsettled (its end is anyone's to keep).
    if (!op.release && !TERMINAL_STATES.includes(op.state)) return false
    // A plan's part is written only while its plan is there and not retired: a plan let go of is never written back.
    if (op.cartSplit && op.buyer) {
      const plan = ledger.plan(op.buyer, op.cartSplit.planId)
      if (!plan || plan.retired) return false
    }
    op.updatedAt = svc.now()
    const record = Object.fromEntries(Object.entries(op).filter(([key]) => !PAGE_ONLY.has(key as keyof Operation))) as OperationRecord
    return ledger.save(record)
  }
  const publish = (op: Operation): void => {
    keep(op)
    deps.post({ type: SHOP_EVENT, ...told(op) })
  }
  /**
   * A state the operation moves to; a settled one is final. A part of a cart's plan becomes bought only once its receipt is
   * kept (receiptKept): until then it stays as it is, nothing says it bought and nothing after it starts, and the receipt is
   * tried again (unkeptReceipt).
   */
  const move = (op: Operation, state: ShopOperationState, extra: Partial<Operation> = {}): void => {
    if (op.foreign || TERMINAL_STATES.includes(op.state)) return
    if (state === 'succeeded' && boundPart(op) && !receiptKept(op)) {
      Object.assign(op, extra)
      unkeptReceipt(op)
      return
    }
    Object.assign(op, extra, { state })
    if (state === 'succeeded') op.receiptUnkept = undefined
    publish(op)
    if (TERMINAL_STATES.includes(state)) {
      op.release?.()
      op.release = undefined
      wake(op)
      analytics.finish(op)
    }
  }
  /** Who waits on an operation to settle or to find its receipt unkept (settledWithin). */
  const waiting = new WeakMap<Operation, Set<() => void>>()
  const wake = (op: Operation): void => {
    const those = waiting.get(op)
    waiting.delete(op)
    those?.forEach((done) => done())
  }
  /** Once `op` settles or its receipt is found unkept, or `ms` passed, whichever comes first. */
  const settledWithin = (op: Operation, ms: number): Promise<void> => {
    if (TERMINAL_STATES.includes(op.state) || op.receiptUnkept) return Promise.resolve()
    return new Promise((resolve) => {
      const done = (): void => {
        clearTimeout(timer)
        waiting.get(op)?.delete(done)
        resolve()
      }
      const timer = setTimeout(done, ms)
      const those = waiting.get(op) ?? new Set()
      those.add(done)
      waiting.set(op, those)
    })
  }
  /**
   * A part's receipt, kept apart from its record (./ledger receiptKey, where no older build prunes it), with exactly its lines
   * and when it was first recorded bought: true once it is kept. It is written only by a page holding its plan's run lock, the
   * plan read there and not retired, so none is written for a plan being let go of (retirePlans needs the same lock).
   */
  const receiptKept = (op: BoundPart): boolean => {
    const { planId, part } = op.cartSplit
    // Kept already: only as this part's own (the ledger reads a receipt with its plan, lines included).
    const kept = ledger.receipt(op.buyer, op.id)
    if (kept) return kept.planId === planId && kept.part === part
    if (!heldRuns.has(planId)) return false
    const plan = ledger.plan(op.buyer, planId)
    if (!plan || plan.retired || plan.parts[part]?.opId !== op.id) return false
    op.boughtAt ??= svc.now()
    return ledger.saveReceipt(op.buyer, { v: 1, operation: op.id, planId, part, items: op.items, boughtAt: op.boughtAt })
  }
  /**
   * A part found bought whose receipt couldn't be kept: unsettled, as it was (its record keeps what proves it, outside what older
   * builds read), said so where its dialog is up, and tried again: by this page now if it holds the plan's run lock, else once
   * it takes it (it is free once the plan's runner went). A plan gone or retired takes no receipt, ever.
   */
  const unkeptReceipt = (op: BoundPart): void => {
    op.receiptUnkept = true
    wake(op)
    keep(op)
    if (op.checkout ? dialogOp() === op : slot.holds(op)) showPending(op)
    if (op.receiptRetry) return
    op.receiptRetry = true
    const { planId } = op.cartSplit
    // Held here, the write itself failed: tried again after a while. Not held, the lock is asked for at once.
    const first = heldRuns.has(planId)
    void (async () => {
      try {
        for (let tries = 0; ; tries++) {
          if (tries > 0 || first) await svc.sleep(RECEIPT_RETRY_MS)
          if (TERMINAL_STATES.includes(op.state) || op.foreign) return
          const plan = ledger.plan(op.buyer, planId)
          if (!plan || plan.retired) return
          if (heldRuns.has(planId)) {
            move(op, 'succeeded')
          } else {
            const locks = svc.locks()
            const run = locks ? await webLock(locks, runLock(planId)) : null
            if (run) {
              heldRuns.add(planId)
              try {
                move(op, 'succeeded')
              } finally {
                heldRuns.delete(planId)
                run()
              }
            }
          }
          if (op.state === 'succeeded') {
            const co = op.checkout
            if (co && dialogOp()?.checkout === co && !running) presentCheckout(co)
            else if (!co && slot.holds(op)) showSuccess(op)
            return
          }
        }
      } catch {
        // The page is going (its waits refused).
      } finally {
        op.receiptRetry = false
      }
    })()
  }
  const show = (op: Operation, view: ShellPurchaseView, handlers: ShellPurchaseHandlers): void => slot.show(op, view, handlers, { pointer: op.input === 'pointer' })
  /**
   * The buyer's own wallet as `op` asks it: while it asks the buyer to sign (a signature or a transaction), the dialog up
   * for `op` says so (Confirm in your wallet), and once it answers, the step it showed before comes back, unless another
   * step was shown meanwhile. A managed wallet signs without asking anyone: it is used as it is.
   */
  const prompting = (op: Operation, wallet: Eip1193Provider, kind: ShopWalletKind): Eip1193Provider => promptingWallet(slot, op, wallet, kind)
  const hide = (op: Operation): void => {
    op.unwatchWallet?.()
    op.unwatchWallet = undefined
    slot.hide(op)
  }
  const close = (op: Operation, state: ShopOperationState): void => {
    hide(op)
    move(op, state)
  }

  const signedIn = (): { login: StoredLogin; buyer: string } | null => signedInBuyer(deps.login())
  /** Requests signed by the current login, while it is `buyer`'s (or any, without one): never as another account. */
  const client = (buyer?: string | null): ShopClient =>
    svc.client(() => {
      const login = deps.login()
      return login && (!buyer || rootAddress(login.identity).toLowerCase() === buyer) ? loginSigner(login) : null
    })
  /** Requests signed by the one login that confirmed the terms, and by no later one. */
  const confirmedClient = (key: string): ShopClient =>
    svc.client(() => {
      const login = deps.login()
      return login && loginKey(login) === key ? loginSigner(login) : null
    })

  const canRestart = (op: Operation): boolean => !starting && !isTerminal(op.state) && slot.holds(op)

  const fail = (op: Operation, message: string, retry?: () => void): void => {
    analytics.fail(op)
    const onRetry = retry && (() => {
      if (!canRestart(op)) return
      analytics.retry(op)
      retry()
    })
    show(op, { step: 'failed', message, retry: retry != null }, { onClose: () => close(op, 'failed'), ...(onRetry ? { onRetry } : {}) })
  }
  /**
   * A failure the buyer's own wallet gets past from `chainId`: SWITCH TO … AND RETRY moves the wallet there,
   * from the buyer's own click (a wallet refuses a switch it can't tie to one), then tries again as TRY AGAIN
   * does. A declined switch leaves the offer standing; a switch that fails says so.
   */
  const failSwitching = (op: Operation, message: string, chainId: number, wallet: Eip1193Provider, again: () => void): void => {
    analytics.fail(op)
    let switching = false
    show(op, { step: 'failed', message, retry: true, switchTo: chainLabel(chainId) }, {
      onClose: () => close(op, 'failed'),
      onSwitchNetwork: () => {
        if (switching || !canRestart(op)) return
        analytics.retry(op)
        switching = true
        requestChainSwitch(wallet, chainId)
          // A wallet may add the network and stay on the one it was on (EIP-3085): only a wallet now on the
          // purchase's network tries again, and any other keeps the offer for another press.
          .then(() => wallet.request({ method: 'eth_chainId' }))
          .then(
            (current) => {
              if (slot.holds(op) && Number(current) === chainId) again()
              else switching = false
            },
            (e: unknown) => {
              switching = false
              if (!slot.holds(op) || isRejection(e)) return
              fail(op, `Your wallet didn’t move to ${chainLabel(chainId)}. Switch it there yourself, then try again.`, again)
            }
          )
      }
    })
  }
  /** Whether `buyer` holds the fee money the switch is offered for on `chainId`: false on a failed or slow read. */
  const feeMoney = (chainId: number, buyer: string): Promise<boolean> =>
    new Promise((resolve) => {
      const timer = setTimeout(() => resolve(false), FEE_BALANCE_TIMEOUT_MS)
      Promise.resolve()
        .then(() => svc.reader().balance(chainId, buyer))
        .then(
          (wei) => wei >= FEE_OFFER_FLOOR_WEI,
          () => false
        )
        .then((funded) => {
          clearTimeout(timer)
          resolve(funded)
        })
    })
  /** Purchase in progress; one paid in MANA shows what it offers now (./manaFlow). */
  const showPending = (op: Operation): void => {
    if (op.receiptUnkept) {
      show(op, { step: 'pending', message: RECEIPT_UNKEPT }, { onClose: () => hide(op) })
      return
    }
    if (!op.mana) {
      if (op.unverified) {
        // CHECK AGAIN looks once more: it cancels nothing and signs nothing.
        const view = (check: 'ready' | 'checking'): void => show(op, { step: 'pending', check, message: unverifiedMessage(op) }, { onClose: () => hide(op), onCheckAgain: () => void checkAgain(op, view) })
        view('ready')
        return
      }
      show(op, { step: 'pending' }, { onClose: () => hide(op) })
      return
    }
    manaFlow.showPending(op)
  }
  /** Marks a Credits part `unverified` (kept with it) and says so where its dialog is up. */
  const unverified = (op: Operation): void => {
    if (op.unverified) return
    op.unverified = true
    keep(op)
    publish(op)
    if (slot.holds(op) && stillPending(op)) showPending(op)
  }
  /** CHECK AGAIN: one look now, besides the watch's own; the dialog follows if it settled. */
  const checkAgain = async (op: Operation, view: (check: 'ready' | 'checking') => void): Promise<void> => {
    if (!op.buyer || op.foreign || !stillPending(op)) return
    view('checking')
    const done = await check(op as Operation & { buyer: string }, (op.store ??= ledger.storeFor(op))).catch(() => false)
    // Repainted only while it is still the purchase in progress: a refusal the watch showed meanwhile stays shown.
    if (!done && slot.holds(op) && stillPending(op)) showPending(op)
  }
  /** Whether the purchase is still in progress (not settled, and not back on a dialog that ends it). */
  const stillPending = (op: Operation): boolean => op.state === 'processing' || op.state === 'pending'
  /** Paying in MANA (./manaFlow), on these operations and through this dialog. */
  const manaFlow = createManaFlow({
    svc,
    ledger,
    slot,
    wallet: () => deps.wallet,
    signedIn,
    loginKey,
    show,
    hide,
    fail,
    close,
    move,
    publish,
    keep,
    checkAgain,
    stillPending,
    // Defined further down: called through, once they are.
    settled: (op, state, extra, message, part) => settled(op, state, extra, message, part),
    restart: (op, req, ended) => restart(op, req, ended),
    reconcile: (op) => reconcile(op),
    check: (op, store) => check(op, store),
    reviewPart: (part, quote) => reviewPart(part, quote),
    create: (req, buyer, items) => create(req, buyer, items),
    prompting: (op, wallet, kind) => prompting(op, wallet, kind),
    presentCheckout: (co) => presentCheckout(co),
    busy: () => running,
    hold: () => {
      running = true
      let held = true
      return () => {
        if (!held) return
        held = false
        running = false
      }
    }
  })
  /** The signed-in login that can buy here: its key held, and a wallet here that signs for its account. */
  const usable = (): { login: StoredLogin; buyer: string } | null => {
    const who = signedIn()
    return who && deps.wallet?.kind(who.buyer) != null && deps.wallet.provider(who.buyer) != null ? who : null
  }
  /** How NAMEs are bought for the login that can buy here, or null: capabilities' `namesMode`, and all shop.buyName admits. */
  const nameSession = (): { buyer: string; login: string; mode: ShopNamesMode } | null => {
    const who = usable()
    const mode = who ? svc.namesMode() : null
    return who && mode ? { buyer: who.buyer, login: loginKey(who.login), mode } : null
  }
  const liveNames = createLiveNamePurchase({
    session: () => {
      const who = signedIn()
      return who ? { buyer: who.buyer, login: loginKey(who.login) } : null
    },
    sender: buyer => {
      if (!usable() || deps.wallet?.kind(buyer) !== 'web3') return null
      const direct = deps.wallet.directNameSender?.(buyer, CHAIN.ETHEREUM)
      return direct && direct === deps.wallet.provider(buyer) ? direct : null
    },
    enabled: () => productionNameManaBuild() && remoteFlag(REMOTE_FLAG.nameEthereumMana) === true,
    credits: async buyer => {
      const who = signedIn()
      if (who?.buyer !== buyer) return { price: null, balance: null }
      const client = confirmedClient(loginKey(who.login))
      const [price, balance] = await Promise.allSettled([svc.namePrice(client), svc.balance(buyer, client)])
      // The quote is in US cents; the dialog's prices and balance are whole Credits.
      const cents = price.status === 'fulfilled' ? price.value : null
      const have = balance.status === 'fulfilled' ? balance.value.credits : null
      return { price: cents != null && Number.isFinite(cents) && cents > 0 ? creditsCeil(cents) : null, balance: Number.isSafeInteger(have) && have! >= 0 ? have : null }
    },
    refresh: svc.primeFlags,
    balance: buyer => svc.manaBalance(buyer, CHAIN.ETHEREUM),
    code: buyer => svc.reader().code(CHAIN.ETHEREUM, buyer, AbortSignal.timeout(NAME_READ_TIMEOUT_MS)),
    storage: svc.storage, locks: svc.locks, slot,
    busy: () => starting || running || deps.otherDialogOpen?.() === true,
    post: deps.post, id: svc.newId, now: svc.now,
  })
  const liveStatus = async () => {
    const who = signedIn()
    if (!who) return { v: SHOP_PROTOCOL, buyer: null, operations: [] }
    return { v: SHOP_PROTOCOL, buyer: who.buyer, operations: await liveNames.statusSnapshots({ buyer: who.buyer, login: loginKey(who.login) }) }
  }
  /** BUY NAME (./namePurchase): its own operations, in memory only, in the same dialog as the items'. */
  const names = createNamePurchase({
    live: req => liveNames.buy(req),
    session: nameSession,
    client: (key) => confirmedClient(key),
    slot,
    busy: () => starting || running || deps.otherDialogOpen?.() === true,
    post: deps.post,
    openExternal: deps.openExternal,
    buyCredits: deps.buyCredits,
    services: {
      balance: svc.balance,
      price: svc.namePrice,
      standing: svc.nameStanding,
      sleep: svc.sleep,
      now: svc.now,
      newId: svc.newId,
      creditsUrl: svc.creditsUrl
    }
  })
  /** Purchase successful, with what was bought (the operation's own, or a whole checkout's). */
  const showSuccess = (op: Operation, items: ShellPurchaseItem[] | undefined = op.displays): void => {
    if (!items || items.length === 0) {
      hide(op)
      return
    }
    show(op, { step: 'success', items }, {
      onClose: () => hide(op),
      onBackpack: () => {
        analytics.navigate(op, 'backpack', 'success')
        hide(op)
        op.next = 'backpack'
        publish(op)
      }
    })
  }
  /**
   * A watched purchase reached its end: its dialog (or its checkout's), if it is the one up, says so.
   * `part` says how it ended as one transaction of a checkout ("one of its transactions…").
   */
  const settled = (op: Operation, state: 'succeeded' | 'failed' | 'cancelled', extra: Partial<Operation> = {}, message?: string, part?: string): void => {
    move(op, state, extra)
    // Not moved (a part whose receipt isn't kept yet stays as it is, and says so itself): nothing more to say.
    if (op.state !== state) return
    const co = op.checkout
    if (co) {
      if (state !== 'succeeded') co.failures.push(part ?? (state === 'cancelled' ? NEVER_WENT : PART_FAILED))
      if (dialogOp()?.checkout === co && !running) presentCheckout(co)
      return
    }
    if (!slot.holds(op)) return
    if (state === 'succeeded') showSuccess(op)
    else if (state === 'failed') show(op, { step: 'failed', message: message ?? NOT_BOUGHT, retry: false }, { onClose: () => hide(op) })
    else hide(op)
  }

  /**
   * A checkout of several groups, as its dialog shows it: in progress while any group is, Purchase
   * successful with everything once every group was bought, and otherwise what went and what didn't.
   */
  const presentCheckout = (co: Checkout): void => {
    const anchor = co.ops[co.ops.length - 1]
    if (!anchor) return
    // The part still in progress, shown as itself (CHECK AGAIN, or RETRY for MANA): in a MANA cart it may come before
    // the last, which the executor saw confirmed while the chain hasn't finalized it yet.
    const unsettled = co.ops.find((o) => o.state === 'processing' || o.state === 'pending')
    if (unsettled) {
      showPending(unsettled)
      return
    }
    const bought = co.ops.filter((o) => o.state === 'succeeded').length
    if (co.failures.length === 0 && co.ops.length === co.parts && bought === co.ops.length) {
      showSuccess(anchor, co.displays)
      return
    }
    // Each part's reason is said as one transaction of it; several, as what they add up to.
    const message =
      bought === 0
        ? `None of its transactions went through: nothing was bought${co.mana ? ' and no MANA was spent' : ''}.${co.cart ? ' Everything is still in your cart.' : ''}`
        : partly(co.failures.length === 1 ? co.failures[0] : `more than one of its transactions didn’t go through${co.mana ? '; no MANA was spent for them' : ''}.`, co.cart)
    show(anchor, { step: 'failed', message, retry: false }, { onClose: () => hide(anchor) })
  }

  /**
   * Whether the purchase's progress is safely kept before the next step: no failed write for it, and its
   * record, read back from storage, holding the credit (`authorized`) or the hand-off (`handedOff`).
   */
  const durable = (op: Operation, stage: 'authorized' | 'handedOff'): boolean => {
    if (!op.buyer || ledger.failed(op.id)) return false
    const progress = ledger.saved(op.buyer, op.id)?.progress
    if (!progress || progress.creditIds.length === 0) return false
    return RANK[progress.status] >= (stage === 'authorized' ? RANK.authorizing : RANK.submitted) && progress.status !== 'failed' && progress.status !== 'expired'
  }

  // ---- Following a purchase that was handed off -------------------------------------------------

  const watchDeps = (op: Operation, store: CartStore): CheckoutDeps => ({
    // Following starts nothing: a token that is never live (`@shop/model/review`).
    ctx: { buyer: op.buyer!, provider: NO_WALLET, reader: svc.reader(), client: client(op.buyer), walletKind: null, ...svc.rail(), review: NO_REVIEW },
    store,
    guard: createSpendGuard()
  })

  /** The newer of the checkout's own progress and the record's copy of it. */
  /**
   * Hashes a split's live outcome found to be another transaction (`other` or `foreign`), per operation, for this page's
   * life: a check reads the node's record of the credit instead of reading such a hash again.
   */
  const notTheSale = new WeakMap<Operation, Set<string>>()
  const markNotTheSale = (op: Operation, hash: string) => {
    const known = notTheSale.get(op) ?? new Set<string>()
    known.add(hash.toLowerCase())
    notTheSale.set(op, known)
  }
  const latest = (a: GroupProgress | null, b: GroupProgress | null): GroupProgress | null => {
    if (!a || !b) return a ?? b
    if (a.updatedAt !== b.updatedAt) return a.updatedAt > b.updatedAt ? a : b
    return RANK[a.status] >= RANK[b.status] ? a : b
  }


  /** A found-out split's record in the hold it shares with the web Shop goes, if it is still this attempt's. */
  const releaseSplitHold = async (sale: SplitSale): Promise<boolean> => {
    const hold = sale.hold
    if (!hold) return true
    const read = readSplitHoldRecord(sale.buyer, hold.line)
    if (!read || read.attempt !== hold.attempt) return true
    // Its own sale's locks were let go just before (settleOnce), so a lock still taken is asked for again.
    const cleared = await relock(() => clearSettledSplitHold(svc.locks(), sale.buyer, hold.line, read).catch((): SplitHoldClearing => ({ kind: 'busy' })), lockBusy)
    // Busy (another window holds the item) or a removal that didn't stick: the next BUY of the item clears it
    // (strandedOwnHold), since this operation is over.
    return cleared.kind !== 'busy'
  }

  /**
   * A hold on the item that one of this buyer's own operations wrote and that is over (bought, failed or cancelled, its
   * record here says so), cleared so a new purchase may claim the item. Another attempt's hold, the web Shop's or a live
   * one of this page's, is never touched.
   */
  const strandedOwnHold = async (buyer: string, line: string, hold: SplitHold): Promise<boolean> => {
    if (!ownFinished(buyer, line, hold)) return false
    // A lock still taken is asked for again: claimSplitHold may have let the item's lock go just before.
    const cleared = await relock(() => clearSettledSplitHold(svc.locks(), buyer, line, hold).catch((): SplitHoldClearing => ({ kind: 'busy' })), lockBusy)
    return cleared.kind === 'cleared'
  }

  /** Whether one of this buyer's own operations wrote `hold` on `line` and is over: its sale can't spend anything more. */
  const ownFinished = (buyer: string, line: string, hold: SplitHold): boolean =>
    hold.attempt !== null && ledger.load(buyer).some((r) => r.split?.hold?.attempt === hold.attempt && r.split.hold.line === line && TERMINAL_STATES.includes(r.state))

  /** Credits of other splits proven unable to spend anything any more, by the chain's own time: once proven, for good. */
  const creditsOver = new Set<string>()

  /**
   * Proves, by the chain's finalized time (splitCreditOverOnChain), which of `buyer`'s held splits of items other than
   * `line` can't spend anything any more, for splitBlock to read without waiting (a proof never lets this item's own hold
   * go, so it isn't asked). Only those the local clock says are past their expiry are asked.
   */
  const proveCreditsOver = async (buyer: string, line: string): Promise<void> => {
    let holds: { line: string; hold: SplitHold }[]
    try {
      holds = readAccountSplitHolds(buyer)
    } catch {
      return
    }
    // One read of each chain's finalized time per pass, however many holds ask it.
    const times = new Map<number, Promise<number>>()
    const timeOf = (chainId: number): Promise<number> => {
      if (!times.has(chainId)) times.set(chainId, finalizedTime(chainId))
      return times.get(chainId)!
    }
    for (const held of holds) {
      const { hold } = held
      if (held.line === line || hold.creditId === null || creditsOver.has(hold.creditId)) continue
      if (await splitCreditOverOnChain(hold, timeOf, svc.now())) creditsOver.add(hold.creditId)
    }
  }

  /**
   * Why a split of `line` by `buyer` can't start now, read at once (no wait, so the approval's `live` check under its lock
   * can ask it): a split of this item held by another purchase, another item's split that may still spend the allowance
   * (splitsInFlight), or purchases it can't read. A hold of one of this page's own purchases that is over never counts.
   * This item's hold counts for as long as it is kept (a credit proven over doesn't let it go: only its purchase found out
   * does, as the item's claim reads it); another item's stops counting once its credit is proven over (proveCreditsOver),
   * and is named when its record names it. Null: nothing holds it.
   */
  const splitBlock = (buyer: string, line: string): string | null => {
    let live: { line: string; hold: SplitHold }[]
    try {
      live = splitsInFlight(buyer, svc.now(), (l, hold) => ownFinished(buyer, l, hold) || (l !== line && hold.creditId !== null && creditsOver.has(hold.creditId)))
    } catch {
      return SPLIT_UNCHECKABLE
    }
    if (live.some((held) => held.line === line)) return SPLIT_ITEM_HELD
    // Another of the buyer's purchases with Credits and MANA, of another item, may still spend the MANA it approved: named
    // when its record names its item (splitInFlightMessage, shared with the web Shop).
    const other = splitToName(live.filter((held) => held.line !== line))
    return other ? splitInFlightMessage(other.hold.itemName) : null
  }

  /** Read only: whether another page holds `name` now (what an `ifAvailable` request would find); false where it can't say. */
  const lockTaken = async (locks: LockManager, name: string): Promise<boolean> => {
    try {
      const { held } = await locks.query()
      return (held ?? []).some((lock) => lock.name === name)
    } catch {
      return false
    }
  }

  /**
   * A handed-off split, found out by its own execution: the hash it was sent as, else the transaction the node indexed its
   * credit's consumption in, each read and matched against the terms kept before it was signed. Bought only by a match; a
   * credit the node says another call spent is neither released nor this item bought; only an authoritative unused expiry
   * (EXPIRED, read again past the index's lag) ends it unbought. A revert of its own bytes resolves nothing on its own: a
   * sibling execution may still have bought it (afterOwnRevert). Anything unread keeps it pending. Null: not handed off,
   * for the Credits path to decide.
   */
  const checkSplit = async (op: Operation & { buyer: string }, sale: SplitSale, store: CartStore): Promise<boolean | null> => {
    const decided = await findOutSplit(op, sale, store)
    if (decided === true) await releaseSplitHold(sale)
    return decided
  }

  /** The chain's finalized block time, through the page's evidence reader. */
  const finalizedTime = (chainId: number): Promise<number> => svc.manaEvidence().finalizedTime(chainId)

  /**
   * Whether a split's credit provably can't be spent any more: its own expiry, kept with the sale before it was sent (or,
   * for a sale kept before that was, by its own attempt's hold), reached by the chain's finalized time. Only then is an
   * EXPIRED from the node believed and the grace past the index's lag started; with no expiry of its own, or no proof, the
   * split stays held, however long the node says EXPIRED.
   */
  const creditExpiryProven = (sale: SplitSale): Promise<boolean> => {
    let expiresAt = sale.creditExpiresAt
    if (expiresAt === undefined && sale.hold) {
      const hold = readSplitHoldRecord(sale.buyer, sale.hold.line)
      if (hold && hold.attempt === sale.hold.attempt && hold.creditId === sale.creditId && hold.creditExpiresAt !== null) expiresAt = hold.creditExpiresAt
    }
    return creditExpiredOnChain(expiresAt, sale.chainId, finalizedTime, svc.now())
  }

  /**
   * After a split's own bytes reverted. The revert proves only that invocation failed, not that no other one carrying the
   * sale succeeded, so it stays held until the credit's consumption is resolved: an attributable success the node
   * indexed bought it (its hash returned); a credit the node says another call spent is that; an authoritative unused
   * expiry (EXPIRED, read again past the index's lag) ends it unbought. PENDING, not listed, a SETTLED it can't
   * attribute or a read that fails: held. Nothing is cancelled here: retiring a credit doesn't stop it being spent.
   */
  const afterOwnRevert = async (op: Operation & { buyer: string }, sale: SplitSale): Promise<{ kind: 'bought'; txHash: string } | { kind: 'elsewhere' | 'held' | 'expired' }> => {
    const record = await svc.creditRecordOf(op.buyer, sale.creditId, client(op.buyer)).catch(() => undefined)
    // A history it couldn't read says nothing, the expiry's clock included: held, as findOutSplit holds it.
    if (record === undefined) return { kind: 'held' }
    if (record?.status === 'EXPIRED') {
      // The grace runs from the first look where both hold: EXPIRED, and the credit's expiry proven on chain.
      if (!(await creditExpiryProven(sale))) {
        op.expiredSince = undefined
        return { kind: 'held' }
      }
      op.expiredSince ??= svc.now()
      return svc.now() - op.expiredSince >= EXPIRY_CONFIRM_MS ? { kind: 'expired' } : { kind: 'held' }
    }
    op.expiredSince = undefined
    if (record?.status !== 'SETTLED' || !record.txHash) return { kind: 'held' }
    const outcome = await splitExecution(svc.manaEvidence(), sale, record.txHash)
    // A Credits part (never a split) spent in a transaction this page can't read as its call: held, and said so.
    if (outcome === 'unreadable' && !op.split) unverified(op)
    return outcome === 'bought' ? { kind: 'bought', txHash: record.txHash } : outcome === 'other' ? { kind: 'elsewhere' } : { kind: 'held' }
  }

  const findOutSplit = async (op: Operation & { buyer: string }, sale: SplitSale, store: CartStore): Promise<boolean | null> => {
    const progress = latest(store.getSnapshot().checkout?.groups[0] ?? null, op.progress ?? null)
    const answered = progress?.txHash ?? op.txHash ?? null
    const handedOff = op.state === 'pending' || !!answered || (progress != null && ['submitted', 'pending', 'confirmed'].includes(progress.status))
    if (!handedOff) return null
    // A hash already found to be another transaction says nothing more: the node's record is read instead.
    const hash = answered && !notTheSale.get(op)?.has(answered.toLowerCase()) ? answered : null
    const evidence = svc.manaEvidence()
    if (hash) {
      const outcome = await splitExecution(evidence, sale, hash)
      if (outcome === 'bought') {
        settled(op, 'succeeded', { txHash: hash })
        return true
      }
      if (outcome === 'reverted') {
        const after = await afterOwnRevert(op, sale)
        if (after.kind === 'held') return false
        if (after.kind === 'bought') settled(op, 'succeeded', { txHash: after.txHash })
        else if (after.kind === 'elsewhere') settled(op, 'failed', {}, SPLIT_SPENT_ELSEWHERE, SPLIT_SPENT_ELSEWHERE_PART)
        else settled(op, 'failed', {}, 'This purchase failed on-chain and its Credits expired unspent: nothing was bought.', REVERTED_PART)
        return true
      }
      // Unknown or another transaction: a hash that is missing, dropped or not this sale says nothing more. The node's
      // record of the credit is independent evidence, read next.
    }
    // A read that fails says nothing (held), unlike a credit the node doesn't list.
    const record = await svc.creditRecordOf(op.buyer, sale.creditId, client(op.buyer)).catch(() => undefined)
    if (record === undefined) return false
    if (record?.status === 'SETTLED' && record.txHash) {
      const outcome = await splitExecution(evidence, sale, record.txHash)
      if (outcome === 'bought') {
        settled(op, 'succeeded', { txHash: record.txHash })
        return true
      }
      if (outcome === 'other') {
        settled(op, 'failed', {}, SPLIT_SPENT_ELSEWHERE, SPLIT_SPENT_ELSEWHERE_PART)
        return true
      }
      // A Credits part (never a split) whose credit the node says was spent, in a transaction read but not readable as a
      // useCredits at the manager (a bundle through an EntryPoint, a smart wallet's own call): not known bought. It says so,
      // and keeps saying so after a reload, its items still in the cart; nothing is cancelled or signed for it. Only
      // evidence of its own terms buys it, once.
      if (outcome === 'unreadable' && !op.split) unverified(op)
      return false
    }
    if (record?.status === 'EXPIRED') {
      if (!(await creditExpiryProven(sale))) {
        op.expiredSince = undefined
        return false
      }
      op.expiredSince ??= svc.now()
      if (svc.now() - op.expiredSince >= EXPIRY_CONFIRM_MS) {
        settled(op, 'failed', {}, 'This purchase expired before its Credits were spent on chain: nothing was bought.', 'one of its transactions expired before its Credits were spent on chain.')
        return true
      }
    } else op.expiredSince = undefined
    return false
  }

  /** The credit a cart's part paid by both has on its plan's record (kept there first, `authorized`), if any. */
  const planCredit = (op: Operation & { buyer: string }): { id: string; expiresAt: number } | null => {
    if (!op.cartSplit) return null
    const part = ledger.plan(op.buyer, op.cartSplit.planId)?.parts[op.cartSplit.part]
    return part?.opId === op.id && part.state === 'authorized' && part.credit ? part.credit : null
  }
  /**
   * A cart's part paid by both whose plan says a request for its credit may have gone with no answer read: it never went
   * (nothing was signed for it), but it isn't said "never sent" either, as Credits may have been reserved for it.
   */
  const creditUnknown = (op: Operation & { buyer: string }): boolean => {
    if (!op.cartSplit) return false
    const part = ledger.plan(op.buyer, op.cartSplit.planId)?.parts[op.cartSplit.part]
    return part?.opId === op.id && (part.state === 'authorizing' || part.state === 'authUnknown')
  }
  /** One look at an unsettled operation: true once it settled. Anything it can't read is for the next look. */
  const check = async (op: Operation & { buyer: string }, store: CartStore): Promise<boolean> => {
    // A part of a plan whose receipt is kept was bought: that is how it ends, whatever its record last said, with no read of
    // its sale and nothing cancelled or given back.
    if (op.cartSplit && ledger.receipt(op.buyer, op.id)?.planId === op.cartSplit.planId) {
      settled(op, 'succeeded')
      return true
    }
    if (op.mana) return manaFlow.checkMana(op, op.mana)
    if (op.split) {
      const decided = await checkSplit(op, op.split, store)
      if (decided !== null) return decided
    } else if (op.sale) {
      // A group paid by its credits, kept with its call before it was signed: found out by its own execution as a split is,
      // never by its checkout's confirmed step, a receipt for the hash it was answered, a watch or its credit's SETTLED alone.
      const decided = await findOutSplit(op, op.sale, store)
      if (decided !== null) return decided
    }
    let progress = latest(store.getSnapshot().checkout?.groups[0] ?? null, op.progress ?? null)
    // A cart's part paid by both whose credit its plan kept before its own record did (the page went between the two
    // writes): the credit is taken from the plan, so it is followed and given back like one the part's record holds.
    const kept = planCredit(op)
    if (kept && progress && progress.creditIds.length === 0) progress = { ...progress, status: 'authorizing', creditIds: [kept.id] }
    const handedOff = op.state === 'pending' || !!op.txHash || !!progress?.txHash || (progress != null && (progress.status === 'submitted' || progress.status === 'pending'))
    if (progress?.status === 'confirmed') {
      settled(op, 'succeeded', { txHash: progress.txHash ?? op.txHash ?? null })
      return true
    }
    if (progress && (progress.status === 'failed' || progress.status === 'expired')) {
      settled(op, 'failed', {}, progress.failure?.message, progress.failure?.message)
      return true
    }
    if (!progress) {
      if (!handedOff) {
        // Provably never sent: a split's hold on the item goes too, so the item can be bought again.
        if (op.split) await releaseSplitHold(op.split)
        if (creditUnknown(op)) settled(op, 'failed', {}, AUTH_UNKNOWN, AUTH_UNKNOWN_PART)
        else settled(op, 'cancelled')
        return true
      }
      // A hand-off known only by its hash (the checkpoint is gone): its receipt on its chain decides.
      if (op.txHash && op.chainId) {
        const receipt = await svc
          .reader()
          .receipt(op.chainId as Parameters<ChainReader['receipt']>[0], op.txHash)
          .catch(() => null)
        if (receipt?.status === 'success') {
          settled(op, 'succeeded', { txHash: op.txHash })
          return true
        }
        if (receipt?.status === 'reverted') {
          settled(op, 'failed', {}, 'The transaction failed on-chain. Nothing was bought.', REVERTED_PART)
          return true
        }
      }
    } else if (!handedOff) {
      // Reserved, or not even that, and provably not handed off: give the credit back.
      if (progress.status === 'authorizing') {
        const state: PurchaseState = store.getSnapshot().checkout ?? { id: op.id, account: op.buyer, groups: [progress], createdAt: op.createdAt }
        await releaseAuthorizing(watchDeps(op, store), { ...state, groups: [progress] })
      }
      // Provably never sent: a split's hold on the item goes too, so the item can be bought again.
      if (op.split) await releaseSplitHold(op.split)
      if (progress.creditIds.length === 0 && creditUnknown(op)) settled(op, 'failed', {}, AUTH_UNKNOWN, AUTH_UNKNOWN_PART)
      else settled(op, 'cancelled')
      return true
    } else {
      const following: GroupProgress =
        progress.status === 'submitted' || progress.status === 'pending' ? progress : { ...progress, status: op.txHash || progress.txHash ? 'pending' : 'submitted', txHash: progress.txHash ?? op.txHash ?? null }
      const result = await svc.watch(watchDeps(op, store), following).catch((): GroupResult => ({ status: 'pending', txHash: following.txHash }))
      if (result.status === 'confirmed') {
        settled(op, 'succeeded', { txHash: result.txHash })
        return true
      }
      if (result.status === 'failed') {
        const reverted = result.failure.kind === 'reverted'
        settled(op, 'failed', {}, reverted ? REVERTED_ALONE : result.failure.message, reverted ? REVERTED_PART : result.failure.message)
        return true
      }
      // A hash with no receipt may have been dropped or replaced: the server's record of the credit
      // itself says whether it was spent. Expired unused (read twice, past the index's lag) means it
      // can no longer be: an expired credit reverts useCredits.
      if (following.txHash && following.creditIds.length > 0) {
        const record = await svc.creditRecord(op.buyer, following.creditIds, client(op.buyer)).catch(() => 'open' as const)
        if (record === 'settled') {
          settled(op, 'succeeded')
          return true
        }
        if (record === 'expired') {
          op.expiredSince ??= svc.now()
          if (svc.now() - op.expiredSince >= EXPIRY_CONFIRM_MS) {
            // Expiry with no consumption indexed past it: it can no longer land, not proof it was never sent.
            settled(op, 'failed', {}, 'This purchase expired before its Credits were spent on chain: nothing was bought.', 'one of its transactions expired before its Credits were spent on chain.')
            return true
          }
        } else op.expiredSince = undefined
      }
    }
    return false
  }

  /**
   * Takes an unsettled operation to its end and never resubmits it. It settles only on authoritative
   * evidence: the checkout's own confirmed or failed state, the executor's watcher (the receipt of the
   * hash, or the server's record of the operation's own credit), or a known hash's receipt on its chain.
   * Anything unknown (an unreadable answer, no receipt yet, a read that fails) stays unsettled and is
   * read again, for as long as the page lives; no timer ends it.
   *
   * Nothing is ever signed or sent before the operation's record holds its checkpoint (`durable`, read
   * back from storage): signing needs the credit kept, the hand-off needs `submitted` kept. So a record
   * with no checkpoint, or one at its reservation, with no sign of a hand-off, provably let nothing leave
   * this browser: its reserved credit is given back and it ends cancelled. Any sign of a hand-off (a
   * pending state, a hash, a submitted checkpoint) is only watched.
   */
  const reconcile = async (op: Operation): Promise<void> => {
    if (op.watching || !op.buyer) return
    op.watching = true
    try {
      const store = (op.store ??= ledger.storeFor(op))
      // Read often at first, then every few minutes for as long as the page lives: an unsettled
      // purchase is never left unwatched while this page holds it.
      const slowAfter = svc.now() + WATCH_FOR_MS
      for (let attempt = 0; ; attempt++) {
        try {
          if (await check(op as Operation & { buyer: string }, store)) return
        } catch (e) {
          console.warn('[shell/shop] could not check a purchase; reading it again later', e)
        }
        await svc.sleep(svc.now() >= slowAfter ? WATCH_SLOW_MS : WATCH_BACKOFF_MS[Math.min(attempt, WATCH_BACKOFF_MS.length - 1)])
      }
    } catch {
      // The page is going (its waits refused): nothing else to do here.
    } finally {
      op.watching = false
    }
  }

  /**
   * This buyer's operations from storage that this page may take over: those no live page holds (their
   * page went). An open dialog didn't survive its page; a hand-off is followed. An operation another live
   * page holds (another tab mid-purchase) is only shown, as it stands in storage, and never changed here.
   */
  const restore = (buyer: string): Promise<void> =>
    inTurn(async () => {
      await adopt(buyer)
      void retirePlans(buyer)
    })
  const inTurn = (step: () => Promise<void> | void): Promise<void> => (restoring = restoring.then(step).catch(() => {}))
  const adopt = async (buyer: string): Promise<void> => {
    for (const listed of ledger.load(buyer)) {
      const known = operations.get(listed.id)
      if (known && !known.foreign) continue
      take(buyer, listed, TERMINAL_STATES.includes(listed.state) ? null : await svc.claim(listed.id))
    }
  }

  /**
   * A stored operation as this page now holds it. With its lock (`release`): read again under it (the tab
   * that held it may have moved it on, or ended it, meanwhile), then taken over. Without: another live
   * tab's, shown as it stands, and its lock waited for.
   */
  const take = (buyer: string, listed: OperationRecord, held: (() => void) | null): void => {
    const known = operations.get(listed.id)
    let release = held
    let record: OperationRecord | null = listed
    if (release) {
      record = ledger.saved(buyer, listed.id)
      if (!record || TERMINAL_STATES.includes(record.state)) {
        release()
        release = null
      }
      // Gone from storage: nothing to take over, and never rebuilt from an older read.
      if (!record) return
    }
    const foreign = !TERMINAL_STATES.includes(record.state) && !release
    // Updated in place: a dialog this page shows for it keeps following the same operation. What storage holds replaces what
    // this page read before, a field gone from it included (the cart flag a plan's first part dropped when it was bound).
    const op: Operation = known ?? { ...record }
    const was = known?.state
    if (known) for (const key of Object.keys(op) as (keyof Operation)[]) if (!PAGE_ONLY.has(key) && !(key in record)) delete op[key]
    Object.assign(op, record, { foreign, release: release ?? undefined })
    operations.set(op.id, op)
    if (known && was !== op.state) {
      // Another tab moved it on: this page's app hears of it, and its dialog, if up, says how it ended.
      deps.post({ type: SHOP_EVENT, ...told(op) })
      if (isTerminal(op.state)) settled(op, op.state)
    }
    if (foreign) queueFor(buyer, op.id)
    if (!release) return
    if (op.state === 'reviewing') move(op, 'cancelled')
    else void reconcile(op)
  }

  /** Queues for another tab's operation's lock, granted once that tab ends the operation or goes. */
  const queueFor = (buyer: string, id: string): void => {
    if (awaiting.has(id)) return
    awaiting.add(id)
    void svc.claim(id, true).then((release) => {
      awaiting.delete(id)
      if (!release) return
      void inTurn(() => {
        // Taken over only for the buyer still signed in here; otherwise left for a later restore.
        const known = operations.get(id)
        if (known?.foreign && signedIn()?.buyer === buyer) take(buyer, known, release)
        else release()
      })
    })
  }

  // ---- Reading the terms and confirming ---------------------------------------------------------

  /**
   * Claim the operation before exposing it to the dialog, storage, or analytics. A cart or a part of a cart plan is kept
   * under its own prefix from its first write (OperationRecord.isolated).
   */
  const claimOperation = async (req: ShopBuyRequest, buyer: string | null, items: ShopLine[] = req.items, id: string = svc.newId(), isolated: boolean = req.cart === true): Promise<Operation> => {
    const release = (await svc.claim(id)) ?? undefined
    const at = svc.now()
    return { id, buyer, items, ...(req.cart ? { cart: true as const } : {}), ...(isolated ? { isolated: true as const } : {}), state: 'reviewing', createdAt: at, updatedAt: at, release, input: req.input }
  }
  const registerOperation = (op: Operation, req: ShopBuyRequest, retryOf?: Operation): Operation => {
    analytics.open(op, req, retryOf)
    operations.set(op.id, op)
    publish(op)
    return op
  }
  const create = async (req: ShopBuyRequest, buyer: string | null, items?: ShopLine[]): Promise<Operation> =>
    registerOperation(await claimOperation(req, buyer, items), req)

  /**
   * TRY AGAIN, after an attempt that provably handed nothing off: that attempt ends, and a fresh
   * operation (its own record, checkout and durability) reads the terms anew, so a storage that failed
   * once and works again doesn't keep refusing.
   */
  const restart = (op: Operation, req: ShopBuyRequest, ended: 'cancelled' | 'failed'): void => {
    if (!canRestart(op)) return
    op.unwatchWallet?.()
    op.unwatchWallet = undefined
    // Its end names the operation that carries it on, so whoever follows the purchase (the passport's BUY) keeps following it.
    // The id is reserved here, before the claim (which runs on its own), so the ending event can name it.
    // The browser's locks refusing the fresh purchase (none in this browser, the lock taken, a request that fails) give
    // the claim no release (webLock answers null): the fresh operation still takes the id, and its review ends it on
    // NO_TAB_LOCK, with nothing to press again, since its TRY AGAIN belonged to the attempt that ended and a BUY starts
    // anew. A claim that rejects, which the lock never does (a guard, so it is never unhandled), says the same. Either that
    // or the dialog closed meanwhile (CANCEL won) leaves the id unused: a follower waiting on it ends with its surface, or
    // gives way to the next purchase the surface follows.
    const id = svc.newId()
    op.restartedAs = id
    move(op, ended)
    starting = true
    void claimOperation(req, signedIn()?.buyer ?? null, req.items, id)
      .then(
        (fresh) => {
          // Closed while its lock was asked for (CANCEL won): the purchase was let go, and nothing carries it on.
          if (!slot.holds(op)) {
            fresh.release?.()
            return
          }
          fresh.input = op.input
          registerOperation(fresh, req, op)
          slot.hand(fresh)
          void review(fresh, req)
        },
        (e: unknown) => {
          console.warn('[shop] the purchase could not start again', e)
          if (slot.holds(op)) show(op, { step: 'failed', message: NO_TAB_LOCK, retry: false }, { onClose: () => hide(op) })
        }
      )
      .finally(() => {
        starting = false
      })
  }

  /** Refresh refused terms only for the sign-in that confirmed the original quote. */
  const requote = async (
    op: Operation,
    req: ShopBuyRequest,
    { current, refused, shown, onStale }: { current: () => boolean; refused?: SplitQuote; shown?: Quote; onStale?: () => void }
  ): Promise<void> => {
    if (!canRestart(op)) return
    const abandon = (): void => {
      if (onStale && canRestart(op)) onStale()
      else close(op, 'cancelled')
    }
    if (!current()) {
      abandon()
      return
    }

    const fresh = await claimOperation(req, op.buyer).catch(() => null)
    if (!slot.holds(op) || isTerminal(op.state) || !current()) {
      fresh?.release?.()
      abandon()
      return
    }
    if (!fresh?.release) {
      settled(op, 'failed', {}, NO_TAB_LOCK)
      return
    }

    // Hide the old operation's terminal state from analytics only once the continuation is bound.
    op.unwatchWallet = undefined
    analytics.requote(op)
    op.restartedAs = fresh.id
    move(op, 'cancelled')
    fresh.input = op.input
    registerOperation(fresh, req, op)
    slot.hand(fresh)
    if (shown) present(fresh, req, shown)
    else void review(fresh, req, refused)
  }

  /**
   * Reads the terms and shows them: Buy Item, or Insufficient Funds when the balance is short. `refused`: the split whose
   * Credits part the node just refused, which Buy Item explains against these terms.
   */
  const review = async (op: Operation, req: ShopBuyRequest, refused?: SplitQuote): Promise<void> => {
    const who = signedIn()
    if (!who) {
      show(op, { step: 'signIn' }, {
        onClose: () => close(op, 'cancelled'),
        onSignIn: () => {
          close(op, 'cancelled')
          deps.signIn()
        }
      })
      return
    }
    // Only the tab that holds the operation runs it.
    if (!op.release) {
      fail(op, NO_TAB_LOCK)
      return
    }
    const kind = deps.wallet?.kind(who.buyer) ?? null
    if (!kind || !deps.wallet?.provider(who.buyer)) {
      fail(op, "Your sign-in can't confirm purchases here. Sign in again on the website to buy with Credits.")
      return
    }
    show(op, { step: 'loading', count: unitsOf(req.items) }, { onClose: () => close(op, 'cancelled') })
    let quote: Quote | string
    try {
      quote = await readQuote(op, who.login, who.buyer, kind, req)
    } catch (e) {
      console.warn('[shell/shop] could not read the purchase terms', e)
      if (op.state === 'reviewing' && slot.holds(op)) fail(op, "We couldn't check this item's price. Try again in a moment.", () => restart(op, req, 'cancelled'))
      return
    }
    // Cancelled while it loaded.
    if (op.state !== 'reviewing' || !slot.holds(op)) return
    if (typeof quote === 'string') fail(op, quote)
    else present(op, req, quote, undefined, refused)
  }

  const readQuote = async (op: Operation, login: StoredLogin, buyer: string, kind: ShopWalletKind, req: ShopBuyRequest): Promise<Quote | string> => {
    const c = confirmedClient(loginKey(login))
    await svc.primeFlags().catch(() => {})
    // MANA is offered, for one item or a cart, to whoever the one MANA rule shows it to (./manaGate): a web3 wallet, or a
    // managed account holding MANA, so a managed account's MANA is read before it is known.
    const manaReadable = mayHoldMana({ flag: svc.manaInWorld(), wallet: kind, relayed: relayed() })
    let creditsUnread: unknown = null
    const [listings, balance, manaHeld] = await Promise.all([
      Promise.all(req.items.map((l) => svc.fetchItem(l.contract, l.itemId, c))),
      // Where MANA may pay, an unread Credits balance doesn't stop the purchase: the Credits row says it can't pay (and a
      // managed account that turns out to hold no MANA fails on it below, as before).
      manaReadable
        ? svc.balance(buyer, c).catch((e: unknown) => {
            creditsUnread = e
            return null
          })
        : svc.balance(buyer, c),
      manaReadable ? manaFlow.readManaInTime(buyer) : Promise.resolve(null)
    ])
    const manaOffered = seesMana({ flag: svc.manaInWorld(), wallet: kind, holdsMana: manaHeld != null && manaHeld > 0n })
    const manaBalance = manaOffered ? manaHeld : null
    // One item is "this item"; in a cart, each is named.
    const single = req.items.length === 1
    const named = (i: number): string => (single ? 'This item' : listings[i]?.name || 'One of these items')
    const inputs = listings.map((listing) => (listing ? cartInput(listing) : null))
    const gone = inputs.findIndex((input) => input == null)
    if (gone >= 0) return `${named(gone)} isn't on sale in the Shop right now.`
    for (const [i, l] of req.items.entries()) {
      const available = listings[i]?.available
      if (available != null && l.quantity > available) return available === 0 ? `${named(i)} is sold out.` : `Only ${available} left of ${single ? 'this item' : named(i)}.`
    }
    // The creators' names and pictures, from their profiles, read while the offers are: never the app's word for them.
    const creators = new Map<string, Promise<string | null>>()
    const faces = new Map<string, Promise<string | null>>()
    for (const listing of listings) {
      const creator = listing?.creator
      if (creator && !creators.has(creator)) creators.set(creator, svc.creatorName(creator).catch(() => null))
      if (creator && !faces.has(creator)) faces.set(creator, svc.creatorFace(creator).catch(() => null))
    }
    const account = parseEvmAddress(buyer)
    if (!account) return "Your sign-in can't confirm purchases here."
    // Fresh lines each time the terms are read (a retry included): nothing was handed off before them.
    const store = (op.store = ledger.storeFor(op))
    store.replaceCheckout(null)
    store.clear()
    const ids = req.items.map((l, i) => {
      const added = store.add({ ...inputs[i]!, quantity: l.quantity })
      store.setMethod(added.id, 'credits')
      return added.id
    })
    const stored = store.getSnapshot().lines
    const lines = ids.map((id) => stored.find((l) => l.id === id))
    const short = lines.findIndex((line, i) => line == null || line.quantity !== req.items[i].quantity)
    if (short >= 0) return `${named(short)} can't be bought ${req.items[short].quantity} at a time.`
    const cartLines = lines as CartLine[]
    const session: Session = kind === 'web3' ? { kind: 'web3', wallet: account } : { kind: 'web2', account }
    const offers = await svc.offers(c)(
      cartLines.map((line) => ({ key: line.id, asset: line.asset, listing: line.listing, quantity: line.quantity })),
      session,
      AbortSignal.timeout(15_000)
    )
    const noOffer = cartLines.findIndex((line) => offers[line.id] == null)
    if (noOffer >= 0) return `${named(noOffer)} isn't on sale in the Shop right now.`
    const priced = cartLines.map((line) => ({ line, offer: offers[line.id]! }))
    const partition = partitionCart(priced, session, { creditsBalance: balance?.balanceCents ?? null })
    const refused = partition.refused[0]
    if (refused?.code === 'groupTooLarge') return `That's more than ${MAX_PURCHASE_UNITS} items at once. Buy some of them first.`
    const creditsBuys = !refused && partition.groups.length > 0 && partition.groups.every((g) => g.key.method === 'credits' && g.total.method === 'credits')
    // Weighed on its own: an item the Credits can't buy may still be bought with MANA.
    const mana = manaBalance != null ? await manaFlow.quoteMana(cartLines, offers, session, buyer, c, balance?.balanceCents ?? null, manaBalance) : null
    // Credits and MANA together for a cart (CartSplitQuote), weighed before the whole cart is refused: a line only Credits pay
    // and a line only MANA pays can be bought together where neither way pays the whole cart. Only for a cart, from a HUD
    // that takes its parts by their receipts, with both balances read.
    const mixed =
      req.cart && req.receipts && balance && manaBalance != null && seesCartSplit({ flag: svc.manaInWorld(), split: svc.creditsManaSplit(), cart: svc.creditsManaCartSplit(), wallet: kind })
        ? await mixedTerms(cartLines, offers, priced, session, buyer, c, balance.balanceCents, manaBalance)
        : null
    // An unread Credits balance only stands aside for MANA that pays; otherwise the terms couldn't be read, as before.
    if (!balance && !mana?.pays) throw creditsUnread
    if (!creditsBuys && !mana && !mixed) {
      return single ? "This item can't be bought with Credits. You can still buy it on the website." : `${named(refused?.index ?? 0)} can't be bought with Credits here. You can still buy it on the website.`
    }
    // Each line's unit price, as the partition charges it (whole credits).
    const unitCredits = new Map<string, number>()
    if (creditsBuys) for (const g of partition.groups) g.lineIds.forEach((id, k) => unitCredits.set(id, g.quotes[k].method === 'credits' ? creditsCeil(g.quotes[k].quoted) : 0))
    const displays = await Promise.all(
      cartLines.map(async (line, i): Promise<ShellPurchaseItem> => {
        const listing = listings[i]!
        const face = listing.creator ? await faces.get(listing.creator) : null
        return {
          name: listing.name,
          creator: (listing.creator ? await creators.get(listing.creator) : null) || shortAddress(listing.creator ?? ''),
          ...(face ? { creatorFace: face } : {}),
          rarity: listing.rarity || 'base',
          thumbnail: listing.thumbnail || undefined,
          ...(listing.isSmart ? { smart: true } : {}),
          category: listing.category === 'emote' ? 'emote' : (listing.wearableCategory ?? listing.category),
          ...(listing.urn ? { urn: listing.urn } : {}),
          credits: unitCredits.get(line.id) ?? 0,
          key: line.id
        }
      })
    )
    const unitsFor = (i: number): ShellPurchaseItem[] => Array.from({ length: cartLines[i].quantity }, () => displays[i])
    const indexOf = new Map(cartLines.map((line, i) => [line.id, i]))
    const partOf = (group: CartGroup, lines: { line: CartLine; offer: PurchaseOffer }[]): QuotePart => {
      const at = group.lineIds.map((id) => indexOf.get(id)!)
      return { group, priced: at.map((i) => lines[i]), items: at.map((i) => req.items[i]), displays: at.flatMap(unitsFor) }
    }
    const parts: QuotePart[] = creditsBuys ? partition.groups.map((group) => partOf(group, priced)) : []
    const items = cartLines.flatMap((_, i) => unitsFor(i))
    op.displays = items
    const manaQuote: ManaQuote | null = mana
      ? {
          parts: mana.sales.map((sale) => ({ part: partOf(sale.group, mana.priced), terms: sale.terms, fingerprint: sale.fingerprint, price: sale.price })),
          price: mana.price,
          balance: mana.balance,
          pays: mana.pays
        }
      : null
    const cartSplit: CartSplitQuote | null = mixed
      ? (() => {
          // Every line as MANA prices it, in the cart's order, so each MANA sale's group finds its lines (partOf).
          const asMana = cartLines.map((line) => ({ line: { ...line, method: 'mana' as const }, offer: offers[line.id]! }))
          const manaParts: ManaQuotePart[] = (mixed.mana?.sales ?? []).map((sale) => ({ part: partOf(sale.group, asMana), terms: sale.terms, fingerprint: sale.fingerprint, price: sale.price }))
          const manaPrice = mixed.mana?.price ?? 0n
          return {
            split: mixed.split ? { part: partOf(mixed.split.group, priced), terms: mixed.split.terms, priceWei: mixed.split.priceWei } : null,
            credits: mixed.credits.map((group) => partOf(group, priced)),
            mana: { parts: manaParts, price: manaPrice, balance: manaBalance!, pays: manaBalance! >= manaPrice },
            creditsCents: mixed.creditsCents,
            creditsTotal: creditsFloor(mixed.creditsCents),
            manaTotal: manaPrice + (mixed.split?.terms.manaWei ?? 0n)
          }
        })()
      : null
    // One unit of one item, bought on its own (never from the cart: carts come later), that the Credits price but the
    // balance doesn't cover, and that MANA can pay the rest of.
    const only = partition.groups.length === 1 && partition.groups[0].quotes.length === 1 ? partition.groups[0].quotes[0] : null
    const split =
      seesSplit({ flag: svc.manaInWorld(), split: svc.creditsManaSplit(), wallet: kind }) && single && !req.cart && req.items[0].quantity === 1 && creditsBuys && balance && priced[0]?.offer.splittable === true && manaQuote?.parts.length === 1 && only?.method === 'credits'
        ? splitQuoteFor(only.quoted, balance.balanceCents, manaQuote.price as ManaWei, manaQuote.balance)
        : null
    return {
      login: loginKey(login),
      buyer,
      kind,
      session,
      client: c,
      parts,
      items,
      total: creditsBuys ? creditsCeil(partition.totals.credits.charged) : 0,
      balance: balance?.credits ?? 0,
      ...(balance ? {} : { creditsUnread: true as const }),
      ...(manaQuote ? { mana: manaQuote } : {}),
      ...(split ? { split } : {}),
      ...(cartSplit ? { cartSplit } : {})
    }
  }

  /**
   * How Credits and MANA pay a cart together, or null where they can't (planCartSplit): the Credits groups, the line both pay
   * with its terms (the credit `C = floor(P * L / Q)` the node signs and the gap `G = P - C` the buyer's MANA moves, from
   * the line's MANA price `P`), and the MANA sales, priced as checkout would. Offered only when the buyer's MANA covers
   * every MANA sale and the gap together, and only where every Credits part settles through a manager this deployment
   * trusts, in a call the guard reads.
   */
  const mixedTerms = async (
    cartLines: CartLine[],
    offers: Record<string, PurchaseOffer | null | undefined>,
    priced: { line: CartLine; offer: PurchaseOffer }[],
    session: Session,
    buyer: string,
    c: ShopClient,
    balanceCents: UsdCents,
    manaBalance: bigint
  ): Promise<{ split: { group: CartGroup; terms: SplitQuote; priceWei: bigint } | null; credits: CartGroup[]; mana: ManaQuoted | null; creditsCents: UsdCents } | null> => {
    const planned = planCartSplit(priced, session, { creditsBalance: balanceCents, manaBalance: manaBalance as ManaWei })
    if (!planned.ok) return null
    const { plan } = planned
    const byId = new Map(cartLines.map((line) => [line.id, line]))
    const manaLines = plan.mana.map((id) => byId.get(id)).filter((l): l is CartLine => l != null)
    const splitLine = plan.split ? (byId.get(plan.split.lineId) ?? null) : null
    if (manaLines.length !== plan.mana.length || (plan.split && !splitLine)) return null
    // The MANA sales, and the split line's MANA price alone (a group of its own: never summed with another line's).
    const [mana, splitMana] = await Promise.all([
      manaLines.length > 0 ? manaFlow.quoteMana(manaLines, offers, session, buyer, c, balanceCents, manaBalance) : Promise.resolve(null),
      splitLine ? manaFlow.quoteMana([splitLine], offers, session, buyer, c, balanceCents, manaBalance) : Promise.resolve(null)
    ])
    if (manaLines.length > 0 && !mana) return null
    let split: { group: CartGroup; terms: SplitQuote; priceWei: bigint } | null = null
    const asCredits = (ids: string[]) => ids.map((id) => priced.find((p) => p.line.id === id)!).map((p) => ({ line: { ...p.line, method: 'credits' as const }, offer: p.offer }))
    if (plan.split) {
      if (!splitMana || splitMana.sales.length !== 1) return null
      const price = splitMana.price
      const credit = (price * BigInt(plan.split.legCents)) / BigInt(plan.split.priceCents)
      const gap = price - credit
      if (credit <= 0n || gap <= 0n) return null
      const alone = partitionCart(asCredits([plan.split.lineId]), session, { creditsBalance: balanceCents })
      const group = alone.groups[0]
      if (alone.refused.length > 0 || alone.groups.length !== 1 || !group) return null
      split = { group, terms: { creditsCents: plan.split.legCents, credits: creditsFloor(plan.split.legCents), manaWei: gap as ManaWei }, priceWei: price }
    }
    const credits = plan.credits.length > 0 ? partitionCart(asCredits(plan.credits), session, { creditsBalance: balanceCents }) : { groups: [], refused: [] }
    if (credits.refused.length > 0) return null
    const groups = [...(split ? [split.group] : []), ...credits.groups]
    if (groups.some((g) => g.key.method !== 'credits' || g.total.method !== 'credits' || !svc.manager(g.key.chainId) || g.key.call.kind === 'one')) return null
    // The buyer's MANA covers every MANA sale and the split's gap together.
    if ((mana?.price ?? 0n) + (split?.terms.manaWei ?? 0n) > manaBalance) return null
    return { split, credits: credits.groups, mana, creditsCents: plan.creditsCents }
  }


  /** While the terms are up, a wallet that leaves the buyer's account makes them stale. */
  const watchWallet = (op: Operation, quote: Quote): void => {
    const provider = deps.wallet?.provider(quote.buyer)
    if (!provider?.on || !provider.removeListener) return
    const onAccounts = (accounts: unknown): void => {
      const first = Array.isArray(accounts) && typeof accounts[0] === 'string' ? accounts[0].toLowerCase() : ''
      if (first !== quote.buyer) quote.stale = 'Your wallet changed account. Open the item again to buy it.'
    }
    const onGone = (): void => {
      quote.stale = 'Your wallet disconnected. Open the item again to buy it.'
    }
    provider.on('accountsChanged', onAccounts)
    provider.on('disconnect', onGone)
    op.unwatchWallet = () => {
      provider.removeListener?.('accountsChanged', onAccounts)
      provider.removeListener?.('disconnect', onGone)
    }
  }

  const present = (op: Operation, req: ShopBuyRequest, quote: Quote, initial?: ShopPaymentMethod, refused?: SplitQuote): void => {
    analytics.reviewed(op, quote)
    const short = quote.total - quote.balance
    const creditsPay = quote.parts.length > 0 && short <= 0 && !quote.creditsUnread
    const mana = quote.mana
    // Choose your payment method, as the web Shop's BuyModal shows it: when the MANA pays, or when the buyer holds some
    // that doesn't while the Credits do (the row then says why it can't). Otherwise the Credits' own steps, as before.
    // A cart Credits and MANA pay together is offered beside them, as the one item's split is. Until the cart's own step
    // shows the plan, where MANA can't pay the whole cart its row stands for the plan's MANA, off.
    const mixed = quote.cartSplit
    if ((mana && (mana.pays || (mana.balance > 0n && creditsPay) || quote.split)) || mixed) {
      show(
        op,
        {
          step: 'method',
          items: quote.items,
          credits: { price: quote.parts.length > 0 ? quote.total : null, balance: quote.creditsUnread ? null : quote.balance, pays: creditsPay },
          mana: mana ? { price: mana.price, balance: mana.balance, pays: mana.pays } : { price: mixed!.manaTotal, balance: mixed!.mana.balance, pays: false },
          ...(quote.split ? { split: { credits: quote.split.credits, mana: quote.split.manaWei } } : mixed ? { split: { credits: mixed.creditsTotal, mana: mixed.manaTotal } } : {}),
          ...(initial ? { initial } : {}),
          ...(refused ? { notice: splitRefusedNotice(refused, quote.split) } : {})
        },
        { onClose: () => close(op, 'cancelled'), onPay: (method) => void settle(op, req, quote, method) }
      )
      watchWallet(op, quote)
      return
    }
    if (quote.parts.length === 0) {
      fail(op, quote.items.length === 1 ? "This item can't be bought with Credits. You can still buy it on the website." : "Some of these items can't be bought with Credits. You can still buy them on the website.")
      return
    }
    if (short > 0) {
      analytics.prompt(op)
      // Where the buyer holds MANA that can't pay either, Insufficient Funds shows both ways off.
      const neither = mana != null && mana.balance > 0n && !mana.pays
      show(op, { step: 'insufficient', items: quote.items, balance: quote.balance, need: short, ...(neither ? { mana: { price: mana.price, balance: mana.balance } } : {}) }, {
        onClose: () => close(op, 'cancelled'),
        onBuyCredits: () => {
          analytics.navigate(op, 'get_credits', 'insufficient_funds')
          // This dialog goes first: the shell's Buy Credits opens only with no other dialog up.
          close(op, 'cancelled')
          if (deps.buyCredits?.(req.cart ? 'cart_checkout' : 'checkout') !== true) deps.openExternal(svc.creditsUrl())
        }
      })
      return
    }
    show(op, { step: 'confirm', items: quote.items, balance: quote.balance }, { onClose: () => close(op, 'cancelled'), onConfirm: () => void settle(op, req, quote) })
    watchWallet(op, quote)
  }

  // ---- Paying -----------------------------------------------------------------------------------

  /**
   * BUY ITEM: the confirmed terms, for the same login and wallet account, through the web Shop's executor,
   * group by group. The first group runs as the operation the dialog opened with; each next one is an
   * operation of its own, held by this page before it runs. A group that fails ends the checkout: what
   * came before it stands (bought, or followed to its end), and what comes after it never starts.
   */
  /** Operations whose BUY ITEM is being acted on: a second press, while the first awaits, does nothing. */
  const confirming = new Set<Operation>()
  const settle = async (op: Operation, req: ShopBuyRequest, quote: Quote, method: ShopPaymentMethod = 'credits'): Promise<void> => {
    if (op.state !== 'reviewing' || !slot.holds(op) || running || confirming.has(op)) return
    // Only a way the terms said pays: the dialog holds BUY otherwise.
    if (
      method === 'split'
        ? !(quote.cartSplit || (quote.split && quote.parts.length === 1)) || quote.creditsUnread
        : method === 'mana'
          ? !quote.mana?.pays
          : quote.parts.length === 0 || quote.total > quote.balance || quote.creditsUnread
    )
      return
    // A cart, whichever way it pays, runs as a plan (settleCart): only from a HUD that takes its parts by their receipts and sent
    // the stamp of the cart it read, and only where Web Locks keep it to one window. Before anything else, nothing spends on items
    // the cart still owes an answer for (their receipts are said again), nor on a cart that moved since it was read.
    if (req.cart) {
      // Web Locks first: a HUD without them never says it takes receipts, and reloading it wouldn't help.
      if (!svc.locks()) return fail(op, CART_ONE_WINDOW)
      if (!req.receipts || !req.cartStamp) return fail(op, CART_RELOAD)
      const held = cartOwedFor(quote.buyer, req) ?? cartStampMoved(quote.buyer, req)
      if (held) return fail(op, held)
    }
    confirming.add(op)
    analytics.start(op, method)
    try {
      if (req.cart) await settleCart(op, req, quote, method === 'split' && quote.cartSplit ? 'split' : method === 'mana' ? 'mana' : 'credits')
      else if (method === 'mana') await manaFlow.settleMana(op, req, quote)
      else await settleOnce(op, req, quote, method === 'split')
    } finally {
      analytics.done(op)
      confirming.delete(op)
    }
  }
  const settleOnce = async (op: Operation, req: ShopBuyRequest, quote: Quote, splitting = false): Promise<void> => {
    op.unwatchWallet?.()
    // Every TRY AGAIN offered below follows a checkout that handed nothing off.
    const again = (): void => restart(op, req, 'cancelled')
    const current = (): boolean => {
      const who = signedIn()
      return !!who && who.buyer === quote.buyer && loginKey(who.login) === quote.login && deps.wallet?.kind(quote.buyer) === quote.kind && !quote.stale
    }
    const wallet = deps.wallet?.provider(quote.buyer)
    if (!wallet || !current()) {
      fail(op, quote.stale ?? 'Your sign-in changed meanwhile. Open the item again to buy it.')
      return
    }
    // Every group settles through a CreditsManager this deployment trusts, in a call the guard reads.
    if (quote.parts.some((p) => !svc.manager(p.group.key.chainId) || p.group.key.call.kind === 'one')) {
      fail(op, "Buying with Credits isn't available here right now.")
      return
    }
    // The wallet's selected account, before anything is reserved for the purchase.
    try {
      await assertWalletAccount(wallet, quote.buyer, quote.kind === 'web3')
    } catch (e) {
      // Cancelled while the wallet answered, its dialog maybe another purchase's by now: nothing to say.
      if (op.state !== 'reviewing' || !slot.holds(op)) return
      fail(op, e instanceof WalletRefusal ? e.message : "Your wallet didn't answer. Try again.", again)
      return
    }
    if (op.state !== 'reviewing' || !slot.holds(op)) return
    // The login may have changed while the wallet answered.
    if (!current()) {
      fail(op, quote.stale ?? 'Your sign-in changed meanwhile. Open the item again to buy it.')
      return
    }
    // A purchase that can't be kept can't be followed after a reload: nothing is reserved without it.
    if (!ledger.writable()) {
      fail(op, STORAGE_REFUSED, again)
      return
    }
    running = true
    // Credits and MANA together: one item, its credit and its MANA gap fixed before anything is reserved (prepareSplit).
    let split: SplitRun | undefined
    if (splitting) {
      let prepared: Awaited<ReturnType<typeof prepareSplit>>
      try {
        prepared = await prepareSplit(op, quote, wallet, current)
      } catch (e) {
        // Whatever stopped it, nothing of it was reserved or sent, and nothing of it stays held: the page can buy again.
        console.warn('[shell/shop] could not prepare the purchase', e)
        running = false
        fail(op, "We couldn't start this purchase. Nothing was charged.", again)
        return
      }
      if (prepared === 'stop') {
        running = false
        return
      }
      if ('why' in prepared) {
        running = false
        fail(op, prepared.why, again)
        return
      }
      split = prepared
    }
    // Several groups show as one checkout; one group is its own operation's dialog, as ever.
    const co: Checkout | undefined = quote.parts.length > 1 ? { ops: [], displays: quote.items, parts: quote.parts.length, cart: req.cart === true, failures: [] } : undefined
    // Several groups are all reviewed before any runs, as the web Shop's checkout does: one that can't be
    // bought is refused with nothing spent, never found after another group was paid.
    const reviewed = new Map<QuotePart, Resolved>()
    if (co) {
      show(op, { step: 'processing', balance: quote.balance, count: quote.items.length }, { onClose: () => {} })
      for (const part of quote.parts) {
        let review: Awaited<ReturnType<typeof reviewPart>>
        try {
          review = await reviewPart(part, quote)
        } catch (e) {
          console.warn('[shell/shop] could not review the purchase', e)
          running = false
          fail(op, "We couldn't start this purchase. Nothing was charged.", again)
          return
        }
        if ('why' in review) {
          running = false
          fail(op, review.why, review.retry === 'cancelled' ? again : undefined)
          return
        }
        reviewed.set(part, review.resolved)
      }
    }
    // Followed only once the checkout's dialog is up: a watch that settles at once then updates it.
    const follow: Operation[] = []
    try {
      let last = op
      for (const [i, part] of quote.parts.entries()) {
        let run = op
        if (i > 0) {
          run = await create(req, quote.buyer, part.items)
          slot.hand(run)
        }
        run.items = part.items
        run.displays = part.displays
        if (co) {
          run.checkout = co
          co.ops.push(run)
        }
        last = run
        // A later group's own lock (the first one's was checked when it opened).
        if (i > 0 && !run.release) {
          co!.failures.push("This browser couldn't keep the rest of the purchase to this tab.")
          move(run, 'cancelled')
          break
        }
        const outcome = await runPart(run, part, quote, wallet, current, split?.resolved ?? reviewed.get(part), split)
        // The shared hold follows the outcome before its lock goes: kept with the hash while unknown, else cleared.
        if (split) {
          if (outcome.kind === 'pending') {
            const kept = readSplitHoldRecord(quote.buyer, split.hold.line)
            if (run.txHash && kept?.attempt === split.hold.attempt) writeSplitHold(quote.buyer, split.hold.line, { ...kept, at: Date.now(), txHash: run.txHash })
          } else clearSplitHold(quote.buyer, split.hold.line, split.hold.attempt)
        }
        if (outcome.kind === 'pending') {
          follow.push(run)
          // A group handed off but not yet mined holds the rest: signed meanwhile, the next could take the same
          // meta-transaction nonce, and one of the two would revert. What comes after it never starts.
          if (i < quote.parts.length - 1) {
            co!.failures.push(AFTER_PENDING_PART)
            break
          }
        }
        if (outcome.kind !== 'failed') continue
        if (i > 0) {
          // Nothing of this group went out; what came before stands, and what comes after never starts.
          co!.failures.push(outcome.part)
          move(run, 'failed')
          break
        }
        // Nothing of the checkout was handed off. A balance that fell short shows the terms again at that balance; a split's
        // parts follow the balance, so its terms are read anew (a fresh quote), never shown at the old ones, and say why.
        if (outcome.topUp != null) {
          if (quote.split) await requote(op, req, { refused: quote.split, current: () => op.buyer === quote.buyer && current() })
          else present(op, req, { ...quote, balance: outcome.topUp })
        } else if (outcome.switchTo != null) failSwitching(op, outcome.message, outcome.switchTo, wallet, () => restart(op, req, 'failed'))
        else fail(op, outcome.message, outcome.retry === 'cancelled' ? again : outcome.retry === 'failed' ? () => restart(op, req, 'failed') : undefined)
        return
      }
      if (co) presentCheckout(co)
      else if (follow.length > 0) showPending(last)
      else showSuccess(last, quote.items)
    } finally {
      running = false
      split?.release()
      for (const pending of follow) void reconcile(pending)
    }
  }


  // ---- A cart paid with Credits and MANA together --------------------------------------------------

  const admitLock = (buyer: string): string => `dcl-inworld-shop:cart-split-admit:${buyer}`
  const runLock = (planId: string): string => `dcl-inworld-shop:cart-split-run:${planId}`

  /**
   * Whether a part's sale may have gone: its plan says it was handed off, or its own operation (as read with the plan) shows
   * a hand-off kept on its record, whatever its plan says.
   */
  const partMayHaveGone = (view: CartSplitPartView): boolean => {
    if (view.state === 'handedOff') return true
    const op = view.op
    if (!op || TERMINAL_STATES.includes(op.state)) return false
    const progress = op.progress
    return (
      op.state === 'pending' ||
      !!op.txHash ||
      !!op.sale?.envelope ||
      !!op.split?.envelope ||
      !!op.mana?.sends.some((x) => x.stage === 'dispatched') ||
      (progress != null && (!!progress.txHash || progress.status === 'submitted' || progress.status === 'pending'))
    )
  }

  /**
   * Writes part `index` of the plan with `patch`, read fresh and read back; null when the plan is gone, closed, or the write
   * didn't stick. Only the page holding the plan's run lock writes it, so nothing else moves it between the read and the
   * write.
   */
  const writePart = (buyer: string, planId: string, patch: (part: CartSplitPart, index: number) => CartSplitPart): CartSplitRecord | null => {
    const fresh = ledger.plan(buyer, planId)
    if (!fresh || fresh.closed) return null
    const next: CartSplitRecord = { ...fresh, parts: fresh.parts.map(patch), updatedAt: svc.now() }
    return ledger.savePlan(next) ? next : null
  }
  const setPart = (buyer: string, planId: string, index: number, fields: Partial<CartSplitPart>): boolean =>
    writePart(buyer, planId, (part, i) => (i === index ? { ...part, ...fields } : part)) !== null
  /** Every part from `from` on that never started is cancelled: it never goes, and its lines stay in the cart. */
  const cancelRest = (buyer: string, planId: string, from: number): void => {
    writePart(buyer, planId, (part, i) => (i >= from && part.state === 'planned' ? { ...part, state: 'cancelled' } : part))
  }

  /**
   * Closes a plan to spending, for good, holding its run lock (its runner gone): no part of it signs, sends or resumes
   * anything any more. A part that never started is cancelled; one whose approval may have been asked for, but whose credit
   * wasn't, is cancelled too (no sale and no reservation; an approval may remain); one whose credit request may have gone
   * with no answer read is unknown. False when the write didn't stick.
   */
  const closePlan = (plan: CartSplitRecord, reason: 'replaced' | 'notSent' | 'stopped'): boolean => {
    const fresh = ledger.plan(plan.buyer, plan.planId)
    if (!fresh) return false
    if (fresh.closed) return true
    const parts = fresh.parts.map(
      (part): CartSplitPart =>
        part.state === 'planned' || part.state === 'approving' ? { ...part, state: 'cancelled' } : part.state === 'authorizing' ? { ...part, state: 'authUnknown' } : part
    )
    return ledger.savePlan({ ...fresh, parts, closed: { at: svc.now(), reason }, updatedAt: svc.now() })
  }

  /**
   * The buyer's plan that holds a new one back, and why (under the admission lock), or null. Every answer rests on a read of
   * the plans that succeeded whole (ledger.planState); one that couldn't be read holds everything back. A plan the cart
   * still owes an answer holds it until the cart answers. A plan closed or over holds nothing. Of any other, the run lock is
   * taken first and the plan, its parts' records, receipts and the cart's words read again under it: its runner live holds
   * it; a part that may have gone holds it until that part is found out (CHECK AGAIN); a plan none of whose parts started
   * is closed (`notSent`), and one whose remaining parts never started, the rest over, is closed too (`stopped`), each part
   * keeping its own outcome; anything else (a credit request with no answer read, a credit kept and never spent, an approval
   * that may have been asked) may be closed to spending by the buyer and replaced (`replace`).
   */
  const holdingPlan = async (buyer: string, locks: LockManager): Promise<{ why: string; replace?: CartSplitRecord } | null> => {
    const state = ledger.planState(buyer)
    if (!state.ok) return { why: CART_SPLIT_UNREADABLE }
    for (const { plan, views } of state.plans) {
      if (views.some(cartOwed)) return { why: CART_SPLIT_CART_OWED }
      if (plan.closed || planOver(views)) continue
      const run = await webLock(locks, runLock(plan.planId))
      if (!run) return { why: CART_SPLIT_RUNNING }
      try {
        // Read again, now that its runner provably isn't running it.
        const again = ledger.planState(buyer)
        if (!again.ok) return { why: CART_SPLIT_UNREADABLE }
        const now = again.plans.find((p) => p.plan.planId === plan.planId)
        if (!now) return { why: CART_SPLIT_UNREADABLE }
        if (now.views.some(cartOwed)) return { why: CART_SPLIT_CART_OWED }
        if (now.plan.closed || planOver(now.views)) continue
        if (now.views.some(partMayHaveGone)) return { why: CART_SPLIT_PENDING }
        const open = now.views.filter((v) => !partOver(v))
        if (open.every((v) => v.state === 'planned')) {
          if (!closePlan(now.plan, open.length === now.views.length ? 'notSent' : 'stopped')) return { why: STORAGE_REFUSED }
          continue
        }
        return { why: CART_SPLIT_UNRESOLVED, replace: now.plan }
      } finally {
        run()
      }
    }
    return null
  }

  /**
   * START A NEW PURCHASE on a plan holding the cart back (holdingPlan's `replace`): under the buyer's admission lock and the
   * plan's run lock, read again, it is closed to spending (CartSplitRecord.closed, read back). Its parts stay as they are,
   * followed by their own records; one still unknown stays so. What is left is bought only from a fresh look at the cart.
   */
  const replacePlan = async (plan: CartSplitRecord, locks: LockManager): Promise<string | null> => {
    const admission = await relock(() => webLock(locks, admitLock(plan.buyer)), (got) => got === null, ADMIT_TRIES)
    if (!admission) return CART_SPLIT_BUSY
    try {
      const run = await webLock(locks, runLock(plan.planId))
      if (!run) return CART_SPLIT_RUNNING
      try {
        const state = ledger.planState(plan.buyer)
        if (!state.ok) return CART_SPLIT_UNREADABLE
        const now = state.plans.find((p) => p.plan.planId === plan.planId)
        if (!now) return CART_SPLIT_UNREADABLE
        if (now.views.some(cartOwed)) return CART_SPLIT_CART_OWED
        if (now.views.some(partMayHaveGone)) return CART_SPLIT_PENDING
        return closePlan(now.plan, 'replaced') ? null : STORAGE_REFUSED
      } finally {
        run()
      }
    } finally {
      admission()
    }
  }

  /**
   * Why a cart's confirmation no longer stands for what the cart holds, or null: the cart's record (the HUD's, read from this
   * origin's storage) isn't at the stamp the confirmation was read from, or its lines aren't the confirmation's. A cart that
   * can't be read stands for nothing. Under admission it is read after the plans and the cart's words for their parts: the HUD
   * writes the cart before it answers, so an answer read there is in the cart read here.
   */
  const cartStampMoved = (buyer: string, req: ShopBuyRequest): string | null => {
    const s = svc.storage()
    const cart = s && req.cartStamp ? readCartStamp(s, buyer) : 'unreadable'
    if (cart === 'unreadable') return CART_UNREADABLE
    if (cart === null || cart.stamp !== req.cartStamp) return CART_CHANGED
    const same = cart.lines.length === req.items.length && req.items.every((r) => cart.lines.some((l) => sameItem(l, r) && l.quantity === r.quantity))
    return same ? null : CART_CHANGED
  }

  /**
   * What the cart still owes an answer for: bought parts of a cart paid by both that it hasn't said it took out. Every such
   * receipt is said again (so the HUD takes them out now), and nothing that would spend on their items starts until it
   * answers, whichever way the buyer picked to pay, rollout or not. Null when none of these items is owed.
   */
  const cartOwedFor = (buyer: string, req: ShopBuyRequest): string | null => {
    const state = ledger.planState(buyer)
    if (!state.ok) return CART_SPLIT_UNREADABLE
    let owed = false
    for (const { views } of state.plans)
      for (const v of views) {
        if (!cartOwed(v)) continue
        if (v.part.items.some((l) => req.items.some((r) => sameItem(l, r)))) owed = true
        const op = operations.get(v.part.opId)
        const kept = ledger.receipt(buyer, v.part.opId)
        const said = op && op.buyer === buyer ? told(op) : kept ? receiptOnly(buyer, kept) : null
        if (said) deps.post({ type: SHOP_EVENT, ...said })
      }
    return owed ? CART_SPLIT_CART_OWED : null
  }

  /**
   * Admits a plan for the buyer, one at a time: under the buyer's admission lock, with no other plan holding it back
   * (holdingPlan, which reads the plans and the cart's words first) and the cart still at the confirmation's stamp
   * (cartStampMoved, read after them), the plan is written and read back and its run lock taken, held for as long as it runs.
   * Its release, or why it isn't admitted.
   */
  const admit = async (record: CartSplitRecord, locks: LockManager, req: ShopBuyRequest): Promise<{ release: () => void } | { why: string; replace?: CartSplitRecord }> => {
    const admission = await relock(() => webLock(locks, admitLock(record.buyer)), (got) => got === null, ADMIT_TRIES)
    if (!admission) return { why: CART_SPLIT_BUSY }
    try {
      const holding = await holdingPlan(record.buyer, locks)
      if (holding) return holding
      const moved = cartStampMoved(record.buyer, req)
      if (moved) return { why: moved }
      if (!ledger.savePlan(record)) return { why: STORAGE_REFUSED }
      const run = await webLock(locks, runLock(record.planId))
      // Admitted but not held: closed at once, so nothing of it can start.
      if (!run) {
        closePlan(record, 'notSent')
        return { why: CART_SPLIT_BUSY }
      }
      heldRuns.add(record.planId)
      return {
        release: () => {
          heldRuns.delete(record.planId)
          run()
        }
      }
    } finally {
      admission()
    }
  }

  /**
   * Lets go of the buyer's plans that are over (ledger.retirable), each holding its run lock (free: its runner went): read whole
   * again under it, still over (every bought part's word from the cart kept) or retired already, it is marked retired and read
   * back, and only then are its receipts, the cart's words, its parts' records and the plan deleted (ledger.purge). A stop at
   * any step leaves a retired plan, which holds nothing and says nothing, and is finished by the next pass. A plan this page
   * can't lock now is left for later.
   */
  const retiring = new Set<string>()
  const retirePlans = async (buyer: string): Promise<void> => {
    const locks = svc.locks()
    if (!locks || retiring.has(buyer)) return
    retiring.add(buyer)
    try {
      for (const plan of ledger.retirable(buyer, svc.now()) ?? []) {
        if (heldRuns.has(plan.planId)) continue
        const run = await webLock(locks, runLock(plan.planId))
        if (!run) continue
        heldRuns.add(plan.planId)
        try {
          if (!ledger.retireable(buyer, plan.planId, svc.now())) continue
          let retired = ledger.retiredPlan(buyer, plan.planId)
          if (!retired) {
            const fresh = ledger.plan(buyer, plan.planId)
            if (!fresh || !ledger.savePlan({ ...fresh, retired: { at: svc.now() }, updatedAt: svc.now() })) continue
            retired = ledger.retiredPlan(buyer, plan.planId)
          }
          if (retired) ledger.purge(retired)
        } finally {
          heldRuns.delete(plan.planId)
          run()
        }
      }
    } catch (e) {
      console.warn('[shell/shop] could not let go of an earlier purchase plan', e)
    } finally {
      retiring.delete(buyer)
    }
  }

  /** The split part's sale as the chain and the server read it now: its gap exactly as confirmed, or why not. Reads only. */
  const splitStillConfirmed = async (split: NonNullable<CartSplitQuote['split']>, quote: Quote): Promise<string | null> => {
    const review = await reviewPart(split.part, quote)
    if ('why' in review) return review.why
    const unit = [...review.resolved.values()][0]
    const price = unit ? splitPriceOf(unit) : null
    if (!unit || price === null || unit.quote.method !== 'credits') return "This item can't be paid with Credits and MANA together. Nothing was charged."
    const credit = (price * BigInt(split.terms.creditsCents)) / BigInt(unit.quote.quoted)
    // The sale's price itself, not only the gap it rounds to: a price a wei lower can leave the same gap.
    return price === split.priceWei && credit > 0n && price - credit === split.terms.manaWei ? null : 'The price changed since you confirmed it. Nothing was charged; check it again.'
  }

  /**
   * BUY from the cart, whichever way it pays, as a plan (CartSplitRecord): Credits and MANA together (CartSplitQuote: the split
   * part, then each Credits group, then each MANA sale), Credits alone (a part per group) or MANA alone (a part per sale). Each
   * part is a purchase of its own (its record, lock and watch, kept apart from what older builds read), one after another under
   * the one confirmation, the dialog saying which payment it is on where it pays by both. Every part is reviewed before anything
   * is reserved or asked; then the plan is admitted (one per buyer at a time, the cart still at the stamp it was read at) and
   * written, each part's operation and exact lines in it, and its progress kept by it before the step it guards. The next part
   * starts only once the one before it is bought as itself (its receipt kept), and only while the sign-in, the wallet's account
   * and its own terms still stand (and, paying by both, the rollout). A part that doesn't go ends the checkout: what went stands,
   * what comes after never starts and stays in the cart, and a reload sends nothing. Each part leaves the cart by its receipt.
   */
  const settleCart = async (op: Operation, req: ShopBuyRequest, quote: Quote, method: 'split' | 'credits' | 'mana'): Promise<void> => {
    const mixed = method === 'split' ? quote.cartSplit! : null
    const mana = method === 'mana' ? quote.mana : undefined
    if (method === 'mana' && (!mana || mana.parts.length === 0)) return
    op.unwatchWallet?.()
    const again = (): void => restart(op, req, 'cancelled')
    const current = (): boolean => {
      const who = signedIn()
      return !!who && who.buyer === quote.buyer && loginKey(who.login) === quote.login && deps.wallet?.kind(quote.buyer) === quote.kind && !quote.stale
    }
    const signInChanged = (): void => fail(op, quote.stale ?? 'Your sign-in changed meanwhile. Open the item again to buy it.')
    // Only paying by both follows its rollout: a cart paid one way runs whatever it says, as it always did.
    const rollout = (): boolean => method !== 'split' || seesCartSplit({ flag: svc.manaInWorld(), split: svc.creditsManaSplit(), cart: svc.creditsManaCartSplit(), wallet: quote.kind })
    const wallet = deps.wallet?.provider(quote.buyer)
    if (!wallet || !current()) {
      signInChanged()
      return
    }
    // The rollout is read again for every step that could spend: turned off since the terms were shown, nothing starts.
    if (!rollout()) {
      fail(op, CART_SPLIT_OFF)
      return
    }
    const locks = svc.locks()
    if (!locks) {
      fail(op, CART_ONE_WINDOW)
      return
    }
    // Every Credits group settles through a CreditsManager this deployment trusts, in a call the guard reads.
    if (method === 'credits' && quote.parts.some((p) => !svc.manager(p.group.key.chainId) || p.group.key.call.kind === 'one')) {
      fail(op, "Buying with Credits isn't available here right now.")
      return
    }
    try {
      // The wallet's selected account, before anything is reserved: MANA, paid alone or with Credits, is signed by the buyer's
      // own account (a web3 wallet's, or a managed account's in-app signer, which names its own).
      await assertWalletAccount(wallet, quote.buyer, method === 'credits' ? quote.kind === 'web3' : true)
    } catch (e) {
      if (op.state !== 'reviewing' || !slot.holds(op)) return
      fail(op, e instanceof WalletRefusal ? e.message : "Your wallet didn't answer. Try again.", again)
      return
    }
    if (op.state !== 'reviewing' || !slot.holds(op)) return
    if (!current()) {
      signInChanged()
      return
    }
    if (!ledger.writable()) {
      fail(op, STORAGE_REFUSED, again)
      return
    }
    running = true
    let releaseRun: (() => void) | null = null
    let split: SplitRun | undefined
    const follow: Operation[] = []
    try {
      show(op, { step: 'processing', balance: method === 'mana' ? null : quote.balance, count: quote.items.length }, { onClose: () => {} })
      const creditsParts = mixed ? mixed.credits : method === 'credits' ? quote.parts : []
      const manaSales = mixed ? mixed.mana.parts : (mana?.parts ?? [])
      // Every part reviewed before anything is reserved or asked: one that changed is refused with nothing spent.
      const reviewed = new Map<QuotePart, Resolved>()
      const sold = new Map<ManaQuotePart, ManaSale>()
      try {
        for (const part of creditsParts) {
          const review = await reviewPart(part, quote)
          if ('why' in review) return fail(op, review.why, review.retry === 'cancelled' ? again : undefined)
          reviewed.set(part, review.resolved)
        }
        for (const sale of manaSales) {
          const got = await manaFlow.saleOf(sale, quote)
          if ('why' in got) return fail(op, got.why, got.retry === 'cancelled' ? again : undefined)
          sold.set(sale, got)
        }
        if (mixed?.split) {
          const why = await splitStillConfirmed(mixed.split, quote)
          if (why) return fail(op, why, again)
        }
      } catch (e) {
        console.warn('[shell/shop] could not review the purchase', e)
        return fail(op, "We couldn't start this purchase. Nothing was charged.", again)
      }
      if (op.state !== 'reviewing' || !slot.holds(op)) return
      if (!current()) return signInChanged()
      if (!rollout()) return fail(op, CART_SPLIT_OFF)
      // The plan, in the order it runs: the first part is the operation the dialog opened with, each later one its own.
      type Planned = { kind: 'split'; part: QuotePart } | { kind: 'credits'; part: QuotePart } | { kind: 'mana'; sale: ManaQuotePart }
      const order: Planned[] = [
        ...(mixed?.split ? [{ kind: 'split' as const, part: mixed.split.part }] : []),
        ...creditsParts.map((part) => ({ kind: 'credits' as const, part })),
        ...manaSales.map((sale) => ({ kind: 'mana' as const, sale }))
      ]
      const termsOf = (planned: Planned): string =>
        planned.kind === 'mana'
          ? `mana:${planned.sale.fingerprint}`
          : planned.kind === 'split'
            ? `split:${mixed!.split!.priceWei}:${mixed!.split!.terms.creditsCents}:${mixed!.split!.terms.manaWei}`
            : `credits:${planned.part.group.keyId}:${planned.part.group.quotes.map((q) => (q.method === 'credits' ? q.quoted : 0)).join(',')}`
      const at = svc.now()
      const record: CartSplitRecord = {
        v: 1,
        planId: svc.newId(),
        buyer: quote.buyer,
        credits: mixed ? mixed.creditsTotal : method === 'credits' ? quote.total : 0,
        manaWei: (mixed ? mixed.manaTotal : (mana?.price ?? 0n)).toString(),
        ...(method === 'split' ? {} : { method }),
        parts: order.map((planned, i) => ({
          kind: planned.kind,
          opId: i === 0 ? op.id : svc.newId(),
          ...(planned.kind === 'mana' ? {} : { operationId: svc.newId() }),
          items: planned.kind === 'mana' ? planned.sale.part.items : planned.part.items,
          terms: termsOf(planned),
          state: 'planned' as const
        })),
        createdAt: at,
        updatedAt: at
      }
      const admitted = await admit(record, locks, req)
      if ('why' in admitted) {
        const old = admitted.replace
        // TRY AGAIN on a plan that can be replaced closes it to spending; what is left is bought from a fresh look at the cart.
        return fail(op, admitted.why, old ? () => void replacePlan(old, locks).then((why) => fail(op, why ?? CART_SPLIT_REPLACED)) : undefined)
      }
      releaseRun = admitted.release
      const { planId } = record
      const buyer = quote.buyer
      // While the plan runs, every step that could spend reads the confirmation (paying by both, the rollout too) and the plan
      // itself, read back whole and still open: a plan gone or unreadable stops it as surely as a closed one.
      const live = (): boolean => {
        if (!current() || !rollout()) return false
        const now = ledger.plan(buyer, planId)
        return now !== null && now.planId === planId && now.closed === undefined && now.retired === undefined
      }
      const childReq: ShopBuyRequest = { ...req, cart: undefined }
      const of = order.length
      // Paying by both, the dialog says which payment it is on; a cart paid one way shows its steps as it always did.
      const progressOf = (i: number): ShopPaymentProgress | undefined => (method === 'split' ? { at: i + 1, of } : method === 'mana' && of > 1 ? { at: i + 1, of } : undefined)
      const co: Checkout = { ops: [], displays: quote.items, parts: of, cart: true, failures: [], ...(method === 'mana' ? { mana: true as const } : {}) }
      /** Stops what comes after part `i`: never sent, still in the cart. */
      const stopAfter = (i: number, why?: string): void => {
        if (why) co.failures.push(why)
        cancelRest(buyer, planId, i)
      }
      for (const [i, planned] of order.entries()) {
        const planPart = record.parts[i]
        const progress = progressOf(i)
        if (i > 0) {
          // An earlier part the watch already found never ran: the checkout ends there.
          if (co.ops.some((o) => o.state === 'failed' || o.state === 'cancelled')) {
            stopAfter(i)
            break
          }
          // Before each later part: the sign-in and the wallet's account still stand (paying by both, the rollout too), and
          // its terms still read as confirmed. Otherwise it never goes, and neither does anything after it.
          let stop: string | null = null
          if (!live()) stop = method === 'split' ? CART_SPLIT_STOPPED_PART : CART_STOPPED_PART
          else {
            try {
              await assertWalletAccount(wallet, buyer, method === 'credits' ? quote.kind === 'web3' : true)
              if (planned.kind === 'credits') {
                const review = await reviewPart(planned.part, quote)
                if ('why' in review) stop = noneSpentPart(review.why)
                else reviewed.set(planned.part, review.resolved)
              } else if (planned.kind === 'mana') {
                const got = await manaFlow.saleOf(planned.sale, quote)
                if ('why' in got) stop = noManaSpent(got.why)
                else sold.set(planned.sale, got)
              }
            } catch (e) {
              stop = e instanceof WalletRefusal ? noneSpentPart(e.message) : CART_STOPPED_PART
            }
          }
          if (stop) {
            stopAfter(i, stop)
            break
          }
        }
        let run = op
        if (i > 0) {
          run = registerOperation(await claimOperation(childReq, buyer, planPart.items, planPart.opId, true), req)
          slot.hand(run)
        } else delete run.cart
        // Exactly this part's lines and units, bound to its plan, before anything of it is kept or said: its receipt names
        // only what it buys.
        run.items = planPart.items
        run.displays = planned.kind === 'mana' ? planned.sale.part.displays : planned.part.displays
        run.cartSplit = { planId, part: i }
        run.isolated = true
        run.checkout = co
        co.ops.push(run)
        // A later part's own lock (the first one's was checked when it opened).
        if (i > 0 && !run.release) {
          move(run, 'cancelled')
          stopAfter(i, planned.kind === 'mana' ? MANA_REST_UNHELD_PART : "this browser couldn't keep the rest of the purchase to this tab.")
          break
        }
        if (!keep(run)) {
          move(run, 'cancelled')
          stopAfter(i, noneSpentPart(STORAGE_REFUSED))
          break
        }
        if (planned.kind === 'mana') {
          // A MANA sale may go any time once it starts: the plan keeps that first, and the sale's own record decides.
          if (!setPart(buyer, planId, i, { state: 'handedOff' })) {
            move(run, 'cancelled')
            stopAfter(i, noManaSpent(STORAGE_REFUSED))
            break
          }
          const ran = await manaFlow.runCartSale(run, quote, planned.sale, wallet, live, progress, sold.get(planned.sale)!)
          if (ran.kind === 'went') {
            // Only a part bought with its receipt kept lets the next go (move keeps a bound part unsettled until then). One on
            // chain as itself, not final yet, is waited for a while, its watch reading it; the rest stays unsent meanwhile, and
            // after, unless it then is bought with its receipt kept: still in the cart.
            if (i < of - 1 && run.state !== 'succeeded' && !run.receiptUnkept && ran.confirmed && stillPending(run) && (await manaFlow.included(run))) {
              await settledWithin(run, svc.cartPartWaitMs())
            }
            if (run.state === 'succeeded') continue
            // Bought, but its receipt not kept yet: nothing after it starts, and the dialog says so (receiptUnkept).
            if (run.receiptUnkept) {
              stopAfter(i + 1, RECEIPT_UNKEPT_PART)
              break
            }
            if (i === of - 1) break
            if (!stillPending(run)) {
              stopAfter(i + 1)
              break
            }
            co.heldBy = run
            follow.push(run)
            stopAfter(i + 1, MANA_AFTER_PENDING_PART)
            break
          }
          if (ran.kind === 'settled') {
            if (run.state === 'succeeded') continue
            stopAfter(i + 1, run.receiptUnkept ? RECEIPT_UNKEPT_PART : undefined)
            break
          }
          setPart(buyer, planId, i, { state: ran.kind === 'cancelled' ? 'cancelled' : 'failed' })
          cancelRest(buyer, planId, i + 1)
          if (i === 0 && method === 'mana') {
            // Nothing of the checkout went: as one purchase that didn't, and TRY AGAIN reads the whole cart's terms anew.
            if (ran.kind === 'cancelled') close(op, 'cancelled')
            else fail(op, ran.message, ran.retry === 'cancelled' ? again : ran.retry === 'failed' ? () => restart(op, req, 'failed') : undefined)
            return
          }
          co.failures.push(ran.kind === 'cancelled' ? MANA_REST_CANCELLED_PART : noManaSpent(ran.message))
          move(run, ran.kind === 'cancelled' ? 'cancelled' : 'failed')
          break
        }
        // The split part or a Credits group: its credit asked for under the plan's id for it, each step kept by the plan.
        const hooks: MixedPart = {
          operationId: planPart.operationId!,
          ...(progress ? { progress } : {}),
          // A smart wallet's own call can't be told as this part's: paying by both, the MANA after it would wait on it for good,
          // so it doesn't go; paid by Credits alone, it is followed as it always was.
          smartWalletGoes: method === 'credits',
          onAuthorizeDispatch: (d) =>
            setPart(buyer, planId, i, { state: 'authorizing', request: { body: d.body, ...(d.session ? { session: d.session } : {}) }, dispatchedAt: svc.now() }),
          onAuthorized: (credit) => {
            if (setPart(buyer, planId, i, { state: 'authorized', credit: { id: credit.id, expiresAt: credit.expiresAt } })) return true
            // Closed meanwhile: the credit is kept with the part, for what it shows, and let go; nothing is signed.
            const closed = ledger.plan(buyer, planId)
            if (closed?.closed) ledger.savePlan({ ...closed, parts: closed.parts.map((p, k) => (k === i ? { ...p, credit: { id: credit.id, expiresAt: credit.expiresAt } } : p)), updatedAt: svc.now() })
            return false
          },
          onHandedOff: () => setPart(buyer, planId, i, { state: 'handedOff' })
        }
        if (planned.kind === 'split') {
          let prepared: Awaited<ReturnType<typeof prepareSplit>>
          try {
            prepared = await prepareSplit(run, quote, wallet, live, { part: planned.part, terms: mixed!.split!.terms, priceWei: mixed!.split!.priceWei, beforeApprove: () => setPart(buyer, planId, i, { state: 'approving' }) })
          } catch (e) {
            console.warn('[shell/shop] could not prepare the purchase', e)
            prepared = { why: "We couldn't start this purchase. Nothing was charged." }
          }
          if (prepared === 'stop' || 'why' in prepared) {
            // The first part: nothing of the checkout was reserved or sent (an approval may remain, never a sale).
            setPart(buyer, planId, i, { state: 'cancelled' })
            cancelRest(buyer, planId, i + 1)
            if (prepared !== 'stop') fail(op, prepared.why, again)
            return
          }
          split = prepared
        }
        const outcome = await runPart(run, planned.part, quote, wallet, live, split && planned.kind === 'split' ? split.resolved : reviewed.get(planned.part), planned.kind === 'split' ? split : undefined, hooks)
        if (planned.kind === 'split' && split) {
          // The shared hold follows the outcome before its lock goes: kept with the hash while unknown, else cleared.
          if (outcome.kind === 'pending') {
            const kept = readSplitHoldRecord(buyer, split.hold.line)
            if (run.txHash && kept?.attempt === split.hold.attempt) writeSplitHold(buyer, split.hold.line, { ...kept, at: Date.now(), txHash: run.txHash })
          } else clearSplitHold(buyer, split.hold.line, split.hold.attempt)
          split.release()
          split = undefined
        }
        if (outcome.kind === 'confirmed') {
          // Bought, but its receipt not kept yet: nothing after it starts, and the dialog says so (receiptUnkept).
          if (run.state !== 'succeeded') {
            follow.push(run)
            stopAfter(i + 1, run.receiptUnkept ? RECEIPT_UNKEPT_PART : undefined)
            break
          }
          setPart(buyer, planId, i, { state: 'bought' })
          continue
        }
        if (outcome.kind === 'pending') {
          follow.push(run)
          if (i < of - 1) {
            co.heldBy = run
            stopAfter(i + 1, AFTER_PENDING_PART)
          }
          break
        }
        // Not bought, and nothing of it went: unknown when a credit may have been reserved with no answer read.
        setPart(buyer, planId, i, { state: outcome.authUnknown ? 'authUnknown' : 'failed' })
        cancelRest(buyer, planId, i + 1)
        if (i > 0) {
          co.failures.push(outcome.part)
          move(run, 'failed')
          break
        }
        // The first part: nothing of the checkout went. A balance that fell short, or a split refused, reads the terms anew, as a
        // fresh operation: this one is its plan's part for good, and never a part of another.
        if (outcome.authUnknown) fail(op, AUTH_UNKNOWN)
        else if (outcome.topUp != null) {
          await requote(op, req, {
            current: () => op.buyer === quote.buyer && current(),
            refused: mixed?.split?.terms,
            shown: method === 'split' ? undefined : { ...quote, balance: outcome.topUp },
            onStale: signInChanged
          })
        }
        else if (outcome.switchTo != null) failSwitching(op, outcome.message, outcome.switchTo, wallet, () => restart(op, req, 'failed'))
        else fail(op, outcome.message, outcome.retry === 'cancelled' ? again : outcome.retry === 'failed' ? () => restart(op, req, 'failed') : undefined)
        return
      }
      presentCheckout(co)
    } finally {
      running = false
      split?.release()
      releaseRun?.()
      for (const pending of follow) void reconcile(pending)
      // A plan that ended over (or an earlier one) may be let go of now.
      if (releaseRun) void retirePlans(quote.buyer)
    }
  }

  /** A checkout's failure after part of it went out: what went stands, the rest didn't. */
  const partly = (why: string, cart: boolean): string => `Part of this purchase went through, but not all of it: ${why}${cart ? ' What wasn’t bought is still in your cart.' : ''}`

  /**
   * Credits and MANA together, before anything is reserved: the item's sale read again, its MANA price `P` (a mint's, or a
   * MANA listing's after its coupon), the credit `C = floor(P * part / quote)` the node will sign and the gap `G = P - C`
   * the buyer pays, never above what they confirmed. Short of an allowance for `G`, AUTHORIZE asks for exactly `G`
   * (authorizeGap). 'stop': the buyer left it, and nothing more is said.
   */
  const prepareSplit = async (
    op: Operation,
    quote: Quote,
    wallet: Eip1193Provider,
    current: () => boolean,
    /**
     * A cart's split part (CartSplitQuote): its group and confirmed terms, whose gap must come out exactly as confirmed, and
     * what keeps that its approval may be asked for, right before it is (false: it isn't).
     */
    cart?: { part: QuotePart; terms: SplitQuote; priceWei: bigint; beforeApprove: () => boolean }
  ): Promise<SplitRun | { why: string } | 'stop'> => {
    const terms = cart?.terms ?? quote.split!
    const part = cart?.part ?? quote.parts[0]!
    show(op, { step: 'processing', balance: quote.balance, count: quote.items.length }, { onClose: () => {} })
    let review: Awaited<ReturnType<typeof reviewPart>>
    try {
      review = await reviewPart(part, quote)
    } catch (e) {
      console.warn('[shell/shop] could not review the purchase', e)
      return { why: "We couldn't start this purchase. Nothing was charged." }
    }
    if (op.state !== 'reviewing' || !slot.holds(op)) return 'stop'
    if ('why' in review) return { why: review.why }
    const unit = [...review.resolved.values()][0]
    const price = unit ? splitPriceOf(unit) : null
    if (!unit || price === null || unit.quote.method !== 'credits') return { why: "This item can't be paid with Credits and MANA together. Nothing was charged." }
    const credit = (price * BigInt(terms.creditsCents)) / BigInt(unit.quote.quoted)
    const gap = price - credit
    // A cart's split is one part of a plan confirmed whole: its gap is exactly the one confirmed, never a smaller one either.
    if (credit <= 0n || gap <= 0n || gap > terms.manaWei || (cart && (gap !== terms.manaWei || price !== cart.priceWei))) return { why: 'The price changed since you confirmed it. Nothing was charged; check it again.' }
    const chainId = part.group.key.chainId
    const manager = svc.manager(chainId)
    if (!manager) return { why: "Buying with Credits isn't available here right now." }
    const auth = getManaSpendingAuthorization(chainId as ChainId, manager.address)
    // The sale's external call, from the line as reviewed (its venue, price, coupon and buyer), built before any lock is
    // taken: the only one its signature may carry, and the one its execution must carry to count as this purchase.
    let call: { selector: Hex; data: Hex }
    try {
      const target = purchaseTargetFor(unit)
      call =
        target.kind === 'store'
          ? buildStoreBuyCalldata([target.mint.item], quote.buyer)
          : target.coupon
            ? buildAcceptWithCouponCalldata([target.trade], [target.coupon], quote.buyer)
            : buildAcceptCalldata([target.trade], quote.buyer)
    } catch (e) {
      console.warn('[shell/shop] could not prepare the purchase', e)
      return { why: "We couldn't start this purchase. Nothing was charged." }
    }
    const venue = part.group.key.contract.toLowerCase()
    // The exact approval and the sale each run in one window at a time; without Web Locks nothing proves that.
    const locks = svc.locks()
    if (!locks) return { why: "This browser can't keep a purchase with Credits and MANA to one window, so nothing was charged." }
    const line = part.priced[0]!.line
    const holdLine = splitHoldLine(line.asset)
    const grantLock = exactGrantLock(auth, quote.buyer)
    const blockedNow = (): string | null => splitBlock(quote.buyer, holdLine)
    // Before anything is asked (no approval left behind for a purchase that can't go ahead), read without taking anything:
    // this item held, another item's split that may still spend the allowance, an approval running in another window.
    // Each is checked again where it counts: under the approval's lock (its `live` check), and again once the sale holds it.
    await proveCreditsOver(quote.buyer, holdLine)
    const blocked = blockedNow() ?? ((await lockTaken(locks, grantLock)) ? SPLIT_APPROVING_ELSEWHERE : null)
    if (blocked) return { why: blocked }
    // An approval of this account still able to run (its answer lost) holds the sale even where the allowance looks covered.
    const ready = await exactAllowanceReady(auth, quote.buyer, gap, svc.reader()).catch(() => false)
    // The approval's lock, held from AUTHORIZE's click through the sale's hand-off (authorizeGap hands it over), so no other
    // split of this buyer's can come between the approval and this sale; taken here when no approval is asked. The chain's
    // time (finalizedTime, what proves an expiry) is never read under it: a split that shows up meanwhile, its expiry
    // unproven, holds this one (blockedNow below). The allowance is read again under it.
    let release: (() => void) | null = null
    if (!ready) {
      release = await authorizeGap(op, quote, part, wallet, current, auth, gap, blockedNow, grantLock, cart?.beforeApprove)
      if (!release) return 'stop'
    }
    if (op.state !== 'reviewing' || !slot.holds(op) || !current()) {
      release?.()
      return 'stop'
    }
    release ??= await lockIfFree(locks, grantLock)
    if (!release) return { why: SPLIT_APPROVING_ELSEWHERE }
    // Under it, no other split of this buyer's can start (each hands off holding it, its hold written by then): this item
    // held, or another item's split that may still spend the allowance, holds this one.
    const held = release
    const inFlight = blockedNow()
    if (inFlight) {
      held()
      return { why: inFlight }
    }
    const stillReady = await exactAllowanceReady(auth, quote.buyer, gap, svc.reader()).catch(() => false)
    if (!stillReady) {
      held()
      return { why: 'Your MANA approval is still confirming. Nothing was charged; try again in a minute.' }
    }
    // The item's hold, shared with the web Shop: one split of it at a time, on either, until the last one is found out.
    let claim: Awaited<ReturnType<typeof claimSplitHold>>
    try {
      // The item's lock, which this page may have just let go (its hold read or cleaned up before the approval), is asked
      // for again while taken.
      const take = () => relock(() => claimSplitHold(locks, quote.buyer, holdLine), (got) => got.kind === 'busy')
      claim = await take()
      // A hold one of this buyer's own finished operations left behind (its cleanup was busy or didn't stick) goes first.
      if (claim.kind === 'held' && (await strandedOwnHold(quote.buyer, holdLine, claim.hold))) claim = await take()
    } catch (e) {
      held()
      throw e
    }
    if (claim.kind !== 'claimed') {
      held()
      return {
        why:
          claim.kind === 'held'
            ? SPLIT_ITEM_HELD
            : claim.kind === 'busy'
              ? 'This item is being bought in another window. Nothing was charged here.'
              : "This browser can't keep a purchase with Credits and MANA to one window, so nothing was charged."
      }
    }
    const both = (): void => {
      claim.release()
      held()
    }
    return { resolved: review.resolved, plan: { creditsCents: terms.creditsCents, confirmedWei: terms.manaWei, session: { walletKind: 'web3' } }, gapWei: gap, creditWei: credit, target: venue, selector: call.selector, callData: call.data, release: both, hold: { line: holdLine, attempt: claim.attempt } }
  }

  /**
   * Authorize MANA for a split: exactly the gap to the Credits manager, from the buyer's click, through the guarded wallet
   * and the fee-free relay only (the guard admits that approve, of that amount, only while AUTHORIZE runs). The approval's
   * lock (`grantLock`) is taken at the click and, once the allowance covers the gap, handed to the caller still held (its
   * release), for the sale to hand off under; null when it doesn't go on. CANCEL (or Escape) closes the purchase with
   * nothing reserved.
   */
  const authorizeGap = (
    op: Operation,
    quote: Quote,
    part: QuotePart,
    wallet: Eip1193Provider,
    current: () => boolean,
    auth: ReturnType<typeof getManaSpendingAuthorization>,
    gap: bigint,
    elsewhere: () => string | null,
    grantLock: string,
    /** Kept right before the approval may be asked for (a cart's plan): false, and nothing is asked. */
    beforeApprove?: () => boolean
  ): Promise<(() => void) | null> =>
    new Promise((resolve) => {
      let answered = false
      let approving = false
      // Why the approval was held back under its lock (another split may still spend the allowance), if it was.
      let heldBack: string | null = null
      let state: 'ready' | 'waiting' | 'failed' = 'ready'
      let message: string | undefined
      const answer = (granted: (() => void) | null): void => {
        if (answered) {
          granted?.()
          return
        }
        answered = true
        resolve(granted)
      }
      const manager = svc.manager(part.group.key.chainId)!
      // The guard holds the approval (`phase: 'approve'` signs no sale). The intent binds no approval; it holds any purchase
      // call through this provider to what the buyer confirmed (the item, at the offer shown, its MANA the gap).
      const confirmed = confirmIntent(purchaseIntent(quote.buyer, part.group.key.chainId, [{ key: part.group.key, priced: part.priced }], { lineId: part.priced[0]!.line.id, manaWei: gap }))
      const intent: PurchaseIntent = {
        buyer: quote.buyer,
        chainId: part.group.key.chainId,
        manager,
        units: part.items.flatMap((l) => Array.from({ length: l.quantity }, () => ({ contract: l.contract, itemId: l.itemId }))),
        sale: { venue: part.group.key.contract.toLowerCase(), call: part.group.key.call.kind as PurchaseIntent['sale']['call'] },
        current,
        // The approval alone: no sale may be signed under this permission.
        split: { gapWei: gap, phase: 'approve', mayApprove: () => approving && !answered }
      }
      const draw = (): void => {
        if (answered) return
        if (!slot.holds(op)) return answer(null)
        show(
          op,
          { step: 'authorize', venue: 'Decentraland Credits', network: chainLabel(auth.chainId), required: gap, allowance: 'exact', state, ...(message ? { message } : {}) },
          {
            onClose: () => {
              if (answered) return
              close(op, 'cancelled')
              answer(null)
            },
            onAuthorize: () => void grant()
          }
        )
      }
      const grant = async (): Promise<void> => {
        if (state === 'waiting' || answered) return
        state = 'waiting'
        message = undefined
        // Each AUTHORIZE is its own attempt: what held an earlier one back says nothing of this one.
        heldBack = null
        draw()
        const rail = svc.rail()
        const send = rail.fetchImpl ?? ((...a: Parameters<typeof fetch>) => fetch(...a))
        // The approval goes out only while this AUTHORIZE is still the question: a CANCEL (or another step) while the
        // wallet signs leaves the signed approval unsent. It throws rather than answering `not_sent`, so a stored approval
        // whose earlier send was ambiguous keeps its record.
        const gated = (async (input: Parameters<typeof fetch>[0], init?: RequestInit) => {
          if ((init?.method ?? 'GET').toUpperCase() === 'POST' && (!approving || answered || !slot.holds(op) || !current())) {
            throw new Error('The authorization was cancelled before it was sent.')
          }
          return send(input, init)
        }) as typeof fetch
        // The approval's lock, for the approval and then the sale: an earlier AUTHORIZE of this dialog may have let it go
        // just now, so it is asked for again while taken; held by another window, nothing is asked.
        const held = await relock(() => lockIfFree(svc.locks(), grantLock), (got) => got === null)
        // The purchase may have ended while the lock was awaited: then it goes at once and nothing is asked, read or sent.
        // Closed (CANCEL) or replaced by another step: nothing more to do here, and another dialog is never touched. Still
        // this purchase's dialog but signed in as someone else now: it ends here, cancelled, so it doesn't stay waiting.
        if (answered || !slot.holds(op) || !current()) {
          held?.()
          if (!answered && slot.holds(op)) close(op, 'cancelled')
          answer(null)
          return
        }
        if (!held) {
          if (answered) return
          state = 'failed'
          message = SPLIT_APPROVING_ELSEWHERE
          draw()
          return
        }
        if (beforeApprove && !beforeApprove()) {
          held()
          state = 'failed'
          message = STORAGE_REFUSED
          draw()
          return
        }
        approving = true
        try {
          await ensureAuthorization({
            auth,
            requiredWei: gap,
            exact: true,
            provider: svc.guard(prompting(op, intentProvider(wallet, confirmed, current), quote.kind), intent),
            account: quote.buyer,
            walletKind: quote.kind,
            reader: svc.reader(),
            locks: svc.locks(),
            grantLockHeld: true,
            // The relay's setting this purchase reads (its rail's): with the relay off, no exact approve goes or goes again.
            gasless: rail.gasless,
            // Read after the wallet signs and before anything is recorded or sent (or sent again), under the approval's
            // lock: a CANCEL meanwhile leaves no grant, and neither does a split of this item held by another purchase or
            // another item's split that may still spend the allowance (an exact approve would take its MANA from under it).
            review: {
              live: () => {
                heldBack = elsewhere()
                return heldBack === null && approving && !answered && slot.holds(op) && current()
              }
            },
            relayerUrl: rail.relayerUrl,
            fetchImpl: gated
          })
        } catch (e) {
          // Not granted: the lock goes, for AUTHORIZE again or another window.
          held()
          if (answered) return
          state = 'failed'
          // What held it back under the lock first, then the approval's own outcome (a cancel reads like a refusal to
          // isRejection), then what Authorize MANA says of the rest: the relay's own refusal or limit read as the relay's,
          // whatever its words, the wallet's decline, else the generic failure.
          message = heldBack ?? (saysItself(e) ? e.message : authorizeFailure(e))
          draw()
          return
        } finally {
          approving = false
        }
        // Granted: the lock goes to the sale, unless the purchase stopped meanwhile (answer lets it go then).
        if (!answered) show(op, { step: 'processing', balance: quote.balance, count: quote.items.length }, { onClose: () => {} })
        answer(held)
      }
      draw()
    })

  /**
   * A group's lines as the chain and the server read them now (the sale's live terms), or why it can't be
   * bought, and whether TRY AGAIN may read the terms anew.
   */
  const reviewPart = async (part: QuotePart, quote: Quote): Promise<{ resolved: Resolved } | { why: string; retry: 'cancelled' | null }> => {
    const single = quote.items.length === 1
    const review = await reviewCart(part.priced, quote.session, quote.buyer, svc.resolvers(quote.client))
    const resolved: Resolved = new Map(review.buyable.map((r) => [r.line.id, r]))
    const missing = part.priced.map((p) => p.line).find((l) => !resolved.has(l.id))
    if (!missing) return { resolved }
    const name = single ? 'this item' : missing.display.name
    const why = review.own.length ? `You already own ${name}.` : review.stale.length ? `${single ? 'Its' : `${name}’s`} price changed. Try again to see the new one.` : `${single ? 'This item' : name} can't be bought right now.`
    return { why, retry: review.stale.length ? 'cancelled' : null }
  }

  /**
   * One group, as its own operation, through the executor: never resubmitted, and followed if handed off.
   * `reviewed`: its lines as the checkout already reviewed them, before any group ran.
   */
  const runPart = async (op: Operation, part: QuotePart, quote: Quote, wallet: Eip1193Provider, current: () => boolean, reviewed?: Resolved, split?: SplitRun, mixed?: MixedPart): Promise<PartOutcome> => {
    const { group } = part
    const chainId = group.key.chainId
    const manager = svc.manager(chainId)
    const call = group.key.call.kind
    if (!manager || call === 'one') return { kind: 'failed', message: "Buying with Credits isn't available here right now.", part: 'buying the rest with Credits isn’t available here right now.', retry: null }
    const refused = (message: string, part: string, retry: 'cancelled' | 'failed' | null, topUp?: number, switchTo?: number): PartOutcome => {
      op.state = 'reviewing'
      publish(op)
      return { kind: 'failed', message, part, retry, ...(topUp != null ? { topUp } : {}), ...(switchTo != null ? { switchTo } : {}) }
    }
    // What this attempt's buyer confirmed: the part's lines at the offers shown, and a split's MANA gap. Its wallet signs
    // only that, each unit once, innermost: the prompt and the guard ask about what it will sign.
    const confirmed = confirmIntent(purchaseIntent(quote.buyer, chainId, [{ key: group.key, priced: part.priced }], split ? { lineId: part.priced[0]!.line.id, manaWei: split.gapWei } : undefined))
    // The credit the node issued for a split's sale, once the executor has checked it: the only one its signature may spend.
    let issued: { id: string } | null = null
    const intent: PurchaseIntent = {
      buyer: quote.buyer,
      chainId,
      manager,
      units: part.items.flatMap((l) => Array.from({ length: l.quantity }, () => ({ contract: l.contract, itemId: l.itemId }))),
      sale: { venue: group.key.contract.toLowerCase(), call },
      current,
      durable: (stage) => durable(op, stage),
      // The sale of a split: exactly the credit issued, its share and its gap, for the call reviewed; no approve with it.
      ...(split ? { split: { gapWei: split.gapWei, phase: 'sale' as const, mayApprove: () => false, sale: { creditWei: split.creditWei, callData: split.callData, credit: () => issued } } } : {})
    }
    op.chainId = chainId
    move(op, 'processing')
    if (ledger.failed(op.id) || ledger.saved(op.buyer ?? '', op.id)?.state !== 'processing') return refused(STORAGE_REFUSED, 'this browser couldn’t keep a record of the rest of it, so the rest wasn’t sent.', 'cancelled')
    show(op, { step: 'processing', balance: quote.balance, count: quote.items.length, ...(mixed?.progress ? { progress: mixed.progress } : {}) }, { onClose: () => {} })
    // The operation's own cart holds its group's lines only (a checkout's first operation read them all).
    const store = (op.store ??= ledger.storeFor(op))
    const lines = part.priced.map((p) => p.line)
    if (store.getSnapshot().lines.length !== lines.length) {
      store.clear()
      store.restore(lines)
    }
    // The relay gets the signed purchase only once its hand-off is kept; refused here, it was never sent,
    // and the answer carries the relay's own evidence of that (`not_sent`).
    const rail = svc.rail()
    const send = rail.fetchImpl ?? ((...a: Parameters<typeof fetch>) => fetch(...a))
    const relay = (async (input: Parameters<typeof fetch>[0], init?: RequestInit) => {
      if ((init?.method ?? 'GET').toUpperCase() === 'POST' && !durable(op, 'handedOff')) {
        return new Response(JSON.stringify({ ok: false, not_sent: true, message: "This browser couldn't keep a record of the purchase, so it wasn't sent." }), {
          status: 409,
          headers: { 'content-type': 'application/json' }
        })
      }
      return send(input, init)
    }) as typeof fetch
    let unmirror = (): void => {}
    let result: GroupResult
    try {
      const review = reviewed ? { resolved: reviewed } : await reviewPart(part, quote)
      if ('why' in review) return refused(review.why, review.why, review.retry)
      const { resolved } = review
      store.startCheckout([group])
      // Every step the executor writes to the checkout is copied into the operation's record.
      const mirror = (): void => {
        const progress = store.getSnapshot().checkout?.groups[0]
        if (!progress) return
        op.progress = { ...progress }
        keep(op)
      }
      mirror()
      unmirror = store.subscribe(mirror)
      result = await svc.run(
        {
          // The buyer's confirmation still stands while the sign-in, the wallet and the quote it was given on do
          // (`current`): every credit, approval and sale of the run reads it right before starting (`@shop/model/review`).
          ctx: { buyer: quote.buyer, provider: svc.guard(prompting(op, intentProvider(wallet, confirmed, current), quote.kind), intent), reader: svc.reader(), client: quote.client, walletKind: quote.kind, ...rail, fetchImpl: relay, review: { live: current } },
          store,
          guard: createSpendGuard(),
          // A part of a cart paid by both: its credit asked for under the plan's id for it, each request and the credit kept
          // by the plan before anything more happens.
          ...(mixed ? { operationId: mixed.operationId, onAuthorizeDispatch: mixed.onAuthorizeDispatch, onAuthorized: mixed.onAuthorized } : {}),
          // A group paid by its credits: what its execution must carry to count as this part, kept before it is signed.
          ...(split
            ? {}
            : {
                onCreditsCall: ({ creditId, expiresAt, built }: { creditId: string; expiresAt: number; built: BuiltUseCredits }) => {
                  const { args } = built
                  const [credit] = args.credits
                  if (args.credits.length !== 1 || !credit) return false
                  op.sale = {
                    buyer: quote.buyer,
                    chainId,
                    manager: manager.address,
                    creditId,
                    creditWei: args.maxCreditedValue.toString(),
                    creditValueWei: credit.value.toString(),
                    gapWei: args.maxUncreditedValue.toString(),
                    target: args.externalCall.target,
                    selector: args.externalCall.selector,
                    callData: args.externalCall.data,
                    creditExpiresAt: expiresAt
                  }
                  return keep(op)
                },
                // The very bytes about to go, kept before they do: only a revert of these is this group's own. In a cart paid by
                // both, the plan then keeps that the part may have gone.
                onCreditsEnvelope: (bytes: Hex) => {
                  if (!op.sale) return false
                  op.sale = { ...op.sale, envelope: splitEnvelope(bytes) }
                  return keep(op) && (mixed?.onHandedOff() ?? true)
                },
                // A smart wallet sends it as a call to itself: followed as any Credits purchase, its record back with them. In a
                // cart paid by both, such a part couldn't be told as itself, and the MANA after it would wait on it for good:
                // it doesn't go (the executor lets its credit go).
                onCreditsUnkept: mixed && !mixed.smartWalletGoes
                  ? () => false
                  : () => {
                      op.sale = undefined
                      return keep(op)
                    }
              }),
          ...(split
            ? {
                split: {
                  ...split.plan,
                  // Kept before anything is signed for it: what its execution must carry to count as this purchase.
                  onCredit: (credit: { id: string; expiresAt: number }) => {
                    const sale: SplitSale = { buyer: quote.buyer, chainId, manager: manager.address, creditId: credit.id, creditWei: split.creditWei.toString(), gapWei: split.gapWei.toString(), target: split.target, selector: split.selector, callData: split.callData, hold: split.hold, creditExpiresAt: credit.expiresAt }
                    // The shared hold, with the sale's terms so either surface can find it out, written and read back
                    // before anything is signed: unkept, nothing goes.
                    // The item's name too, so a purchase of another item this one holds back can say which item to check.
                    const itemName = part.priced[0]?.line.display.name ?? null
                    const held = writeSplitHold(quote.buyer, split.hold.line, { at: Date.now(), attempt: split.hold.attempt, txHash: null, chainId, creditId: credit.id, creditExpiresAt: credit.expiresAt, sale, itemName })
                    if (!held) return false
                    issued = credit
                    op.split = sale
                    keep(op)
                    return true
                  },
                  // The very bytes about to be sent, kept (ledger and shared hold) before they go: only a revert of these
                  // bytes is this purchase's own, and even that waits on the node's record. Unkept, nothing is sent.
                  onEnvelope: (bytes: Hex) => {
                    if (!op.split) return false
                    const envelope = splitEnvelope(bytes)
                    op.split = { ...op.split, envelope }
                    if (!keep(op)) return false
                    const kept = readSplitHoldRecord(quote.buyer, split.hold.line)
                    if (!kept || kept.attempt !== split.hold.attempt || !kept.sale) return false
                    return writeSplitHold(quote.buyer, split.hold.line, { ...kept, sale: { ...kept.sale, envelope } }) && (mixed?.onHandedOff() ?? true)
                  }
                }
              }
            : {})
        },
        group,
        resolved
      )
      unmirror()
    } catch (e) {
      unmirror()
      console.warn('[shell/shop] the purchase stopped unexpectedly', e)
      // The executor answers every hand-off itself, so a throw should come before any; if the checkout
      // got as far as a credit, it is followed like any purchase that may have gone out, never retried.
      if (op.progress && op.progress.creditIds.length > 0) {
        move(op, 'pending')
        return { kind: 'pending' }
      }
      return refused("We couldn't start this purchase. Nothing was charged.", 'the rest of it couldn’t start.', 'cancelled')
    }
    switch (result.status) {
      case 'confirmed': {
        // A purchase is bought only by its own execution: a successful receipt for the hash the relay answered isn't
        // enough. A split's terms, or its group's call as built when its credits pay it all.
        const own = op.split ?? op.sale
        if (own) {
          const outcome = result.txHash ? await splitExecution(svc.manaEvidence(), own, result.txHash) : 'unknown'
          if (outcome !== 'bought') {
            // Another transaction's hash is never kept, nor read again, as this sale's.
            const notIt = outcome === 'other' || outcome === 'foreign'
            if (notIt && result.txHash) markNotTheSale(op, result.txHash)
            move(op, 'pending', { txHash: notIt ? null : result.txHash })
            return { kind: 'pending' }
          }
        }
        move(op, 'succeeded', { txHash: result.txHash })
        return { kind: 'confirmed' }
      }
      case 'pending': {
        // A split's hash, or a kept group's, is read for what it is: an attributable success bought it; its own revert
        // waits on the node's record of its credit (afterOwnRevert), and nothing here gives the credit back.
        const own = op.split ?? op.sale
        if (own && result.txHash) {
          const outcome = await splitExecution(svc.manaEvidence(), own, result.txHash)
          if (outcome === 'bought') {
            move(op, 'succeeded', { txHash: result.txHash })
            return { kind: 'confirmed' }
          }
          if (outcome === 'reverted') {
            // Its own bytes reverted; the node's record of its credit still comes first (a replay may have bought it).
            const after = await afterOwnRevert(op as Operation & { buyer: string }, own)
            if (after.kind === 'bought') {
              move(op, 'succeeded', { txHash: after.txHash })
              return { kind: 'confirmed' }
            }
            if (after.kind === 'elsewhere') return refused(SPLIT_SPENT_ELSEWHERE, SPLIT_SPENT_ELSEWHERE_PART, null)
            if (after.kind === 'expired') return refused('This purchase failed on-chain and its Credits expired unspent: nothing was bought.', REVERTED_PART, 'failed')
            // Held while its credit's consumption is unresolved: watched like any purchase that may have gone.
            move(op, 'pending', { txHash: result.txHash })
            return { kind: 'pending' }
          }
          const notIt = outcome === 'other' || outcome === 'foreign'
          if (notIt) markNotTheSale(op, result.txHash)
          move(op, 'pending', { txHash: notIt ? null : result.txHash })
          return { kind: 'pending' }
        }
        move(op, 'pending', { txHash: result.txHash })
        return { kind: 'pending' }
      }
      case 'failed': {
        // The balance fell short between the quote and the authorization: Insufficient Funds after all.
        if (result.topUp) return refused(result.failure.message, 'your Credits balance didn’t cover the rest of it.', null, creditsFloor(result.topUp.balanceCents as UsdCents))
        // The wallet's own transaction found the wallet on another network. Only a self-custody wallet holding
        // the fee money is offered the switch (a managed one's balance isn't even read).
        const required = result.failure.switchTo
        if (required != null) {
          const feeFree = result.failure.feeFreeUnavailable === true
          const funded = quote.kind === 'web3' && (await feeMoney(required, quote.buyer))
          if (funded) {
            return refused(feeFree ? switchAfterFeeFree(required, result.failure.feeFreeNote) : switchDirect(required), `the rest of it needs your wallet on ${chainLabel(required)} to pay the network fee.`, 'failed', undefined, required)
          }
          const note = result.failure.feeFreeNote
          return refused(feeFree ? (note != null ? `${note} Nothing was bought.` : FEE_FREE_UNAVAILABLE) : NOT_SENT_LATER, NEVER_WENT, 'failed')
        }
        // A failed group handed nothing off, or its transaction reverted: either way this attempt is over.
        return refused(result.failure.message, result.failure.kind === 'reverted' ? REVERTED_PART : result.failure.message, result.failure.kind !== 'refused' ? 'failed' : null)
      }
      case 'skipped':
        return refused("This purchase couldn't run. Nothing was charged.", 'the rest of it couldn’t run.', 'cancelled')
      case 'authUnknown':
        // Only a group run with an operationId ends so (a cart's part paid by both). Nothing was signed or sent for it, and a
        // credit may have been reserved: the rest doesn't start, and nothing claims the Credits were or weren't held.
        return { ...(refused(AUTH_UNKNOWN, 'whether Credits were reserved for one of its transactions couldn’t be confirmed, so the rest wasn’t sent.', null) as Extract<PartOutcome, { kind: 'failed' }>), authUnknown: true }
    }
  }

  // ---- Requests ---------------------------------------------------------------------------------

  const buy = async (params: unknown): Promise<ShopOperation> => {
    const req = parseBuyRequest(params)
    if (starting || running || slot.open() || deps.otherDialogOpen?.()) throw shopBusy()
    starting = true
    try {
      const who = signedIn()
      if (who) {
        await restore(who.buyer)
        // An item while a purchase of it is unsettled, here or in another tab: that purchase, never a
        // second one. This page follows its own; another tab's follows itself.
        const unsettled = [...operations.values()].find(
          (o) => o.buyer === who.buyer && (o.state === 'processing' || o.state === 'pending') && o.items.some((l) => req.items.some((r) => sameItem(l, r)))
        )
        if (unsettled) {
          unsettled.input = req.input
          showPending(unsettled)
          if (!unsettled.foreign) void reconcile(unsettled)
          return told(unsettled)
        }
      }
      const op = await create(req, who?.buyer ?? null)
      // Its first step (sign in, loading, or why it can't) shows before this returns.
      void review(op, req)
      return snapshot(op)
    } finally {
      starting = false
    }
  }

  const capabilities = (): ShopCapabilities => {
    const login = deps.login()
    if (!login || loginExpired(login)) return { v: SHOP_PROTOCOL, buyer: null, wallet: null, credits: false, reason: 'signedOut', codedErrors: true }
    const buyer = rootAddress(login.identity).toLowerCase()
    if (login.guest) return { v: SHOP_PROTOCOL, buyer, wallet: null, credits: false, reason: 'guest', codedErrors: true }
    const wallet = deps.wallet?.kind(buyer) ?? null
    const canPay = wallet != null && deps.wallet?.provider(buyer) != null && !!login.identity.ephemeralIdentity.privateKey
    const marketplace = canPay && wallet === 'web3' && deps.wallet?.marketplace?.(buyer) === true
    const namesMode = canPay ? nameSession()?.mode : undefined
    // What the HUD shows of MANA (the MANA equivalent of a price) follows the same rule as the purchase (./manaGate): a web3
    // wallet always, a managed account while the header's MANA is above zero (`manaWhenHeld`).
    const mana = canPay && seesMana({ flag: svc.manaInWorld(), wallet })
    const manaWhenHeld = canPay && wallet === 'managed' && mayHoldMana({ flag: svc.manaInWorld(), wallet, relayed: relayed() })
    return {
      v: SHOP_PROTOCOL,
      buyer,
      wallet,
      credits: canPay,
      marketplace,
      ...(namesMode ? { namesMode } : {}),
      ...(mana ? { mana: true } : {}),
      ...(manaWhenHeld ? { manaWhenHeld: true } : {}),
      ...(canPay ? {} : { reason: 'noWallet' as const }),
      codedErrors: true,
      // A cart's parts are delivered with their receipts, and their acknowledgements taken, whatever the rollout says now: one
      // bought while it was on still owes the cart an answer.
      cartReceipts: true,
      // A cart is bought only at the stamp of the cart its lines were read from.
      cartStamp: true
    }
  }

  /** The flags file, read once for this page's capabilities (each purchase reads it again as it opens). */
  let flagsRead: Promise<void> | null = null
  const readFlagsOnce = (): Promise<void> =>
    (flagsRead ??= svc.primeFlags().catch(() => {
      flagsRead = null
    }))

  const balance = async (params: unknown): Promise<ShopBalance | ShopManaBalance | null> => {
    const who = signedIn()
    if (!who) return null
    const ask = balanceManaAsk(params)
    if (ask === 'header') return headerMana(who.buyer)
    // `mana: false` (the Credits counter, the lobby, the header's Credits): the Credits alone, never waiting on the chain.
    // No params, a HUD from before them: the Polygon MANA too where MANA pays here, as it was then (the flags file read
    // first, as capabilities does); a MANA read that fails or is late shows none.
    if (ask === 'legacy') await readFlagsOnce()
    const [credits, mana] = await Promise.all([
      readShellBalance(deps.login, { client: svc.client, balance: svc.balance }),
      ask === 'legacy' && capabilities().mana ? manaFlow.readManaInTime(who.buyer) : null
    ])
    return credits != null && mana != null ? { ...credits, mana: mana.toString() } : credits
  }

  /**
   * The Shop header's MANA (ShopBalanceParams' `mana: true`): a self-custody wallet's buyer is told the MANA they hold, on
   * the chain the Shop settles on and on Ethereum (a NAME's currency), read from the chain whether or not MANA pays here
   * yet (capabilities' `mana`, behind its flag) or this page may send a NAME's registration; a managed account the MANA it
   * holds on the chain the Shop settles on (the only one it pays on, without gas), which decides whether it is shown MANA
   * (capabilities' `manaWhenHeld`), so only while it may be (`mayHoldMana`: the flag and the relay on). The header shows a
   * balance only while it holds some. No Credits read: the header reads them apart, so neither waits on nor fails with
   * the other. A read that fails or is late shows none.
   */
  const headerMana = async (buyer: string): Promise<ShopManaBalance> => {
    const kind = deps.wallet?.kind(buyer)
    const web3 = kind === 'web3'
    const managed = kind === 'managed' && mayHoldMana({ flag: svc.manaInWorld(), wallet: kind, relayed: relayed() })
    const [mana, ethereumMana] = await Promise.all([
      web3 || managed ? manaFlow.readManaInTime(buyer) : null,
      web3 ? manaFlow.readManaInTime(buyer, ethereumChainId()) : null
    ])
    return { v: SHOP_PROTOCOL, ...(mana != null ? { mana: mana.toString() } : {}), ...(ethereumMana != null ? { ethereumMana: ethereumMana.toString() } : {}) }
  }

  /** One operation by id; with no id, the signed-in buyer's, newest first. */
  const status = async (params: unknown): Promise<ShopOperation | ShopOperation[] | null> => {
    const who = signedIn()
    if (who) await restore(who.buyer)
    // Legacy status is best-effort. Only nameStatus attests that the durable journal was read.
    let live: ReturnType<typeof nameSnapshot>[] = []
    if (who) {
      try { live = liveNames.peek(who.buyer).map(op => nameSnapshot(op)) } catch { /* Item status remains available. */ }
    }
    const after = signedIn()
    if (who && (!after || loginKey(after.login) !== loginKey(who.login))) throw new Error('Your sign-in changed.')
    const empty = params == null || (typeof params === 'object' && Object.keys(params as object).length === 0)
    if (empty) {
      if (!who) return []
      // Newest first, the NAMEs' among the items'; the later of two made in the same millisecond first too
      // (the sort is stable).
      const mine = [...operations.values()].filter((o) => o.buyer === who.buyer).map((o) => ({ ...told(o), createdAt: o.createdAt }))
      // Bought parts whose operation's record is gone, by their kept receipts.
      for (const kept of ledger.receipts(who.buyer)) {
        if (operations.has(kept.operation)) continue
        const said = receiptOnly(who.buyer, kept)
        if (said) mine.push({ ...said, createdAt: kept.boughtAt })
      }
      return [...mine, ...names.list(who.buyer), ...live]
        .reverse()
        .sort((a, b) => b.createdAt - a.createdAt)
        .map(({ createdAt: _c, ...op }) => op)
    }
    const id = parseOperationRef(params)
    const op = operations.get(id)
    // Only the signed-in buyer's own.
    if (!who) return null
    if (op && op.buyer === who.buyer) return told(op)
    const kept = ledger.receipt(who.buyer, id)
    return (kept ? receiptOnly(who.buyer, kept) : null) ?? names.get(id, who.buyer) ?? live.find(row => row.operation === id) ?? null
  }

  /**
   * shop.cartApplied (`applied`: the HUD took the part out of the cart on its durable marker) and shop.cartResolved
   * (`manual`: the buyer settled it from the cart by hand): kept for the signed-in buyer's own part of a cart paid by both,
   * once it was bought, and said again to the app with its receipt `acked`. Anything else is ignored. Idempotent: an
   * `applied` is never turned back into a `manual`.
   */
  const cartAck = async (params: unknown, ack: 'applied' | 'manual'): Promise<ShopItemOperation | null> => {
    const id = parseCartAck(params)
    const who = signedIn()
    if (!who) return null
    await restore(who.buyer)
    const op = operations.get(id)
    const kept = ledger.receipt(who.buyer, id)
    // Only a bought part with a receipt still said (its plan there, not retired, its word readable): a late answer for a plan let
    // go of writes nothing.
    if (!kept || !ledger.deliverable(who.buyer, id, kept.planId)) return null
    if (!ledger.saveCartAck(who.buyer, id, ack, kept.planId)) {
      // Let go of meanwhile (another tab retired its plan): nothing is kept, and nothing said.
      if (!ledger.deliverable(who.buyer, id, kept.planId)) return null
      throw new Error('This browser could not keep the cart’s answer for the purchase.')
    }
    const said = op && op.buyer === who.buyer ? told(op) : receiptOnly(who.buyer, kept)
    if (!said) return null
    deps.post({ type: SHOP_EVENT, ...said })
    // Answered: a plan now over may be retired.
    void retirePlans(who.buyer)
    return said
  }

  return {
    async request(method, params) {
      switch (method) {
        case SHOP_METHODS.capabilities: {
          const who = signedIn()
          if (who) await restore(who.buyer)
          // The MANA rule reads the flags file: it is read before the answer, once for the page.
          await readFlagsOnce()
          const caps = capabilities()
          const live = await liveNames.eligible()
          if (signedIn()?.buyer !== who?.buyer) return capabilities()
          if (live) caps.nameEthereumMana = true
          return caps
        }
        case SHOP_METHODS.nameStatus:
          return liveStatus()
        case SHOP_METHODS.balance:
          return balance(params)
        case SHOP_METHODS.buy:
          return buy(params)
        case SHOP_METHODS.buyName:
          return names.buy(params)
        case SHOP_METHODS.status:
          return status(params)
        case SHOP_METHODS.cartApplied:
          return cartAck(params, 'applied')
        case SHOP_METHODS.cartResolved:
          return cartAck(params, 'manual')
        default:
          throw new Error(`unknown request ${method}`)
      }
    },
    // A purchase still starting (before its dialog shows) counts: Donate must not open over it.
    dialogOpen: () => starting || running || slot.holder() != null
  }
}
