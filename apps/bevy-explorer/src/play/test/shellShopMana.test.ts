// The shell purchase paid in Polygon MANA (behind `shop-mana-in-world`) on the web Shop's real rails: the executor's
// runManaGroup, its relayed and direct paths, the MANA guard, and the attempt kept at each checkpoint
// (shell/shop/manaPurchase). The Shop server, the chain, the relay and the wallet are the checkout's fakes.
import { afterEach, describe, expect, it, vi } from 'vitest'
import { decodeFunctionData, keccak256, maxUint256, parseAbi, type Hex } from 'viem'
import { batchAuthorization, createFakeChain, createFakeLocks, createFakeRelay, createFakeShop, createFakeWallet, creatorTrade } from '@dcl/one-ui/apps/shop/checkout/fakes'
import { CREDITS_MANAGER_ABI, OFFCHAIN_META_TX_ABI } from '@shop/checkout/chain/abi'
import { claimSplitHold, readSplitHold, readSplitHoldRecord, settleSplitHold, splitHoldKey, splitHoldLine, writeSplitHold } from '@dcl/one-ui/apps/shop/checkout/purchase/splitHold'
import { ASSET_TYPE, buildStoreUseCreditsArgs, encodeStoreBuy, encodeUseCredits, type UseCreditsArgs } from '@dcl/one-ui/apps/shop/checkout/purchase/encoding'
import { encodeExecuteMetaTransaction, GaslessUnavailableError, SignatureDeclinedError } from '@dcl/one-ui/apps/shop/checkout/chain/metatx'
import { TxPendingError } from '@dcl/one-ui/apps/shop/checkout/chain/wallet'
import { authorizeFailure } from '../shell/shop/manaFlow'
import { manaFingerprint } from '../shell/shop/manaPurchase'
import { createLedger } from '../shell/shop/ledger'
import { sharedClaims } from './tabLocks'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import type { UsdCents } from '@shop/model/money'
import type { UsdBalance } from '@shop/credits/credits'
import type { PurchaseOffer } from '@shop/model/purchase'
import type { Session } from '@shop/model/settlement'
import { BOOK, ITEM, serverOffer, storeMint, storePrice } from '@shop/payment/fixtures'
import { itemAsset } from '@shop/model/asset'
import { exactGrantLock, getManaSpendingAuthorization } from '@dcl/one-ui/apps/shop/checkout/lib/authorizations'
import { CHAIN } from '@shop/model/chain'
import type { StoredLogin } from '@explorer-core/features/auth/sso'
import { cartStampFor } from './cartRecordFixture'
import { SHOP_PROTOCOL, type ShopOperationEvent } from '@dcl/one-ui/apps/shop/shopProtocol'
import { createShellShop, RETRY_AFTER_MS, splitQuoteFor, splitRefusedNotice, type ShellPurchaseHandlers, type ShellPurchaseView, type ShellShopServices } from '../shell/shop/purchase'
import type { ManaEvidence, ManaExecution } from '../shell/shop/manaEvidence'

const BUYER = BOOK.buyer.toLowerCase()
const CONTRACT = BOOK.collection.toLowerCase()
const MANA = BOOK.mana.toLowerCase()
const STORE = BOOK.store.contract.toLowerCase()
const PRICE = '2300000000000000000'
const WEI = 10n ** 18n
const EXECUTE_ABI = parseAbi(['function executeMetaTransaction(address userAddress, bytes functionSignature, bytes32 sigR, bytes32 sigS, uint8 sigV) payable returns (bytes)'])

const LOGIN: StoredLogin = {
  address: BUYER,
  identity: {
    ephemeralIdentity: { address: '0x' + '1'.repeat(40), publicKey: '0x04', privateKey: '0x' + 'ab'.repeat(32) },
    expiration: new Date(Date.now() + 3_600_000).toISOString(),
    authChain: [{ type: 'SIGNER', payload: BUYER, signature: '' }]
  }
}

const LISTING = {
  id: 'listing',
  name: 'Golden Armour',
  creator: BOOK.creator,
  contractAddress: CONTRACT,
  itemId: String(ITEM),
  chainId: 137,
  rarity: 'epic',
  category: 'wearable',
  wearableCategory: 'upper_body',
  available: 10
} as unknown as CatalogItem

/** An item only MANA can buy: its offer names no Credits venue. */
const manaOnly = (session: Session): PurchaseOffer =>
  serverOffer(
    { asset: itemAsset(CHAIN.POLYGON, BOOK.collection, ITEM), kind: 'wearable', sale: 'primaryMint', price: { manaWei: storePrice('wearable') }, venues: { mana: BOOK.store }, call: { kind: 'storeBuy' }, available: 10 },
    session
  )

/** The creator's listing of the item on the marketplace, priced in MANA itself (not USD-pegged). */
const manaListingOffer = (session: Session): PurchaseOffer =>
  serverOffer(
    { asset: itemAsset(CHAIN.POLYGON, BOOK.collection, ITEM), kind: 'wearable', sale: 'primaryMint', price: { manaWei: storePrice('wearable') }, venues: { mana: BOOK.marketplace }, call: { kind: 'accept' }, available: 10 },
    session
  )
const manaTrade = () => creatorTrade({ received: [{ assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: PRICE, extra: '0x', beneficiary: BOOK.creator }] })

/** A Storage in memory; `refuse` makes chosen writes throw, as a full or blocked storage does. */
function memoryStorage(refuse: (key: string, value: string) => boolean = () => false): Storage {
  const map = new Map<string, string>()
  return {
    get length() {
      return map.size
    },
    clear: () => map.clear(),
    getItem: (k) => map.get(k) ?? null,
    key: (i) => [...map.keys()][i] ?? null,
    removeItem: (k) => void map.delete(k),
    setItem: (k, v) => {
      if (refuse(k, v)) throw new DOMException('full', 'QuotaExceededError')
      map.set(k, v)
    }
  }
}

afterEach(() => {
  vi.unstubAllEnvs()
})

type World = ReturnType<typeof world>

/** The fakes a purchase runs against, shared by the pages (shells) made over them, as a reload shares them. */
function world(opts: { gasless?: boolean; allowance?: bigint; walletChain?: number; advancing?: boolean } = {}) {
  vi.stubEnv('VITE_SHOP_CHAIN_ID', '137')
  const chain = createFakeChain()
  if (opts.allowance != null) chain.allowances.set(`137:${BUYER}:${STORE}`, opts.allowance)
  // What the relay put on chain: each hash's target and signed input, as the chain would answer for it.
  const txs = new Map<string, { to: string; input: Hex; from?: string }>()
  const relay = createFakeRelay({
    chain,
    confirm: 'success',
    onRelay: (hash, body) => {
      const [to, input] = (body as { transactionData: { params: [string, Hex] } }).transactionData.params
      // `foreignHash`: the relay answers the hash of some other transaction than the one it was given.
      // `rewrite`: what mined at the hash is another call than the one signed.
      txs.set(hash.toLowerCase(), { to, input: onChain.foreignHash ? ('0xdeadbeef' as Hex) : onChain.rewrite ? onChain.rewrite(input) : input })
      // `advancing`: it lands just past the latest finalized block read (its sale's checkpoint).
      if (opts.advancing) onChain.blocks.set(hash.toLowerCase(), onChain.head + 1n)
    }
  })
  /**
   * The chain as the evidence reads it: the nonce the fake chain holds now, the executions a log read returns, the
   * relay's transactions. As at a verified venue, each execution moved its signer's nonce once, so the nonce at a block
   * is today's less the executions after it (`unlogged` ones too: on chain, but left out of every log read).
   */
  const onChain = {
    executions: [] as ManaExecution[],
    unlogged: [] as ManaExecution[],
    fail: false,
    /** The finalized block the first read answers: the pre-dispatch checkpoint. */
    checkpoint: 1000n,
    /** The finalized block every later read answers. */
    finalized: 1100n,
    /** Where the relay's transactions land: past the checkpoint, and final. */
    receiptBlock: 1050n,
    foreignHash: false,
    /** The finalized block's time (unix seconds). */
    chainTime: 0,
    rewrite: null as ((input: Hex) => Hex) | null,
    /** Holds every finalized-block read after the first (the pre-dispatch checkpoint) until released. */
    hold: null as Promise<void> | null,
    finalizedReads: 0,
    /** Holds the next finalized-block read only, until released. */
    holdNext: null as Promise<void> | null,
    /**
     * `advancing` (several sales, each with its own checkpoint): every finalized-block read is past the one before
     * (`head`), unless `frozen` (finality lagging), and each relayed transaction lands at its own block (`blocks`).
     */
    head: 1000n,
    frozen: false,
    blocks: new Map<string, bigint>()
  }
  const evidence: ManaEvidence = {
    finalized: async () => {
      onChain.finalizedReads++
      const next = onChain.holdNext
      onChain.holdNext = null
      if (next) await next
      if (onChain.hold && onChain.finalizedReads > 1) await onChain.hold
      if (opts.advancing) {
        if (!onChain.frozen) onChain.head += 100n
        return onChain.head
      }
      return onChain.finalizedReads === 1 ? onChain.checkpoint : onChain.finalized
    },
    nonceAt: async (_c, venue, user, block) => {
      const now = chain.nonces.get(`${venue.address.toLowerCase()}:${user.toLowerCase()}`) ?? 0n
      const after = [...onChain.executions, ...onChain.unlogged].filter((e) => e.user === user.toLowerCase() && e.blockNumber > block)
      return now - BigInt(after.length)
    },
    // As eth_getLogs answers: only what lies in the range asked for.
    executions: async (_c, _venue, from, to) => {
      if (onChain.fail) throw new Error('range too large')
      return onChain.executions.filter((e) => e.blockNumber >= from && e.blockNumber <= to)
    },
    transaction: async (_c, hash) => txs.get(hash.toLowerCase()) ?? null,
    // The finalized block's time (unix seconds): `chainTime`, the epoch unless a test moves it.
    finalizedTime: async () => onChain.chainTime,
    receipt: async (_c, hash) => {
      const status = chain.receipts.get(hash.toLowerCase())
      return status ? { transactionHash: hash as Hex, status, blockNumber: onChain.blocks.get(hash.toLowerCase()) ?? onChain.receiptBlock } : null
    }
  }
  const clock = { now: 1_000_000 }
  const shop = createFakeShop({})
  const wallet = createFakeWallet({
    ...(opts.walletChain != null ? { chainId: opts.walletChain } : {}),
    account: BUYER,
    onSend: (tx) => {
      const hash = `0x${'e'.repeat(62)}${(wallet.sent.length + 16).toString(16)}` as Hex
      chain.receipts.set(hash, 'success')
      if (tx.to.toLowerCase() === MANA) chain.allowances.set(`137:${BUYER}:${STORE}`, maxUint256)
      return hash
    }
  })
  return { chain, relay, shop, wallet, storage: memoryStorage(), gasless: opts.gasless ?? true, txs, onChain, evidence, clock }
}

function page(
  w: World,
  opts: {
    kind?: 'managed' | 'web3'
    flag?: boolean
    manaBalance?: bigint | 'fail'
    /** Ethereum's MANA read on its own (else as `manaBalance`). */
    ethereumMana?: bigint | 'fail'
    creditsCents?: number
    offer?: (session: Session) => PurchaseOffer
    priceWei?: () => string
    trade?: () => ReturnType<typeof creatorTrade> | null
    storage?: Storage
    services?: Partial<ShellShopServices>
    creditsBalance?: () => Promise<UsdBalance>
    /** Another live tab holds every operation's lock. */
    foreign?: boolean
    /** The page's own flag reading (a host's `__SHOP_FLAGS__`, else the flags file), not a stub. */
    liveFlag?: boolean
    /** `dapps-shop-credits-mana-split` (off unless said). */
    split?: boolean
    /** Who is signed in now (LOGIN by default). */
    login?: () => StoredLogin | null
    /** Web Locks freed a moment after their release, as a real browser frees them (not at once). */
    lateLocks?: boolean
  } = {}
) {
  const shown: { view: ShellPurchaseView; handlers: ShellPurchaseHandlers }[] = []
  const events: ShopOperationEvent[] = []
  const analytics = vi.fn()
  const locks = createFakeLocks(opts.lateLocks ? { freesAfterMs: 20 } : {})
  const manaReads: number[] = []
  let clock = 0
  const cents = opts.creditsCents ?? 7000
  const shell = createShellShop({
    login: opts.login ?? (() => LOGIN),
    wallet: { kind: () => opts.kind ?? 'web3', provider: () => w.wallet },
    ui: { show: (view, handlers) => void shown.push({ view, handlers }), hide: () => {} },
    post: (e) => void events.push(e),
    analytics,
    openExternal: vi.fn(),
    signIn: vi.fn(),
    services: {
      client: () => w.shop.client,
      fetchItem: async () => LISTING,
      offers: () => async (queries, session) => Object.fromEntries(queries.map((q) => [q.key, (opts.offer ?? storeMint)(session)])),
      balance: opts.creditsBalance ?? (async () => ({ balanceCents: cents as UsdCents, credits: cents / 10, cardPurchases: 'open' as const })),
      resolvers: () => ({ trade: async () => opts.trade?.() ?? null, store: async () => ({ priceWei: opts.priceWei?.() ?? PRICE, available: 10 }) }),
      reader: () => w.chain,
      primeFlags: async () => {},
      claim: async () => (opts.foreign ? null : () => {}),
      creatorName: async () => null,
      creatorFace: async () => null,
      manager: (chainId) => ({ chainId, address: '0x' + 'de'.repeat(20), name: 'Decentraland Credits', version: '1.0.0' }),
      rail: () => ({
        relayerUrl: 'https://node.test/transactions-api/v1',
        fetchImpl: w.relay.fetchImpl,
        gasless: w.gasless,
        wait: { timeoutMs: 30, pollMs: 10, now: () => clock, sleep: async (ms) => void (clock += ms) }
      }),
      storage: () => opts.storage ?? w.storage,
      sleep: () => new Promise(() => {}),
      now: () => w.clock.now,
      manaEvidence: () => w.evidence,
      ...(opts.liveFlag ? {} : { manaInWorld: () => opts.flag ?? true }),
      creditsManaSplit: () => opts.split ?? false,
      locks: () => locks,
      manaBalance: async (_buyer, chainId) => {
        manaReads.push(chainId)
        const held = chainId === CHAIN.ETHEREUM && opts.ethereumMana !== undefined ? opts.ethereumMana : opts.manaBalance
        if (held === 'fail') throw new Error('rpc down')
        return held ?? 40n * WEI
      },
      ...opts.services
    }
  })
  const until = async (step: ShellPurchaseView['step']) => {
    await vi.waitFor(() => expect(shown.at(-1)?.view.step).toBe(step), { timeout: 3000 })
    return shown.at(-1)!
  }
  const open = (cart = false) => {
    const lines = [{ contract: CONTRACT, itemId: String(ITEM), quantity: 1 }]
    return shell.request('shop.buy', { v: SHOP_PROTOCOL, items: lines, method: 'credits', ...(cart ? { cart: true, receipts: true, cartStamp: cartStampFor(opts.storage ?? w.storage, BUYER, lines) } : {}) })
  }
  /** BUY with MANA picked on Choose your payment method. */
  const payMana = async () => {
    await open()
    ;(await until('method')).handlers.onPay?.('mana')
  }
  return { shell, shown, events, analytics, manaReads, until, open, payMana, locks }
}

const relayedTo = (w: World) => w.relay.posts.map((p) => String((p as { transactionData: { params: unknown[] } }).transactionData.params[0]).toLowerCase())
const signatures = (w: World) => w.wallet.requests.filter((q) => q.method === 'eth_signTypedData_v4')
/** The typed data's nonce of each sale signature the wallet was asked for. */
const signedNonces = (w: World) =>
  signatures(w)
    .map((q) => JSON.parse(String(q.params?.[1])) as { domain: { verifyingContract: string }; message: { nonce: string } })
    .filter((t) => t.domain.verifyingContract.toLowerCase() === STORE)
    .map((t) => t.message.nonce)

describe('the in-world purchase with MANA', () => {
  describe('when it is offered', () => {
    it('omits credit sufficiency when checkout could not read the wallet balance', async () => {
      const p = page(world(), { creditsBalance: async () => { throw new Error('balance unavailable') } })
      await p.open(true)
      await p.until('method')
      expect(p.analytics.mock.calls).toEqual([
        [BUYER, 'Shop Started Checkout', { checkout_source: 'cart', cart_size: 1 }]
      ])
    })

    it('leaves the dialog as it was with the flag off: no MANA read, Buy Item', async () => {
      const w = world()
      const p = page(w, { flag: false })
      await p.open()
      await p.until('confirm')
      expect(p.manaReads).toEqual([])
      expect(p.shown.some((s) => s.view.step === 'method')).toBe(false)
    })

    it('reads the flag as a page does: off by default, on when the host declares it', async () => {
      const w = world()
      const off = page(w, { liveFlag: true })
      await off.open()
      await off.until('confirm')
      expect(off.manaReads).toEqual([])
      ;(window as Window & { __SHOP_FLAGS__?: Record<string, boolean> }).__SHOP_FLAGS__ = { manaInWorld: true }
      try {
        const on = page(world(), { liveFlag: true })
        await on.open()
        await on.until('method')
      } finally {
        delete (window as Window & { __SHOP_FLAGS__?: unknown }).__SHOP_FLAGS__
      }
    })

    it('tells the HUD to show MANA by the same rule: a self-custody wallet with the flag on', async () => {
      const caps = async (opts: Parameters<typeof page>[1]) => (await page(world(), opts).shell.request('shop.capabilities', undefined)) as { mana?: boolean }
      expect(await caps({})).toMatchObject({ mana: true })
      expect(await caps({})).not.toHaveProperty('manaWhenHeld')
      // An in-app wallet is shown MANA while the header's MANA is above zero: `manaWhenHeld`, never `mana`.
      expect(await caps({ kind: 'managed' })).not.toHaveProperty('mana')
      expect(await caps({ kind: 'managed' })).toMatchObject({ manaWhenHeld: true })
      expect(await caps({ kind: 'managed', flag: false })).not.toHaveProperty('manaWhenHeld')
      // nor with the relay off: it pays MANA only through the relay, so the HUD shows it none
      const off = page(world({ gasless: false }), { kind: 'managed' })
      expect(await off.shell.request('shop.capabilities', undefined)).not.toHaveProperty('manaWhenHeld')
      expect(await caps({ flag: false })).not.toHaveProperty('mana')
    })

    it('names the MANA held to the header for a self-custody wallet, the flag off too, or an in-app one that may be shown MANA, and none when it can’t be read', async () => {
      const balance = async (opts: Parameters<typeof page>[1]) => (await page(world(), opts).shell.request('shop.balance', { mana: true })) as { mana?: string }
      expect(await balance({})).toMatchObject({ mana: (40n * WEI).toString() })
      expect(await balance({ manaBalance: 0n })).toMatchObject({ mana: '0' })
      // An in-app wallet's too: what it holds decides whether it is shown MANA (capabilities' `manaWhenHeld`).
      expect(await balance({ kind: 'managed' })).toMatchObject({ mana: (40n * WEI).toString() })
      expect(await balance({ kind: 'managed', manaBalance: 0n })).toMatchObject({ mana: '0' })
      // The header shows a balance a self-custody wallet holds whether or not MANA pays here yet: the flag is the purchase's.
      expect(await balance({ flag: false })).toMatchObject({ mana: (40n * WEI).toString() })
      // An in-app wallet's is read only while it may be shown MANA: the flag on and the relay on.
      const managedOff = page(world(), { kind: 'managed', flag: false })
      expect(await managedOff.shell.request('shop.balance', { mana: true })).toEqual({ v: 1 })
      expect(managedOff.manaReads).toEqual([])
      const unrelayed = page(world({ gasless: false }), { kind: 'managed' })
      expect(await unrelayed.shell.request('shop.balance', { mana: true })).toEqual({ v: 1 })
      expect(unrelayed.manaReads).toEqual([])
      // A read that fails names none.
      expect(await balance({ manaBalance: 'fail' })).toEqual({ v: 1 })
    })

    it('names the MANA held on Ethereum too, for a self-custody wallet, whether or not it may register a NAME', async () => {
      const read = async (opts: Parameters<typeof page>[1] = {}) => {
        const p = page(world(), opts)
        const answer = (await p.shell.request('shop.balance', { mana: true })) as { mana?: string; ethereumMana?: string }
        return { answer, chains: p.manaReads }
      }
      // The page's wallet adapter as /play installs it: kind and provider, no NAME sender.
      const named = await read()
      expect(named.answer).toMatchObject({ mana: (40n * WEI).toString(), ethereumMana: (40n * WEI).toString() })
      expect(named.chains).toContain(CHAIN.ETHEREUM)
      // An in-app wallet: its MANA on the chain it pays on without gas, never Ethereum's; and none when it can't be read in time.
      const managed = await read({ kind: 'managed' })
      expect(managed.answer).toEqual({ v: 1, mana: (40n * WEI).toString() })
      expect(managed.chains).not.toContain(CHAIN.ETHEREUM)
      const unread = await read({ manaBalance: 'fail' })
      expect(unread.answer).toEqual({ v: 1 })
    })

    it('names the Polygon MANA to the header when only the Ethereum read fails', async () => {
      const p = page(world(), { ethereumMana: 'fail' })
      expect(await p.shell.request('shop.balance', { mana: true })).toEqual({ v: 1, mana: (40n * WEI).toString() })
      expect(p.manaReads).toContain(CHAIN.ETHEREUM)
    })

    it('reads the Credits once for a header refresh, and the MANA apart: neither waits on nor fails with the other', async () => {
      const credits = vi.fn(async (): Promise<UsdBalance> => ({ balanceCents: 7000 as UsdCents, credits: 700, cardPurchases: 'open' }))
      const p = page(world(), { creditsBalance: credits })
      // The header asks for each on its own.
      expect(await p.shell.request('shop.balance', { mana: false })).toEqual({ v: 1, credits: 700 })
      expect(await p.shell.request('shop.balance', { mana: true })).toEqual({ v: 1, mana: (40n * WEI).toString(), ethereumMana: (40n * WEI).toString() })
      expect(credits).toHaveBeenCalledTimes(1)
      // The Credits service down: the MANA is named all the same, and the Credits read fails on its own.
      const down = page(world(), { creditsBalance: async () => Promise.reject(new Error('credits down')) })
      expect(await down.shell.request('shop.balance', { mana: true })).toEqual({ v: 1, mana: (40n * WEI).toString(), ethereumMana: (40n * WEI).toString() })
      await expect(down.shell.request('shop.balance', { mana: false })).rejects.toThrow()
    })

    it('reads no MANA for the Credits alone: the Credits counter never waits on the chain', async () => {
      const p = page(world(), {})
      expect(await p.shell.request('shop.balance', { mana: false })).toEqual({ v: 1, credits: expect.any(Number) })
      expect(p.manaReads).toEqual([])
    })

    it('answers a Shop header from before the balance params as it was: capabilities with MANA, then the Polygon MANA held', async () => {
      for (const params of [undefined, {}]) {
        const p = page(world(), {})
        expect(await p.shell.request('shop.capabilities', undefined)).toMatchObject({ mana: true })
        const answer = await p.shell.request('shop.balance', params)
        expect(answer).toMatchObject({ credits: expect.any(Number), mana: (40n * WEI).toString() })
        expect(answer).not.toHaveProperty('ethereumMana')
        expect(p.manaReads).not.toContain(CHAIN.ETHEREUM)
      }
    })

    it('reads no MANA for a header from before the balance params where MANA doesn’t pay here, as it was', async () => {
      for (const opts of [{ flag: false }, { kind: 'managed' as const }]) {
        const p = page(world(), opts)
        expect(await p.shell.request('shop.capabilities', undefined)).not.toHaveProperty('mana')
        expect(await p.shell.request('shop.balance', undefined)).toEqual({ v: 1, credits: expect.any(Number) })
        expect(p.manaReads).toEqual([])
      }
    })

    it('reads both chains for the header’s MANA with the flag off, while MANA still doesn’t pay here', async () => {
      const p = page(world(), { flag: false })
      expect(await p.shell.request('shop.balance', { mana: true })).toEqual({ v: 1, mana: (40n * WEI).toString(), ethereumMana: (40n * WEI).toString() })
      expect(p.manaReads).toContain(CHAIN.ETHEREUM)
      expect(await p.shell.request('shop.capabilities', undefined)).not.toHaveProperty('mana')
    })

    it('is offered to an in-app wallet only while it holds MANA, read first, and not with the flag off', async () => {
      const none = page(world(), { kind: 'managed', manaBalance: 0n })
      await none.open()
      await none.until('confirm')
      expect(none.manaReads).toEqual([137])
      const holds = page(world(), { kind: 'managed' })
      await holds.open()
      const { view } = await holds.until('method')
      expect(view).toMatchObject({ mana: { price: BigInt(PRICE), pays: true } })
      const off = page(world(), { kind: 'managed', flag: false })
      await off.open()
      await off.until('confirm')
      expect(off.manaReads).toEqual([])
    })

    it('is offered to an in-app wallet holding MANA for a Polygon resale, which only MANA pays, as on the web', async () => {
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${BOOK.marketplace.contract.toLowerCase()}`, maxUint256)
      const listing = manaTrade()
      // a resale on the Polygon marketplace: MANA only, which the in-app signer pays through the relay
      const resale = (session: Session): PurchaseOffer =>
        serverOffer({ asset: itemAsset(CHAIN.POLYGON, BOOK.collection, ITEM), kind: 'wearable', sale: 'secondary', price: { manaWei: storePrice('wearable') }, venues: { mana: BOOK.marketplace }, call: { kind: 'accept' }, available: 1 }, session)
      const p = page(w, { kind: 'managed', offer: resale, trade: () => listing })
      await p.open()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ mana: { price: BigInt(PRICE), pays: true } })
    })

    it('is offered for a cart, as for one item', async () => {
      const w = world()
      const p = page(w)
      await p.open(true)
      const { view } = await p.until('method')
      expect(view).toMatchObject({ mana: { price: BigInt(PRICE), pays: true } })
    })

    it('leaves MANA out when the buyer’s MANA can’t be read', async () => {
      const w = world()
      const p = page(w, { manaBalance: 'fail' })
      await p.open()
      await p.until('confirm')
      expect(p.manaReads).toEqual([137])
    })

    it('leaves MANA out for a buyer holding none while the Credits pay, as the web Shop does', async () => {
      const w = world()
      const p = page(w, { manaBalance: 0n })
      await p.open()
      await p.until('confirm')
    })

    it('offers both ways with their balances, the sale’s MANA price as quoted', async () => {
      const w = world()
      const p = page(w)
      await p.open()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ step: 'method', credits: { price: 12, balance: 700, pays: true }, mana: { price: BigInt(PRICE), balance: 40n * WEI, pays: true } })
    })

    it('shows Insufficient Funds with both ways off when neither the Credits nor the MANA the buyer holds pay', async () => {
      const w = world()
      const p = page(w, { manaBalance: WEI, creditsCents: 50 })
      await p.open()
      const { view } = await p.until('insufficient')
      expect(view).toMatchObject({ step: 'insufficient', balance: 5, need: 7, mana: { price: BigInt(PRICE), balance: WEI } })
    })

    it('shows MANA the buyer holds that can’t pay, beside Credits that do', async () => {
      const w = world()
      const p = page(w, { manaBalance: WEI })
      await p.open()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ credits: { pays: true }, mana: { pays: false, balance: WEI } })
    })

    it('lets a buyer whose Credits can’t buy it buy with MANA', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w, { offer: manaOnly })
      await p.open()
      const { view, handlers } = await p.until('method')
      expect(view).toMatchObject({ credits: { price: null, pays: false }, mana: { pays: true } })
      handlers.onPay?.('mana')
      await p.until('success')
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' })
    })

    it('lets MANA pay when the Credits balance can’t be read, the Credits row unpickable with its balance unknown', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w, { creditsBalance: async () => Promise.reject(new Error('credits down')) })
      await p.open()
      const { view, handlers } = await p.until('method')
      expect(view).toMatchObject({ credits: { balance: null, pays: false }, mana: { pays: true } })
      handlers.onConfirm?.()
      handlers.onPay?.('credits')
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      handlers.onPay?.('mana')
      await p.until('success')
    })

    it('says the terms couldn’t be read when neither the Credits balance reads nor MANA pays', async () => {
      const w = world()
      const p = page(w, { manaBalance: WEI, creditsBalance: async () => Promise.reject(new Error('credits down')) })
      await p.open()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true, message: "We couldn't check this item's price. Try again in a moment." })
    })

    it('doesn’t offer MANA for a listing paid in more than one entry, even when the first is the price', async () => {
      const w = world()
      const two = creatorTrade({
        received: [
          { assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: PRICE, extra: '0x', beneficiary: BOOK.creator },
          { assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: '1', extra: '0x', beneficiary: BOOK.creator }
        ]
      })
      const p = page(w, { offer: manaListingOffer, trade: () => two })
      await p.open()
      await p.until('failed')
      expect(p.shown.some((x) => x.view.step === 'method')).toBe(false)
    })

    it('still buys with Credits when they are picked', async () => {
      const w = world()
      const p = page(w)
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('credits')
      // The Credits path runs as before (it asks the Shop for a credit), and nothing reaches MANA's rails.
      await vi.waitFor(() => expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(true))
      expect(relayedTo(w)).not.toContain(MANA)
    })
  })

  describe('Credits and MANA together (one item)', () => {
    // `dapps-shop-credits-mana-split` on for the page (its own service); off unless a test turns it on.
    let splitOn = false
    afterEach(() => {
      splitOn = false
      // An exact approval's record and a split's shared hold (any tab's, in localStorage) never carry over to the next test.
      for (const key of Object.keys(localStorage)) if (key.startsWith('dcl-shop-exact-grant') || key.startsWith('dcl-shop-buynow-split')) localStorage.removeItem(key)
    })
    const on = () => (splitOn = true)

    it('splits whole credits from the balance and MANA for the rest, rounded up, as the web Shop does', () => {
      // 1,000 cents for 100 MANA; 370 cents held: 37 credits (370 cents) pay, and 630 cents' worth, 63 MANA, the rest.
      const MANA_WEI = 10n ** 18n
      expect(splitQuoteFor(1000 as UsdCents, 375 as UsdCents, (100n * MANA_WEI) as never, 100n * MANA_WEI)).toEqual({ creditsCents: 370, credits: 37, manaWei: 63n * MANA_WEI })
      // A third of a wei is still owed: rounded up, never down.
      expect(splitQuoteFor(300 as UsdCents, 100 as UsdCents, 1000n as never, 10_000n)?.manaWei).toBe(667n)
      // None when the balance holds no whole credit, covers the price, or the MANA can't pay the rest.
      expect(splitQuoteFor(1000 as UsdCents, 9 as UsdCents, (100n * MANA_WEI) as never, 100n * MANA_WEI)).toBeNull()
      expect(splitQuoteFor(1000 as UsdCents, 1000 as UsdCents, (100n * MANA_WEI) as never, 100n * MANA_WEI)).toBeNull()
      expect(splitQuoteFor(1000 as UsdCents, 370 as UsdCents, (100n * MANA_WEI) as never, 63n * MANA_WEI - 1n)).toBeNull()
    })

    it('says the balance changed after a refused split only where the new Credits part did', () => {
      const refused = { creditsCents: 50 as UsdCents, credits: 5, manaWei: 300n as never }
      expect(splitRefusedNotice(refused, { ...refused, creditsCents: 20 as UsdCents, credits: 2, manaWei: 330n as never })).toBe('Your Credits balance changed, so the split was updated.')
      expect(splitRefusedNotice(refused, { ...refused })).toBe('The Credits payment couldn’t be authorized. Please review your payment options.')
      // Only the MANA moved (its price, not the balance): no claim about the balance.
      expect(splitRefusedNotice(refused, { ...refused, manaWei: 310n as never })).toBe('The Credits payment couldn’t be authorized. Please review your payment options.')
      expect(splitRefusedNotice(refused, undefined)).toBe('The Credits payment couldn’t be authorized, so paying with Credits and MANA together is no longer available.')
    })

    it('offers both together when the Credits are short of one item and MANA pays the rest', async () => {
      on()
      const w = world()
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ step: 'method', credits: { price: 12, balance: 5, pays: false }, mana: { pays: true }, split: { credits: 5 } })
      const mana = (view as { split: { mana: bigint } }).split.mana
      expect(mana > 0n && mana < BigInt(PRICE)).toBe(true)
    })

    it('offers them together even where MANA alone can’t pay, and Insufficient Funds where it can’t pay the rest either', async () => {
      on()
      const p = page(world(), { split: splitOn, creditsCents: 50, manaBalance: (3n * WEI) / 2n })
      await p.open()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ credits: { pays: false }, mana: { pays: false }, split: { credits: 5 } })
      const short = page(world(), { split: splitOn, creditsCents: 50, manaBalance: WEI })
      await short.open()
      expect((await short.until('insufficient')).view).not.toHaveProperty('split')
    })

    it('isn’t offered while the rule is off, for a cart, or for an in-app wallet', async () => {
      const off = page(world(), { split: splitOn, creditsCents: 50 })
      await off.open()
      expect((await off.until('method')).view).not.toHaveProperty('split')
      on()
      const cart = page(world(), { split: splitOn, creditsCents: 50 })
      await cart.open(true)
      expect((await cart.until('method')).view).not.toHaveProperty('split')
      // An in-app wallet holding MANA pays it alone, never with Credits; holding none, it is short of Credits.
      const managed = page(world(), { split: splitOn, creditsCents: 50, kind: 'managed' })
      await managed.open()
      const held = (await managed.until('method')).view
      expect(held).toMatchObject({ mana: { pays: true } })
      expect(held).not.toHaveProperty('split')
      const empty = page(world(), { split: splitOn, creditsCents: 50, kind: 'managed', manaBalance: 0n })
      await empty.open()
      await empty.until('insufficient')
    })

    // The book's Polygon CreditsManager: the credit names it, and the rails encode for it alone.
    const MANAGER = '0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5'
    const managed = { manager: (chainId: number) => ({ chainId, address: MANAGER, name: 'Decentraland Credits', version: '1.0.0' }) } as Partial<ShellShopServices>
    /** The node signs exactly the share the split asks for: floor(P * part / quote), P the store's price. */
    /** A watch's wait that moves the page's clock 16 minutes, six times at most; then it waits for good (no endless loop). */
    const boundedSleep = (w: World) => {
      let left = 6
      return () => (left-- > 0 ? Promise.resolve(void (w.clock.now += 16 * 60_000)) : new Promise<void>(() => {}))
    }
    /** `expiresAt` (unix seconds): when the issued credit stops being spendable; by default 15 minutes from now (real time). */
    const splitShop = (w: World, credit: (share: bigint) => bigint = (x) => x, expiresAt?: number) =>
      (w.shop = createFakeShop({
        authorizeCreditBatch: ({ body }) => {
          const [line] = (body as { items: { usdPriceCents: number; creditsCents?: number }[] }).items
          const share = (BigInt(PRICE) * BigInt(line.creditsCents ?? 0)) / BigInt(line.usdPriceCents)
          const value = credit(share).toString()
          const answer = batchAuthorization([line])
          return { ...answer, credit: { ...answer.credit, amount: value, availableAmount: value, ...(expiresAt != null ? { expiresAt } : {}) }, maxCreditedValue: value }
        },
        cancelCreditAuthorizations: ({ body }) => ({ released: (body as { salts: string[] }).salts.length, retired: 0, spendableAtSeconds: null }),
        reportCreditSubmission: () => ({ recorded: 1 })
      }))
    const useCreditsOf = (body: unknown) => {
      const data = (body as { transactionData: { params: [string, Hex] } }).transactionData.params[1]
      const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data })
      return decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data: meta.args[1] as Hex }).args[0] as { maxCreditedValue: bigint; maxUncreditedValue: bigint }
    }
    const approvalOf = (body: unknown) => {
      const data = (body as { transactionData: { params: [string, Hex] } }).transactionData.params[1]
      const meta = decodeFunctionData({ abi: parseAbi(['function executeMetaTransaction(address userAddress, bytes functionSignature, bytes32 sigR, bytes32 sigS, uint8 sigV) payable returns (bytes)']), data })
      return decodeFunctionData({ abi: parseAbi(['function approve(address spender, uint256 amount)']), data: meta.args[1] as Hex }).args
    }

    it('pays with both: Authorize MANA for exactly the gap to the Credits manager, then one useCredits with the credit and the gap', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      const method = await p.until('method')
      const gap = (method.view as { split: { mana: bigint } }).split.mana
      method.handlers.onPay?.('split')
      const auth = await p.until('authorize')
      expect(auth.view).toMatchObject({ step: 'authorize', venue: 'Decentraland Credits', required: gap })
      auth.handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, MANAGER])
      const [spender, amount] = approvalOf(w.relay.posts[0])
      expect([spender.toLowerCase(), amount]).toEqual([MANAGER, gap])
      const authorized = w.shop.log.find((q) => q.name === 'authorizeCreditBatch')!
      expect(authorized.body).toMatchObject({ items: [{ creditsCents: 50 }] })
      expect(useCreditsOf(w.relay.posts[1])).toEqual(expect.objectContaining({ maxCreditedValue: BigInt(PRICE) - gap, maxUncreditedValue: gap }))
      expect(w.wallet.sent).toHaveLength(0)
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' })
    })

    it('completes with Web Locks the browser frees a moment after their release, from the approval to the sale', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed, lateLocks: true })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, MANAGER])
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' })
    })

    it.each(['completes', 'cancels'] as const)('reads the terms anew after the balance changes and %s the same purchase', async (outcome) => {
      on()
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // The balance read for the terms holds 50 cents; by the authorization it holds 20, and every read after says so.
      let cents = 50
      const p = page(w, { split: splitOn, creditsBalance: async () => ({ balanceCents: cents as UsdCents, credits: cents / 10, cardPurchases: 'open' }), services: managed })
      w.shop = createFakeShop({
        authorizeCreditBatch: () => {
          cents = 20
          splitShop(w)
          return { status: 402, body: { error: 'insufficient', balanceCents: 20, requiredCents: 50 } }
        }
      })
      await p.open()
      const first = await p.until('method')
      expect((first.view as { split: { credits: number } }).split.credits).toBe(5)
      first.handlers.onPay?.('split')
      // A fresh look at the terms: the split at 2 credits, not the 5 the balance no longer holds.
      await vi.waitFor(() => expect(p.shown.filter((s) => s.view.step === 'method')).toHaveLength(2))
      const again = p.shown.at(-1)!
      expect((again.view as { split: { credits: number } }).split.credits).toBe(2)
      // It says why the parts changed; the first look didn't.
      expect(again.view).toMatchObject({ notice: 'Your Credits balance changed, so the split was updated.' })
      expect(first.view).not.toHaveProperty('notice')
      expect(w.relay.posts).toHaveLength(0)
      const analyticsBeforeChoice = [
        [BUYER, 'Shop Started Checkout', { source: 'in_world' }],
        [BUYER, 'Shop Started Purchase', { payment_type: 'credits_and_mana' }]
      ]
      expect(p.analytics.mock.calls).toEqual(analyticsBeforeChoice)
      if (outcome === 'cancels') {
        again.handlers.onClose()
        expect(p.analytics.mock.calls).toEqual([...analyticsBeforeChoice, [BUYER, 'Shop Purchase Cancelled', { stage: 'purchase' }]])
      } else {
        w.clock.now += 3_000
        again.handlers.onPay?.('split')
        await p.until('success')
        expect(p.analytics.mock.calls).toEqual([
          ...analyticsBeforeChoice,
          [BUYER, 'Shop Completed Purchase', { items_count: 1, payment_type: 'credits_and_mana', duration_sec: 3 }]
        ])
      }
    })

    it.each([
      ['signs out during authorization', 'authorization', null],
      ['switches accounts during authorization', 'authorization', STORE],
      ['switches accounts while the replacement lock is pending', 'claim', STORE]
    ] as const)('ends only the original split checkout when the player %s', async (_label, changeAt, nextBuyer) => {
      on()
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const nextLogin = nextBuyer == null ? null : {
        ...LOGIN,
        address: nextBuyer,
        identity: { ...LOGIN.identity, authChain: [{ type: 'SIGNER' as const, payload: nextBuyer, signature: '' }] }
      }
      let login: StoredLogin | null = LOGIN
      let finishAuthorization = (): void => {}
      const authorization = new Promise<void>((resolve) => { finishAuthorization = resolve })
      let finishClaim = (_release: () => void): void => {}
      const replacementClaim = new Promise<() => void>((resolve) => { finishClaim = resolve })
      const releaseOriginal = vi.fn()
      const releaseReplacement = vi.fn()
      const claim = vi.fn<ShellShopServices['claim']>()
        .mockResolvedValueOnce(releaseOriginal)
        .mockImplementationOnce(async () => changeAt === 'claim' ? replacementClaim : releaseReplacement)
      w.shop = createFakeShop({
        authorizeCreditBatch: async () => {
          await authorization
          return { status: 402, body: { error: 'insufficient', balanceCents: 20, requiredCents: 50 } }
        }
      })
      const p = page(w, { split: splitOn, creditsCents: 50, login: () => login, services: { ...managed, claim } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(w.shop.log.some((request) => request.name === 'authorizeCreditBatch')).toBe(true))
      if (changeAt === 'authorization') login = nextLogin
      finishAuthorization()
      if (changeAt === 'claim') {
        await vi.waitFor(() => expect(claim).toHaveBeenCalledTimes(2))
        login = nextLogin
        finishClaim(releaseReplacement)
      }
      await vi.waitFor(() => expect(p.analytics.mock.calls).toEqual([
        [BUYER, 'Shop Started Checkout', { source: 'in_world' }],
        [BUYER, 'Shop Started Purchase', { payment_type: 'credits_and_mana' }],
        [BUYER, 'Shop Purchase Cancelled', { stage: 'purchase' }]
      ]))
      expect(p.events.at(-1)).toMatchObject({ buyer: BUYER, state: 'cancelled' })
      expect(new Set(p.events.map((event) => event.operation)).size).toBe(1)
      expect(claim).toHaveBeenCalledTimes(changeAt === 'claim' ? 2 : 1)
      expect(releaseOriginal).toHaveBeenCalledOnce()
      expect(releaseReplacement).toHaveBeenCalledTimes(changeAt === 'claim' ? 1 : 0)
      expect(w.relay.posts).toHaveLength(0)
    })

    it.each(['pays with MANA', 'closes the dialog'] as const)('offers only MANA after the Credits refusal and records the outcome when the buyer %s', async (choice) => {
      on()
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // The balance read for the terms holds 50 cents; by the authorization it holds none, and every read after says so.
      let cents = 50
      const p = page(w, { split: splitOn, creditsBalance: async () => ({ balanceCents: cents as UsdCents, credits: cents / 10, cardPurchases: 'open' }), services: managed })
      w.shop = createFakeShop({
        authorizeCreditBatch: () => {
          cents = 0
          return { status: 402, body: { error: 'insufficient', balanceCents: 0, requiredCents: 50 } }
        }
      })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.shown.filter((s) => s.view.step === 'method')).toHaveLength(2))
      const again = p.shown.at(-1)!
      expect(again.view).not.toHaveProperty('split')
      expect(again.view).toMatchObject({ mana: { pays: true }, notice: 'The Credits payment couldn’t be authorized, so paying with Credits and MANA together is no longer available.' })
      expect(w.relay.posts).toHaveLength(0)
      const initial = [
        [BUYER, 'Shop Started Checkout', { source: 'in_world' }],
        [BUYER, 'Shop Started Purchase', { payment_type: 'credits_and_mana' }]
      ]
      expect(p.analytics.mock.calls).toEqual(initial)
      if (choice === 'closes the dialog') {
        again.handlers.onClose()
        expect(p.analytics.mock.calls).toEqual([...initial, [BUYER, 'Shop Purchase Cancelled', { stage: 'purchase' }]])
      } else {
        w.clock.now += 3_000
        again.handlers.onPay?.('mana')
        ;(await p.until('authorize')).handlers.onAuthorize?.()
        await p.until('success')
        expect(p.analytics.mock.calls).toEqual([
          ...initial,
          [BUYER, 'Shop Completed Purchase', { items_count: 1, payment_type: 'mana', duration_sec: 3 }]
        ])
      }
    })

    it.each(['unavailable', 'rejected'] as const)('reports why the split refresh cannot continue when the new lock is %s', async (lock) => {
      on()
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.shop = createFakeShop({ authorizeCreditBatch: () => ({ status: 402, body: { error: 'insufficient', balanceCents: 0, requiredCents: 50 } }) })
      const release = vi.fn()
      const claim = vi.fn<ShellShopServices['claim']>().mockResolvedValueOnce(release)
      if (lock === 'rejected') claim.mockRejectedValueOnce(new Error('Web Locks unavailable'))
      else claim.mockResolvedValueOnce(null)
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, claim } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      const result = await p.until('failed')
      expect(result.view).toEqual({
        step: 'failed',
        message: "This browser can't keep the purchase to this tab, so it can't run here. You can still buy it on the website.",
        retry: false
      })
      expect(release).toHaveBeenCalledOnce()
      expect(new Set(p.events.map((event) => event.operation)).size).toBe(1)
      expect(p.events.at(-1)?.state).toBe('failed')
      expect(p.analytics.mock.calls).toEqual([
        [BUYER, 'Shop Started Checkout', { source: 'in_world' }],
        [BUYER, 'Shop Started Purchase', { payment_type: 'credits_and_mana' }],
        [BUYER, 'Shop Purchase Failed', { step: 'purchase', payment_type: 'credits_and_mana' }]
      ])
      expect(w.relay.posts).toHaveLength(0)
    })

    it('says when the approval didn\'t take effect, as the approval says it, and AUTHORIZE signs anew', async () => {
      on()
      const w = world()
      splitShop(w)
      const relay = w.relay.fetchImpl
      let first = true
      // The first approve runs (its nonce is spent) but the allowance stays short: another call took it, or it didn't take.
      w.relay.fetchImpl = (async (...args: Parameters<typeof relay>) => {
        const answer = await relay(...args)
        if (first) {
          first = false
          w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, 0n)
        }
        return answer
      }) as typeof relay
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: "The approval didn't take effect. Try again." }))
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, MANA, MANAGER])
    })

    it('says an approval signed but cancelled before it went out as cancelled, never as declined in the wallet', async () => {
      on()
      const w = world()
      splitShop(w)
      let who: StoredLogin | null = LOGIN
      const original = w.wallet.request.bind(w.wallet)
      // The wallet signs; the session ends before the approve is recorded or sent.
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        const answer = await original(args)
        if (args.method === 'eth_signTypedData_v4') who = null
        return answer
      }) as typeof w.wallet.request
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed, login: () => who })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: 'The approval was cancelled, so nothing was sent.' }))
      expect(w.relay.posts).toHaveLength(0)
    })

    it('offers the same split again when the node refused the balance but every read of it still covers its part, sending nothing', async () => {
      on()
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // The balance read says 50 cents, before and after; the node says it doesn't cover the part.
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      w.shop = createFakeShop({ authorizeCreditBatch: () => ({ status: 402, body: { error: 'insufficient', balanceCents: 20, requiredCents: 50 } }) })
      await p.open()
      const first = await p.until('method')
      first.handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.shown.filter((s) => s.view.step === 'method')).toHaveLength(2))
      expect((p.shown.at(-1)!.view as { split: { credits: number } }).split.credits).toBe((first.view as { split: { credits: number } }).split.credits)
      // Nothing it shows changed: it says only that the Credits weren't authorized, never that the balance changed.
      expect(p.shown.at(-1)!.view).toMatchObject({ notice: 'The Credits payment couldn’t be authorized. Please review your payment options.' })
      expect(w.relay.posts).toHaveLength(0)
      // Read anew as a fresh purchase, which the first one's end names (followed there by the passport's BUY).
      const firstOp = p.events[0].operation
      const fresh = p.events.at(-1)
      expect(fresh).toMatchObject({ state: 'reviewing' })
      expect(fresh?.operation).not.toBe(firstOp)
      expect(p.events.find((e) => e.operation === firstOp && e.state === 'cancelled')).toMatchObject({ restartedAs: fresh?.operation })
    })

    it('asks no authorization when the allowance already covers the gap', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('success')
      expect(p.shown.some((s) => s.view.step === 'authorize')).toBe(false)
      expect(relayedTo(w)).toEqual([MANAGER])
    })

    it('sends no approval when the buyer cancels while the wallet signs it, and reserves nothing', async () => {
      on()
      const w = world()
      splitShop(w)
      const original = w.wallet.request.bind(w.wallet)
      let sign: () => void = () => {}
      const held = new Promise<void>((r) => (sign = r))
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        if (args.method === 'eth_signTypedData_v4') await held
        return original(args)
      }) as typeof w.wallet.request
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      const asking = await p.until('wallet')
      asking.handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      sign()
      await new Promise((r) => setTimeout(r, 50))
      expect(w.relay.posts).toHaveLength(0)
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      // No grant was kept for the cancelled signature: nothing to resend, nothing holding the next approval back.
      expect(Object.keys(localStorage).some((k) => k.startsWith('dcl-shop-exact-grant'))).toBe(false)
      w.wallet.request = original as typeof w.wallet.request
      const before = p.shown.length
      await p.open()
      await vi.waitFor(() => expect(p.shown.slice(before).some((s) => s.view.step === 'method')).toBe(true))
      p.shown.slice(before).find((s) => s.view.step === 'method')!.handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.shown.slice(before).some((s) => s.view.step === 'authorize')).toBe(true))
      p.shown.slice(before).find((s) => s.view.step === 'authorize')!.handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' }), { timeout: 5000 })
      // A fresh approval, signed anew: the cancelled one was never sent.
      expect(relayedTo(w)).toEqual([MANA, MANAGER])
    })

    it('reserves nothing when the buyer cancels Authorize MANA', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('refuses before reserving when the price moved past the MANA the buyer confirmed', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      let price = PRICE
      const p = page(w, { split: splitOn, creditsCents: 50, priceWei: () => price, services: managed })
      await p.open()
      const method = await p.until('method')
      price = (BigInt(PRICE) * 2n).toString()
      method.handlers.onPay?.('split')
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ message: expect.stringContaining('price changed') })
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('refuses a credit that isn\'t its share before anything is signed, and releases it', async () => {
      on()
      const w = world()
      splitShop(w, (share) => share + 1n)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('failed')
      expect(w.relay.posts).toHaveLength(0)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(true)
    })

    it('keeps a sent split pending, its credit held, when its receipt can\'t be read', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const abort = async () => Promise.reject(new DOMException('The read was aborted.', 'AbortError'))
      const aborted = { ...w.chain, receipt: abort }
      // Every read of its outcome fails, the evidence's too: nothing says what became of it.
      const unread = { ...w.evidence, receipt: abort, transaction: abort }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, reader: () => aborted as never, manaEvidence: () => unread as never } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      expect(w.relay.posts).toHaveLength(1)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
    })

    /** The node's record of the split's credit: spent in the transaction `txHash` (SETTLED). */
    const settledIn = (txHash: () => string | undefined) => ({
      creditRecordOf: async () => {
        const hash = txHash()
        return hash ? ({ id: `0x${'a1'.repeat(32)}:0`, tradeId: null, contractAddress: null, itemId: null, registeredName: null, usdCents: 50, credits: 5, status: 'SETTLED', createdAt: 0, manaSettledWei: null, txHash: hash, submittedTxHash: null } as const) : null
      }
    })

    it('never takes a successful receipt for a hash that isn\'t its sale as bought', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // The relay answers the hash of some other transaction than the one it was given.
      w.onChain.foreignHash = true
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(p.events.some((e) => e.state === 'succeeded')).toBe(false)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it.each([
      ['by the buyer, of another gap (its credit spent elsewhere)', BUYER, 1n],
      ['by another account (not its sale, nor its credit)', `0x${'cc'.repeat(20)}`, 0n]
    ])('never takes a confirmed useCredits %s at its hash as bought, nor keeps that hash as its own', async (_, by, extraGap) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // What mined at the hash the relay answered is a successful useCredits, but not this sale.
      w.onChain.rewrite = (input) => {
        const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: input })
        const [args] = decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data: meta.args[1] as Hex }).args as unknown as [UseCreditsArgs]
        return encodeExecuteMetaTransaction('functionData', by, encodeUseCredits({ ...args, maxUncreditedValue: args.maxUncreditedValue + extraGap }), `0x${'33'.repeat(65)}` as Hex)
      }
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(p.events.some((e) => e.state === 'succeeded')).toBe(false)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      // Pending with no hash of its own: another call's success is never what it is watched or published by.
      const other = [...w.txs.keys()][0]!
      expect(p.events.at(-1)).toMatchObject({ state: 'pending', txHash: null })
      expect(createLedger(() => w.storage).load(BUYER).every((r) => r.txHash !== other)).toBe(true)
    })

    it('reads a hash it found to be another transaction no more: its next check goes to the node\'s record of its credit', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // Another account's useCredits mined at the hash the relay answered.
      w.onChain.rewrite = (input) => {
        const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: input })
        return encodeExecuteMetaTransaction('functionData', `0x${'cc'.repeat(20)}`, meta.args[1] as Hex, `0x${'33'.repeat(65)}` as Hex)
      }
      const reads: string[] = []
      const evidence = { ...w.evidence, transaction: async (c: number, h: string) => (reads.push(h.toLowerCase()), w.evidence.transaction(c, h)) }
      let records = 0
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => evidence as never, creditRecordOf: async () => (records++, null) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      // The check that follows the live outcome reads the node's record of the credit, not that hash again.
      await vi.waitFor(() => expect(records).toBeGreaterThan(0))
      const foreign = [...w.txs.keys()][0]!
      expect(reads.filter((h) => h === foreign)).toHaveLength(1)
      expect(p.events.some((e) => e.state === 'succeeded' || e.state === 'failed')).toBe(false)
    })

    it('finds a sale whose answer was lost by the transaction the node indexed its credit in, and completes it', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, ...settledIn(() => [...w.txs.keys()][0]) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' }), { timeout: 5000 })
      expect(w.relay.posts).toHaveLength(1)
    })

    it('neither completes nor gives back a credit the node says another call spent', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      // The same credit, spent in a successful transaction for another item.
      const elsewhere = `0x${'f'.repeat(63)}1`
      const share = (BigInt(PRICE) * 50n) / 120n
      const otherCall = buildStoreUseCreditsArgs(STORE, [{ collection: BOOK.collection, itemId: '8', priceWei: PRICE }], BUYER, [{ id: `0x${'a1'.repeat(32)}`, amount: share.toString(), availableAmount: share.toString(), expiresAt: Math.floor(Date.now() / 1000) + 900, signature: `0x${'cc'.repeat(65)}`, contract: MANAGER }], share.toString(), { maxUncreditedValue: BigInt(PRICE) - share })
      w.txs.set(elsewhere, { to: MANAGER, input: encodeExecuteMetaTransaction('functionData', BUYER, encodeUseCredits(otherCall), `0x${'11'.repeat(65)}` as Hex) })
      w.chain.receipts.set(elsewhere, 'success')
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, ...settledIn(() => elsewhere) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'failed' }), { timeout: 5000 })
      expect(p.events.some((e) => e.state === 'succeeded')).toBe(false)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    // The item's line in the hold the web Shop and /play share, as both compute it for this listing.
    const HOLD_LINE = splitHoldLine(itemAsset(CHAIN.POLYGON, CONTRACT as never, String(ITEM)))
    const webHold = { at: Date.now(), attempt: 'web-attempt', txHash: null, chainId: 137, creditId: `0x${'d4'.repeat(32)}`, creditExpiresAt: Math.floor(Date.now() / 1000) + 900 }

    it('waits on a split the web Shop left unanswered for this item: no credit asked, nothing sent', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      expect(writeSplitHold(BUYER, HOLD_LINE, webHold)).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ message: expect.stringContaining('still confirming') })
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
      // The web's record stays as it was.
      expect(readSplitHold(BUYER, HOLD_LINE)).toMatchObject({ attempt: 'web-attempt' })
    })

    // Another item of the buyer's, and a web Shop split of it whose credit can still be spent (it may still pull the allowance).
    const OTHER_LINE = splitHoldLine(itemAsset(CHAIN.POLYGON, CONTRACT as never, '8'))
    const otherHold = { ...webHold, attempt: 'other-web-attempt', creditId: `0x${'d5'.repeat(32)}` }
    const authorizeShown = (p: ReturnType<typeof page>) => p.shown.some((s) => s.view.step === 'authorize')

    it('asks for no approval while this item is held, and says so before anything is asked', async () => {
      on()
      const w = world()
      splitShop(w)
      expect(writeSplitHold(BUYER, HOLD_LINE, webHold)).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('this item with Credits and MANA is still confirming') })
      expect(authorizeShown(p)).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('asks for no approval while another window runs one for this account', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      p.locks.held.add(exactGrantLock(getManaSpendingAuthorization(137, MANAGER as never), BUYER))
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('in progress in another window') })
      expect(authorizeShown(p)).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('starts no split while another item\'s split may still spend the allowance, asking for nothing', async () => {
      on()
      const w = world()
      splitShop(w)
      expect(writeSplitHold(BUYER, OTHER_LINE, otherHold)).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Another purchase with Credits and MANA is still confirming') })
      expect(authorizeShown(p)).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
    })

    it('names the other item when its record does, and says it generically when the record is from before names were kept', async () => {
      on()
      const w = world()
      splitShop(w)
      expect(writeSplitHold(BUYER, OTHER_LINE, { ...otherHold, itemName: 'Neon Visor' })).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: "Your purchase of Neon Visor with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here." })
      expect(authorizeShown(p)).toBe(false)
      // A record with no name: the generic notice.
      localStorage.setItem(splitHoldKey(BUYER, OTHER_LINE), JSON.stringify(otherHold))
      const again = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await again.open()
      ;(await again.until('method')).handlers.onPay?.('split')
      expect((await again.until('failed')).view).toMatchObject({ message: "Another purchase with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here." })
      expect(w.relay.posts).toHaveLength(0)
    })

    it('names an item whose record names it over one whose record doesn\'t, whichever comes first', async () => {
      on()
      const w = world()
      splitShop(w)
      // An older record with no name first, then one that names its item.
      expect(writeSplitHold(BUYER, OTHER_LINE, otherHold)).toBe(true)
      const named = splitHoldLine(itemAsset(CHAIN.POLYGON, CONTRACT as never, '9'))
      expect(writeSplitHold(BUYER, named, { ...otherHold, attempt: 'named-attempt', creditId: `0x${'d6'.repeat(32)}`, itemName: 'Neon Visor' })).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Your purchase of Neon Visor') })
      expect(w.relay.posts).toHaveLength(0)
    })

    it('reads a record whose item name is not text as one it can\'t read: nothing asked', async () => {
      on()
      const w = world()
      splitShop(w)
      localStorage.setItem(splitHoldKey(BUYER, OTHER_LINE), JSON.stringify({ ...otherHold, itemName: 42 }))
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining("can't read your other purchases") })
      expect(authorizeShown(p)).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('starts no split over another item\'s even where the allowance already covers the gap', async () => {
      on()
      const w = world()
      splitShop(w)
      // The other split's approval, not yet spent: this sale would spend it.
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      expect(writeSplitHold(BUYER, OTHER_LINE, otherHold)).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Another purchase with Credits and MANA') })
      expect(w.relay.posts).toHaveLength(0)
    })

    it('sends no approval when another item\'s split starts while the wallet signs it, and says why', async () => {
      on()
      const w = world()
      splitShop(w)
      const original = w.wallet.request.bind(w.wallet)
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        // Another tab's split of another item hands off meanwhile.
        if (args.method === 'eth_signTypedData_v4') writeSplitHold(BUYER, OTHER_LINE, otherHold)
        return original(args)
      }) as typeof w.wallet.request
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: expect.stringContaining('Another purchase with Credits and MANA') }))
      expect(w.relay.posts).toHaveLength(0)
      expect(Object.keys(localStorage).some((k) => k.startsWith('dcl-shop-exact-grant'))).toBe(false)
    })

    it('says what stopped each AUTHORIZE: one held back, then one declined, never the first one\'s reason again', async () => {
      on()
      const w = world()
      splitShop(w)
      const original = w.wallet.request.bind(w.wallet)
      let first = true
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        // The first time the wallet signs, another tab's split of another item hands off.
        if (args.method === 'eth_signTypedData_v4' && first) {
          first = false
          writeSplitHold(BUYER, OTHER_LINE, otherHold)
        }
        return original(args)
      }) as typeof w.wallet.request
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: expect.stringContaining('Another purchase with Credits and MANA') }))
      // That split is found out; the buyer tries again and declines in the wallet.
      localStorage.removeItem(splitHoldKey(BUYER, OTHER_LINE))
      w.wallet.next = 'reject'
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: 'You declined the authorization in your wallet.' }))
      expect(w.relay.posts).toHaveLength(0)
    })

    it.each([
      ['a refusal it marked as not sent', { message: 'Transaction rejected by the relay' }, "The authorization didn't go through. Try again."],
      ['a limit it reached', { error: 'quota_reached', quota: 30, message: 'Transaction rejected by the relay: quota reached' }, /^You've used all 30 fee-free transactions this account gets in 24 hours\./]
    ] as const)('reads %s on a split’s exact approve as the relay’s, though its words say “rejected”', async (_what, refuseBody, says) => {
      on()
      const w = world()
      splitShop(w)
      Object.assign(w.relay.state, { mode: 'refuse', refuseStatus: 429, refuseBody })
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed' }))
      expect((p.shown.at(-1)!.view as { message: string }).message).toMatch(says)
      expect(w.wallet.requests.filter((q) => q.method === 'eth_sendTransaction')).toEqual([])
      expect(relayedTo(w)).toEqual([MANA])
    })

    it('hands off no sale when another item\'s split started after the approval, checked again under the approval\'s lock', async () => {
      on()
      const w = world()
      splitShop(w)
      const relay = w.relay.fetchImpl
      // Once the approve has gone, another tab's split of another item hands off before this sale takes the lock.
      w.relay.fetchImpl = (async (...args: Parameters<typeof relay>) => {
        const answer = await relay(...args)
        writeSplitHold(BUYER, OTHER_LINE, otherHold)
        return answer
      }) as typeof relay
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Another purchase with Credits and MANA') })
      expect(relayedTo(w)).toEqual([MANA])
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
    })

    it('asks for no approval while this item is held by another tab, even where that hold\'s credit is proven expired', async () => {
      on()
      const w = world()
      splitShop(w)
      // Its credit expired at 500 s and the chain (600 s) would prove it: that unblocks another item, never this one, so the
      // chain isn't even asked about it.
      w.onChain.chainTime = 600
      const finalizedTime = w.evidence.finalizedTime
      let asked = 0
      w.evidence.finalizedTime = (chainId: number) => (asked++, finalizedTime(chainId))
      const held = { ...webHold, creditExpiresAt: 500 }
      expect(writeSplitHold(BUYER, HOLD_LINE, held)).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('this item with Credits and MANA is still confirming') })
      expect(authorizeShown(p)).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
      expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toMatchObject({ attempt: 'web-attempt', creditExpiresAt: 500 })
      expect(asked).toBe(0)
    })

    it('sends no approval when this item gets held while the wallet signs, even by a hold whose credit is proven expired', async () => {
      on()
      const w = world()
      splitShop(w)
      w.onChain.chainTime = 600
      const original = w.wallet.request.bind(w.wallet)
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        if (args.method === 'eth_signTypedData_v4') writeSplitHold(BUYER, HOLD_LINE, { ...webHold, creditExpiresAt: 500 })
        return original(args)
      }) as typeof w.wallet.request
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: expect.stringContaining('this item with Credits and MANA is still confirming') }))
      expect(w.relay.posts).toHaveLength(0)
    })

    it('holds the split when another item\'s hold has a field of the wrong type, as a record it can\'t read', async () => {
      on()
      const w = world()
      splitShop(w)
      // An older hold whose credit id was kept as a number: not a hold this page can read, so nothing proves it can't spend.
      localStorage.setItem(splitHoldKey(BUYER, OTHER_LINE), JSON.stringify({ ...otherHold, creditId: 12345 }))
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('can\'t read your other purchases with Credits and MANA') })
      expect(authorizeShown(p)).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('sends no approval when this item gets held while AUTHORIZE waits, and leaves that hold as it is', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      const auth = await p.until('authorize')
      // Another tab's split of this very item hands off before the buyer confirms.
      expect(writeSplitHold(BUYER, HOLD_LINE, webHold)).toBe(true)
      auth.handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: expect.stringContaining('this item with Credits and MANA is still confirming') }))
      expect(w.relay.posts).toHaveLength(0)
      expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toMatchObject({ attempt: 'web-attempt', creditId: webHold.creditId })
    })

    it.each([
      ['its record can\'t be read', 'throws'],
      ['its record isn\'t a hold\'s', 'garbage']
    ] as const)('holds the split when another item\'s hold is there but %s: nothing asked or sent', async (_, kind) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const key = splitHoldKey(BUYER, OTHER_LINE)
      if (kind === 'garbage') localStorage.setItem(key, JSON.stringify({ not: 'a hold' }))
      else expect(writeSplitHold(BUYER, OTHER_LINE, otherHold)).toBe(true)
      const getItem = Storage.prototype.getItem
      const spy = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage, k: string) {
        if (kind === 'throws' && k === key) throw new Error('storage read failed')
        return getItem.call(this, k)
      })
      try {
        const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
        await p.open()
        ;(await p.until('method')).handlers.onPay?.('split')
        expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('can\'t read your other purchases with Credits and MANA') })
        expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
        expect(w.relay.posts).toHaveLength(0)
      } finally {
        spy.mockRestore()
        localStorage.removeItem(key)
      }
    })

    it.each([
      ['its credit\'s expiry isn\'t known', { creditExpiresAt: null }, 0],
      ['only this device\'s clock is past its expiry, not the chain', { creditExpiresAt: 500 }, 400]
    ] as const)('keeps holding a split while another item\'s may still spend: %s', async (_, over, chainTime) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.onChain.chainTime = chainTime
      expect(writeSplitHold(BUYER, OTHER_LINE, { ...otherHold, ...over })).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Another purchase with Credits and MANA') })
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('asks, reads and sends nothing when the buyer cancels while AUTHORIZE waits for the approval\'s lock, and lets it go', async () => {
      on()
      const w = world()
      splitShop(w)
      let reads = 0
      const reader = { ...w.chain, call: async (...a: Parameters<typeof w.chain.call>) => (reads++, w.chain.call(...a)) }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, reader: () => reader } })
      const grantLock = exactGrantLock(getManaSpendingAuthorization(137, MANAGER as never), BUYER)
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      const auth = await p.until('authorize')
      // Another window takes the approval's lock just before the click; the buyer cancels while this one waits for it.
      p.locks.held.add(grantLock)
      auth.handlers.onAuthorize?.()
      p.shown.at(-1)!.handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      const readsAtCancel = reads
      // That window lets it go while this one still asks for it.
      p.locks.held.delete(grantLock)
      await new Promise((resolve) => setTimeout(resolve, 300))
      expect(reads).toBe(readsAtCancel)
      expect(w.relay.posts).toHaveLength(0)
      expect(p.locks.held.has(grantLock)).toBe(false)
    })

    it('ends the purchase, reading and sending nothing, when the session changes while AUTHORIZE waits for the approval\'s lock', async () => {
      on()
      const w = world()
      splitShop(w)
      let reads = 0
      const reader = { ...w.chain, call: async (...a: Parameters<typeof w.chain.call>) => (reads++, w.chain.call(...a)) }
      let who: StoredLogin | null = LOGIN
      const p = page(w, { split: splitOn, creditsCents: 50, login: () => who, services: { ...managed, reader: () => reader } })
      const grantLock = exactGrantLock(getManaSpendingAuthorization(137, MANAGER as never), BUYER)
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      const auth = await p.until('authorize')
      // Another window takes the approval's lock just before the click; the buyer signs out while this one waits for it.
      p.locks.held.add(grantLock)
      auth.handlers.onAuthorize?.()
      who = null
      const readsAtSignOut = reads
      p.locks.held.delete(grantLock)
      // The purchase doesn't stay waiting: it ends, cancelled, and its lock is let go.
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      await new Promise((resolve) => setTimeout(resolve, 300))
      expect(reads).toBe(readsAtSignOut)
      expect(w.relay.posts).toHaveLength(0)
      expect(p.locks.held.has(grantLock)).toBe(false)
    })

    it('keeps the approval\'s lock from AUTHORIZE\'s click to the sale\'s hand-off: taken once, held as the sale goes out', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      const grantLock = exactGrantLock(getManaSpendingAuthorization(137, MANAGER as never), BUYER)
      let taken = 0
      const request = p.locks.request.bind(p.locks) as (...args: unknown[]) => Promise<unknown>
      ;(p.locks as { request: unknown }).request = (name: string, ...rest: unknown[]) => {
        if (name === grantLock) taken++
        return request(name, ...rest)
      }
      const relay = w.relay.fetchImpl
      const heldAtSale: boolean[] = []
      w.relay.fetchImpl = (async (...args: Parameters<typeof relay>) => {
        const target = String((JSON.parse(String(args[1]?.body)) as { transactionData: { params: [string] } }).transactionData.params[0]).toLowerCase()
        if (target === MANAGER) heldAtSale.push(p.locks.held.has(grantLock))
        return relay(...args)
      }) as typeof relay
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, MANAGER])
      // One hold of the lock for the approval and the sale: no moment between them where another split could start.
      expect(taken).toBe(1)
      expect(heldAtSale).toEqual([true])
      expect(p.locks.held.has(grantLock)).toBe(false)
    })

    it('reads the chain only before taking the approval\'s lock', async () => {
      on()
      const w = world()
      splitShop(w)
      // Another item's split whose credit expired (500 s): the page's clock (1,000 s) says to ask the chain, which proves it.
      expect(writeSplitHold(BUYER, OTHER_LINE, { ...otherHold, creditExpiresAt: 500 })).toBe(true)
      const grantLock = exactGrantLock(getManaSpendingAuthorization(137, MANAGER as never), BUYER)
      const lockedAtRead: boolean[] = []
      let held: () => boolean = () => false
      const evidence = { ...w.evidence, finalizedTime: async () => (lockedAtRead.push(held()), 600) }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => evidence as never } })
      held = () => p.locks.held.has(grantLock)
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await p.until('success')
      expect(lockedAtRead.length).toBeGreaterThan(0)
      expect(lockedAtRead.every((locked) => !locked)).toBe(true)
    })

    it('never reads the chain under the approval\'s lock, even for a split that shows up after the approval: it holds the sale', async () => {
      on()
      const w = world()
      splitShop(w)
      const relay = w.relay.fetchImpl
      // Once the approve has gone, another tab's split of another item shows up, past its expiry by this page's clock.
      w.relay.fetchImpl = (async (...args: Parameters<typeof relay>) => {
        const answer = await relay(...args)
        writeSplitHold(BUYER, OTHER_LINE, { ...otherHold, creditExpiresAt: 500 })
        return answer
      }) as typeof relay
      const grantLock = exactGrantLock(getManaSpendingAuthorization(137, MANAGER as never), BUYER)
      const lockedAtRead: boolean[] = []
      let held: () => boolean = () => false
      // The chain would prove it (600 s): asking under the lock is what must not happen, so it isn't proven and holds.
      const evidence = { ...w.evidence, finalizedTime: async () => (lockedAtRead.push(held()), 600) }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => evidence as never } })
      held = () => p.locks.held.has(grantLock)
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Another purchase with Credits and MANA') })
      expect(lockedAtRead.filter((locked) => locked)).toEqual([])
      expect(relayedTo(w)).toEqual([MANA])
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
    })

    it('isn\'t held by another item\'s split that can\'t spend anything any more: its credit expired, or its purchase here is over', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const THIRD_LINE = splitHoldLine(itemAsset(CHAIN.POLYGON, CONTRACT as never, '9'))
      // Its credit expired at 500 s: the page's clock (1,000 s) says it's worth asking, and the chain's finalized time (600 s)
      // proves it can't be spent any more.
      expect(writeSplitHold(BUYER, OTHER_LINE, { ...otherHold, creditExpiresAt: 500 })).toBe(true)
      w.onChain.chainTime = 600
      const finalizedTime = w.evidence.finalizedTime
      let asked = 0
      w.evidence.finalizedTime = (chainId: number) => (asked++, finalizedTime(chainId))
      // A finished purchase of this page's whose hold on its item stayed.
      const ledger = createLedger(() => w.storage)
      const sale = { buyer: BUYER, chainId: 137, manager: MANAGER, creditId: `0x${'e6'.repeat(32)}`, creditWei: '1', gapWei: '2', target: STORE, selector: '0x12345678' as Hex, callData: '0x' as Hex, hold: { line: THIRD_LINE, attempt: 'over' } }
      expect(ledger.save({ id: 'abcdef01-0003', buyer: BUYER, items: [{ contract: CONTRACT, itemId: '9', quantity: 1 }], state: 'succeeded', createdAt: 1, updatedAt: 2, split: sale })).toBe(true)
      expect(writeSplitHold(BUYER, THIRD_LINE, { ...otherHold, attempt: 'over', creditId: sale.creditId })).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('success')
      // The expired credit was let go by the chain's proof, not by this page's clock alone.
      expect(asked).toBeGreaterThan(0)
    })

    it('leaves an unanswered split held for the web Shop too, and clears its hold once it is bought', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      // The node lists nothing yet: the sale stays unknown.
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      const held = readSplitHold(BUYER, HOLD_LINE)
      // With the item's name, so a purchase of another item this one holds back can say which item to check.
      expect(held).toMatchObject({ creditId: `0x${'a1'.repeat(32)}`, itemName: 'Golden Armour' })
      // What the web Shop's Buy finds: this item is held.
      expect(await claimSplitHold(createFakeLocks(), BUYER, HOLD_LINE)).toMatchObject({ kind: 'held' })
    })

    it('clears its own hold once its sale is bought', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('success')
      expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toBeNull()
    })

    it('keeps its credit and hold when the relay answers someone else\'s reverted transaction', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.onChain.foreignHash = true
      w.relay.state.confirm = 'reverted'
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      expect(p.events.some((e) => e.state === 'failed' || e.state === 'succeeded')).toBe(false)
      expect(readSplitHold(BUYER, HOLD_LINE)).toMatchObject({ creditId: `0x${'a1'.repeat(32)}` })
    })

    it('keeps an own-reverted split held, its credit and hold kept, while the node lists nothing of its credit', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      expect(p.events.some((e) => e.state === 'failed')).toBe(false)
      expect(readSplitHold(BUYER, HOLD_LINE)).toMatchObject({ creditId: `0x${'a1'.repeat(32)}` })
    })

    it.each([
      ['PENDING', 'PENDING' as const],
      ['not yet listed', null]
    ])('waits on an own revert while its credit reads %s, and completes once the node settles it in a replay that is this sale', async (_, first) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      const B = `0x${'c'.repeat(63)}4`
      const evidence = {
        ...w.evidence,
        transaction: async (c: number, h: string) => (h === B ? resigned(w) : w.evidence.transaction(c, h)),
        receipt: async (c: number, h: string) => (h === B ? { transactionHash: h as Hex, status: 'success' as const, blockNumber: 1n } : w.evidence.receipt(c, h))
      }
      let reads = 0
      const creditRecordOf = async () => (reads++ === 0 ? (first ? { ...record('SETTLED', null), status: first } : null) : record('SETTLED', B))
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => evidence as never, creditRecordOf: creditRecordOf as never } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded', txHash: B }), { timeout: 5000 })
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      expect(w.relay.posts).toHaveLength(1)
      expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toBeNull()
    })

    it('keeps an own revert\'s expiry clock through a history it couldn\'t read: it ends once that expiry has held long enough', async () => {
      on()
      const w = world()
      // The credit's own expiry (500 s) is already past by the page's clock (1,000 s), and the chain's finalized time (600 s)
      // proves it.
      splitShop(w, undefined, 500)
      w.onChain.chainTime = 600
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      // EXPIRED, then a read that fails, then EXPIRED again: the clock from the first read still counts.
      let calls = 0
      const creditRecordOf = async () => {
        if (calls++ === 1) throw new Error('upstream unavailable')
        return record('EXPIRED', null)
      }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, creditRecordOf: creditRecordOf as never, sleep: boundedSleep(w) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'failed' }), { timeout: 5000 })
      expect(calls).toBe(3)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it('ends an own-reverted split unbought once its credit reads expired unspent past the index\'s lag', async () => {
      on()
      const w = world()
      // The credit's own expiry, by the page's clock (it starts at 1,000 s), passes with the first wait, and the chain's
      // finalized time (2,000 s) proves it.
      splitShop(w, undefined, 1_500)
      w.onChain.chainTime = 2_000
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      const p = page(w, {
        split: splitOn,
        creditsCents: 50,
        services: { ...managed, creditRecordOf: async () => record('EXPIRED', null), sleep: boundedSleep(w) }
      })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'failed' }), { timeout: 5000 })
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toBeNull()
    })

    it.each([
      ['after its own revert', 'reverted', undefined, 0],
      ['with its own hash gone', 'none', undefined, 0],
      // Past its expiry by this device's clock after the first wait, never by the chain's finalized time.
      ['with only this device\'s clock past its expiry', 'reverted', 1_500, 1_000]
    ] as const)('doesn\'t believe EXPIRED before its credit\'s own expiry is proven, %s: held, and the grace doesn\'t start', async (_, confirm, expiresAt, chainTime) => {
      on()
      const w = world()
      // By default the credit stays spendable for the whole test by the page's clock.
      splitShop(w, undefined, expiresAt)
      w.onChain.chainTime = chainTime
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = confirm
      let reads = 0
      const p = page(w, {
        split: splitOn,
        creditsCents: 50,
        // Each wait moves the clock 16 minutes, well past the grace, four times; then the watch waits for good. A lost hash
        // reads as nothing (losingA), so the node's record decides.
        services: {
          ...managed,
          ...(confirm === 'none' ? { manaEvidence: () => losingA(w) as never } : {}),
          creditRecordOf: async () => (reads++, record('EXPIRED', null)),
          sleep: () => (reads > 4 ? new Promise<void>(() => {}) : Promise.resolve(void (w.clock.now += 16 * 60_000)))
        }
      })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(reads).toBeGreaterThan(4), { timeout: 5000 })
      expect(p.events.some((e) => e.state === 'failed')).toBe(false)
      expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toMatchObject({ creditId: `0x${'a1'.repeat(32)}` })
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it('can buy again on the same page after a purchase stopped while it was prepared', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      expect(writeSplitHold(BUYER, HOLD_LINE, webHold)).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      ;(await p.until('failed')).handlers.onClose()
      localStorage.removeItem(splitHoldKey(BUYER, HOLD_LINE))
      const before = p.shown.length
      await p.open()
      await vi.waitFor(() => expect(p.shown.slice(before).some((s) => s.view.step === 'method')).toBe(true))
      p.shown.slice(before).find((s) => s.view.step === 'method')!.handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' }), { timeout: 5000 })
    })

    /** Evidence that never finds the hash the relay answered (A): it was dropped, or never existed. */
    const losingA = (w: World, B?: string) => ({
      ...w.evidence,
      transaction: async (_c: number, h: string) => (B && h === B ? (w.txs.get([...w.txs.keys()][0]!) ?? null) : null),
      receipt: async (_c: number, h: string) => (B && h === B ? { transactionHash: h as Hex, status: 'success' as const, blockNumber: 1n } : null)
    })
    const record = (status: 'SETTLED' | 'EXPIRED', txHash: string | null) =>
      ({ id: `0x${'a1'.repeat(32)}:0`, tradeId: null, contractAddress: null, itemId: null, registeredName: null, usdCents: 50, credits: 5, status, createdAt: 0, manaSettledWei: null, txHash, submittedTxHash: null }) as const

    it('completes from the node when its own hash is gone, by the indexed transaction that is this sale', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'none'
      const B = `0x${'b'.repeat(63)}2`
      // Found out right after its sale let the item's lock go, which the browser frees a moment later.
      const p = page(w, { split: splitOn, creditsCents: 50, lateLocks: true, services: { ...managed, manaEvidence: () => losingA(w, B) as never, creditRecordOf: async () => record('SETTLED', B) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' }), { timeout: 5000 })
      await vi.waitFor(() => expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toBeNull())
    })

    it('ends unbought when its own hash is gone and the node says its credit expired unspent, past the index\'s lag', async () => {
      on()
      const w = world()
      splitShop(w, undefined, 1_500)
      w.onChain.chainTime = 2_000
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'none'
      const p = page(w, {
        split: splitOn,
        creditsCents: 50,
        services: { ...managed, manaEvidence: () => losingA(w) as never, creditRecordOf: async () => record('EXPIRED', null), sleep: boundedSleep(w) }
      })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'failed' }), { timeout: 5000 })
      expect(p.events.some((e) => e.state === 'succeeded')).toBe(false)
    })

    it.each([
      ['gone', 'gone'],
      ['unreadable', 'throws']
    ] as const)('ends an expired split by the expiry kept with its sale when its hold is %s, once the chain proves it and the grace has run', async (_, hold) => {
      on()
      const w = world()
      splitShop(w, undefined, 1_500)
      w.onChain.chainTime = 2_000
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'none'
      const key = splitHoldKey(BUYER, HOLD_LINE)
      const getItem = Storage.prototype.getItem
      // From the first look at the node's record, the shared hold can't tell anything: removed, or every read of it fails.
      const lose = () => {
        if (hold === 'gone') localStorage.removeItem(key)
        else
          vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage, k: string) {
            if (k === key) throw new Error('storage read failed')
            return getItem.call(this, k)
          })
      }
      let lost = false
      const p = page(w, {
        split: splitOn,
        creditsCents: 50,
        services: {
          ...managed,
          manaEvidence: () => losingA(w) as never,
          creditRecordOf: async () => {
            if (!lost) (lost = true), lose()
            return record('EXPIRED', null)
          },
          sleep: boundedSleep(w)
        }
      })
      try {
        await p.open()
        ;(await p.until('method')).handlers.onPay?.('split')
        await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'failed' }), { timeout: 5000 })
        expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      } finally {
        vi.restoreAllMocks()
      }
    })

    it('keeps an older record\'s split pending, its expiry its own record never kept and no hold to say it, however long EXPIRED', async () => {
      on()
      const w = world()
      splitShop(w)
      w.onChain.chainTime = 4_000_000_000
      // A purchase recorded by a build that didn't keep the credit's expiry with its sale, its hold gone.
      const ledger = createLedger(() => w.storage)
      const sale = { buyer: BUYER, chainId: 137, manager: MANAGER, creditId: `0x${'e8'.repeat(32)}`, creditWei: '1', gapWei: '2', target: STORE, selector: '0x12345678' as Hex, callData: '0x' as Hex, hold: { line: HOLD_LINE, attempt: 'older' } }
      const hash = `0x${'f1'.repeat(32)}`
      expect(ledger.save({ id: 'abcdef01-0005', buyer: BUYER, items: [{ contract: CONTRACT, itemId: String(ITEM), quantity: 1 }], state: 'pending', createdAt: 1, updatedAt: 2, txHash: hash, split: sale })).toBe(true)
      let reads = 0
      const p = page(w, {
        split: splitOn,
        creditsCents: 50,
        services: { ...managed, creditRecordOf: async () => (reads++, record('EXPIRED', null)), sleep: () => (reads > 4 ? new Promise<void>(() => {}) : Promise.resolve(void (w.clock.now += 16 * 60_000))) }
      })
      await p.open()
      await vi.waitFor(() => expect(reads).toBeGreaterThan(4), { timeout: 5000 })
      expect(p.events.some((e) => e.state === 'failed')).toBe(false)
      expect(createLedger(() => w.storage).load(BUYER).find((r) => r.id === 'abcdef01-0005')?.state).toBe('pending')
    })

    it.each([
      ['after its own revert', 'reverted'],
      ['with its own hash gone', 'none']
    ] as const)('starts the grace only once the chain reaches its credit\'s expiry, %s, then ends it', async (_, confirm) => {
      on()
      const w = world()
      // Spendable until 1,500 s; the chain's finalized time is 1,200 s until the third wait, then 1,500 s.
      splitShop(w, undefined, 1_500)
      w.onChain.chainTime = 1_200
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = confirm
      let sleeps = 0
      const readAt: number[] = []
      const p = page(w, {
        split: splitOn,
        creditsCents: 50,
        services: {
          ...managed,
          ...(confirm === 'none' ? { manaEvidence: () => losingA(w) as never } : {}),
          creditRecordOf: async () => (readAt.push(sleeps), record('EXPIRED', null)),
          sleep: () => {
            if (++sleeps > 8) return new Promise<void>(() => {})
            w.clock.now += 16 * 60_000
            if (sleeps === 3) w.onChain.chainTime = 1_500
            return Promise.resolve()
          }
        }
      })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'failed' }), { timeout: 5000 })
      // Proven at the read after the third wait; the grace (15 minutes) runs past the next one, never before.
      expect(readAt.at(-1)).toBeGreaterThanOrEqual(4)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it('stays pending while neither its hash nor the node says anything', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'none'
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => losingA(w) as never, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
      expect(readSplitHold(BUYER, HOLD_LINE)).not.toBeNull()
    })

    const keysOf = (storage: Storage) => Array.from({ length: storage.length }, (_, i) => storage.key(i) ?? '')

    it('keeps a pending split apart from what an older build reads: nothing under the Credits records', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      const id = p.events.at(-1)!.operation
      const keys = keysOf(w.storage)
      expect(keys.some((k) => k.startsWith('dcl-inworld-shop:record:v1:') && k.endsWith(id))).toBe(false)
      expect(keys.some((k) => k.startsWith('dcl-inworld-shop:record:split-v1:') && k.endsWith(id))).toBe(true)
    })

    it('reads a split as the purchase over a Credits copy of it left beside it, older or newer', () => {
      const w = world()
      const ledger = createLedger(() => w.storage)
      const base = { id: 'abcdef01-0001', buyer: BUYER, items: [{ contract: CONTRACT, itemId: String(ITEM), quantity: 1 }], state: 'pending' as const, createdAt: 1, updatedAt: 2 }
      const sale = { buyer: BUYER, chainId: 137, manager: MANAGER, creditId: `0x${'a1'.repeat(32)}`, creditWei: '1', gapWei: '2', target: STORE, selector: '0x12345678' as Hex, callData: '0x' as Hex }
      expect(ledger.save({ ...base, split: sale })).toBe(true)
      for (const updatedAt of [1, 99]) {
        w.storage.setItem(`dcl-inworld-shop:record:v1:${BUYER}:abcdef01-0001`, JSON.stringify({ ...base, state: 'cancelled', updatedAt }))
        expect(ledger.saved(BUYER, 'abcdef01-0001')).toMatchObject({ state: 'pending', split: { creditId: sale.creditId } })
      }
    })

    it('lets the item go when a reload takes over a split whose sale was never signed, and buys it again', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // The sale's signature never comes back on the first page.
      const original = w.wallet.request.bind(w.wallet)
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        if (args.method === 'eth_signTypedData_v4') return new Promise(() => {})
        return original(args)
      }) as typeof w.wallet.request
      const first = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await first.open()
      ;(await first.until('method')).handlers.onPay?.('split')
      await first.until('wallet')
      expect(readSplitHold(BUYER, HOLD_LINE)).not.toBeNull()
      // A reload takes the purchase over: provably never sent, so its credit and its hold on the item go.
      w.wallet.request = original as typeof w.wallet.request
      const again = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await again.open()
      await vi.waitFor(() => expect(readSplitHoldRecord(BUYER, HOLD_LINE)).toBeNull())
      expect(w.relay.posts).toHaveLength(0)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(true)
      // And the next BUY claims the item.
      const next = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await next.open()
      ;(await next.until('method')).handlers.onPay?.('split')
      await next.until('success')
    })

    it('clears a hold its own finished purchase left behind before buying, and never another attempt\'s', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // A cancelled purchase of this page's, whose hold on the item stayed (its cleanup found the item busy).
      const ledger = createLedger(() => w.storage)
      const sale = { buyer: BUYER, chainId: 137, manager: MANAGER, creditId: `0x${'e5'.repeat(32)}`, creditWei: '1', gapWei: '2', target: STORE, selector: '0x12345678' as Hex, callData: '0x' as Hex, hold: { line: HOLD_LINE, attempt: 'stranded' } }
      expect(ledger.save({ id: 'abcdef01-0002', buyer: BUYER, items: [{ contract: CONTRACT, itemId: String(ITEM), quantity: 1 }], state: 'cancelled', createdAt: 1, updatedAt: 2, split: sale })).toBe(true)
      expect(writeSplitHold(BUYER, HOLD_LINE, { ...webHold, attempt: 'stranded', creditId: sale.creditId })).toBe(true)
      // The item's lock, let go by the read that found the hold, frees a moment later, as in a real browser.
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed, lateLocks: true })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('success')
    })

    it('counts a split of this page\'s still unsettled as one that may spend the allowance, and keeps its hold', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // This page's own purchase of another item, its record still pending: its hold is what holds the allowance.
      const ledger = createLedger(() => w.storage)
      const sale = { buyer: BUYER, chainId: 137, manager: MANAGER, creditId: `0x${'e7'.repeat(32)}`, creditWei: '1', gapWei: '2', target: STORE, selector: '0x12345678' as Hex, callData: '0x' as Hex, hold: { line: OTHER_LINE, attempt: 'live' } }
      expect(ledger.save({ id: 'abcdef01-0004', buyer: BUYER, items: [{ contract: CONTRACT, itemId: '8', quantity: 1 }], state: 'pending', createdAt: 1, updatedAt: 2, split: sale })).toBe(true)
      expect(writeSplitHold(BUYER, OTHER_LINE, { ...otherHold, attempt: 'live', creditId: sale.creditId })).toBe(true)
      const p = page(w, { split: splitOn, creditsCents: 50, services: managed })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      expect((await p.until('failed')).view).toMatchObject({ message: expect.stringContaining('Another purchase with Credits and MANA') })
      expect(readSplitHold(BUYER, OTHER_LINE)).toMatchObject({ attempt: 'live' })
      expect(w.relay.posts).toHaveLength(0)
    })

    it('carries its sale\'s terms in the shared hold, so the web Shop\'s Check again keeps it held on a foreign hash', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      // The relay answers the hash of some other transaction (successful), never this sale's.
      w.onChain.foreignHash = true
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      const hold = readSplitHoldRecord(BUYER, HOLD_LINE)!
      expect(hold.sale).toMatchObject({ creditId: `0x${'a1'.repeat(32)}`, manager: MANAGER, target: STORE })
      // What the web Shop's Check again reads, given that foreign hash: nothing attributable, so it stays held.
      const foreign = [...w.txs.keys()][0]!
      const reader = { ...w.chain, transaction: (c: number, h: string) => w.evidence.transaction(c, h) }
      expect(await settleSplitHold({ ...hold, txHash: foreign }, { account: BUYER, reader: reader as never, client: w.shop.client })).toBeNull()
    })

    /** The relayed execution at `hash`, signed again: the same terms in other bytes (another envelope). */
    const resigned = (w: World) => {
      const posted = [...w.txs.values()][0]!
      const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: posted.input })
      return { to: posted.to, input: encodeExecuteMetaTransaction('functionData', BUYER, meta.args[1] as Hex, `0x${'22'.repeat(65)}` as Hex) }
    }

    it('keeps a split held, its credit kept, when a revert carries its terms in bytes it never sent', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      const evidence = { ...w.evidence, transaction: async (c: number, h: string) => (w.txs.has(h.toLowerCase()) ? resigned(w) : w.evidence.transaction(c, h)) }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => evidence as never, creditRecordOf: async () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
      expect(p.events.some((e) => e.state === 'failed')).toBe(false)
    })

    it('completes a split whose own bytes reverted when the node settled its credit in a replay that is this sale', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      const B = `0x${'c'.repeat(63)}3`
      const evidence = {
        ...w.evidence,
        transaction: async (c: number, h: string) => (h === B ? resigned(w) : w.evidence.transaction(c, h)),
        receipt: async (c: number, h: string) => (h === B ? { transactionHash: h as Hex, status: 'success' as const, blockNumber: 1n } : w.evidence.receipt(c, h))
      }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, manaEvidence: () => evidence as never, ...settledIn(() => B) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      // Published with the replay's hash, never the reverted one it sent.
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded', txHash: B }), { timeout: 5000 })
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    /** The useCredits spending this split's credit (`creditId`, its share; the rest the gap) on the store's item `itemId`. */
    const useCreditsFor = (itemId: string, creditId = `0x${'a1'.repeat(32)}`) => {
      const share = (BigInt(PRICE) * 50n) / 120n
      const credit = { id: creditId, amount: share.toString(), availableAmount: share.toString(), expiresAt: Math.floor(Date.now() / 1000) + 900, signature: `0x${'cc'.repeat(65)}`, contract: MANAGER }
      return encodeUseCredits(buildStoreUseCreditsArgs(STORE, [{ collection: BOOK.collection, itemId, priceWei: PRICE }], BUYER, [credit], share.toString(), { maxUncreditedValue: BigInt(PRICE) - share }))
    }
    /** A successful transaction put on chain at `hash`. */
    const minedAt = (w: World, hash: string, tx: { to: string; input: Hex; from?: string }) => {
      w.txs.set(hash, tx)
      w.chain.receipts.set(hash, 'success')
      return hash
    }
    /** The useCredits this split relayed: its own call, unwrapped. */
    const relayedCall = (w: World) => {
      const body = w.relay.posts[0] as { transactionData: { params: [string, Hex] } }
      return decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: body.transactionData.params[1] }).args[1] as Hex
    }

    it.each([
      ['its answer lost', 'lost'],
      ['its own bytes reverted', 'reverted']
    ] as const)('keeps a split held, %s, when the node settles its credit in a transaction that doesn\'t spend it for this buyer', async (_, how) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      if (how === 'lost') Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      else w.relay.state.confirm = 'reverted'
      // Another account's useCredits: a node record that points at it is wrong, not where this credit went.
      const S = minedAt(w, `0x${'e'.repeat(63)}5`, { to: MANAGER, input: encodeExecuteMetaTransaction('functionData', `0x${'cc'.repeat(20)}`, useCreditsFor('8'), `0x${'11'.repeat(65)}` as Hex) })
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, ...settledIn(() => S) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(p.events.some((e) => e.state === 'failed' || e.state === 'succeeded')).toBe(false)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it.each([
      ['its own bytes reverted', 'reverted', 'reverted'],
      ['its own bytes reverted', 'reverted', null],
      ['its answer lost', 'lost', 'reverted'],
      ['its answer lost', 'lost', null]
    ] as const)('keeps a split held, %s, when the node settles its credit in the buyer\'s own call for another item that isn\'t seen to succeed (%s / %s)', async (_, how, status) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      if (how === 'lost') Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      else w.relay.state.confirm = 'reverted'
      // The buyer's own call of this credit, for another item: reverted, or not mined yet. It spent nothing provably.
      const E = `0x${'e'.repeat(63)}9`
      w.txs.set(E, { to: MANAGER, input: encodeExecuteMetaTransaction('functionData', BUYER, useCreditsFor('8'), `0x${'11'.repeat(65)}` as Hex) })
      if (status) w.chain.receipts.set(E, status)
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, ...settledIn(() => E) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 50))
      expect(p.events.some((e) => e.state === 'failed' || e.state === 'succeeded')).toBe(false)
      expect(p.shown.some((s) => s.view.step === 'failed')).toBe(false)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it('ends an own-reverted split as spent elsewhere when the node settles its credit in the buyer\'s own call for another item', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      w.relay.state.confirm = 'reverted'
      const E = minedAt(w, `0x${'e'.repeat(63)}6`, { to: MANAGER, input: encodeExecuteMetaTransaction('functionData', BUYER, useCreditsFor('8'), `0x${'11'.repeat(65)}` as Hex) })
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, ...settledIn(() => E) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      // Seen live, it ends the purchase with that said: nothing bought, and nothing to give back.
      const ended = await p.until('failed')
      expect(ended.view).toMatchObject({ message: expect.stringContaining('spent by another transaction') })
      expect(p.events.some((e) => e.state === 'succeeded')).toBe(false)
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it.each([
      ['is this very sale: bought', 'this', 'succeeded'],
      ['spends its credit on another item: spent elsewhere', 'other', 'failed']
    ] as const)('reads a useCredits the buyer\'s own wallet sent, by its sender, when the node settles the credit in one that %s', async (_, which, state) => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })
      const D = `0x${'d'.repeat(63)}7`
      // Sent by the buyer's own wallet, not relayed: only its sender says whose it is.
      const direct = () => minedAt(w, D, { to: MANAGER, input: which === 'this' ? relayedCall(w) : useCreditsFor('8'), from: BUYER })
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, ...settledIn(direct) } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state }), { timeout: 5000 })
      if (state === 'succeeded') expect(p.events.at(-1)).toMatchObject({ txHash: D })
      expect(w.shop.log.some((q) => q.name === 'cancelCreditAuthorizations')).toBe(false)
    })

    it('keeps the identity of the bytes it sends before they go, in its record and the shared hold', async () => {
      on()
      const w = world()
      splitShop(w)
      w.chain.allowances.set(`137:${BUYER}:${MANAGER}`, maxUint256)
      let atPost: string | undefined
      const fetchImpl = (async (url: string, init?: RequestInit) => {
        atPost = readSplitHoldRecord(BUYER, HOLD_LINE)?.sale?.envelope
        return w.relay.fetchImpl(url, init)
      }) as unknown as typeof fetch
      const rail = { relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, rail: () => rail } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('success')
      const sent = (w.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params[1]
      expect(atPost).toBe(keccak256(sent))
    })

    it('reserves nothing and asks nothing of the wallet without Web Locks', async () => {
      on()
      const w = world()
      splitShop(w)
      const p = page(w, { split: splitOn, creditsCents: 50, services: { ...managed, locks: () => null } })
      await p.open()
      ;(await p.until('method')).handlers.onPay?.('split')
      await p.until('failed')
      expect(w.shop.log.some((q) => q.name === 'authorizeCreditBatch')).toBe(false)
      expect(signatures(w)).toHaveLength(0)
    })

    it('offers no split for an offer the node doesn\'t mark splittable', async () => {
      on()
      const p = page(world(), { split: splitOn, creditsCents: 50, offer: (s) => ({ ...storeMint(s), splittable: false }) })
      await p.open()
      expect((await p.until('method')).view).not.toHaveProperty('split')
    })
  })

  describe('authorizing MANA', () => {
    it('asks a first purchase at the venue for the allowance, relays the approve, then the sale', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      const auth = await p.until('authorize')
      expect(auth.view).toMatchObject({ step: 'authorize', venue: 'the Collection Store', network: 'Polygon', required: BigInt(PRICE), state: 'ready' })
      auth.handlers.onAuthorize?.()
      await p.until('success')
      // The approve went through the relay, not as a send from the wallet: the purchase's relay transport lets it pass.
      expect(relayedTo(w)).toEqual([MANA, STORE])
      expect(w.wallet.sent).toHaveLength(0)
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' })
    })

    it('says to confirm in the wallet while it asks for each signature, then shows the step it showed before', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await p.until('success')
      const steps = p.shown.map((s) => (s.view.step === 'authorize' ? `authorize:${s.view.state}` : s.view.step))
      // The approve's signature over Authorize MANA (back to it once signed), then the sale's over Processing.
      const approve = steps.indexOf('authorize:waiting')
      expect(steps.slice(approve, approve + 3)).toEqual(['authorize:waiting', 'wallet', 'authorize:waiting'])
      const sale = steps.lastIndexOf('wallet')
      expect(steps[sale - 1]).toBe('processing')
      expect(steps[sale + 1]).toBe('processing')
      expect(steps.filter((s) => s === 'wallet')).toHaveLength(2)
    })

    it('lets the buyer cancel Authorize MANA from Confirm in your wallet while the approve waits on a wallet that never answers', async () => {
      const w = world()
      const original = w.wallet.request.bind(w.wallet)
      let answer: () => void = () => {}
      const held = new Promise<void>((r) => (answer = r))
      w.wallet.request = (async (args: { method: string; params?: unknown[] }) => {
        if (args.method === 'eth_signTypedData_v4') await held
        return original(args)
      }) as typeof w.wallet.request
      const p = page(w)
      await p.payMana()
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      const asking = await p.until('wallet')
      expect(asking.view).toEqual({ step: 'wallet', close: 'Cancel' })
      asking.handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      // The wallet answers late: nothing is relayed, the approve included.
      answer()
      await new Promise((r) => setTimeout(r, 30))
      expect(relayedTo(w)).toEqual([])
    })

    it('never says to confirm in a wallet that signs without asking (an in-app one), paying Credits or the MANA it holds', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w, { kind: 'managed', manaBalance: 0n })
      await p.open()
      ;(await p.until('confirm')).handlers.onConfirm?.()
      await vi.waitFor(() => expect(p.shown.length).toBeGreaterThan(3))
      expect(p.shown.some((s) => s.view.step === 'wallet')).toBe(false)
      // Paying MANA: its in-app signer signs once and the sale is relayed, still with no wallet step.
      const m = world({ allowance: maxUint256 })
      const q = page(m, { kind: 'managed' })
      await q.payMana()
      await q.until('success')
      expect(q.shown.some((s) => s.view.step === 'wallet')).toBe(false)
      expect(signatures(m)).toHaveLength(1)
      expect(relayedTo(m)).toEqual([STORE])
    })

    it('takes an in-app wallet’s first MANA purchase through Authorize MANA: the approve, then the sale, both relayed', async () => {
      // No allowance yet: the guard lets the approve go only from the buyer's AUTHORIZE, a managed wallet's too.
      const w = world()
      const p = page(w, { kind: 'managed' })
      await p.payMana()
      const auth = await p.until('authorize')
      expect(auth.view).toMatchObject({ step: 'authorize', venue: 'the Collection Store', required: BigInt(PRICE) })
      expect(relayedTo(w)).toEqual([])
      auth.handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, STORE])
      expect(w.wallet.sent).toHaveLength(0)
      expect(p.shown.some((s) => s.view.step === 'wallet')).toBe(false)
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' })
    })

    it('sends nothing for an in-app wallet that cancels Authorize MANA', async () => {
      const w = world()
      const p = page(w, { kind: 'managed' })
      await p.payMana()
      ;(await p.until('authorize')).handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      await new Promise((r) => setTimeout(r, 30))
      expect(relayedTo(w)).toEqual([])
      expect(signatures(w)).toHaveLength(0)
    })

    it('doesn’t ask again once the allowance stands: one signature, one relayed sale', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      await p.payMana()
      await p.until('success')
      expect(p.shown.some((s) => s.view.step === 'authorize')).toBe(false)
      expect(signatures(w)).toHaveLength(1)
      expect(relayedTo(w)).toEqual([STORE])
    })

    it('never starts the sale after a cancel, however late the approval confirms', async () => {
      const w = world()
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      const slow = (async (url: string, init?: RequestInit) => {
        await held
        return w.relay.fetchImpl(url, init)
      }) as unknown as typeof fetch
      const p = page(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true }) } })
      await p.payMana()
      const auth = await p.until('authorize')
      auth.handlers.onAuthorize?.()
      await p.until('authorize')
      await vi.waitFor(() => expect(signatures(w)).toHaveLength(1))
      // Cancelled while the approve is on its way: it may still land, the sale never goes.
      p.shown.at(-1)!.handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
      release()
      await new Promise((r) => setTimeout(r, 50))
      expect(relayedTo(w)).toEqual([MANA])
      expect(signatures(w)).toHaveLength(1)
      expect(w.wallet.sent).toHaveLength(0)
    })

    it('moves on once the allowance is set, and a late CANCEL from that step can’t end a sale on its way', async () => {
      const w = world()
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      // The sale's relay request waits; its receipt never comes (the relay took it and nothing more is known).
      w.relay.state.confirm = 'none'
      const slow = (async (url: string, init?: RequestInit) => {
        const target = String((JSON.parse(String(init?.body)) as { transactionData: { params: unknown[] } }).transactionData.params[0]).toLowerCase()
        if (target === STORE) await held
        return w.relay.fetchImpl(url, init)
      }) as unknown as typeof fetch
      const p = page(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }) } })
      await p.payMana()
      const auth = await p.until('authorize')
      auth.handlers.onAuthorize?.()
      // The approve relayed and the sale signed and kept as gone: its relay request is the one held, and the purchase
      // already shows as in progress, closable.
      await vi.waitFor(() => expect(signatures(w)).toHaveLength(2))
      expect(relayedTo(w)).toEqual([MANA])
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('pending'))
      // The step's own CANCEL, pressed late (a stale view): nothing.
      auth.handlers.onClose()
      release()
      await p.until('pending')
      expect(relayedTo(w)).toEqual([MANA, STORE])
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
      const op = p.events.at(-1)!.operation
      p.shown.at(-1)!.handlers.onClose()
      expect(await p.open()).toMatchObject({ operation: op, state: 'pending' })
      expect(signatures(w)).toHaveLength(2)
    })

    it.each([
      ['the first allowance read fails', (calls: number) => (calls === 1 ? 'fail' : 0n)],
      ['the allowance reads enough, then none', (calls: number) => (calls === 1 ? maxUint256 : 0n)]
    ] as const)('never approves without the buyer’s AUTHORIZE when %s', async (_what, allowance) => {
      const w = world()
      const call = w.chain.call.bind(w.chain)
      let reads = 0
      w.chain.call = async (chainId, to, data) => {
        if (data.startsWith('0xdd62ed3e')) {
          const answer = allowance(++reads)
          if (answer === 'fail') throw new Error('rpc down')
          w.chain.allowances.set(`137:${BUYER}:${STORE}`, answer)
        }
        return call(chainId, to, data)
      }
      const p = page(w)
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true })
      expect(p.shown.some((x) => x.view.step === 'authorize')).toBe(false)
      // No approve reached the wallet: no signature of MANA's domain, no send to MANA; and nothing went to the relay.
      const approveSigned = signatures(w).some((q) => String(q.params?.[1]).toLowerCase().includes(MANA))
      expect(approveSigned).toBe(false)
      expect(w.wallet.sent).toHaveLength(0)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('never sends the approve from the wallet when the relay refuses it: it says so, and AUTHORIZE tries again', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      w.relay.state.mode = 'refuse'
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: "The authorization didn't go through. Try again." }))
      expect(w.wallet.requests.filter((q) => q.method === 'eth_sendTransaction')).toEqual([])
      expect(relayedTo(w)).toEqual([MANA])
      w.relay.state.mode = 'ok'
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, MANA, STORE])
      expect(w.wallet.sent).toHaveLength(0)
    })

    it('says an approve whose answer was lost couldn’t be confirmed; once it has landed, TRY AGAIN asks for no new signature', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      // The relay sends the approve (it lands) and its answer is lost.
      w.relay.state.mode = 'fail-after-send'
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() =>
        expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: "We couldn't confirm the authorization, and your purchase hasn't been submitted. Try again." })
      )
      expect(w.wallet.requests.filter((q) => q.method === 'eth_sendTransaction')).toEqual([])
      expect(signatures(w)).toHaveLength(1)
      w.relay.state.mode = 'ok'
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await p.until('success')
      // The approve once, then the sale: no second approve signed or relayed.
      expect(signatures(w)).toHaveLength(2)
      expect(relayedTo(w)).toEqual([MANA, STORE])
      expect(w.wallet.sent).toHaveLength(0)
    })

    // A relay's words are never the buyer's: a lost answer that says "cancelled" still may have landed, and a refusal
    // that says "rejected" is the relay's, with its limit when it gives one.
    it.each([
      [
        'the relay’s answer',
        (w: World): void => {
          Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504, failBody: { ok: false, error: 'unknown', message: 'Request cancelled' } })
        }
      ],
      [
        'the transport',
        (w: World): void => {
          const relay = w.relay.fetchImpl
          let lost = true
          w.relay.fetchImpl = (async (...args: Parameters<typeof relay>) => {
            const res = await relay(...args)
            if (!lost) return res
            lost = false
            throw new Error('The request was cancelled')
          }) as typeof relay
        }
      ]
    ] as const)('says an approve whose answer was lost couldn’t be confirmed when %s says “cancelled”, sends no sale, and TRY AGAIN finds it landed', async (_what, lose) => {
      const w = world()
      const p = page(w)
      await p.payMana()
      lose(w)
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() =>
        expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: "We couldn't confirm the authorization, and your purchase hasn't been submitted. Try again." })
      )
      expect(w.wallet.requests.filter((q) => q.method === 'eth_sendTransaction')).toEqual([])
      expect(relayedTo(w)).toEqual([MANA])
      expect(signatures(w)).toHaveLength(1)
      w.relay.state.mode = 'ok'
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await p.until('success')
      expect(signatures(w)).toHaveLength(2)
      expect(relayedTo(w)).toEqual([MANA, STORE])
      expect(w.wallet.sent).toHaveLength(0)
    })

    it.each([
      ['a refusal it marked as not sent', { message: 'Transaction rejected by the relay' }, "The authorization didn't go through. Try again."],
      ['a limit it reached', { error: 'quota_reached', quota: 30, message: 'Transaction rejected by the relay: quota reached' }, /^You've used all 30 fee-free transactions this account gets in 24 hours\./]
    ] as const)('reads %s on an approve as the relay’s, though its words say “rejected”, and sends nothing from the wallet', async (_what, refuseBody, says) => {
      const w = world()
      const p = page(w)
      await p.payMana()
      Object.assign(w.relay.state, { mode: 'refuse', refuseStatus: 429, refuseBody })
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed' }))
      expect((p.shown.at(-1)!.view as { message: string }).message).toMatch(says)
      expect(w.wallet.requests.filter((q) => q.method === 'eth_sendTransaction')).toEqual([])
      expect(relayedTo(w)).toEqual([MANA])
    })

    it('says the relay is off by the time AUTHORIZE is pressed, offers only CLOSE, and asks for nothing: no signature, post or send', async () => {
      const w = world()
      // The rail names no setting of its own: the deployment's decides, on while the purchase is quoted.
      const p = page(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: w.relay.fetchImpl }) } })
      await p.payMana()
      const auth = await p.until('authorize')
      ;(window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__ = { gasless: false }
      try {
        auth.handlers.onAuthorize?.()
        await vi.waitFor(() =>
          expect(p.shown.at(-1)?.view).toMatchObject({
            step: 'authorize',
            state: 'failed',
            retry: false,
            message: "Fee-free transactions aren't available right now, so nothing was sent and your purchase hasn't been submitted."
          })
        )
      } finally {
        delete (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__
      }
      // Nothing to press again: a stray AUTHORIZE, the relay on again, asks for nothing and draws nothing new.
      const drawn = p.shown.length
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await new Promise((resolve) => setTimeout(resolve, 20))
      expect(p.shown).toHaveLength(drawn)
      expect(signatures(w)).toHaveLength(0)
      expect(w.wallet.requests.filter((q) => q.method === 'eth_sendTransaction')).toEqual([])
      expect(w.relay.posts).toHaveLength(0)
      // CLOSE ends the purchase, unsent.
      p.shown.at(-1)!.handlers.onClose()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'cancelled' }))
    })

    it('goes through the relay its rail names on, the deployment’s off', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      const auth = await p.until('authorize')
      ;(window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__ = { gasless: false }
      try {
        auth.handlers.onAuthorize?.()
        await p.until('success')
      } finally {
        delete (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__
      }
      expect(relayedTo(w)).toEqual([MANA, STORE])
      expect(w.wallet.sent).toHaveLength(0)
    })

    it('asks for no approve when one landed after the purchase asked for it: the sale goes', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      const auth = await p.until('authorize')
      // Another window's approve, in place before this AUTHORIZE.
      w.chain.allowances.set(`137:${BUYER}:${STORE}`, maxUint256)
      auth.handlers.onAuthorize?.()
      await p.until('success')
      expect(signatures(w)).toHaveLength(1)
      expect(relayedTo(w)).toEqual([STORE])
    })

    it('says what an approve that isn’t in place leaves: declined, a relay limit, still confirming, unconfirmed, not sent, or the relay off', () => {
      expect(authorizeFailure(Object.assign(new Error('User rejected the request.'), { code: 4001 }))).toBe('You declined the authorization in your wallet.')
      expect(authorizeFailure(new GaslessUnavailableError('quota', 'relayer-rejected', { error: 'quota_reached', quota: 30 }))).toMatch(/^You've used all 30 fee-free transactions/)
      expect(authorizeFailure(new TxPendingError('0x01', 'The authorization'))).toBe("Your authorization is still confirming, and your purchase hasn't been submitted. Try again in a moment.")
      expect(authorizeFailure(new GaslessUnavailableError('lost', 'relayer-unreachable'))).toBe("We couldn't confirm the authorization, and your purchase hasn't been submitted. Try again.")
      expect(authorizeFailure(new GaslessUnavailableError('refused', 'relayer-rejected'))).toBe("The authorization didn't go through. Try again.")
      // The relay off says so, and asks for nothing again: not a refusal to try once more.
      expect(authorizeFailure(new GaslessUnavailableError('off', 'disabled'))).toBe("Fee-free transactions aren't available right now, so nothing was sent and your purchase hasn't been submitted.")
      // The relay's words are never read as the buyer's decline.
      expect(authorizeFailure(new GaslessUnavailableError('Request cancelled', 'relayer-unreachable'))).toBe("We couldn't confirm the authorization, and your purchase hasn't been submitted. Try again.")
      expect(authorizeFailure(new GaslessUnavailableError('Rejected by relay', 'relayer-rejected'))).toBe("The authorization didn't go through. Try again.")
      expect(authorizeFailure(new GaslessUnavailableError('Rejected by relay', 'relayer-rejected', { error: 'quota_reached', quota: 30 }))).toMatch(/^You've used all 30 fee-free transactions/)
      expect(authorizeFailure(new SignatureDeclinedError('Signature declined'))).toBe('You declined the authorization in your wallet.')
    })

    it('says a declined approval, and AUTHORIZE tries again', async () => {
      const w = world()
      const p = page(w)
      await p.payMana()
      w.wallet.next = 'reject'
      ;(await p.until('authorize')).handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', state: 'failed', message: 'You declined the authorization in your wallet.' }))
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await p.until('success')
    })
  })

  describe('sending the sale', () => {
    it('isn’t offered with the relay off: the sale goes only through the relay', async () => {
      const w = world({ gasless: false })
      const p = page(w)
      await p.open()
      await p.until('confirm')
    })

    it('sends nothing from the wallet when the relay refuses it, and says why, with TRY AGAIN', async () => {
      const w = world({ allowance: maxUint256 })
      Object.assign(w.relay.state, { mode: 'refuse', refuseStatus: 429, refuseBody: { error: 'quota_reached', quota: 30 } })
      const p = page(w)
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true })
      expect((failed.view as { message: string }).message).toContain("You've used all 30 fee-free transactions this account gets in 24 hours.")
      expect(failed.view).not.toHaveProperty('switchTo')
      expect(w.wallet.sent).toHaveLength(0)
      expect(relayedTo(w)).toEqual([STORE])
    })

    it.each([
      ['a refusal without the relay’s evidence', (w: World) => Object.assign(w.relay.state, { mode: 'refuse', refuseEvidence: false })],
      ['an answer lost after the relay took it', (w: World) => Object.assign(w.relay.state, { mode: 'fail-after-send', failStatus: 504 })],
      ['a relay that doesn’t answer', (w: World) => Object.assign(w.relay.state, { mode: 'down' })]
    ])('follows a sale after %s, checking it on chain, and never sends it from the wallet', async (_what, set) => {
      const w = world({ allowance: maxUint256 })
      set(w)
      const p = page(w)
      await p.payMana()
      const pending = await p.until('pending')
      expect(pending.view).toMatchObject({ step: 'pending', check: 'ready', message: 'Checking your purchase. You can close this window.' })
      expect(w.wallet.sent).toHaveLength(0)
      expect(relayedTo(w)).toEqual([STORE])
    })

    it('ends a sale whose signature the buyer declined as not bought, with TRY AGAIN', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      w.wallet.next = 'reject'
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true })
      expect(relayedTo(w)).toEqual([])
    })

    it.each([
      ['the signature’s checkpoint', '"stage":"signing"'],
      ['the relay request’s checkpoint', '"stage":"dispatched"']
    ])('sends nothing when %s can’t be kept', async (_what, marker) => {
      const w = world({ allowance: maxUint256 })
      const storage = memoryStorage((key, value) => key.includes(':record:') && value.includes(marker))
      const p = page(w, { storage })
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true })
      expect(relayedTo(w)).toEqual([])
      expect(w.wallet.sent).toHaveLength(0)
    })

    it('buys a creator’s listing priced in MANA, through the marketplace', async () => {
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${BOOK.marketplace.contract.toLowerCase()}`, maxUint256)
      // One signed listing, read the same at the quote and at BUY (the fixture stamps its times when built).
      const listing = manaTrade()
      const p = page(w, { offer: manaListingOffer, trade: () => listing })
      await p.payMana()
      await p.until('success')
      expect(relayedTo(w)).toEqual([BOOK.marketplace.contract.toLowerCase()])
    })

    it('asks for a new confirmation when the listing it would accept isn’t the one shown, even at the same price', async () => {
      const w = world()
      w.chain.allowances.set(`137:${BUYER}:${BOOK.marketplace.contract.toLowerCase()}`, maxUint256)
      let reads = 0
      // The same price, another signed listing: only the sale's own bytes tell them apart.
      const shown = manaTrade()
      const other = { ...shown, signature: `0x${'cd'.repeat(65)}` }
      const p = page(w, { offer: manaListingOffer, trade: () => (++reads === 1 ? shown : other) })
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true, message: 'Its price or terms changed. Try again to see the new ones. No MANA was spent.' })
      expect(w.wallet.requests.some((q) => q.method === 'eth_signTypedData_v4' || q.method === 'eth_sendTransaction')).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('asks for a new confirmation when the sale changed since it was shown', async () => {
      const w = world({ allowance: maxUint256 })
      let reads = 0
      const p = page(w, { priceWei: () => (++reads === 1 ? PRICE : '2500000000000000000') })
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true })
      expect((failed.view as { message: string }).message).toMatch(/price/i)
      expect(w.wallet.requests.some((q) => q.method === 'eth_signTypedData_v4' || q.method === 'eth_sendTransaction')).toBe(false)
    })
  })

  describe('a sale whose answer was lost', () => {
    const NONCE_KEY = `${STORE}:${BUYER}`
    /** The first send, lost; then CHECK AGAIN past RETRY_AFTER_MS: the page now offers RETRY. */
    const lost = async (w: World, p: ReturnType<typeof page>) => {
      w.relay.state.mode = 'down'
      await p.payMana()
      const pending = await p.until('pending')
      w.relay.state.mode = 'ok'
      w.clock.now += RETRY_AFTER_MS
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      return p.shown.at(-1)!
    }

    it('ends bought once the chain shows the very execution it signed, and not bought once its nonce went elsewhere', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      w.relay.state.mode = 'fail-after-send'
      await p.payMana()
      const pending = await p.until('pending')
      // The relay ran it at N after all: the nonce moved, and the venue logged our call from the transaction we signed.
      const [hash, tx] = [...w.txs.entries()][0]
      w.chain.nonces.set(NONCE_KEY, 1n)
      w.onChain.executions = [{ user: BUYER, call: decodeCall(tx.input), txHash: hash as Hex, blockNumber: 1050n, logIndex: 0 }]
      w.onChain.finalized = 1100n
      pending.handlers.onCheckAgain?.()
      await p.until('success')
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded', txHash: hash })

      const w2 = world({ allowance: maxUint256 })
      const p2 = page(w2)
      w2.relay.state.mode = 'down'
      await p2.payMana()
      const pending2 = await p2.until('pending')
      // N went to another call by the buyer, and nothing of ours ran: it can never run.
      w2.chain.nonces.set(NONCE_KEY, 1n)
      w2.onChain.executions = [{ user: BUYER, call: '0xbeef', txHash: ('0x' + 'cd'.repeat(32)) as Hex, blockNumber: 1050n, logIndex: 3 }]
      w2.onChain.finalized = 1100n
      pending2.handlers.onCheckAgain?.()
      const failed = await p2.until('failed')
      expect(failed.view).toMatchObject({ message: "This purchase didn't go through. Nothing was bought and no MANA was spent." })
    })

    it('keeps checking while the chain can’t say: a range it can’t read, a read that leaves an execution out', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      w.relay.state.mode = 'down'
      await p.payMana()
      const pending = await p.until('pending')
      // N went to another call at 1060, then N+1 to this call, signed elsewhere.
      w.chain.nonces.set(NONCE_KEY, 2n)
      w.onChain.unlogged = [{ user: BUYER, call: '0xbeef', txHash: ('0x' + 'cd'.repeat(32)) as Hex, blockNumber: 1060n, logIndex: 0 }]
      w.onChain.executions = [{ user: BUYER, call: decodeCall((w.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params[1]), txHash: ('0x' + 'ab'.repeat(32)) as Hex, blockNumber: 1060n, logIndex: 1 }]
      w.onChain.finalized = 1100n
      // The block's logs can't be read.
      w.onChain.fail = true
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'ready' }))
      // Read, they leave out the execution at N and return only N+1: one execution where the nonce moved twice, so it
      // decides nothing, and offers no RETRY (N is gone).
      w.onChain.fail = false
      w.clock.now += RETRY_AFTER_MS
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'ready' }))
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
    })

    it('offers RETRY only after RETRY_AFTER_MS, and retries the same sale at the same nonce, through the relay only', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      w.relay.state.mode = 'down'
      await p.payMana()
      const pending = await p.until('pending')
      pending.handlers.onCheckAgain?.()
      await new Promise((r) => setTimeout(r, 30))
      expect(p.shown.at(-1)?.view).not.toHaveProperty('retry')
      w.relay.state.mode = 'ok'
      w.clock.now += RETRY_AFTER_MS
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true, message: 'You can retry this same purchase fee-free. It can complete only once.' }))
      const op = p.events.at(-1)!.operation
      p.shown.at(-1)!.handlers.onRetry?.()
      await p.until('success')
      // One signature, at the first nonce; the retry relayed exactly what it signed, with nothing asked of the wallet.
      expect(signedNonces(w)).toEqual(['0'])
      expect(relayedTo(w)).toEqual([STORE, STORE])
      expect(w.relay.posts[1]).toEqual(w.relay.posts[0])
      expect(w.wallet.sent).toHaveLength(0)
      expect(p.events.at(-1)).toMatchObject({ operation: op, state: 'succeeded' })
    })

    it('waits RETRY_AFTER_MS again after a retry that got no answer, from that retry', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      const retry = await lost(w, p)
      w.relay.state.mode = 'down'
      retry.handlers.onRetry?.()
      await vi.waitFor(() => expect(w.relay.posts).toHaveLength(2))
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('pending'))
      // Just short of the wait after the retry (the first send went long before): CHECK AGAIN offers no RETRY yet.
      w.clock.now += RETRY_AFTER_MS - 1
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'ready' }))
      expect(p.shown.at(-1)?.view).not.toHaveProperty('retry')
      w.clock.now += 1
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
    })

    it('waits RETRY_AFTER_MS again after a retry the relay refused, from that refused request', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      const retry = await lost(w, p)
      w.relay.state.mode = 'refuse'
      retry.handlers.onRetry?.()
      await vi.waitFor(() => expect(w.relay.posts).toHaveLength(2))
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('pending'))
      // The refused request left the record, and still counts: CHECK AGAIN at once offers no RETRY.
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'ready' }))
      expect(p.shown.at(-1)?.view).not.toHaveProperty('retry')
      w.relay.state.mode = 'ok'
      w.clock.now += RETRY_AFTER_MS
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      expect(w.relay.posts).toHaveLength(2)
    })

    it('signs nothing when the first send landed just before the retry, and ends bought by it', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w)
      const retry = await lost(w, p)
      // The first send ran meanwhile: the nonce moved, and its execution is the one this page signed.
      const firstPayload = (w.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params[1]
      const landed = ('0x' + '5a'.repeat(32)) as Hex
      w.txs.set(landed, { to: STORE, input: firstPayload })
      w.chain.receipts.set(landed, 'success')
      w.chain.nonces.set(NONCE_KEY, 1n)
      w.onChain.executions = [{ user: BUYER, call: decodeCall(firstPayload), txHash: landed, blockNumber: 1050n, logIndex: 0 }]
      w.onChain.finalized = 1100n
      retry.handlers.onRetry?.()
      await p.until('success')
      expect(signedNonces(w)).toEqual(['0'])
      expect(relayedTo(w)).toEqual([STORE])
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded', txHash: landed })
    })

    it('settles a refused retry alone, and still ends bought by the first send', async () => {
      const w = world({ allowance: maxUint256 })
      // The watch reads the chain again on its own, every few milliseconds here.
      const p = page(w, { services: { sleep: () => new Promise((r) => setTimeout(r, 20)) } })
      const retry = await lost(w, p)
      w.relay.state.mode = 'refuse'
      retry.handlers.onRetry?.()
      await vi.waitFor(() => expect(relayedTo(w)).toEqual([STORE, STORE]))
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('pending'))
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
      // Later the first send turns up on chain.
      const firstPayload = (w.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params[1]
      const landed = ('0x' + '6b'.repeat(32)) as Hex
      w.txs.set(landed, { to: STORE, input: firstPayload })
      w.chain.receipts.set(landed, 'success')
      w.chain.nonces.set(NONCE_KEY, 1n)
      w.onChain.executions = [{ user: BUYER, call: decodeCall(firstPayload), txHash: landed, blockNumber: 1050n, logIndex: 0 }]
      w.onChain.finalized = 1100n
      await p.until('success')
      expect(p.events.at(-1)).toMatchObject({ state: 'succeeded', txHash: landed })
    })

    it('offers RETRY after a reload, from what the record kept, and never to a tab that doesn’t hold the purchase', async () => {
      const w = world({ allowance: maxUint256 })
      const first = page(w)
      w.relay.state.mode = 'down'
      await first.payMana()
      await first.until('pending')
      const op = first.events.at(-1)!.operation
      w.relay.state.mode = 'ok'
      w.clock.now += RETRY_AFTER_MS
      // Another tab, the purchase's lock held elsewhere: shown, never retried.
      const other = page(w, { foreign: true, flag: false })
      expect(await other.open()).toMatchObject({ operation: op })
      await new Promise((r) => setTimeout(r, 30))
      expect(other.shown.some((x) => (x.view as { retry?: boolean }).retry)).toBe(false)
      // A reload that holds it, with the flag off: the same purchase, RETRY open, the same nonce.
      const again = page(w, { flag: false })
      expect(await again.open()).toMatchObject({ operation: op })
      await vi.waitFor(() => expect(again.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      again.shown.at(-1)!.handlers.onRetry?.()
      await again.until('success')
      // From what the record kept: the signed execution itself, sent again with no new signature.
      expect(signedNonces(w)).toEqual(['0'])
      expect(w.relay.posts[1]).toEqual(w.relay.posts[0])
    })
  })

  describe('settling only on the chain’s evidence', () => {
    const NONCE_KEY = `${STORE}:${BUYER}`

    it('doesn’t take the relay’s hash for a purchase when that transaction isn’t the one it signed', async () => {
      const w = world({ allowance: maxUint256 })
      w.onChain.foreignHash = true
      const p = page(w)
      await p.payMana()
      const pending = await p.until('pending')
      expect(pending.view).toMatchObject({ step: 'pending', message: 'Checking your purchase. You can close this window.' })
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
      expect(p.shown.some((x) => x.view.step === 'success')).toBe(false)
    })

    it('doesn’t take a receipt past the finalized block, and settles once it is final', async () => {
      const w = world({ allowance: maxUint256 })
      w.onChain.receiptBlock = 1500n
      const p = page(w)
      await p.payMana()
      const pending = await p.until('pending')
      w.onChain.finalized = 1600n
      pending.handlers.onCheckAgain?.()
      await p.until('success')
    })

    it('doesn’t take a reverted transaction for the end of the sale: its nonce may still run it', async () => {
      const w = world({ allowance: maxUint256 })
      w.relay.state.confirm = 'reverted'
      const p = page(w)
      await p.payMana()
      await p.until('pending')
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
    })

    it('finds a sale that landed below the head it was sent at (a reorg), from the finalized checkpoint', async () => {
      const w = world({ allowance: maxUint256 })
      // Sent while the head was at 1010 and the finalized block at 1000; it lands at 1005 after a reorg.
      w.relay.state.mode = 'down'
      const p = page(w)
      await p.payMana()
      const pending = await p.until('pending')
      const payload = (w.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params[1]
      const landed = ('0x' + '7c'.repeat(32)) as Hex
      w.txs.set(landed, { to: STORE, input: payload })
      w.chain.receipts.set(landed, 'success')
      w.onChain.receiptBlock = 1005n
      w.onChain.finalized = 1020n
      w.chain.nonces.set(NONCE_KEY, 1n)
      w.onChain.executions = [{ user: BUYER, call: decodeCall(payload), txHash: landed, blockNumber: 1005n, logIndex: 0 }]
      pending.handlers.onCheckAgain?.()
      await p.until('success')
    })

    it('ends not bought when another call ran at its nonce while the wallet’s prompt was open, before the checkpoint', async () => {
      const w = world({ allowance: maxUint256 })
      w.relay.state.mode = 'down'
      // The first finalized read is the checkpoint, at the dispatch: by then another call by the buyer ran at N (block 990),
      // after the nonce was read for the signature.
      const finalized = w.evidence.finalized
      let first = true
      w.evidence.finalized = async (c) => {
        if (first) {
          first = false
          w.chain.nonces.set(NONCE_KEY, 1n)
          w.onChain.executions = [{ user: BUYER, call: '0xbeef', txHash: ('0x' + '9b'.repeat(32)) as Hex, blockNumber: 990n, logIndex: 0 }]
        }
        return finalized(c)
      }
      const p = page(w)
      await p.payMana()
      // Found at once, reaching back past the checkpoint: no send of this sale can ever run.
      const failed = await p.until('failed')
      expect(signedNonces(w)).toEqual(['0'])
      expect(failed.view).toMatchObject({ message: "This purchase didn't go through. Nothing was bought and no MANA was spent." })
    })

    it('keeps checking when the finalized block reads below the checkpoint, even with the nonce gone', async () => {
      const w = world({ allowance: maxUint256 })
      w.relay.state.mode = 'down'
      const p = page(w)
      await p.payMana()
      const pending = await p.until('pending')
      w.onChain.finalized = 990n
      w.chain.nonces.set(NONCE_KEY, 1n)
      pending.handlers.onCheckAgain?.()
      await new Promise((r) => setTimeout(r, 30))
      expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'ready' })
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
    })

    it('shows the purchase in progress, closable, while the chain read after the send is held, and settles once it answers', async () => {
      const w = world({ allowance: maxUint256 })
      let release!: () => void
      w.onChain.hold = new Promise<void>((r) => (release = r))
      const p = page(w, { services: { sleep: () => new Promise((r) => setTimeout(r, 20)) } })
      await p.payMana()
      const pending = await p.until('pending')
      expect(p.events.at(-1)).toMatchObject({ state: 'pending' })
      // The read is still held: closing works, and BUY shows the same purchase without signing or sending again.
      await vi.waitFor(() => expect(w.onChain.finalizedReads).toBeGreaterThan(1))
      pending.handlers.onClose()
      const op = p.events.at(-1)!.operation
      expect(await p.open()).toMatchObject({ operation: op, state: 'pending' })
      expect(p.shown.at(-1)?.view.step).toBe('pending')
      expect(signatures(w)).toHaveLength(1)
      expect(w.relay.posts).toHaveLength(1)
      release()
      await p.until('success')
      expect(p.events.at(-1)).toMatchObject({ operation: op, state: 'succeeded' })
    })

    it('shows the purchase in progress once the sale is kept as gone, while the executor still waits on its receipt', async () => {
      const w = world({ allowance: maxUint256 })
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      const reader = { ...w.chain, receipt: async (...a: Parameters<typeof w.chain.receipt>) => (await held, w.chain.receipt(...a)) }
      const p = page(w, { services: { reader: () => reader } })
      await p.payMana()
      const pending = await p.until('pending')
      expect(w.relay.posts).toHaveLength(1)
      // Closed while the receipt is held, then the same item again: the same purchase, nothing signed or sent again.
      pending.handlers.onClose()
      const op = p.events.at(-1)!.operation
      expect(await p.open()).toMatchObject({ operation: op, state: 'pending' })
      expect(signatures(w)).toHaveLength(1)
      expect(w.relay.posts).toHaveLength(1)
      release()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ operation: op, state: 'succeeded' }))
    })

    it('shows a retry in progress once it is kept as gone, while the relay’s answer to it is held', async () => {
      const w = world({ allowance: maxUint256 })
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      let posts = 0
      const slow = (async (url: string, init?: RequestInit) => {
        // Counted as asked: the first request (the relay down) throws, and the retry's is the second.
        const n = ++posts
        const res = await w.relay.fetchImpl(url, init)
        if (n === 2) await held
        return res
      }) as unknown as typeof fetch
      const p = page(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }) } })
      w.relay.state.mode = 'down'
      await p.payMana()
      const pending = await p.until('pending')
      w.relay.state.mode = 'ok'
      w.clock.now += RETRY_AFTER_MS
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(w.relay.posts).toHaveLength(2))
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('pending'))
      p.shown.at(-1)!.handlers.onClose()
      const op = p.events.at(-1)!.operation
      expect(await p.open()).toMatchObject({ operation: op, state: 'pending' })
      expect(signatures(w)).toHaveLength(1)
      expect(w.relay.posts).toHaveLength(2)
      release()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ operation: op, state: 'succeeded' }))
    })

    it('offers RETRY after a send that never got an answer, at the same nonce, without waiting on that answer', async () => {
      const w = world({ allowance: maxUint256 })
      let n = 0
      // The first sale request reaches the relay and its answer never comes back.
      const stalled = (async (url: string, init?: RequestInit) => {
        const first = ++n === 1
        const res = await w.relay.fetchImpl(url, init)
        if (first) await new Promise(() => {})
        return res
      }) as unknown as typeof fetch
      const p = page(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: stalled, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          manaTimeouts: () => ({ sendMs: 50, readMs: 50 })
        }
      })
      w.relay.state.confirm = 'none'
      await p.payMana()
      const pending = await p.until('pending')
      w.relay.state.confirm = 'success'
      w.clock.now += RETRY_AFTER_MS
      // The send gave way at its deadline: RETRY opens on CHECK AGAIN, the stalled answer still outstanding.
      await new Promise((r) => setTimeout(r, 120))
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' }))
      expect(signedNonces(w)).toEqual(['0'])
      expect(w.relay.posts).toHaveLength(2)
      expect(w.relay.posts[1]).toEqual(w.relay.posts[0])
    })

    it('offers RETRY after a send whose answer’s body never ends, without closing it or reloading', async () => {
      const w = world({ allowance: maxUint256 })
      let n = 0
      // The first sale request is taken and answered with headers at once; its body never ends.
      const endless = (async (url: string, init?: RequestInit) => {
        const res = await w.relay.fetchImpl(url, init)
        if (++n === 1) return new Response(new ReadableStream<Uint8Array>({ start: () => {} }), { status: 200 })
        return res
      }) as unknown as typeof fetch
      const p = page(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: endless, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          manaTimeouts: () => ({ sendMs: 50, readMs: 50 })
        }
      })
      w.relay.state.confirm = 'none'
      await p.payMana()
      const pending = await p.until('pending')
      w.relay.state.confirm = 'success'
      w.clock.now += RETRY_AFTER_MS
      await new Promise((r) => setTimeout(r, 120))
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ state: 'succeeded' }))
    })

    it('keeps the relay’s late refusal on the dialog still up for it, with TRY AGAIN, however the watch wakes', async () => {
      const w = world({ allowance: maxUint256 })
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      const slow = (async (url: string, init?: RequestInit) => {
        const res = await w.relay.fetchImpl(url, init)
        await held
        return res
      }) as unknown as typeof fetch
      // The watch sleeps until woken.
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      w.relay.state.mode = 'refuse'
      const p = page(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          sleep: () => new Promise<void>((r) => sleepers.push(r))
        }
      })
      await p.payMana()
      await p.until('pending')
      const op = p.events.at(-1)!.operation
      release()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ step: 'failed', retry: true })
      wake()
      await new Promise((r) => setTimeout(r, 30))
      wake()
      await new Promise((r) => setTimeout(r, 30))
      expect(p.shown.at(-1)?.view).toMatchObject({ step: 'failed', retry: true })
      expect(p.events.filter((e) => e.operation === op).map((e) => e.state)).not.toContain('cancelled')
      // TRY AGAIN: a fresh attempt; and the refused one ends failed, once.
      p.shown.at(-1)!.handlers.onRetry?.()
      await p.until('method')
      expect(p.events.filter((e) => e.operation === op && (e.state === 'failed' || e.state === 'cancelled')).map((e) => e.state)).toEqual(['failed'])
      // Its end names the fresh purchase that carries it on (followed there by the passport's BUY).
      const fresh = p.events.at(-1)
      expect(fresh).toMatchObject({ state: 'reviewing' })
      expect(fresh?.operation).not.toBe(op)
      expect(p.events.find((e) => e.operation === op && e.state === 'failed')).toMatchObject({ restartedAs: fresh?.operation })
    })

    it.each([
      ['on the dialog still up for it, with TRY AGAIN', true],
      ['quietly when the dialog was closed', false]
    ])('ends a sale the relay refused past the send’s deadline as failed %s, never as cancelled', async (_what, open) => {
      const w = world({ allowance: maxUint256 })
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      const slow = (async (url: string, init?: RequestInit) => {
        const res = await w.relay.fetchImpl(url, init)
        await held
        return res
      }) as unknown as typeof fetch
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      w.relay.state.mode = 'refuse'
      const p = page(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          sleep: () => new Promise<void>((r) => sleepers.push(r)),
          manaTimeouts: () => ({ sendMs: 50, readMs: 50 })
        }
      })
      await p.payMana()
      const pending = await p.until('pending')
      const op = p.events.at(-1)!.operation
      if (!open) pending.handlers.onClose()
      // Past the deadline: the rails took it as a relay that didn't answer; then the refusal comes back.
      await new Promise((r) => setTimeout(r, 120))
      release()
      await new Promise((r) => setTimeout(r, 30))
      wake()
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === op).at(-1)?.state).toMatch(open ? /reviewing/ : /failed/))
      expect(p.events.filter((e) => e.operation === op).map((e) => e.state)).not.toContain('cancelled')
      if (open) {
        expect(p.shown.at(-1)?.view).toMatchObject({ step: 'failed', retry: true, message: 'This purchase couldn’t go out. Nothing was bought and no MANA was spent.' })
        wake()
        await new Promise((r) => setTimeout(r, 30))
        expect(p.shown.at(-1)?.view).toMatchObject({ step: 'failed', retry: true })
        p.shown.at(-1)!.handlers.onRetry?.()
        await p.until('method')
        expect(p.events.filter((e) => e.operation === op && (e.state === 'failed' || e.state === 'cancelled')).map((e) => e.state)).toEqual(['failed'])
      } else {
        expect((await p.open()) as { operation: string }).not.toMatchObject({ operation: op })
      }
    })

    it('leaves the refusal the watch showed, with TRY AGAIN, when an older CHECK AGAIN read comes back afterwards', async () => {
      const w = world({ allowance: maxUint256 })
      let answer!: () => void
      const held = new Promise<void>((r) => (answer = r))
      const slow = (async (url: string, init?: RequestInit) => {
        const res = await w.relay.fetchImpl(url, init)
        await held
        return res
      }) as unknown as typeof fetch
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      w.relay.state.mode = 'refuse'
      const p = page(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          sleep: () => new Promise<void>((r) => sleepers.push(r)),
          manaTimeouts: () => ({ sendMs: 50, readMs: 50 })
        }
      })
      await p.payMana()
      const pending = await p.until('pending')
      await new Promise((r) => setTimeout(r, 120))
      // CHECK AGAIN's chain read is held; meanwhile the refusal comes back and the watch shows it.
      let read!: () => void
      w.onChain.holdNext = new Promise<void>((r) => (read = r))
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'checking' }))
      answer()
      await new Promise((r) => setTimeout(r, 30))
      wake()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'failed', retry: true }))
      read()
      await new Promise((r) => setTimeout(r, 30))
      expect(p.shown.at(-1)?.view).toMatchObject({ step: 'failed', retry: true })
    })

    it('ends failed, never cancelled, when the first send and its retry are both refused', async () => {
      const w = world({ allowance: maxUint256 })
      const holds: (() => void)[] = []
      const slow = (async (url: string, init?: RequestInit) => {
        const res = await w.relay.fetchImpl(url, init)
        await new Promise<void>((r) => holds.push(r))
        return res
      }) as unknown as typeof fetch
      w.relay.state.mode = 'refuse'
      const p = page(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          manaTimeouts: () => ({ sendMs: 80, readMs: 80 })
        }
      })
      await p.payMana()
      const pending = await p.until('pending')
      const op = p.events.at(-1)!.operation
      // A's answer is held past its deadline; then RETRY sends B.
      await new Promise((r) => setTimeout(r, 160))
      w.clock.now += RETRY_AFTER_MS
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(holds).toHaveLength(2))
      // A's refusal comes back while B is in flight, then B's own, in time.
      holds[0]()
      await new Promise((r) => setTimeout(r, 10))
      holds[1]()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'failed', retry: true }))
      expect(p.events.filter((e) => e.operation === op).map((e) => e.state)).not.toContain('cancelled')
    })

    it('keeps the relay’s late refusal with the purchase it answers: closed meanwhile, it ends unbought and frees the item', async () => {
      const w = world({ allowance: maxUint256 })
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      const slow = (async (url: string, init?: RequestInit) => {
        const res = await w.relay.fetchImpl(url, init)
        await held
        return res
      }) as unknown as typeof fetch
      w.relay.state.mode = 'refuse'
      const p = page(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: slow, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }) } })
      await p.payMana()
      const pending = await p.until('pending')
      const op = p.events.at(-1)!.operation
      pending.handlers.onClose()
      release()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ operation: op, state: 'failed' }))
      // Its item can be bought again: a fresh purchase, not the one that ended.
      const again = (await p.open()) as { operation: string }
      expect(again.operation).not.toBe(op)
      await p.until('method')
    })

    it('shows the purchase in progress at once after a retry, before the chain answers', async () => {
      const w = world({ allowance: maxUint256 })
      const p = page(w, { services: { sleep: () => new Promise((r) => setTimeout(r, 20)) } })
      w.relay.state.mode = 'down'
      await p.payMana()
      const pending = await p.until('pending')
      w.relay.state.mode = 'ok'
      w.clock.now += RETRY_AFTER_MS
      pending.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      let release!: () => void
      w.onChain.hold = new Promise<void>((r) => (release = r))
      w.onChain.finalizedReads = 1
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(w.relay.posts).toHaveLength(2))
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending' }))
      release()
      await p.until('success')
    })

    it('opens RETRY on a dialog already up once the wait passes, with no press', async () => {
      const w = world({ allowance: maxUint256 })
      w.relay.state.mode = 'down'
      const p = page(w, { services: { sleep: () => new Promise((r) => setTimeout(r, 20)) } })
      await p.payMana()
      await p.until('pending')
      await new Promise((r) => setTimeout(r, 60))
      expect(p.shown.at(-1)?.view).not.toHaveProperty('retry')
      w.clock.now += RETRY_AFTER_MS
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
    })
  })

  describe('a retry that didn’t go', () => {
    const CALL = encodeStoreBuy([{ collection: CONTRACT, itemId: String(ITEM), priceWei: PRICE }], BUYER)
    /** The signed execution the first send carried, as the record keeps it. */
    const SIGNED = encodeExecuteMetaTransaction('functionSignature', BUYER, CALL, `0x${'22'.repeat(64)}1c`)
    const FIRST = { id: 's1', stage: 'dispatched', payload: keccak256(SIGNED), at: 0 }
    const seedRecord = (w: World, id: string, sends: Record<string, unknown>[]) =>
      w.storage.setItem(
        `dcl-inworld-shop:record:mana-v1:${BUYER}:${id}`,
        JSON.stringify({
          id,
          buyer: BUYER,
          items: [{ contract: CONTRACT, itemId: String(ITEM), quantity: 1 }],
          state: 'pending',
          chainId: 137,
          mana: {
            venue: STORE,
            terms: { kind: 'mints', venue: STORE, units: [{ contract: CONTRACT, itemId: String(ITEM) }], maxWei: PRICE },
            fingerprint: manaFingerprint({ kind: 'mints', venue: STORE, units: [{ contract: CONTRACT, itemId: String(ITEM) }], maxWei: BigInt(PRICE) }),
            nonce: '0',
            data: CALL,
            fromBlock: '900',
            signed: SIGNED,
            sends
          },
          createdAt: 1,
          updatedAt: 1
        })
      )
    const stored = (w: World, id: string) => JSON.parse(w.storage.getItem(`dcl-inworld-shop:record:mana-v1:${BUYER}:${id}`)!) as { mana: { sends: { stage: string }[] } }

    it('drops a retry left signing by a page that went, keeps the first send’s evidence, and offers RETRY again', async () => {
      const w = world({ allowance: maxUint256 })
      w.clock.now = RETRY_AFTER_MS + 10
      seedRecord(w, '0000000b-0000-0000-0000-000000000001', [FIRST, { id: 's2', stage: 'signing' }])
      const p = page(w)
      expect(await p.open()).toMatchObject({ operation: '0000000b-0000-0000-0000-000000000001' })
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      expect(stored(w, '0000000b-0000-0000-0000-000000000001').mana.sends).toEqual([FIRST])
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ operation: '0000000b-0000-0000-0000-000000000001', state: 'succeeded' }))
      // What the record kept went again, as it was signed, and the wallet was asked nothing.
      expect((w.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params).toEqual([STORE, SIGNED])
      expect(w.wallet.requests).toHaveLength(0)
    })

    it('offers RETRY again after a retry that couldn’t read the nonce, with nothing sent', async () => {
      const w = world({ allowance: maxUint256 })
      w.clock.now = RETRY_AFTER_MS + 10
      seedRecord(w, '0000000b-0000-0000-0000-000000000002', [FIRST])
      // The chain's reads fail while `failing` holds: the retry can't tell its nonce is still unused.
      let failing = false
      const reader = { ...w.chain, call: async (...a: Parameters<typeof w.chain.call>) => (failing ? Promise.reject(new Error('rate limited')) : w.chain.call(...a)) }
      const p = page(w, { services: { reader: () => reader } })
      await p.open()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      failing = true
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('pending'))
      failing = false
      await vi.waitFor(() => expect(stored(w, '0000000b-0000-0000-0000-000000000002').mana.sends).toEqual([FIRST]))
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      expect(w.relay.posts).toHaveLength(0)
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ operation: '0000000b-0000-0000-0000-000000000002', state: 'succeeded' }))
    })

    it('sends nothing for a buyer no longer signed in here, at the click or while the nonce is read', async () => {
      const w = world({ allowance: maxUint256 })
      w.clock.now = RETRY_AFTER_MS + 10
      seedRecord(w, '0000000b-0000-0000-0000-000000000004', [FIRST])
      let who: StoredLogin | null = LOGIN
      /** Runs as the retry reads the nonce. */
      let onRead: (() => void) | null = null
      const reader = {
        ...w.chain,
        call: async (...a: Parameters<typeof w.chain.call>) => {
          onRead?.()
          return w.chain.call(...a)
        }
      }
      const p = page(w, { login: () => who, services: { reader: () => reader } })
      await p.open()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      // Signed out when RETRY is pressed.
      who = null
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', message: 'Sign in again with the same account to retry this purchase.' }))
      expect(w.relay.posts).toHaveLength(0)
      // Back, and signed out again while the nonce is read.
      who = LOGIN
      p.shown.at(-1)!.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', retry: true }))
      onRead = () => {
        who = null
      }
      p.shown.at(-1)!.handlers.onRetry?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', message: 'Sign in again with the same account to retry this purchase.' }))
      expect(w.relay.posts).toHaveLength(0)
      expect(stored(w, '0000000b-0000-0000-0000-000000000004').mana.sends).toEqual([FIRST])
    })

    it('stops offering RETRY when the record holds as many sends as it keeps, and still checks the chain', async () => {
      const w = world({ allowance: maxUint256 })
      w.clock.now = RETRY_AFTER_MS + 10
      const sends = Array.from({ length: 8 }, (_, i) => ({ id: `s${i}`, stage: 'dispatched', payload: keccak256(SIGNED), at: 0 }))
      seedRecord(w, '0000000b-0000-0000-0000-000000000003', sends)
      const p = page(w)
      await p.open()
      await vi.waitFor(() =>
        expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', check: 'ready', message: "This purchase can't be retried again here. We're still checking it on chain, and it will show up here once it settles." })
      )
      expect(p.shown.some((x) => (x.view as { retry?: boolean }).retry)).toBe(false)
    })
  })

  describe('a reload', () => {
    const FINGERPRINT = '0x' + 'ab'.repeat(32)
    const SIGNED = ('0x0c53c51c' + 'cd'.repeat(40)) as Hex
    /** A MANA purchase this browser kept mid-way, as a page that went would leave it. */
    const seed = (w: World, id: string, sends: Record<string, unknown>[], signed: Hex = SIGNED) =>
      w.storage.setItem(
        `dcl-inworld-shop:record:mana-v1:${BUYER}:${id}`,
        JSON.stringify({
          id,
          buyer: BUYER,
          items: [{ contract: CONTRACT, itemId: String(ITEM), quantity: 1 }],
          state: 'processing',
          chainId: 137,
          mana: {
            venue: STORE,
            terms: { kind: 'mints', venue: STORE, units: [{ contract: CONTRACT, itemId: String(ITEM) }], maxWei: PRICE },
            fingerprint: FINGERPRINT,
            nonce: '0',
            data: '0xa4fdc78a',
            fromBlock: '900',
            ...(sends.some((x) => x.payload) ? { signed } : {}),
            sends
          },
          createdAt: 1,
          updatedAt: 1
        })
      )

    it('ends a purchase none of whose sends was dispatched as cancelled: it provably sent nothing', async () => {
      const w = world()
      seed(w, '0000000a-0000-0000-0000-000000000001', [{ id: 's4', stage: 'signing' }])
      const p = page(w)
      await p.shell.request('shop.status', {})
      await vi.waitFor(() => expect(p.events.at(-1)).toMatchObject({ operation: '0000000a-0000-0000-0000-000000000001', state: 'cancelled' }))
    })

    it('ends a purchase whose only sent request the relay refused as failed, a retry left signing dropped on takeover', async () => {
      const w = world()
      seed(w, '0000000a-0000-0000-0000-000000000004', [
        { id: 'a1', stage: 'refused', payload: keccak256(SIGNED), at: 1 },
        { id: 'b1', stage: 'signing' }
      ])
      const p = page(w)
      await p.shell.request('shop.status', {})
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === '0000000a-0000-0000-0000-000000000004').at(-1)?.state).toBe('failed'))
      expect(p.events.filter((e) => e.operation === '0000000a-0000-0000-0000-000000000004').map((e) => e.state)).not.toContain('cancelled')
      const kept = JSON.parse(w.storage.getItem(`dcl-inworld-shop:record:mana-v1:${BUYER}:0000000a-0000-0000-0000-000000000004`)!) as { mana: { sends: { id: string }[] } }
      expect(kept.mana.sends.map((x) => x.id)).toEqual(['a1'])
    })

    it.each([
      ['once, and ends it failed on the next look, without a reload', 1, 'failed'],
      ['every time, and keeps it waiting', Infinity, 'processing']
    ])('when tidying the record on takeover fails %s', async (_what, refusals, end) => {
      const w = world()
      const id = '0000000a-0000-0000-0000-000000000005'
      seed(w, id, [
        { id: 'a1', stage: 'refused', payload: keccak256(SIGNED), at: 1 },
        { id: 'b1', stage: 'signing' }
      ])
      let refused = 0
      // The tidied record (only A) is refused as many times as asked; every other write goes through.
      const storage = w.storage
      const flaky: Storage = {
        get length() {
          return storage.length
        },
        clear: () => storage.clear(),
        getItem: (k) => storage.getItem(k),
        key: (i) => storage.key(i),
        removeItem: (k) => storage.removeItem(k),
        setItem: (k, v) => {
          if (k.endsWith(id) && v.includes('"a1"') && !v.includes('"b1"') && !v.includes('"failed"') && refused < refusals) {
            refused++
            throw new DOMException('full', 'QuotaExceededError')
          }
          storage.setItem(k, v)
        }
      }
      const p = page(w, { storage: flaky, services: { sleep: () => new Promise((r) => setTimeout(r, 20)) } })
      await p.shell.request('shop.status', {})
      await new Promise((r) => setTimeout(r, 150))
      const states = p.events.filter((e) => e.operation === id).map((e) => e.state)
      expect(states).not.toContain('cancelled')
      if (end === 'failed') expect(states.at(-1)).toBe('failed')
      else expect(states.some((x) => x === 'failed')).toBe(false)
      expect(refused).toBeGreaterThan(0)
    })

    it('still reads a sale that went on chain while tidying its record keeps failing', async () => {
      const w = world()
      const id = '0000000a-0000-0000-0000-000000000006'
      const input = ('0x0c53c51c' + 'ab'.repeat(40)) as Hex
      const hash = ('0x' + '9a'.repeat(32)) as Hex
      w.txs.set(hash, { to: STORE, input })
      w.chain.receipts.set(hash, 'success')
      // Landed past the record's checkpoint (900), and final at the first look.
      w.onChain.receiptBlock = 950n
      seed(
        w,
        id,
        [
          { id: 'a1', stage: 'dispatched', payload: keccak256(input), at: 1, hash },
          { id: 'b1', stage: 'signing' }
        ],
        input
      )
      const storage = w.storage
      const stuck: Storage = {
        get length() {
          return storage.length
        },
        clear: () => storage.clear(),
        getItem: (k) => storage.getItem(k),
        key: (i) => storage.key(i),
        removeItem: (k) => storage.removeItem(k),
        setItem: (k, v) => {
          // The tidied record (A without B) never sticks.
          if (k.endsWith(id) && v.includes('"a1"') && !v.includes('"b1"') && !v.includes('"succeeded"')) throw new DOMException('full', 'QuotaExceededError')
          storage.setItem(k, v)
        }
      }
      const p = page(w, { storage: stuck })
      await p.shell.request('shop.status', {})
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === id).at(-1)).toMatchObject({ state: 'succeeded', txHash: hash }))
    })

    it('keeps a dispatched purchase the chain can’t settle yet, and a BUY of its item shows it', async () => {
      const w = world()
      seed(w, '0000000a-0000-0000-0000-000000000002', [{ id: 's5', stage: 'dispatched', payload: keccak256(SIGNED), at: w.clock.now }])
      const p = page(w)
      const answer = await p.open()
      expect(answer).toMatchObject({ operation: '0000000a-0000-0000-0000-000000000002', state: 'processing' })
      expect(p.shown.at(-1)?.view).toMatchObject({ step: 'pending', message: 'Checking your purchase. You can close this window.' })
      await new Promise((r) => setTimeout(r, 30))
      expect(p.events.some((e) => e.operation === '0000000a-0000-0000-0000-000000000002' && e.state !== 'processing')).toBe(false)
      expect(w.wallet.requests.some((q) => q.method === 'eth_signTypedData_v4' || q.method === 'eth_sendTransaction')).toBe(false)
    })

    it('keeps a MANA purchase under its own key, where a build that doesn’t know MANA never finds it', async () => {
      const w = world({ allowance: maxUint256 })
      w.relay.state.mode = 'down'
      const p = page(w)
      await p.payMana()
      await p.until('pending')
      const op = p.events.at(-1)!.operation
      const keys = [...Array(w.storage.length).keys()].map((i) => w.storage.key(i)!)
      expect(keys).toContain(`dcl-inworld-shop:record:mana-v1:${BUYER}:${op}`)
      expect(keys.some((k) => k.startsWith(`dcl-inworld-shop:record:v1:${BUYER}:`) && k.endsWith(op))).toBe(false)
    })

    it('never keeps a send as gone once a write for the purchase failed: storage holds what this page did', async () => {
      const w = world({ allowance: maxUint256 })
      // The checkout's progress write right before the relay request fails, after the signature was kept. Every record
      // write is watched: a page that died right after any of them must not find a send kept as gone.
      const dispatchedWrites: string[] = []
      const storage = memoryStorage((key, value) => {
        if (key.includes(':record:') && value.includes('"stage":"dispatched"')) dispatchedWrites.push(key)
        return key.includes(':operation:v1:') && value.includes('"submitted"')
      })
      const p = page(w, { storage })
      await p.payMana()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('failed'))
      expect(w.relay.posts).toHaveLength(0)
      expect(dispatchedWrites).toEqual([])
    })

    it('sends nothing when the purchase’s copy under the Credits key can’t be removed as it becomes a MANA purchase', async () => {
      const w = world({ allowance: maxUint256 })
      const base = w.storage
      const storage: Storage = {
        get length() {
          return base.length
        },
        clear: () => base.clear(),
        getItem: (k) => base.getItem(k),
        key: (i) => base.key(i),
        removeItem: (k) => {
          if (k.startsWith(`dcl-inworld-shop:record:v1:${BUYER}:`)) throw new DOMException('blocked', 'SecurityError')
          base.removeItem(k)
        },
        setItem: (k, v) => base.setItem(k, v)
      }
      const p = page(w, { storage })
      await p.payMana()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view.step).toBe('failed'))
      expect(w.relay.posts).toHaveLength(0)
      expect(signedNonces(w)).toEqual([])
    })

    it('reads a record that moved between the two keys by its latest copy, a sale that went only as MANA, and MANA only under its own key', () => {
      const w = world()
      const id = '0000000a-0000-0000-0000-000000000009'
      seed(w, id, [{ id: 's9', stage: 'signing' }])
      const signing = JSON.parse(w.storage.getItem(`dcl-inworld-shop:record:mana-v1:${BUYER}:${id}`)!) as Record<string, unknown>
      const credits = (updatedAt: number) => JSON.stringify({ ...signing, mana: undefined, updatedAt })
      const ledger = createLedger(() => w.storage)
      // A copy left under the Credits key, older: the MANA one is the purchase.
      w.storage.setItem(`dcl-inworld-shop:record:v1:${BUYER}:${id}`, credits(0))
      expect(ledger.saved(BUYER, id)?.mana).toBeDefined()
      expect(ledger.load(BUYER).filter((r) => r.id === id)).toHaveLength(1)
      // Written later, while nothing of the sale went: that one is.
      w.storage.setItem(`dcl-inworld-shop:record:v1:${BUYER}:${id}`, credits(5))
      expect(ledger.saved(BUYER, id)?.mana).toBeUndefined()
      // Once a send went, the MANA record is the purchase, however late the other copy was written (a cancellation, say).
      seed(w, id, [{ id: 's9', stage: 'dispatched', payload: keccak256(SIGNED), at: 1 }])
      const manaRecord = JSON.parse(w.storage.getItem(`dcl-inworld-shop:record:mana-v1:${BUYER}:${id}`)!) as Record<string, unknown>
      w.storage.setItem(`dcl-inworld-shop:record:v1:${BUYER}:${id}`, JSON.stringify({ ...manaRecord, mana: undefined, state: 'cancelled', updatedAt: 9 }))
      expect(ledger.saved(BUYER, id)).toMatchObject({ state: 'processing', mana: { sends: [{ stage: 'dispatched' }] } })
      // A save moves it, and leaves nothing under the other key.
      expect(ledger.save(manaRecord as unknown as Parameters<typeof ledger.save>[0])).toBe(true)
      expect(w.storage.getItem(`dcl-inworld-shop:record:v1:${BUYER}:${id}`)).toBeNull()
      // A MANA attempt under the Credits key is never read.
      w.storage.removeItem(`dcl-inworld-shop:record:mana-v1:${BUYER}:${id}`)
      w.storage.setItem(`dcl-inworld-shop:record:v1:${BUYER}:${id}`, JSON.stringify(manaRecord))
      expect(ledger.saved(BUYER, id)).toBeNull()
    })

    it('keeps reading a Credits purchase’s record, which has no MANA attempt, as before', async () => {
      const w = world()
      const p = page(w, { flag: false })
      await p.open()
      await p.until('confirm')
      const op = p.events.at(-1)!.operation
      const stored = JSON.parse(w.storage.getItem([...Array(w.storage.length).keys()].map((i) => w.storage.key(i)!).find((k) => k.includes(':record:') && k.endsWith(op))!)!) as Record<string, unknown>
      expect(stored.mana).toBeUndefined()
      const again = page(w, { flag: false })
      const list = (await again.shell.request('shop.status', {})) as { operation: string }[]
      expect(list.map((o) => o.operation)).toContain(op)
    })
  })

  describe('a cart paid in MANA', () => {
    const MARKET = BOOK.marketplace.contract.toLowerCase()
    /** Another verified marketplace (OffChainMarketplaceV2): a listing there is a sale of its own. */
    const MARKET_V2 = '0xa40b1d129b8906888720686f3a01921ddf37716f'
    const BOOTS = '8'
    const HAT = '9'
    const CAPE = '10'
    const NAMES: Record<string, string> = { [BOOTS]: 'Silver Boots', [HAT]: 'Straw Hat', [String(ITEM)]: 'Golden Armour', [CAPE]: 'Velvet Cape' }
    const itemOf = (asset: { token: { kind: string; itemId?: string } }): string => (asset.token.kind === 'item' ? (asset.token.itemId ?? '') : '')
    /** The creator's MANA listing of CAPE on OffChainMarketplaceV2. */
    const capeOffer = (session: Session): PurchaseOffer =>
      serverOffer(
        {
          asset: itemAsset(CHAIN.POLYGON, BOOK.collection, BigInt(CAPE)),
          kind: 'wearable',
          sale: 'primaryMint',
          price: { manaWei: storePrice('wearable') },
          venues: { mana: { ...BOOK.marketplace, contract: MARKET_V2 as typeof BOOK.marketplace.contract } },
          call: { kind: 'accept' },
          available: 10
        },
        session
      )
    /**
     * A cart of a Collection Store mint (BOOTS) and a creator's MANA listing on the Marketplace (ITEM): two sales, one
     * per venue. `items` changes what is in it: ITEM is the Marketplace's listing, CAPE another marketplace's
     * (OffChainMarketplaceV2), and any other item a store mint.
     */
    const cartPage = (w: World, opts: Parameters<typeof page>[1] & { items?: string[] } = {}) => {
      const listing = manaTrade()
      const cape = creatorTrade({
        contract: MARKET_V2 as typeof BOOK.marketplace.contract,
        sent: [{ assetType: ASSET_TYPE.COLLECTION_ITEM, contractAddress: BOOK.collection, itemId: CAPE, extra: '0x' }],
        received: [{ assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: PRICE, extra: '0x', beneficiary: BOOK.creator }]
      })
      const trade = opts.trade ?? (() => listing)
      const items = opts.items ?? [BOOTS, String(ITEM)]
      const p = page(w, {
        ...opts,
        services: {
          fetchItem: async (_c, itemId) => ({ ...LISTING, id: `listing-${itemId}`, itemId, name: NAMES[itemId] }) as unknown as CatalogItem,
          offers: () => async (queries, session) =>
            Object.fromEntries(
              queries.map((q) => {
                const itemId = itemOf(q.asset)
                return [q.key, itemId === String(ITEM) ? manaListingOffer(session) : itemId === CAPE ? capeOffer(session) : storeMint(session, 'wearable', BigInt(itemId))]
              })
            ),
          resolvers: () => ({ trade: async (line) => (itemOf(line.asset) === CAPE ? cape : trade()), store: async () => ({ priceWei: PRICE, available: 10 }) }),
          ...opts.services
        }
      })
      // CHECKOUT from a HUD that takes the cart's parts by their receipts, at the stamp of the cart holding these lines.
      const openCart = () => {
        const lines = items.map((itemId) => ({ contract: CONTRACT, itemId, quantity: 1 }))
        return p.shell.request('shop.buy', { v: SHOP_PROTOCOL, items: lines, method: 'credits', cart: true, receipts: true, cartStamp: cartStampFor(opts.storage ?? w.storage, BUYER, lines) })
      }
      const payMana = async () => {
        await openCart()
        ;(await p.until('method')).handlers.onPay?.('mana')
      }
      return { ...p, openCart, payMana }
    }
    const allowed = (w: World, ...venues: string[]) => venues.forEach((venue) => w.chain.allowances.set(`137:${BUYER}:${venue}`, maxUint256))
    /** Each step shown with a payment count, in order: "processing 1/2". */
    const counted = (p: ReturnType<typeof page>) => p.shown.flatMap((s) => ('progress' in s.view && s.view.progress ? [`${s.view.step} ${s.view.progress.at}/${s.view.progress.of}`] : []))
    /** Each operation's last state, in the order they started. */
    const ends = (p: ReturnType<typeof page>) => [...new Map(p.events.map((e) => [e.operation, e.state])).values()]
    const relayAt = (w: World, refuse: string) =>
      (async (url: string, init?: RequestInit) => {
        const target = String((JSON.parse(String(init?.body)) as { transactionData: { params: unknown[] } }).transactionData.params[0]).toLowerCase()
        if (target === refuse) Object.assign(w.relay.state, { mode: 'refuse', refuseStatus: 429, refuseBody: { error: 'quota_reached', quota: 30 } })
        return w.relay.fetchImpl(url, init)
      }) as unknown as typeof fetch

    it('offers MANA for all of it at its sales’ total, beside Credits that can’t buy one of its items', async () => {
      const w = world({ advancing: true })
      const p = cartPage(w)
      await p.openCart()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ step: 'method', credits: { price: null, pays: false }, mana: { price: 2n * BigInt(PRICE), balance: 40n * WEI, pays: true } })
    })

    it('shows MANA the buyer holds that can’t pay for all of it, beside Credits that do', async () => {
      const w = world({ advancing: true })
      const p = cartPage(w, { items: [BOOTS, HAT], manaBalance: 3n * WEI })
      await p.openCart()
      const { view } = await p.until('method')
      expect(view).toMatchObject({ credits: { price: 24, pays: true }, mana: { price: 2n * BigInt(PRICE), balance: 3n * WEI, pays: false } })
    })

    it('leaves MANA out of all of it when MANA can’t buy one of its items', async () => {
      const w = world({ advancing: true })
      const two = creatorTrade({
        received: [
          { assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: PRICE, extra: '0x', beneficiary: BOOK.creator },
          { assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: '1', extra: '0x', beneficiary: BOOK.creator }
        ]
      })
      const p = cartPage(w, { trade: () => two })
      await p.openCart()
      await p.until('failed')
      expect(p.manaReads).toEqual([137])
      expect(p.shown.some((x) => x.view.step === 'method')).toBe(false)
    })

    it('buys it one sale per venue, one after another, saying which payment is running', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      const listing = manaTrade()
      let reads = 0
      const p = cartPage(w, { trade: () => (reads++, listing) })
      await p.payMana()
      const done = await p.until('success')
      expect(done.view).toMatchObject({ step: 'success', items: [{ name: 'Silver Boots' }, { name: 'Golden Armour' }] })
      expect(relayedTo(w)).toEqual([STORE, MARKET])
      expect([...new Set(counted(p))]).toEqual(['processing 1/2', 'processing 2/2'])
      // Processing stays up between the sales: nothing says it is in progress, closable, while the rest is still to run.
      const second = p.shown.findIndex((s) => s.view.step === 'processing' && s.view.progress?.at === 2)
      expect(p.shown.slice(0, second).some((s) => s.view.step === 'pending')).toBe(false)
      // The listing read for the terms, once when every sale was reviewed before any ran, and once more right before its own
      // sale goes (a later part's terms still as confirmed): never to run it from a read of its own.
      expect(reads).toBe(3)
      expect(ends(p)).toEqual(['succeeded', 'succeeded'])
      expect(w.wallet.sent).toHaveLength(0)
    })

    it('pays a cart whose items are one sale as one purchase, with no count', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE)
      const p = cartPage(w, { items: [BOOTS, HAT] })
      await p.openCart()
      const method = await p.until('method')
      expect(method.view).toMatchObject({ mana: { price: 2n * BigInt(PRICE), pays: true } })
      method.handlers.onPay?.('mana')
      await p.until('success')
      expect(relayedTo(w)).toEqual([STORE])
      expect(counted(p)).toEqual([])
      expect(ends(p)).toEqual(['succeeded'])
    })

    it('asks each venue for its allowance in its turn, counted', async () => {
      const w = world({ advancing: true })
      const p = cartPage(w)
      await p.payMana()
      const first = await p.until('authorize')
      expect(first.view).toMatchObject({ venue: 'the Collection Store', progress: { at: 1, of: 2 } })
      first.handlers.onAuthorize?.()
      await vi.waitFor(() => expect(p.shown.at(-1)?.view).toMatchObject({ step: 'authorize', venue: 'the Marketplace', state: 'ready', progress: { at: 2, of: 2 } }))
      p.shown.at(-1)!.handlers.onAuthorize?.()
      await p.until('success')
      expect(relayedTo(w)).toEqual([MANA, STORE, MANA, MARKET])
    })

    it('refuses all of it, with nothing signed or sent, when a later sale changed since it was shown', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      const shown = manaTrade()
      const other = { ...shown, signature: `0x${'cd'.repeat(65)}` }
      let reads = 0
      const p = cartPage(w, { trade: () => (++reads === 1 ? shown : other) })
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ retry: true, message: 'The price or terms of one of these items changed. Try again to see the new ones. No MANA was spent.' })
      expect(w.wallet.requests.some((q) => q.method === 'eth_signTypedData_v4' || q.method === 'eth_sendTransaction')).toBe(false)
      expect(w.relay.posts).toHaveLength(0)
    })

    it('refuses all of it as one purchase when its first sale is refused, with TRY AGAIN', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      const p = cartPage(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: relayAt(w, STORE), gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }) } })
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ retry: true })
      expect((failed.view as { message: string }).message).not.toMatch(/^Part of this purchase/)
      expect(relayedTo(w)).toEqual([STORE])
    })

    it('holds the rest while a sale isn’t confirmed, and says what went once the chain settles it', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      w.relay.state.confirm = 'none'
      const p = cartPage(w)
      await p.payMana()
      const pending = await p.until('pending')
      // Its step says the rest never went and waits in the cart, while it may take a long while to settle.
      expect(pending.view).toMatchObject({ check: 'ready', message: 'Checking your purchase. You can close this window. Part of this purchase wasn’t sent while another part is being confirmed; it’s still in your cart.' })
      expect(relayedTo(w)).toEqual([STORE])
      // The chain shows it now: CHECK AGAIN settles it, and the dialog says what went and what didn't.
      for (const hash of w.txs.keys()) w.chain.receipts.set(hash, 'success')
      pending.handlers.onCheckAgain?.()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({
        retry: false,
        message: 'Part of this purchase went through, but not all of it: the rest wasn’t sent while an earlier part was still being confirmed; no MANA was spent for it. What wasn’t bought is still in your cart.'
      })
      expect(relayedTo(w)).toEqual([STORE])
      expect(ends(p)).toEqual(['succeeded'])
    })

    it('says nothing was bought and no MANA spent once the chain finds the sale that held the rest never ran', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      w.relay.state.mode = 'down'
      const p = cartPage(w)
      await p.payMana()
      const pending = await p.until('pending')
      // Its nonce went to another call by the buyer, and nothing of ours ran: it can never run.
      w.chain.nonces.set(`${STORE}:${BUYER}`, 1n)
      w.onChain.executions = [{ user: BUYER, call: '0xbeef', txHash: ('0x' + 'cd'.repeat(32)) as Hex, blockNumber: w.onChain.head + 50n, logIndex: 3 }]
      pending.handlers.onCheckAgain?.()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({ retry: false, message: 'None of its transactions went through: nothing was bought and no MANA was spent. Everything is still in your cart.' })
      expect(ends(p)).toEqual(['failed'])
    })

    it('says what went when a later sale is refused, and that it spent no MANA', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      const p = cartPage(w, { services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: relayAt(w, MARKET), gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }) } })
      await p.payMana()
      const failed = await p.until('failed')
      const message = (failed.view as { message: string }).message
      expect(message).toMatch(/^Part of this purchase went through, but not all of it: /)
      expect(message).toContain("You've used all 30 fee-free transactions this account gets in 24 hours.")
      expect(message).toMatch(/No MANA was spent for it\. What wasn’t bought is still in your cart\.$/)
      expect(failed.view).toMatchObject({ retry: false })
      expect(relayedTo(w)).toEqual([STORE, MARKET])
      expect(ends(p)).toEqual(['succeeded', 'failed'])
    })

    it('runs nothing more when this page can’t hold a later sale’s own operation, keeping what went', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      // The first operation's lock, then none for the second (another live tab holds it, say).
      let claims = 0
      const p = cartPage(w, { services: { claim: async () => (++claims === 2 ? null : () => {}) } })
      await p.payMana()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({
        retry: false,
        message: 'Part of this purchase went through, but not all of it: this browser couldn’t keep the rest of the purchase to this tab; no MANA was spent for it. What wasn’t bought is still in your cart.'
      })
      expect(relayedTo(w)).toEqual([STORE])
      expect(ends(p)).toEqual(['succeeded', 'cancelled'])
    })

    it('ends the rest when its allowance is cancelled, keeping what went', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE)
      const p = cartPage(w)
      await p.payMana()
      const auth = await p.until('authorize')
      expect(auth.view).toMatchObject({ venue: 'the Marketplace', progress: { at: 2, of: 2 } })
      auth.handlers.onClose()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({
        retry: false,
        message: 'Part of this purchase went through, but not all of it: the rest was cancelled before it was paid; no MANA was spent for it. What wasn’t bought is still in your cart.'
      })
      expect(relayedTo(w)).toEqual([STORE])
      expect(ends(p)).toEqual(['succeeded', 'cancelled'])
    })

    it('holds the rest when the relay’s hash for a sale names another transaction, however well its receipt reads', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      // A successful receipt for the hash the relay gave, which isn't the sale's signed execution; finality lags.
      w.onChain.foreignHash = true
      w.onChain.frozen = true
      const p = cartPage(w)
      await p.payMana()
      const pending = await p.until('pending')
      expect(relayedTo(w)).toEqual([STORE])
      expect(pending.view).toMatchObject({ message: 'Checking your purchase. You can close this window. Part of this purchase wasn’t sent while another part is being confirmed; it’s still in your cart.' })
      expect(ends(p)).toEqual(['pending'])
    })

    it('ends a later sale the relay refused past its deadline through the checkout: what went, and what didn’t', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      let release!: () => void
      const held = new Promise<void>((r) => (release = r))
      // The Marketplace's relay request is refused (marked as never sent), and the answer comes after the send's deadline.
      const lateAtMarket = (async (url: string, init?: RequestInit) => {
        const target = String((JSON.parse(String(init?.body)) as { transactionData: { params: unknown[] } }).transactionData.params[0]).toLowerCase()
        if (target !== MARKET) return w.relay.fetchImpl(url, init)
        w.relay.state.mode = 'refuse'
        const res = await w.relay.fetchImpl(url, init)
        await held
        return res
      }) as unknown as typeof fetch
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      const p = cartPage(w, {
        services: {
          rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: lateAtMarket, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }),
          sleep: () => new Promise<void>((r) => sleepers.push(r)),
          manaTimeouts: () => ({ sendMs: 50, readMs: 50 })
        }
      })
      await p.payMana()
      await p.until('pending')
      const [, market] = [...new Set(p.events.map((e) => e.operation))]
      await new Promise((r) => setTimeout(r, 120))
      release()
      await new Promise((r) => setTimeout(r, 30))
      wake()
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === market).at(-1)?.state).toBe('failed'))
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({
        retry: false,
        message: 'Part of this purchase went through, but not all of it: one of its transactions couldn’t go out; no MANA was spent for it. What wasn’t bought is still in your cart.'
      })
      expect(ends(p)).toEqual(['succeeded', 'failed'])
    })

    it('goes on when the chain finalizes a sale while whether it is on chain is still being read', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      // The read that would show the Store's sale on chain is held, then finds nothing; meanwhile the watch finalizes it.
      const receipt = w.evidence.receipt
      let release: (() => void) | null = null
      const held = new Promise<void>((r) => (release = r))
      let holding = true
      w.evidence.receipt = async (chainId, hash) => {
        if (holding && new Error().stack?.includes('manaIncluded')) {
          holding = false
          await held
          return null
        }
        return receipt(chainId, hash)
      }
      const p = cartPage(w)
      await p.payMana()
      await vi.waitFor(() => expect(holding).toBe(false))
      const [store] = [...new Set(p.events.map((e) => e.operation))]
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === store).at(-1)?.state).toBe('succeeded'))
      release!()
      await p.until('success')
      expect(relayedTo(w)).toEqual([STORE, MARKET])
      expect(ends(p)).toEqual(['succeeded', 'succeeded'])
    })

    it('stops, saying only why, when the chain finds a sale never ran while whether it is on chain is still being read', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET, MARKET_V2)
      // The Marketplace's sale: the relay's hash names another transaction, and the sale's nonce went to another call.
      // The read that would show it on chain is held until the watch has ended it, then finds nothing.
      const receipt = w.evidence.receipt
      let release: (() => void) | null = null
      const held = new Promise<void>((r) => (release = r))
      let holding = false
      let engaged = false
      w.evidence.receipt = async (chainId, hash) => {
        if (holding && new Error().stack?.includes('manaIncluded')) {
          holding = false
          engaged = true
          await held
          return null
        }
        return receipt(chainId, hash)
      }
      const elsewhereAtMarket = (async (url: string, init?: RequestInit) => {
        const target = String((JSON.parse(String(init?.body)) as { transactionData: { params: unknown[] } }).transactionData.params[0]).toLowerCase()
        w.onChain.foreignHash = target === MARKET
        const res = await w.relay.fetchImpl(url, init)
        if (target === MARKET) {
          w.chain.nonces.set(`${MARKET}:${BUYER}`, 1n)
          w.onChain.executions = [{ user: BUYER, call: '0xbeef', txHash: ('0x' + 'cd'.repeat(32)) as Hex, blockNumber: w.onChain.head + 1n, logIndex: 0 }]
          holding = true
        }
        return res
      }) as unknown as typeof fetch
      const p = cartPage(w, {
        items: [BOOTS, String(ITEM), CAPE],
        services: { rail: () => ({ relayerUrl: 'https://node.test/transactions-api/v1', fetchImpl: elsewhereAtMarket, gasless: true, wait: { timeoutMs: 30, pollMs: 10 } }) }
      })
      await p.payMana()
      await vi.waitFor(() => expect(engaged).toBe(true))
      const [, market] = [...new Set(p.events.map((e) => e.operation))]
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === market).at(-1)?.state).toBe('failed'))
      release!()
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({
        retry: false,
        message: 'Part of this purchase went through, but not all of it: one of its transactions didn’t go through; no MANA was spent for it. What wasn’t bought is still in your cart.'
      })
      expect(relayedTo(w)).toEqual([STORE, MARKET])
      expect(ends(p)).toEqual(['succeeded', 'failed'])
    })

    it('keeps the rest unsent while the first sale awaits finality past the wait, and says so on the step shown', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET, MARKET_V2)
      // The Store's sale lands; finality lags past the wait, so neither later sale goes.
      w.onChain.frozen = true
      const p = cartPage(w, { items: [BOOTS, String(ITEM), CAPE], services: { cartPartWaitMs: () => 50 } })
      await p.payMana()
      const first = await p.until('pending')
      expect(relayedTo(w)).toEqual([STORE])
      const [store] = [...new Set(p.events.map((e) => e.operation))]
      // The Store's sale is the one shown, and it says that part of the purchase never went.
      expect(first.view).toMatchObject({ check: 'ready', message: 'Checking your purchase. You can close this window. Part of this purchase wasn’t sent while another part is being confirmed; it’s still in your cart.' })
      // Its CHECK AGAIN looks at the Store's sale: once final, it ends bought, and the checkout says what wasn't sent.
      w.onChain.frozen = false
      first.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === store).at(-1)?.state).toBe('succeeded'))
      const failed = await p.until('failed')
      expect(failed.view).toMatchObject({
        retry: false,
        message: 'Part of this purchase went through, but not all of it: the rest wasn’t sent while an earlier part was still being confirmed; no MANA was spent for it. What wasn’t bought is still in your cart.'
      })
      expect(relayedTo(w)).toEqual([STORE])
      expect(ends(p)).toEqual(['succeeded'])
    })

    it('sends the next sale only once the first is final with its receipt kept, while finality lags', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      // The Store's sale lands while finality lags: the Marketplace's waits for it, and goes once the watch finds it final.
      w.onChain.frozen = true
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      const p = cartPage(w, { services: { sleep: () => new Promise<void>((r) => sleepers.push(r)) } })
      await p.payMana()
      await vi.waitFor(() => expect(relayedTo(w)).toEqual([STORE]))
      const [store] = [...new Set(p.events.map((e) => e.operation))]
      await vi.waitFor(() => expect(sleepers.length).toBeGreaterThan(0))
      // Still on chain but not final: nothing more is sent, however often it is read.
      wake()
      await new Promise((r) => setTimeout(r, 50))
      expect(relayedTo(w)).toEqual([STORE])
      expect(p.events.filter((e) => e.operation === store).at(-1)?.state).toBe('pending')
      expect(p.shown.some((s) => s.view.step === 'pending' || s.view.step === 'failed' || s.view.step === 'success')).toBe(false)
      // Final now: the watch's next look buys it with its receipt, and only then does the Marketplace's sale go.
      w.onChain.frozen = false
      await vi.waitFor(() => expect(sleepers.length).toBeGreaterThan(0))
      wake()
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === store).at(-1)?.state).toBe('succeeded'))
      const plan = createLedger(() => w.storage).plans(BUYER)[0]
      expect(createLedger(() => w.storage).receipt(BUYER, plan.parts[0].opId)).toBeTruthy()
      const done = await p.until('success')
      expect(done.view).toMatchObject({ items: [{ name: 'Silver Boots' }, { name: 'Golden Armour' }] })
      expect(relayedTo(w)).toEqual([STORE, MARKET])
      expect(ends(p)).toEqual(['succeeded', 'succeeded'])
    })

    it('lets another tab close nothing of a plan while its runner holds it, waiting on the first sale; the rest goes once that is final', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      w.onChain.frozen = true
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      const locks = createFakeLocks()
      const claim = sharedClaims()
      const a = cartPage(w, { services: { locks: () => locks, claim, sleep: () => new Promise<void>((r) => sleepers.push(r)) } })
      await a.payMana()
      // A's runner waits on the Store's sale, on chain but not final, holding the plan's run lock: the Marketplace's is unsent.
      await vi.waitFor(() => expect(relayedTo(w)).toEqual([STORE]))
      const [plan] = createLedger(() => w.storage).plans(BUYER)
      expect(plan.parts.map((p) => p.state)).toEqual(['handedOff', 'planned'])
      // Tab B checks out the unsent part's item meanwhile: its admission can't take the plan's run lock, so it closes nothing of
      // the plan and spends nothing.
      const b = cartPage(w, { items: [String(ITEM)], services: { locks: () => locks, claim } })
      await b.payMana()
      expect((await b.until('failed')).view).toMatchObject({ message: 'A purchase from your cart is still running in another window. Nothing was charged here.' })
      const held = createLedger(() => w.storage).plan(BUYER, plan.planId)!
      expect(held.closed).toBeUndefined()
      expect(held.parts.map((p) => p.state)).toEqual(['handedOff', 'planned'])
      expect(createLedger(() => w.storage).plans(BUYER)).toHaveLength(1)
      expect(relayedTo(w)).toEqual([STORE])
      // Final now: A's watch buys the Store's sale with its receipt, and A sends the rest.
      w.onChain.frozen = false
      await vi.waitFor(() => expect(sleepers.length).toBeGreaterThan(0))
      wake()
      await a.until('success')
      expect(relayedTo(w)).toEqual([STORE, MARKET])
      for (const part of plan.parts) expect(createLedger(() => w.storage).receipt(BUYER, part.opId)).toBeTruthy()
    })

    it('keeps the Marketplace’s sale unsent while the Store’s receipt can’t be kept, final or not', async () => {
      const w = world({ advancing: true })
      allowed(w, STORE, MARKET)
      // Receipt writes refused, and finality held back: the Store's sale lands, and nothing after it may go.
      let refusing = true
      const storage = memoryStorage((key) => refusing && key.includes(':record:cart-receipt-v1:'))
      w.onChain.frozen = true
      const sleepers: (() => void)[] = []
      const wake = () => sleepers.splice(0).forEach((r) => r())
      const p = cartPage(w, { storage, services: { cartPartWaitMs: () => 50, sleep: () => new Promise<void>((r) => sleepers.push(r)) } })
      await p.payMana()
      const first = await p.until('pending')
      expect(relayedTo(w)).toEqual([STORE])
      const [store] = [...new Set(p.events.map((e) => e.operation))]
      expect(first.view).toMatchObject({ message: expect.stringContaining('Part of this purchase wasn’t sent while another part is being confirmed') })
      // Final now, but its receipt still can't be kept: unsettled, said so, and still nothing more is sent.
      w.onChain.frozen = false
      first.handlers.onCheckAgain?.()
      await vi.waitFor(() => expect(JSON.stringify(p.shown.at(-1)!.view)).toMatch(/couldn.t save its record yet/))
      expect(p.events.filter((e) => e.operation === store).at(-1)?.state).toBe('pending')
      expect(p.shown.some((s) => s.view.step === 'success')).toBe(false)
      const plan = createLedger(() => storage).plans(BUYER)[0]
      expect(createLedger(() => storage).receipt(BUYER, plan.parts[0].opId)).toBeFalsy()
      expect(relayedTo(w)).toEqual([STORE])
      // Writes taken again: its retry keeps the receipt and it ends bought; the Marketplace's sale was never sent.
      refusing = false
      await vi.waitFor(() => expect(sleepers.length).toBeGreaterThan(0))
      wake()
      await vi.waitFor(() => expect(p.events.filter((e) => e.operation === store).at(-1)?.state).toBe('succeeded'))
      expect(createLedger(() => storage).receipt(BUYER, plan.parts[0].opId)).toBeTruthy()
      expect(relayedTo(w)).toEqual([STORE])
      expect(plan.parts.map((part) => part.kind)).toEqual(['mana', 'mana'])
    })
  })
})

/** The venue's call inside a signed executeMetaTransaction (the CollectionStore's: from, call, r, s, v). */
function decodeCall(payload: Hex): Hex {
  return decodeFunctionData({ abi: EXECUTE_ABI, data: payload }).args[1] as Hex
}
