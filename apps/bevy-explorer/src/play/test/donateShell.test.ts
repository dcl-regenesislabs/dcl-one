// The web shell's side of Donate (shell/donate/donation): who may tip, what the panel shows, and what a send's
// outcome means. Reads, the relay and the chain are fakes here; the guard is the real one, so a send that reaches
// the fake wallet is one the guard let through.
import { reviewAttempt } from '@shop/model/review'
import { describe, expect, it, vi } from 'vitest'

// The relay POST the shell makes through its timed fetch: answered here, never sent.
vi.stubGlobal('fetch', vi.fn(async () => new Response('{}')))
import { parseUnits } from 'viem'
import type { Eip1193Provider } from '@web-core/auth/eip1193'
import { MANA_TOKEN } from '@shop/market/lib/contracts'
import { metaTransactionTypedData, MetaTransactionError } from '../../../../sites/src/features/shop/market/lib/metaTx'
import { signTypedData, TxPendingError, TxRevertedError } from '../../../../sites/src/features/shop/market/lib/tx'
import type { StoredLogin } from '@explorer-core/features/auth/sso'
import { CatalystError } from '@web-core/catalyst/client'
import { isShellError } from '@explorer-core/lib/shellReply'
import { DONATE_BUSY, DONATE_EVENT, DONATE_UNAVAILABLE } from '../lib/donateProtocol'
import { createShellDonate, parsePresets, placeTitle, readWorldScenes, resolveParcelScene, resolveWorldScene, sceneCreator, weiToMana, type DonateHandlers, type DonateView, type ShellDonateServices } from '../shell/donate/donation'
import type { ShellShopWallet } from '../shell/shop/purchase'
import { safeCreator } from '../shell/safeDisplay'

const TIPPER = '0x' + 'aa'.repeat(20)
const CREATOR = '0x' + 'bb'.repeat(20)
const OTHER = '0x' + 'dd'.repeat(20)
const TOKEN = MANA_TOKEN[137]!
const HASH = '0x' + 'ab'.repeat(32)
const EXPIRES = new Date(Date.now() + 3_600_000).toISOString()
const LOGIN: StoredLogin = {
  address: TIPPER,
  identity: {
    ephemeralIdentity: { address: '0x' + '1'.repeat(40), publicKey: '0x04', privateKey: '0x' + 'ab'.repeat(32) },
    expiration: EXPIRES,
    authChain: [
      { type: 'SIGNER', payload: TIPPER, signature: '' },
      { type: 'ECDSA_EPHEMERAL', payload: 'Decentraland Login', signature: '0x' }
    ]
  }
}

/** A clock that steps 20 minutes a read, so a 30-minute watch takes exactly one look. */
function clock(): () => number {
  let t = 0
  return () => (t += 20 * 60_000)
}

function fakeProvider() {
  const calls: string[] = []
  const provider: Eip1193Provider = {
    request: vi.fn(async ({ method }: { method: string }) => {
      calls.push(method)
      if (method === 'eth_accounts' || method === 'eth_requestAccounts') return [TIPPER]
      if (method === 'eth_chainId') return '0x89'
      if (method === 'eth_signTypedData_v4') return '0x' + '11'.repeat(65)
      if (method === 'eth_sendTransaction') return HASH
      return null
    }) as Eip1193Provider['request']
  }
  return { provider, calls }
}

function wallet(provider: Eip1193Provider, kind: 'web3' | 'managed' = 'web3', web3 = true): ShellShopWallet {
  return { kind: () => kind, provider: () => provider, marketplace: () => web3 }
}

/**
 * The gasless send as the Shop's sender makes it: the token meta-transaction signed through the wallet given, then
 * the relay POST through the shell's fetch (unless `relay` is false: something failed before it was made).
 */
const signThen =
  (after: () => Promise<string>, relay = true) =>
  async (p: Eip1193Provider, token: typeof TOKEN, data: `0x${string}`, f: typeof fetch) => {
    await signTypedData(p, TIPPER, metaTransactionTypedData(token, 'collection', TIPPER, 1n, data), reviewAttempt())
    if (relay) await f('https://relay.test/transactions', { method: 'POST' })
    return after()
  }

/** Web Locks as one browser holds them: one holder per name until it lets go, then the next tab queued for it. */
function fakeLocks() {
  const held = new Set<string>()
  const queued = new Map<string, Array<(release: () => void) => void>>()
  const grant = (name: string): (() => void) => {
    held.add(name)
    let gone = false
    return () => {
      if (gone) return
      gone = true
      held.delete(name)
      const next = queued.get(name)?.shift()
      if (next) next(grant(name))
    }
  }
  return {
    held,
    claim: (account: string, wait = false): Promise<(() => void) | null> => {
      const name = `donate:${account}`
      if (!held.has(name)) return Promise.resolve(grant(name))
      if (!wait) return Promise.resolve(null)
      return new Promise((resolve) => queued.set(name, [...(queued.get(name) ?? []), resolve]))
    }
  }
}

/** A Storage in memory, shared between two shells to stand for a reload or another tab. */
function memoryStorage(): Storage {
  const map = new Map<string, string>()
  return {
    get length() {
      return map.size
    },
    clear: () => map.clear(),
    getItem: (k) => map.get(k) ?? null,
    key: (i) => [...map.keys()][i] ?? null,
    removeItem: (k) => void map.delete(k),
    setItem: (k, v) => void map.set(k, v)
  }
}

function setup(over: Partial<ShellDonateServices> = {}, opts: { kind?: 'web3' | 'managed'; web3?: boolean; other?: boolean; storage?: Storage; locks?: ReturnType<typeof fakeLocks> } = {}) {
  const storage = opts.storage ?? memoryStorage()
  const locks = opts.locks ?? fakeLocks()
  const w = fakeProvider()
  const views: DonateView[] = []
  let handlers: DonateHandlers = { onClose: () => {} }
  let hidden = 0
  const openExternal = vi.fn()
  const posted: unknown[] = []
  const analytics = vi.fn()
  const services: Partial<ShellDonateServices> = {
    enabled: async () => true,
    presets: async () => [166, 333, 500],
    place: async () => ({ creator: CREATOR, title: 'Genesis Plaza' }),
    creator: async (address) => ({ address, name: 'Aurora' }),
    balance: async () => parseUnits('1000', 18),
    usdRate: async () => 0.5,
    tipTarget: async () => ({ chainId: 137, manaToken: TOKEN.address }),
    chainId: () => 137,
    sendGasless: signThen(async () => HASH),
    blockNumber: async () => 100n,
    // The meta-transaction nonce: the tips here sign nonce 1, so 1 means unused.
    nonce: async () => 1n,
    transfers: async () => [],
    newId: (() => {
      let n = 0
      return () => `tip-${++n}`
    })(),
    wait: async (_c, h) => h,
    forward: vi.fn(async () => {}),
    sleep: async () => {},
    now: clock(),
    walletsUrl: () => 'https://example.org/account/wallets',
    supportUrl: () => 'https://example.org/help',
    storage: () => storage,
    claim: locks.claim,
    locksAvailable: () => true,
    ...over
  }
  const donate = createShellDonate({
    login: () => LOGIN,
    wallet: wallet(w.provider, opts.kind, opts.web3 ?? true),
    ui: {
      show: (v, h) => {
        views.push(v)
        handlers = h
      },
      hide: () => hidden++
    },
    post: (e) => posted.push(e),
    analytics,
    openExternal,
    otherDialogOpen: () => opts.other === true,
    services
  })
  return { donate, views, last: () => views[views.length - 1], handlers: () => handlers, hidden: () => hidden, posted, openExternal, analytics, w, services, storage, locks }
}

const open = (d: ReturnType<typeof setup>['donate']) => d.request('donate.open', { v: 1, place: { parcel: { x: 0, y: 0 } } })
const flush = () => new Promise((r) => setTimeout(r, 0))

describe('who may tip', () => {
  it('offers Donate to a web3 sign-in only, with the feature on', async () => {
    expect(await setup().donate.request('donate.capabilities', undefined)).toEqual({ v: 1, available: true })
    expect(await setup({ enabled: async () => false }).donate.request('donate.capabilities', undefined)).toMatchObject({ available: false, reason: 'disabled' })
    expect(await setup({}, { kind: 'managed', web3: false }).donate.request('donate.capabilities', undefined)).toMatchObject({ available: false, reason: 'notWeb3' })
  })

  it('refuses to open for a managed wallet, whatever the app asks', async () => {
    const s = setup({}, { kind: 'managed', web3: false })
    await expect(open(s.donate)).rejects.toSatisfy((e) => isShellError(e, DONATE_UNAVAILABLE))
    expect(s.views).toHaveLength(0)
  })

  it('waits its turn while another dialog is up', async () => {
    const s = setup({}, { other: true })
    await expect(open(s.donate)).rejects.toSatisfy((e) => isShellError(e, DONATE_BUSY))
  })

  it('offers no tip for the player’s own scene, and refuses to open one', async () => {
    const s = setup({ place: async () => ({ creator: TIPPER, title: 'Mine' }) })
    expect(await s.donate.request('donate.target', { v: 1, place: { world: 'mine.dcl.eth', parcel: { x: 0, y: 0 } } })).toEqual({ v: 1, tippable: false })
    await expect(open(s.donate)).rejects.toSatisfy((e) => isShellError(e, DONATE_UNAVAILABLE))
    expect(s.views.every((v) => v.step === 'loading')).toBe(true)
    expect(s.donate.dialogOpen()).toBe(false)
    expect(s.w.calls).not.toContain('eth_signTypedData_v4')
  })

  it('offers no tip where the scene names no creator', async () => {
    const s = setup({ place: async () => null })
    expect(await s.donate.request('donate.target', { v: 1, place: { world: 'plain.dcl.eth' } })).toEqual({ v: 1, tippable: false })
  })
})

describe('the panel', () => {
  it('shows the place, the creator the shell resolved, the balance and the suggested amounts', async () => {
    const s = setup()
    await open(s.donate)
    expect(s.views[0]).toEqual({ step: 'loading' })
    expect(s.last()).toEqual({ step: 'form', scene: 'Genesis Plaza', creator: { address: CREATOR, name: 'Aurora' }, balance: 1000, presets: [166, 333, 500], usdRate: 0.5 })
  })

  it('opens the account’s wallets from BUY MANA', async () => {
    const s = setup({ balance: async () => 0n })
    await open(s.donate)
    s.handlers().onBuyMana?.()
    expect(s.openExternal.mock.calls).toEqual([['https://example.org/account/wallets']])
  })

  it('closes when the place has no creator, or the payments config names another network', async () => {
    const none = setup({ place: async () => null })
    await expect(open(none.donate)).rejects.toThrow(/no creator/)
    expect(none.hidden()).toBe(1)
    const elsewhere = setup({ tipTarget: async () => ({ chainId: 80002, manaToken: TOKEN.address }) })
    await expect(open(elsewhere.donate)).rejects.toThrow(/another network/)
    expect(elsewhere.donate.dialogOpen()).toBe(false)
  })

  it('reads the creator a scene names, and none from a scene that names no wallet', () => {
    expect(sceneCreator({ metadata: { creator: ` ${CREATOR.toUpperCase().replace('0X', '0x')} ` } })).toBe(CREATOR)
    for (const metadata of [{}, { creator: '' }, { creator: 'nobody' }, { creator: CREATOR.slice(0, -1) }, { creator: 7 }, { owner: CREATOR }]) expect(sceneCreator({ metadata })).toBeNull()
    expect(sceneCreator(null)).toBeNull()
  })

  it('takes a parcel’s creator only from the scene deployed on that parcel', () => {
    const plaza = { pointers: ['0,0', '0,1'], metadata: { creator: CREATOR, display: { title: 'Plaza' } } }
    const other = { pointers: ['9,9'], metadata: { creator: OTHER } }
    expect(resolveParcelScene({ parcel: { x: 0, y: 1 } }, [other, plaza])).toEqual({ creator: CREATOR, title: 'Plaza' })
    expect(resolveParcelScene({ parcel: { x: 5, y: 5 } }, [plaza])).toBeNull()
    expect(resolveParcelScene({ parcel: { x: 0, y: 0 } }, [{ ...plaza, metadata: { display: { title: 'Plaza' } } }])).toBeNull()
    expect(resolveParcelScene({ parcel: { x: 0, y: 0 } }, null)).toBeNull()
  })

  it('takes a World’s creator from the scene on the parcel stood on', () => {
    const hall = { parcels: ['0,0', '1,0'], entity: { metadata: { creator: CREATOR } } }
    const shop = { parcels: ['5,5'], entity: { metadata: { creator: OTHER } } }
    const bare = { parcels: ['7,7'], entity: { metadata: {} } }
    const page = { scenes: [hall, shop, bare], total: 3 }
    expect(resolveWorldScene({ world: 'a.dcl.eth', parcel: { x: 1, y: 0 } }, page)).toEqual({ creator: CREATOR, title: 'a' })
    expect(resolveWorldScene({ world: 'a.dcl.eth', parcel: { x: 5, y: 5 } }, page)?.creator).toBe(OTHER)
    expect(resolveWorldScene({ world: 'a.dcl.eth', parcel: { x: 7, y: 7 } }, page)).toBeNull()
    expect(resolveWorldScene({ world: 'a.dcl.eth', parcel: { x: 3, y: 3 } }, page)).toBeNull()
  })

  it('takes a World’s creator without a parcel only when all of its scenes name the same one', () => {
    const scene = (creator?: string) => ({ parcels: ['0,0'], entity: { metadata: creator ? { creator } : {} } })
    const world = { world: 'a.dcl.eth' }
    expect(resolveWorldScene(world, { scenes: [scene(CREATOR), scene(CREATOR)], total: 2 })?.creator).toBe(CREATOR)
    expect(resolveWorldScene(world, { scenes: [scene(CREATOR), scene(OTHER)], total: 2 })).toBeNull()
    expect(resolveWorldScene(world, { scenes: [scene(CREATOR), scene()], total: 2 })).toBeNull()
    // More scenes than the page holds: the rest could name another.
    expect(resolveWorldScene(world, { scenes: [scene(CREATOR)], total: 2 })).toBeNull()
    expect(resolveWorldScene(world, { scenes: [], total: 0 })).toBeNull()
    expect(resolveWorldScene(world, undefined)).toBeNull()
  })

  it('asks for the scene on the parcel, and for the whole World when the node holds none of it yet', async () => {
    const hall = { parcels: ['0,0'], entity: { metadata: { creator: CREATOR } } }
    const shop = { parcels: ['5,5'], entity: { metadata: { creator: OTHER } } }
    const none = { scenes: [], total: 0 }
    const here = { world: 'a.dcl.eth', parcel: { x: 0, y: 0 } }
    /** A node whose reads answer in turn; `calls` are the parcels each read asked for (none: the whole World). */
    const node = (...answers: unknown[]) => {
      const calls: (string[] | undefined)[] = []
      return { calls, read: async (coordinates?: string[]) => (calls.push(coordinates), answers[calls.length - 1]) }
    }

    // The scene is there: one read.
    const held = node({ scenes: [hall], total: 1 })
    expect(resolveWorldScene(here, await readWorldScenes(here, held.read))?.creator).toBe(CREATOR)
    expect(held.calls).toEqual([['0,0']])

    // Nothing on the parcel: the read of the whole World makes the node fetch it, and its page answers.
    const filled = node(none, { scenes: [hall, shop], total: 2 })
    expect(resolveWorldScene(here, await readWorldScenes(here, filled.read))?.creator).toBe(CREATOR)
    expect(filled.calls).toEqual([['0,0'], undefined])

    // A World larger than the page: the parcel's scene is asked for again.
    const large = node(none, { scenes: [shop], total: 250 }, { scenes: [hall], total: 1 })
    expect(resolveWorldScene(here, await readWorldScenes(here, large.read))?.creator).toBe(CREATOR)
    expect(large.calls).toEqual([['0,0'], undefined, ['0,0']])

    // A World with no scene at all stays without Donate, after two reads.
    const empty = node(none, none)
    expect(resolveWorldScene(here, await readWorldScenes(here, empty.read))).toBeNull()
    expect(empty.calls).toEqual([['0,0'], undefined])

    // Without a parcel (the map's panel) the World's scenes are read once.
    const listed = node({ scenes: [hall], total: 1 })
    expect(resolveWorldScene({ world: 'a.dcl.eth' }, await readWorldScenes({ world: 'a.dcl.eth' }, listed.read))?.creator).toBe(CREATOR)
    expect(listed.calls).toEqual([undefined])
  })

  it('reads the suggested amounts and the place name', () => {
    expect(parsePresets('10, 20,30,40')).toEqual([10, 20, 30])
    expect(parsePresets('')).toEqual([166, 333, 500])
    expect(placeTitle({ world: 'lorux0r.dcl.eth' }, 'x')).toBe('lorux0r')
    expect(placeTitle({ parcel: { x: 0, y: 0 } }, null)).toBe('Unknown place')
    expect(weiToMana(parseUnits('12.3456', 18))).toBe(12.3456)
  })
})

describe('sending a tip', () => {
  it('sends gasless, shows it sent, tells the app and forwards the mined hash', async () => {
    const s = setup()
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.views.map((v) => v.step)).toEqual(['loading', 'form', 'sending', 'sent'])
    expect(s.analytics.mock.calls.map((call) => call.slice(1))).toEqual([
      ['donation_started', {}],
      ['donation_ended', { success: true, outcome: 'sent' }]
    ])
    // The emote plays once the player closes the sent step.
    expect(s.posted).toEqual([])
    s.handlers().onClose()
    expect(s.posted).toEqual([{ type: DONATE_EVENT, v: 1, state: 'sent' }])
    expect(s.donate.dialogOpen()).toBe(false)
    expect(s.services.forward).toHaveBeenCalledWith(HASH, LOGIN)
    expect(s.w.calls).toContain('eth_signTypedData_v4')
  })

  it('sends the donation and releases its lock when analytics throws', async () => {
    const s = setup()
    s.analytics.mockImplementation(() => { throw new Error('analytics unavailable') })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last()?.step).toBe('sent')
    expect(s.locks.held.size).toBe(0)
    expect(s.services.forward).toHaveBeenCalledWith(HASH, LOGIN)
  })

  it('refuses, and says why, an amount below 1 MANA, one it can’t read, or above the balance read before signing', async () => {
    const s = setup({ balance: vi.fn().mockResolvedValueOnce(parseUnits('1000', 18)).mockResolvedValue(parseUnits('100', 18)) })
    await open(s.donate)
    for (const [amount, error] of [['0.5', /1 MANA/], ['10.', /1 MANA/], ['166', /Insufficient MANA/]] as const) {
      s.handlers().onSend?.(amount)
      await flush()
      expect(s.last()).toMatchObject({ step: 'form', error: expect.stringMatching(error), amount })
    }
    expect(s.w.calls).not.toContain('eth_signTypedData_v4')
  })

  it('sends one tip per SEND, however often it is pressed', async () => {
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => (release = r))
    const sendGasless = vi.fn(signThen(async () => (await gate, HASH)))
    const s = setup({ sendGasless })
    await open(s.donate)
    const send = s.handlers().onSend!
    send('166')
    send('166')
    await flush()
    release()
    await flush()
    expect(sendGasless).toHaveBeenCalledOnce()
  })

  it('fails, with TRY AGAIN, when the wallet declines', async () => {
    const s = setup({ sendGasless: async () => Promise.reject(Object.assign(new Error('User rejected the request.'), { code: 4001 })) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('failed')
    s.handlers().onRetry?.()
    expect(s.last().step).toBe('form')
  })

  it('fails, with TRY AGAIN, when the relay refuses, and sends nothing from the wallet', async () => {
    const s = setup({ sendGasless: signThen(() => Promise.reject(new MetaTransactionError('Invalid transaction', 'invalid_transaction', 400, true))) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('failed')
    expect(s.w.calls).not.toContain('eth_sendTransaction')
    expect(s.storage.length).toBe(0)
  })

  it('never sends again after an unclear relay answer: it confirms by the tip’s own Transfer, and forwards that hash', async () => {
    const MINED = '0x' + 'cd'.repeat(32)
    const transfers = vi.fn(async () => [{ hash: MINED, value: parseUnits('166', 18) }])
    const s = setup({ sendGasless: signThen(() => Promise.reject(new MetaTransactionError('The relay answered 502', '502', 502, false))), transfers })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    // From the block after the one read before signing: the tip can't be mined in that one.
    expect(transfers).toHaveBeenCalledWith(expect.anything(), TIPPER, CREATOR, 101n)
    expect(s.views.map((v) => v.step)).toContain('processing')
    expect(s.last().step).toBe('sent')
    expect(s.services.forward).toHaveBeenCalledWith(MINED, LOGIN)
    expect(s.w.calls).not.toContain('eth_sendTransaction')
  })

  it('doesn’t take another transfer (another amount) as the tip', async () => {
    const transfers = vi.fn(async () => [{ hash: HASH, value: parseUnits('20', 18) }])
    const s = setup({ sendGasless: signThen(() => Promise.reject(new MetaTransactionError('lost', 'network', 502, false))), transfers })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last()).toMatchObject({ step: 'processing', final: true })
  })

  it('keeps an unclear send with no Transfer seen as still processing, with no retry', async () => {
    const s = setup({ sendGasless: signThen(() => Promise.reject(new MetaTransactionError('lost', 'network', 502, false))) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.views.some((v) => v.step === 'failed')).toBe(false)
    expect(s.last()).toMatchObject({ step: 'processing', final: true })
  })

  it('removes only the record of the tip it settled, never a newer one another tab stored', async () => {
    const storage = memoryStorage()
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => (release = r))
    const s = setup(
      {
        sendGasless: signThen(() => Promise.reject(new MetaTransactionError('lost', 'network', 502, false))),
        sleep: () => gate,
        transfers: async () => [{ hash: HASH, value: parseUnits('166', 18) }]
      },
      { storage }
    )
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    const key = storage.key(0)!
    expect(JSON.parse(storage.getItem(key)!).id).toBe('tip-1')
    // Another tab signs a newer tip meanwhile, under the same account's key.
    storage.setItem(key, JSON.stringify({ ...JSON.parse(storage.getItem(key)!), id: 'other-tab-tip', until: Number.MAX_SAFE_INTEGER }))
    // This tab's tip then settles: the other tab's record stays.
    release()
    await flush()
    expect(s.last().step).toBe('sent')
    expect(JSON.parse(storage.getItem(key)!).id).toBe('other-tab-tip')
  })

  it('never offers TRY AGAIN after a refusal once the chain shows the tip used: it finds the Transfer', async () => {
    const MINED = '0x' + 'ef'.repeat(32)
    const s = setup({
      sendGasless: signThen(() => Promise.reject(new MetaTransactionError('Invalid transaction', 'invalid_transaction', 400, true))),
      nonce: async () => 2n,
      transfers: async () => [{ hash: MINED, value: parseUnits('166', 18) }]
    })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.views.some((v) => v.step === 'failed')).toBe(false)
    expect(s.last().step).toBe('sent')
    expect(s.services.forward).toHaveBeenCalledWith(MINED, LOGIN)
  })

  it('keeps watching, with no TRY AGAIN, a refused tip whose nonce moved but whose Transfer isn’t seen yet', async () => {
    const s = setup({ sendGasless: signThen(() => Promise.reject(new MetaTransactionError('Invalid transaction', 'invalid_transaction', 400, true))), nonce: async () => 2n })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.views.some((v) => v.step === 'failed')).toBe(false)
    expect(s.last()).toMatchObject({ step: 'processing', final: true })
  })

  it('treats a revert as final only while the nonce is unused', async () => {
    const reverted = { wait: async (_c: number, h: string) => Promise.reject(new TxRevertedError(h)) }
    const used = setup({ ...reverted, nonce: async () => 2n, transfers: async () => [{ hash: HASH, value: parseUnits('166', 18) }] })
    await open(used.donate)
    used.handlers().onSend?.('166')
    await flush()
    expect(used.last().step).toBe('sent')
    const unused = setup(reverted)
    await open(unused.donate)
    unused.handlers().onSend?.('166')
    await flush()
    expect(unused.last().step).toBe('failed')
  })

  it('stops polling for the receipt once the tip settled', async () => {
    let stop: (() => boolean) | undefined
    const s = setup({
      sendGasless: signThen(async () => HASH),
      wait: async (_c, h, timeout, st) => {
        if (timeout > 200_000) {
          stop = st
          return new Promise<string>(() => {})
        }
        return Promise.reject(new TxPendingError(h, 'The tip'))
      },
      transfers: async () => [{ hash: HASH, value: parseUnits('166', 18) }],
      now: () => 0
    })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('sent')
    expect(stop?.()).toBe(true)
  })

  it('ignores a stored record it can’t trust, and never leaves the dialog claimed', async () => {
    const storage = memoryStorage()
    storage.setItem(`dcl:donate:pending:v2:${TIPPER}`, JSON.stringify({ id: 'x', amount: '166', wei: 'x', fromBlock: '1', nonce: '1', until: Number.MAX_SAFE_INTEGER, creator: { address: CREATOR } }))
    const s = setup({}, { storage })
    await open(s.donate)
    expect(s.last().step).toBe('form')
    expect(storage.length).toBe(0)
    const hung = setup({ place: () => Promise.reject(new Error('boom')) })
    await expect(open(hung.donate)).rejects.toThrow()
    expect(hung.donate.dialogOpen()).toBe(false)
  })

  it('fails at once when a processing tip reverts', async () => {
    const s = setup({ wait: async (_c, h, timeout) => Promise.reject(timeout > 200_000 ? new TxRevertedError(h) : new TxPendingError(h, 'The tip')) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.views.map((v) => v.step)).toEqual(['loading', 'form', 'sending', 'processing', 'failed'])
  })

  it('shows an unsettled tip again instead of a new form, until it settles', async () => {
    const s = setup({ wait: async (_c, h, timeout) => (timeout > 200_000 ? new Promise(() => {}) : Promise.reject(new TxPendingError(h, 'The tip'))), sleep: () => new Promise(() => {}) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('processing')
    s.handlers().onClose()
    expect(s.donate.dialogOpen()).toBe(false)
    await open(s.donate)
    expect(s.last()).toMatchObject({ step: 'processing', amount: '166' })
    expect(s.views.filter((v) => v.step === 'form')).toHaveLength(1)
  })

  it('claims the dialog before its first read, so a second open waits', async () => {
    let release: () => void = () => {}
    const s = setup({ enabled: () => new Promise<boolean>((r) => (release = () => r(true))) })
    const first = open(s.donate)
    expect(s.donate.dialogOpen()).toBe(true)
    await expect(open(s.donate)).rejects.toSatisfy((e) => isShellError(e, DONATE_BUSY))
    release()
    await first
  })

  it('fails without watching when the guard refused before the wallet signed', async () => {
    // A sender asking for another recipient: the guard refuses, nothing reaches the wallet.
    const s = setup({
      sendGasless: async (p, token) => {
        await signTypedData(p, TIPPER, metaTransactionTypedData(token, 'collection', TIPPER, 1n, '0xa9059cbb' + '0'.repeat(24) + 'cc'.repeat(20) + '0'.repeat(64) as `0x${string}`), reviewAttempt())
        return HASH
      }
    })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.w.calls).not.toContain('eth_signTypedData_v4')
    expect(s.last().step).toBe('failed')
    expect(s.views.some((v) => v.step === 'processing')).toBe(false)
  })

  it('shows a tip not yet mined as processing, and a reverted one as failed', async () => {
    const pending = setup({ wait: async (_c, h, timeout) => (timeout > 200_000 ? new Promise(() => {}) : Promise.reject(new TxPendingError(h, 'The tip'))), sleep: () => new Promise(() => {}) })
    await open(pending.donate)
    pending.handlers().onSend?.('166')
    await flush()
    expect(pending.last().step).toBe('processing')
    const reverted = setup({ wait: async (_c, h) => Promise.reject(new TxRevertedError(h)) })
    await open(reverted.donate)
    reverted.handlers().onSend?.('166')
    await flush()
    expect(reverted.last().step).toBe('failed')
  })

  it('keeps an unsettled tip across a reload or another tab, and shows it instead of a new form', async () => {
    const storage = memoryStorage()
    const never = { wait: async (_c: number, h: string, timeout: number) => (timeout > 200_000 ? new Promise<string>(() => {}) : Promise.reject(new TxPendingError(h, 'The tip'))), sleep: () => new Promise<void>(() => {}) }
    const first = setup(never, { storage })
    await open(first.donate)
    first.handlers().onSend?.('166')
    await flush()
    expect(first.last().step).toBe('processing')
    // The page reloads (or another tab opens): a new shell over the same storage.
    const second = setup({ ...never, now: () => 0 }, { storage })
    await open(second.donate)
    expect(second.last()).toMatchObject({ step: 'processing', amount: '166' })
    expect(second.views.some((v) => v.step === 'form')).toBe(false)
  })

  it('cancels when closed before the wallet signs, and signs nothing afterwards', async () => {
    let answer: (v: string) => void = () => {}
    const s = setup()
    s.w.provider.request = vi.fn(async ({ method }: { method: string }) => {
      if (method === 'eth_accounts') return [TIPPER]
      if (method === 'eth_signTypedData_v4') return new Promise((r) => (answer = r))
      return null
    }) as Eip1193Provider['request']
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('sending')
    s.handlers().onClose()
    expect(s.donate.dialogOpen()).toBe(false)
    answer('0x' + '11'.repeat(65))
    await flush()
    expect(s.storage.length).toBe(0)
    expect(fetch).not.toHaveBeenCalledWith('https://relay.test/transactions', expect.anything())
  })

  it('fails, with nothing sent, when the signed tip never reached the relay', async () => {
    const s = setup({ sendGasless: signThen(() => Promise.reject(new Error('Expected a 65-byte signature')), false) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('failed')
    expect(s.storage.length).toBe(0)
  })

  it('lets one tab at a time send or watch the account’s tip: another tab says so, then goes on once it is done', async () => {
    const storage = memoryStorage()
    const locks = fakeLocks()
    let settleFirst: () => void = () => {}
    const mined = new Promise<string>((r) => (settleFirst = () => r(HASH)))
    // The first tab's tip is still being mined when the second tab opens Donate.
    const first = setup({ wait: async (_c, _h, timeout) => (timeout > 200_000 ? new Promise<string>(() => {}) : mined) }, { storage, locks })
    await open(first.donate)
    first.handlers().onSend?.('166')
    await flush()
    expect(first.last().step).toBe('sending')
    expect(locks.held.size).toBe(1)
    const second = setup({}, { storage, locks })
    await open(second.donate)
    expect(second.last().step).toBe('elsewhere')
    // The second tab can't start a send of its own meanwhile, and goes on to its form once the first tab's tip settles.
    settleFirst()
    await flush()
    await flush()
    expect(first.last().step).toBe('sent')
    expect(locks.held.size).toBe(0)
    expect(second.last().step).toBe('form')
  })

  it('watches by Transfer only, never in a loop, once its known hash reverted and its nonce moved', async () => {
    const wait = vi.fn(async (_c: number, h: string) => Promise.reject(new TxRevertedError(h)))
    const nonce = vi.fn(async () => 2n)
    const s = setup({ wait, nonce })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    await flush()
    expect(wait).toHaveBeenCalledOnce()
    expect(nonce).toHaveBeenCalledOnce()
    expect(s.last()).toMatchObject({ step: 'processing', final: true })
  })

  it('retries a failed tip with the same nonce, and shows it sent instead if it was mined after all', async () => {
    const signed: bigint[] = []
    const relay = vi.fn(async (p: Eip1193Provider, token: typeof TOKEN, data: `0x${string}`, f: typeof fetch, pinned?: bigint) => {
      const nonce = pinned ?? 1n
      signed.push(nonce)
      await signTypedData(p, TIPPER, metaTransactionTypedData(token, 'collection', TIPPER, nonce, data), reviewAttempt())
      await f('https://relay.test/transactions', { method: 'POST' })
      throw new MetaTransactionError('Invalid transaction', 'invalid_transaction', 400, true)
    })
    let used = 1n
    const MINED = '0x' + 'ef'.repeat(32)
    const s = setup({ sendGasless: relay, now: () => 0, nonce: async () => used, transfers: async () => (used > 1n ? [{ hash: MINED, value: parseUnits('166', 18) }] : []) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('failed')
    // TRY AGAIN while the nonce is still unused: the retry signs that same nonce, so at most one of the two lands.
    s.handlers().onRetry?.()
    s.handlers().onSend?.('166')
    await flush()
    expect(signed).toEqual([1n, 1n])
    expect(s.last().step).toBe('failed')
    // The first tip is mined after all: the next SEND shows it sent and signs nothing.
    used = 2n
    s.handlers().onRetry?.()
    s.handlers().onSend?.('166')
    await flush()
    expect(signed).toHaveLength(2)
    expect(s.last().step).toBe('sent')
    expect(s.services.forward).toHaveBeenCalledWith(MINED, LOGIN)
  })

  /** A relay that refuses every tip, signing the nonce it was pinned to (else 1), and the nonces it signed. */
  const refusingRelay = () => {
    const signed: bigint[] = []
    const relay = vi.fn(async (p: Eip1193Provider, token: typeof TOKEN, data: `0x${string}`, f: typeof fetch, pinned?: bigint) => {
      const nonce = pinned ?? 1n
      signed.push(nonce)
      await signTypedData(p, TIPPER, metaTransactionTypedData(token, 'collection', TIPPER, nonce, data), reviewAttempt())
      await f('https://relay.test/transactions', { method: 'POST' })
      throw new MetaTransactionError('Invalid transaction', 'invalid_transaction', 400, true)
    })
    return { signed, relay }
  }

  it('never signs again when an earlier failed tip of another amount is mined: it finds that one and shows it sent', async () => {
    const { signed, relay } = refusingRelay()
    let used = 1n
    const MINED = '0x' + 'ef'.repeat(32)
    // The 166 tip (the first attempt) is mined after both attempts were refused.
    const transfers = vi.fn(async (_t: unknown, _f: string, _to: string, _b: bigint) => (used > 1n ? [{ hash: MINED, value: parseUnits('166', 18) }] : []))
    const s = setup({ sendGasless: relay, now: () => 0, nonce: async () => used, transfers })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    s.handlers().onRetry?.()
    s.handlers().onSend?.('200')
    await flush()
    expect(signed).toEqual([1n, 1n])
    used = 2n
    s.handlers().onRetry?.()
    s.handlers().onSend?.('300')
    await flush()
    await flush()
    expect(signed).toHaveLength(2)
    expect(s.last()).toEqual({ step: 'sent', creator: { address: CREATOR, name: 'Aurora' } })
    expect(s.services.forward).toHaveBeenCalledWith(MINED, LOGIN)
  })

  it('never signs again when a failed tip’s nonce moved but no Transfer can be read: it shows it processing', async () => {
    const { signed, relay } = refusingRelay()
    let used = 1n
    const s = setup({ sendGasless: relay, now: () => 0, sleep: () => new Promise<void>(() => {}), nonce: async () => used, transfers: () => Promise.reject(new Error('eth_getLogs rate-limited')) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('failed')
    used = 2n
    s.handlers().onRetry?.()
    s.handlers().onSend?.('166')
    await flush()
    await flush()
    expect(signed).toEqual([1n])
    expect(s.last()).toMatchObject({ step: 'processing', amount: '166' })
  })

  it('forwards with retries on a 5xx, never on the catalyst’s refusal or its missing tip index', async () => {
    const retried = vi.fn().mockRejectedValueOnce(new CatalystError('busy', 'u', 502)).mockResolvedValue(undefined)
    const s = setup({ forward: retried, now: () => 0 })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    await flush()
    expect(retried).toHaveBeenCalledTimes(2)
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    try {
      const noIndex = Object.assign(new CatalystError('no index', 'u', 503), { code: 'tip-index-unavailable' })
      for (const [err, outcome] of [
        [new CatalystError('no', 'u', 400), 'refused'],
        [noIndex, 'unavailable']
      ] as const) {
        // A clock that advances with every wait: a regression that retried ends at the deadline, not in a hang.
        let t = 0
        const sleep = vi.fn(async (ms: number) => void (t += ms))
        const stopped = vi.fn().mockRejectedValue(err)
        const shell = setup({ forward: stopped, sleep, now: () => t })
        await open(shell.donate)
        shell.handlers().onSend?.('166')
        await flush()
        await flush()
        expect(stopped).toHaveBeenCalledOnce()
        expect(sleep).not.toHaveBeenCalled()
        expect(warn).toHaveBeenCalledWith('[donate] tip forward', outcome)
      }
    } finally {
      warn.mockRestore()
    }
  })

  it('reads the place again on every donate.target: nothing is kept', async () => {
    const place = vi.fn(async () => ({ creator: CREATOR, title: 'Plaza' }))
    const s = setup({ place })
    for (let i = 0; i < 2; i++) expect(await s.donate.request('donate.target', { v: 1, place: { parcel: { x: 0, y: 0 } } })).toEqual({ v: 1, tippable: true })
    expect(place).toHaveBeenCalledTimes(2)
  })

  it('draws only an https face and a plain colour from a profile, and ignores a stored record with any bad field', async () => {
    expect(safeCreator({ address: CREATOR, nameColor: 'url(https://x.example/a)', face: 'http://x.example/f.png' })).toEqual({ address: CREATOR })
    expect(safeCreator({ address: CREATOR, nameColor: '#abc', face: 'https://x.example/f.png' })).toEqual({ address: CREATOR, nameColor: '#abc', face: 'https://x.example/f.png' })
    expect(safeCreator({ address: 'nobody' })).toBeNull()
    const good = { id: 'x', amount: '166', wei: '1', fromBlock: '1', nonce: '1', until: Number.MAX_SAFE_INTEGER, creator: { address: CREATOR } }
    for (const bad of [{ id: 1 }, { amount: '1e3' }, { wei: '-1' }, { fromBlock: '0x1' }, { nonce: '' }, { until: 'later' }, { hash: '0x12' }, { creator: { address: 'nobody' } }]) {
      const storage = memoryStorage()
      storage.setItem(`dcl:donate:pending:v2:${TIPPER}`, JSON.stringify({ ...good, ...bad }))
      const s = setup({}, { storage })
      await open(s.donate)
      expect(s.last().step).toBe('form')
      expect(storage.length).toBe(0)
    }
  })

  it('lets the lock go when nothing was signed', async () => {
    const s = setup({ sendGasless: async () => Promise.reject(Object.assign(new Error('User rejected the request.'), { code: 4001 })) })
    await open(s.donate)
    s.handlers().onSend?.('166')
    await flush()
    expect(s.last().step).toBe('failed')
    expect(s.locks.held.size).toBe(0)
  })
})

