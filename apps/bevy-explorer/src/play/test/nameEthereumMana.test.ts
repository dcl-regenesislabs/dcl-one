import { describe, expect, it, onTestFinished, vi } from 'vitest'
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react'
import { createShopOverlay } from '../shell/shop/overlay'
import { encodeAbiParameters, encodeEventTopics, parseAbiItem, toHex } from 'viem'
import { fetchBannedNames } from '@shop/names/api'
import { landNetwork } from '@shop/land/contracts'
import { NAME_PRICE_WEI, nameTokenIdOf } from '@shop/names/name'
import { nameManaCalls } from '@shop/names/mana'
import { createDialogSlot, type ShellShopUi } from '../shell/shop/purchase'
import { createLiveNamePurchase, NAME_CREDITS_READ_MS } from '../shell/shop/nameManaPurchase'
import { checkNameEvidence as nameEvidence, sendNameHandoff, type NameReadRpc } from '../shell/shop/nameManaGuard'
import { nameManaJournal, nameSnapshot, nameState, NameSenderUnavailable, type NameRecord } from '../shell/shop/nameManaJournal'
import { RefusedBeforeWallet } from '@dcl/one-ui/apps/shop/checkout/chain/wallet'
import { parseBuyNameRequest, parseOperationEvent, SHOP_EVENT } from '@dcl/one-ui/apps/shop/shopProtocol'

const buyer = '0x1111111111111111111111111111111111111111'
const other = '0x2222222222222222222222222222222222222222'
const hash = '0x' + 'ab'.repeat(32)
const blockHash = '0x' + 'cd'.repeat(32)
const network = landNetwork(1)
const session = { buyer, login: 'test-login' }

function lockManager() {
  const tails = new Map<string, Promise<void>>()
  return { request: (key: string, opts: LockOptions, run: (lock: object | null) => Promise<void>) => {
    const tail = tails.get(key)
    if (tail && opts.ifAvailable) return Promise.resolve(run(null))
    const next = (tail ?? Promise.resolve()).then(() => run({}))
    const done = next.catch(() => {}).finally(() => { if (tails.get(key) === done) tails.delete(key) })
    tails.set(key, done)
    return done
  } } as unknown as LockManager
}
function storage() {
  const values = new Map<string, string>()
  return { get length() { return values.size }, key: (i: number) => [...values.keys()][i] ?? null,
    getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => { values.set(key, value) },
    removeItem: (key: string) => { values.delete(key) }, clear: () => values.clear() } satisfies Storage
}
const input = (name = 'Mojito') => ({ id: crypto.randomUUID(), attempt: crypto.randomUUID(), now: Date.now(), buyer, name })
/** Goes on with what the NAME dialog shows: Ethereum MANA in Choose your payment method, or CONTINUE after an approval. */
function pay(slot: ReturnType<typeof createDialogSlot>) {
  const handlers = slot.shown()!.handlers
  if (handlers.onPay) handlers.onPay('mana')
  else handlers.onConfirm!()
}

function evidenceChain(record: NameRecord) {
  const step = record.handoffs.at(-1)!
  const inclusion = { blockHash, blockNumber: '0x1', transactionHash: hash, transactionIndex: '0x0' }
  const registered = parseAbiItem('event NameRegistered(address indexed caller,address indexed beneficiary,bytes32 indexed labelHash,string subdomain,uint256 createdDate)')
  const log = { ...inclusion, address: network.nameRegistrar, topics: encodeEventTopics({ abi: [registered], args: {
    caller: network.nameController, beneficiary: buyer, labelHash: toHex(BigInt(nameTokenIdOf(record.name)), { size: 32 }) } }),
    data: encodeAbiParameters([{ type: 'string' }, { type: 'uint256' }], [record.name, 1n]) }
  const tx = { ...inclusion, hash, to: step.to, from: buyer, input: step.data, value: '0x0' }
  const receipt = { ...inclusion, status: '0x1', logs: [log] }
  const rpc: NameReadRpc = async (method, args) => {
    if (method === 'eth_getTransactionReceipt' && args[0] === hash) return receipt
    if (method === 'eth_getBlockByNumber' && args[0] === 'finalized') return { number: '0x2', hash: '0x' + 'ed'.repeat(32) }
    if (method === 'eth_getBlockByNumber' && args[0] === '0x1' && args[1] === true) return { number: '0x1', hash: blockHash, transactions: [tx, { from: other }] }
    throw Error('method outside default relay or unexpected hash')
  }
  return { receipt, tx, rpc, log }
}

describe('mainnet NAME registration', () => {
  it('holds a hashless approval across tabs and labels regardless of a matching finalized revert', async () => {
    const db = storage(), locks = lockManager()
    const first = nameManaJournal(() => db, () => locks), second = nameManaJournal(() => db, () => locks)
    const a = input('Alpha'), b = input('Beta')
    expect(await Promise.all([first.read(buyer), second.read(buyer)])).toEqual([[], []])
    const [opened, denied] = await Promise.allSettled([first.handoff(a, async () => 'approve'), second.handoff(b, async () => 'approve')])
    expect(denied.status).toBe('rejected')
    if (opened.status !== 'fulfilled') throw opened.reason
    const unrelated = evidenceChain(opened.value)
    unrelated.receipt.status = '0x0'
    const scan = vi.fn(unrelated.rpc)
    expect(await nameEvidence(opened.value, scan)).toBe('pending')
    expect(scan).not.toHaveBeenCalled()
    const decide = vi.fn(async () => 'register' as const)
    await expect(second.handoff(b, decide)).rejects.toThrow()
    expect(decide).not.toHaveBeenCalled()
    // A delayed wallet response to Alpha at a different nonce attaches only to the same attempt.
    await first.update(buyer, a.id, b.attempt, { hash })
    expect((await second.read(buyer))[0].handoffs[0].hash).toBeNull()
    await first.update(buyer, a.id, a.attempt, { hash })
    await first.update(buyer, a.id, a.attempt, { hash, outcome: 'confirmed' })
    await expect(second.handoff(b, decide)).rejects.toThrow()
    await first.endApproval(buyer, a.id)
    expect((await second.handoff(b, decide)).handoffs[0].step).toBe('register')
    expect(await second.read(other)).toEqual([])
  })

  it('lets another tab read and finish a checkout during slow terms and refuses the stale handoff', async () => {
    const db = storage(), locks = lockManager()
    const first = nameManaJournal(() => db, () => locks), second = nameManaJournal(() => db, () => locks)
    let finish!: (step: 'register') => void
    const terms = new Promise<'register'>(resolve => { finish = resolve })
    const decide = vi.fn(() => terms)
    const slow = first.handoff(input(), decide)
    await vi.waitFor(() => expect(decide).toHaveBeenCalledOnce())
    expect(await second.read(buyer)).toEqual([])
    const attempt = input('Another')
    await second.handoff(attempt, async () => 'approve')
    await second.update(buyer, attempt.id, attempt.attempt, { hash: null, outcome: 'rejected' })
    finish('register')
    await expect(slow).rejects.toThrow()
    expect(await second.read(buyer)).toHaveLength(1)
  })

  it('preserves invalid records and blocks a new handoff when a previously valid journal is damaged', async () => {
    const db = storage(), locks = lockManager(), op = input()
    const journal = nameManaJournal(() => db, () => locks)
    await journal.handoff(op, async () => 'approve')
    const key = db.key(0)!
    const previous = JSON.parse(db.getItem(key)!) as NameRecord
    const terminal = { ...previous, id: crypto.randomUUID(), handoffs: [{ ...previous.handoffs[0], outcome: 'rejected' }] }
    db.setItem(key.replace(previous.id, terminal.id), JSON.stringify(terminal))
    db.setItem(key, '{')
    expect(journal.peek(buyer)).toEqual([terminal])
    await expect(journal.read(buyer)).rejects.toMatchObject({ code: 'shop.nameJournalDamaged' })
    const decide = vi.fn(async () => 'register' as const)
    await expect(journal.handoff(input('Another'), decide)).rejects.toMatchObject({ code: 'shop.nameJournalDamaged' })
    expect(decide).not.toHaveBeenCalled()
    expect(db.getItem(key)).toBe('{')
  })

  it('refuses changes to the beneficiary, calldata, approval target, or native value before calling the provider', async () => {
    const db = storage(), locks = lockManager()
    const journal = nameManaJournal(() => db, () => locks)
    const op = await journal.handoff(input(), async () => 'approve')
    const provider = { request: vi.fn() }
    for (const change of [{ to: other }, { data: op.handoffs[0].data + '00' }, { value: '0x1' }, { data: nameManaCalls(1, op.name, other).register.data }]) {
      const altered = structuredClone(op)
      Object.assign(altered.handoffs[0], change)
      await expect(sendNameHandoff(altered, provider, () => true, journal)).rejects.toThrow()
    }
    expect(provider.request).not.toHaveBeenCalled()
  })

  it('pins Ethereum in the wallet request even when the network changes after the preflight', async () => {
    const db = storage(), locks = lockManager()
    const journal = nameManaJournal(() => db, () => locks)
    const op = await journal.handoff(input(), async () => 'approve')
    const sent: unknown[] = []
    let chain = '0x1'
    const provider = { request: async ({ method, params }: { method: string; params?: unknown }) => {
      if (method === 'eth_chainId') return chain
      if (method === 'eth_accounts') { chain = '0x89'; return [buyer] }
      if (method === 'eth_sendTransaction') {
        const [tx] = params as { chainId: string }[]
        if (tx.chainId !== chain) throw new Error('Chain mismatch')
        sent.push(tx)
        return hash
      }
      throw Error(method)
    } }
    await expect(sendNameHandoff(op, provider, () => true, journal)).rejects.toThrow('Chain mismatch')
    expect(sent).toEqual([])
  })

  it('proves mint from the finalized transaction despite a later transfer in the block', async () => {
    const db = storage(), locks = lockManager(), op = input('MiXed')
    const journal = nameManaJournal(() => db, () => locks)
    await journal.handoff(op, async () => 'register')
    const bound = (await journal.update(buyer, op.id, op.attempt, { hash }))!
    const { rpc, log, tx, receipt } = evidenceChain(bound)
    expect(await nameEvidence(bound, rpc)).toBe('confirmed')
    const topics = [...log.topics]
    log.topics[2] = toHex(BigInt(other), { size: 32 })
    expect(await nameEvidence(bound, rpc)).toBe('pending')
    log.topics.splice(0, log.topics.length, ...topics)
    log.address = network.mana
    expect(await nameEvidence(bound, rpc)).toBe('pending')
    log.address = network.nameRegistrar
    receipt.status = '0x0'
    tx.input = '0x'
    // At a finalized canonical block, another call under this hash proves it was never this request's answer.
    expect(await nameEvidence(bound, rpc)).toBe('mismatch')
    tx.input = bound.handoffs[0].data
    expect(await nameEvidence(bound, rpc)).toBe('reverted')
    receipt.blockHash = hash
    expect(await nameEvidence(bound, rpc)).toBe('pending')
  })

  it.each(['0x1', '0x0'])('requires consistent finalized head evidence for receipt status %s', async status => {
    const { ctx } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'register')
    const bound = (await journal.update(buyer, op.id, op.attempt, { hash }))!
    const evidence = evidenceChain(bound)
    evidence.receipt.status = status
    const check = (head: unknown) => nameEvidence(bound, (method, args) =>
      args[0] === 'finalized' ? Promise.resolve(head) : evidence.rpc(method, args))
    for (const head of [{ number: '0x1', hash }, { number: '0x1' }, { number: '0x2', hash: '0x' }, { hash: blockHash }]) {
      expect(await check(head)).toBe('pending')
    }
    expect(await check({ number: '0x1', hash: blockHash })).toBe(status === '0x1' ? 'confirmed' : 'reverted')
  })

  it.each([undefined, null, {}, [1], ['Foo', false]])('requires a valid banned-name list for live purchases', async data => {
    await expect(fetchBannedNames({ base: '', strict: true, transport: async () => ({ status: 200, body: JSON.stringify({ data }) }) })).rejects.toThrow()
  })

  const setup = (kind: 'direct' | 'safe' | 'bundler' | 'generic', code = '0x', ui: ShellShopUi = { show: vi.fn(), hide: vi.fn() }) => {
    const provider = { request: vi.fn(async ({ method }: { method: string }) => {
      if (method === 'eth_accounts') return [buyer]
      if (method === 'eth_chainId') return '0x1'
      if (method === 'eth_sendTransaction') return hash
      throw Error(method)
    }) }
    const db = storage(), locks = lockManager()
    const slot = createDialogSlot(ui)
    const ctx = { session: () => session, sender: () => kind === 'direct' ? provider : null,
      enabled: () => true, balance: async () => 0n, code: async () => code, refresh: async () => {}, locks: () => locks,
      storage: () => db, slot, busy: () => false, post: vi.fn(), id: () => crypto.randomUUID(), now: Date.now }
    const terms = vi.fn(async () => ({ balance: NAME_PRICE_WEI, allowance: 0n }))
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    return { rail, ctx, slot, provider, terms }
  }
  const request = { v: 1, method: 'mana', mode: 'live', name: 'MiXed' } as const
  it('serializes an exit with a sender paused at its account preflight', async () => {
    const { ctx, provider } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const op = await journal.handoff(input(), async () => 'register')
    const direct = provider.request.getMockImplementation()!
    let resume!: (accounts: string[]) => void
    provider.request.mockImplementation(req => req.method === 'eth_accounts' ? new Promise(resolve => { resume = resolve }) : direct(req))
    const result = sendNameHandoff(op, provider, () => true, journal)
    await vi.waitFor(() => expect(resume).toBeTypeOf('function'))
    await expect(journal.release(op, 'hashless', Date.now(), () => true)).resolves.toMatchObject({ released: { attempt: op.handoffs[0].id } })
    resume([buyer])
    await expect(result).rejects.toThrow()
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
  })

  it.each(['approve', 'register'] as const)('ends an outstanding %s prompt with separate consent and observes its late hash', async stage => {
    const ui = createShopOverlay(vi.fn())
    const { rail, ctx, slot, terms, provider } = setup('direct', '0x', ui)
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    terms.mockResolvedValue({ allowance: stage === 'approve' ? 0n : NAME_PRICE_WEI, balance: NAME_PRICE_WEI })
    const direct = provider.request.getMockImplementation()!
    let answer!: (result: string) => void
    provider.request.mockImplementation(req => req.method === 'eth_sendTransaction' ? new Promise(resolve => { answer = resolve }) : direct(req))
    try {
      await act(async () => { await rail.buy(request); pay(slot) })
      await vi.waitFor(() => expect(answer).toBeTypeOf('function'))
      await act(async () => { slot.shown()!.handlers.onEndCheckout!() })
      const warning = screen.getByRole('dialog')
      expect(within(warning).getByText(stage === 'approve' ? /allowance to 100 MANA/ : /charge 100 MANA/)).toBeVisible()
      fireEvent.keyDown(warning, { key: 'Escape' })
      expect((await journal.read(buyer))[0].released).toBeUndefined()
      await act(async () => { await rail.buy(request); slot.shown()!.handlers.onEndCheckout!(); slot.shown()!.handlers.onEndCheckout!() })
      const [released] = await journal.read(buyer)
      expect(released.released).toMatchObject({ attempt: released.handoffs[0].id, basis: 'hashless', hash: null })
      expect(nameSnapshot(released)).toMatchObject({ state: 'pending', hold: 'label' })
      await expect(journal.handoff(input(request.name.toLowerCase()), async () => stage)).rejects.toThrow()
      const another = await journal.handoff(input('Another'), async () => 'register')
      await act(async () => answer(hash))
      await vi.waitFor(async () => expect((await journal.read(buyer))[0].handoffs[0].hash).toBe(hash))
      await journal.update(buyer, released.id, released.handoffs[0].id, { hash, outcome: 'confirmed' })
      const [late, pending] = await journal.read(buyer)
      // A late approval never resumes the checkout the buyer ended: it ends it, and the NAME is no longer held.
      expect(nameSnapshot(late)).toEqual(expect.objectContaining({ state: stage === 'approve' ? 'cancelled' : 'succeeded' }))
      expect(nameSnapshot(late).hold).toBeUndefined()
      expect(late.released).toEqual(released.released)
      expect(pending).toEqual(another)
      expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
    } finally { await act(async () => ui.hide()) }
  })

  it.each(['missing', 'unfinalized', 'timeout', 'malformed', 'mismatch', 'finalized'] as const)('checks a bound hash before End when the receipt is %s', async kind => {
    const { ctx, terms, slot, provider } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'register')
    const bound = (await journal.update(buyer, op.id, op.attempt, { hash }))!
    const evidence = evidenceChain(bound)
    if (kind === 'mismatch') evidence.tx.from = other
    const rpc: NameReadRpc = async (method, params) => {
      if (kind === 'timeout') throw Error('timeout')
      if (kind === 'malformed') return {}
      if (kind === 'missing') return null
      if ((kind === 'unfinalized' || kind === 'mismatch') && params[0] === 'finalized') return { number: '0x0', hash: blockHash }
      return evidence.rpc(method, params)
    }
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy(request)
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    slot.shown()!.handlers.onCheckAgain!()
    if (kind === 'finalized') {
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'success', items: [expect.objectContaining({ kind: 'name' })] }))
    } else if (kind === 'missing' || kind === 'unfinalized') {
      await vi.waitFor(() => expect(slot.shown()?.handlers.onEndCheckout).toBeTypeOf('function'))
      slot.shown()!.handlers.onEndCheckout!()
      expect((await journal.read(buyer))[0].released).toBeUndefined()
      slot.shown()!.handlers.onEndCheckout!()
      await vi.waitFor(async () => expect((await journal.read(buyer))[0].released).toMatchObject({ basis: kind, hash }))
    } else {
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ message: expect.stringContaining('Check now') }))
      expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    }
    expect(provider.request).not.toHaveBeenCalled()
  })

  it('refuses stale consent after the hash, session or outcome changes', async () => {
    const { ctx } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), inputA = input()
    const original = await journal.handoff(inputA, async () => 'register')
    await expect(journal.release(original, 'hashless', Date.now(), () => false)).rejects.toThrow()
    const bound = (await journal.update(buyer, inputA.id, inputA.attempt, { hash }))!
    await expect(journal.release(original, 'hashless', Date.now(), () => true)).rejects.toThrow()
    await journal.update(buyer, inputA.id, inputA.attempt, { hash, outcome: 'confirmed' })
    await expect(journal.release(bound, 'missing', Date.now(), () => true)).rejects.toThrow()
    expect((await journal.read(buyer))[0].released).toBeUndefined()
  })

  it('identifies the last finalized ownership observation when a new read fails', async () => {
    const { ctx, terms, slot } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const original = await journal.handoff(input(), async () => 'register')
    await journal.release(original, 'hashless', Date.now(), () => true)
    const observation = { height: '0x12', blockHash, owner: buyer }
    await journal.observe(original, observation)
    const rpc = vi.fn(async () => { throw Error('offline') })
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy({ ...request, name: original.name })
    const historical = { message: expect.stringContaining('finalized Ethereum block 18') }
    expect(slot.shown()?.view).toMatchObject(historical)
    const before = slot.shown()?.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()?.view).not.toBe(before))
    expect(rpc).toHaveBeenCalledOnce()
    expect(slot.shown()?.view).toMatchObject(historical)
    const [saved] = await journal.read(buyer)
    expect(saved.ownership).toEqual(observation)
    expect(nameSnapshot(saved)).toMatchObject({ state: 'pending', hold: 'label' })
  })

  it('observes independent ownership, a transfer away and availability without attributing a purchase', async () => {
    const { ctx, terms, slot } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const original = await journal.handoff(input(), async () => 'register')
    await journal.release(original, 'hashless', Date.now(), () => true)
    let height = 1, owner: string | null = buyer
    const rpc: NameReadRpc = async (method, params) => {
      if (method === 'eth_getBlockByNumber' && params[0] === 'finalized') return { number: toHex(height), hash: blockHash }
      if (method !== 'eth_call') throw Error(method)
      expect(params[1]).toEqual({ blockHash, requireCanonical: true })
      const call = params[0] as { to: string; data: string }
      expect(call.to).toBe(network.nameRegistrar)
      if (call.data.startsWith('0x6352211e')) {
        expect(BigInt('0x' + call.data.slice(10))).toBe(BigInt(nameTokenIdOf(original.name)))
        return toHex(BigInt(owner!), { size: 32 })
      }
      return toHex(owner ? 0n : 1n, { size: 32 })
    }
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy({ ...request, name: original.label })
    for (owner of [buyer, other, null]) {
      height++
      slot.shown()!.handlers.onCheckAgain!()
      await vi.waitFor(async () => expect((await journal.read(buyer))[0].ownership).toEqual({ height: toHex(height), blockHash, owner }))
      expect(slot.shown()?.view).toMatchObject({ message: expect.stringContaining(owner === buyer ? 'registered to your address' : 'stays on hold') })
      expect(nameSnapshot((await journal.read(buyer))[0])).toMatchObject({ state: 'pending', hold: 'label' })
    }
  })

  it.each(['safe', 'bundler', 'generic'] as const)('refuses %s before an approval even with empty code, answering Credits', async kind => {
    const { rail, slot, provider } = setup(kind)
    expect(await rail.eligible()).toBe(false)
    // A definite refusal before any review: the answer sends the buyer to Credits.
    await expect(rail.buy(request)).resolves.toMatchObject({ state: 'cancelled', next: 'credits' })
    expect(slot.open()).toBe(false)
    expect(provider.request).not.toHaveBeenCalled()
  })

  it.each(['review', 'switch network', 'unavailable'])('preserves the approved allowance on Escape from %s and resumes the same NAME', async view => {
    const ui = createShopOverlay(vi.fn())
    const { rail, ctx, slot, provider, terms } = setup('direct', '0x', ui)
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const approved = input(request.name)
    await journal.handoff(approved, async () => 'approve')
    await journal.update(buyer, approved.id, approved.attempt, { hash })
    await journal.update(buyer, approved.id, approved.attempt, { hash, outcome: 'confirmed' })
    const direct = provider.request.getMockImplementation()!
    if (view === 'switch network') provider.request.mockImplementation(req => req.method === 'eth_chainId' ? Promise.resolve('0x89') : direct(req))
    ctx.enabled = () => view !== 'unavailable'
    terms.mockResolvedValue({ allowance: NAME_PRICE_WEI, balance: NAME_PRICE_WEI })
    try {
      await act(async () => { await rail.buy(request) })
      const dialog = screen.getByRole('dialog')
      if (view === 'switch network') expect(within(dialog).getByRole('button', { name: 'Switch' })).toBeVisible()
      // CANCEL ends this checkout; Escape only closes the dialog.
      expect(within(dialog).getByRole('button', { name: 'Cancel' })).toBeVisible()
      fireEvent.keyDown(dialog, { key: 'Escape' })
      expect(slot.open()).toBe(false)
      expect((await journal.read(buyer))[0].ended).toBe(false)
      await expect(journal.handoff(input('Another'), async () => 'register')).rejects.toThrow()
      ctx.enabled = () => true
      provider.request.mockImplementation(direct)
      await act(async () => { expect((await rail.buy({ ...request, name: 'Another' })).operation).toBe(approved.id) })
      expect(screen.getByText(/Now register MiXed\.dcl\.eth/)).toBeVisible()
      await act(async () => { pay(slot) })
      await waitFor(() => expect(provider.request).toHaveBeenCalledWith({ method: 'eth_sendTransaction', params: [{ from: buyer, chainId: '0x1', ...nameManaCalls(1, request.name, buyer).register }] }))
      expect((await journal.read(buyer))[0].handoffs.map(h => h.step)).toEqual(['approve', 'register'])
      expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
    } finally { await act(async () => ui.hide()) }
  })

  it('releases the shared allowance hold through Cancel after the approval', async () => {
    const ui = createShopOverlay(vi.fn())
    const { rail, ctx } = setup('direct', '0x', ui)
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const approved = input(request.name)
    await journal.handoff(approved, async () => 'approve')
    await journal.update(buyer, approved.id, approved.attempt, { hash })
    await journal.update(buyer, approved.id, approved.attempt, { hash, outcome: 'confirmed' })
    try {
      await act(async () => { await rail.buy(request) })
      const end = screen.getByRole('button', { name: 'Cancel' })
      await waitFor(() => expect(end).not.toHaveAttribute('aria-disabled', 'true'))
      await act(async () => { fireEvent.click(end) })
      expect((await journal.read(buyer))[0].ended).toBe(true)
      await expect(journal.handoff(input('Another'), async () => 'register')).resolves.toMatchObject({ name: 'Another' })
    } finally { await act(async () => ui.hide()) }
  })

  it.each(['approve', 'register'] as const)('shows the %s Etherscan link, under its phase, only when the original wallet answer binds a hash', async step => {
    const ui = createShopOverlay(vi.fn())
    const { rail, slot, provider, terms } = setup('direct', '0x', ui)
    terms.mockResolvedValue({ allowance: step === 'approve' ? 0n : NAME_PRICE_WEI, balance: NAME_PRICE_WEI })
    const direct = provider.request.getMockImplementation()!
    let bind!: (value: string) => void
    const wallet = new Promise<string>(resolve => { bind = resolve })
    provider.request.mockImplementation(req => req.method === 'eth_sendTransaction' ? wallet : direct(req))
    try {
      await act(async () => { await rail.buy(request); pay(slot) })
      expect(within(screen.getByRole('dialog')).queryByRole('link')).toBeNull()
      expect(screen.getByRole('button', { name: 'Check now' })).toBeVisible()
      await act(async () => bind(hash))
      expect(screen.getByRole('heading', { name: step === 'approve' ? 'Approving MANA' : 'Registering your NAME' })).toBeVisible()
      const label = /view on etherscan/i
      expect(within(screen.getByRole('dialog')).getByRole('link', { name: label })).toHaveAttribute('href', 'https://etherscan.io/tx/' + hash)
      await act(async () => { slot.shown()!.handlers.onClose(); await rail.buy(request) })
      expect(within(screen.getByRole('dialog')).getByRole('link', { name: label })).toHaveAttribute('href', 'https://etherscan.io/tx/' + hash)
      const [record] = await rail.status(session)
      expect(nameSnapshot(record).txHash).toBe(step === 'approve' ? undefined : hash)
    } finally { await act(async () => ui.hide()) }
  })

  it('answers NAME status from durable storage during a slow receipt check', async () => {
    const { ctx, terms, slot } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'register')
    await journal.update(buyer, op.id, op.attempt, { hash })
    let finish!: () => void
    const receipt = new Promise<null>(resolve => { finish = () => resolve(null) })
    const rpc = vi.fn(() => receipt)
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy(request)
    expect(rpc).not.toHaveBeenCalled()
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(rpc).toHaveBeenCalledOnce())
    expect(await rail.status(session)).toEqual([expect.objectContaining({ id: op.id })])
    expect(rpc).toHaveBeenCalledOnce()
    finish()
  })

  it('offers End checkout when the confirmed approval no longer covers registration', async () => {
    const { rail, ctx, slot, provider } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'approve')
    await journal.update(buyer, op.id, op.attempt, { hash })
    await journal.update(buyer, op.id, op.attempt, { hash, outcome: 'confirmed' })
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'nameApproved', message: expect.stringContaining('Cancel to start again') }))
    expect(provider.request.mock.calls.some(([r]) => r.method === 'eth_sendTransaction')).toBe(false)
    expect((await journal.read(buyer))[0].ended).toBe(false)
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect((await journal.read(buyer))[0].ended).toBe(true))
  })

  it.each(['fresh', 'approved'])('closing a %s review waiting for the final grant lock preserves the original journal', async prior => {
    const { ctx, terms, provider, slot } = setup('direct')
    const locks = lockManager()
    let stall = false
    let grant!: () => void
    const lockRequest = locks.request.bind(locks)
    ctx.locks = () => ({
      request: async (key: string, opts: LockOptions, run: LockGrantedCallback<void>) => {
        if (stall) { stall = false; await new Promise<void>(resolve => { grant = resolve }) }
        return lockRequest(key, opts, run)
      }
    }) as LockManager
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    if (prior === 'approved') {
      const op = input(request.name)
      await journal.handoff(op, async () => 'approve')
      await journal.update(buyer, op.id, op.attempt, { hash })
      await journal.update(buyer, op.id, op.attempt, { hash, outcome: 'confirmed' })
    }
    const before = await journal.read(buyer)
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    await rail.buy(request)
    terms.mockImplementationOnce(async () => {
      stall = true
      return { balance: NAME_PRICE_WEI, allowance: prior === 'approved' ? NAME_PRICE_WEI : 0n }
    })
    pay(slot)
    await vi.waitFor(() => expect(grant).toBeTypeOf('function'))
    slot.shown()!.handlers.onClose()
    grant()
    await new Promise(resolve => setTimeout(resolve, 0))
    expect(await journal.read(buyer)).toEqual(before)
    expect(provider.request.mock.calls.some(([r]) => r.method === 'eth_sendTransaction')).toBe(false)
  })

  it('ordinary status starts one watcher and returns during slow RPC before publishing the finalized mint', async () => {
    const { ctx, provider, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'register')
    const bound = (await journal.update(buyer, op.id, op.attempt, { hash }))!
    const evidence = evidenceChain(bound)
    let resume!: () => void
    const hold = new Promise<void>(resolve => { resume = resolve })
    const rpc: NameReadRpc = async (method, params) => {
      if (method === 'eth_getTransactionReceipt') await hold
      return evidence.rpc(method, params)
    }
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    vi.useFakeTimers()
    try {
      expect(rail.peek(buyer)[0].id).toBe(op.id)
      await vi.advanceTimersByTimeAsync(15_000)
      expect(rail.peek(buyer)[0].handoffs[0].outcome).toBe('pending')
      expect(ctx.post).not.toHaveBeenCalled()
      resume()
      await vi.advanceTimersByTimeAsync(30_000)
      expect(ctx.post.mock.calls.map(([event]) => event.state)).toEqual(['succeeded'])
      expect(provider.request).not.toHaveBeenCalled()
    } finally { vi.useRealTimers() }
  })

  it('keeps the original approval handler alive after close, a change of buyer, and a flag rollback', async () => {
    const { rail, ctx, slot, provider } = setup('direct')
    let answer!: (value: string) => void
    const walletAnswer = new Promise<string>(resolve => { answer = resolve })
    const direct = provider.request.getMockImplementation()!
    provider.request.mockImplementation(req => req.method === 'eth_sendTransaction' ? walletAnswer : direct(req))
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(provider.request.mock.calls.some(([r]) => r.method === 'eth_sendTransaction')).toBe(true))
    slot.shown()!.handlers.onClose!()
    ctx.enabled = () => false
    ctx.session = () => ({ buyer: other, login: 'other-login' })
    expect(await rail.status(ctx.session())).toEqual([])
    const before = ctx.post.mock.calls.length
    answer(hash)
    ctx.session = () => session
    await vi.waitFor(async () => expect((await rail.status(session))[0].handoffs[0].hash).toBe(hash))
    expect(ctx.post.mock.calls.slice(before).every(([event]) => event.buyer === buyer)).toBe(true)
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
  })

  it('allows an explicit exit after a wallet error with uncertain broadcast', async () => {
    const { rail, ctx, slot, provider } = setup('direct')
    const direct = provider.request.getMockImplementation()!
    provider.request.mockImplementation(req => req.method === 'eth_sendTransaction'
      ? Promise.reject(Object.assign(Error('provider disconnected'), { code: 4900 })) : direct(req))
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(provider.request.mock.calls.some(([r]) => r.method === 'eth_sendTransaction')).toBe(true))
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    expect((await journal.read(buyer))[0].handoffs[0]).toMatchObject({ outcome: 'pending', hash: null })
    slot.shown()!.handlers.onEndCheckout!()
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect((await journal.read(buyer))[0].released?.basis).toBe('hashless'))
    await expect(journal.handoff(input('Another'), async () => 'register')).resolves.toMatchObject({ name: 'Another' })
  })

  it.each(['before', 'after'])('invalidates hashless consent when the warning is requested %s the hash write fails', async order => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const { rail, ctx, slot, provider } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const direct = provider.request.getMockImplementation()!
    let deliver!: (value: string) => void
    provider.request.mockImplementation(req => req.method === 'eth_sendTransaction' ? new Promise(resolve => { deliver = resolve }) : direct(req))
    const db = ctx.storage(), write = db.setItem.bind(db)
    const set = vi.spyOn(db, 'setItem').mockImplementation((key, raw) => {
      if (JSON.parse(raw).handoffs[0].hash) throw Error('temporarily full')
      write(key, raw)
    })
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(deliver).toBeTypeOf('function'))
    const warn = slot.shown()!.handlers.onEndCheckout!
    if (order === 'before') warn()
    const stale = slot.shown()!.handlers.onEndCheckout!
    deliver(hash)
    await vi.waitFor(() => expect(set.mock.calls.some(([, raw]) => JSON.parse(raw).handoffs[0].hash === hash)).toBe(true))
    const beforeCheck = slot.shown()!.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.view).not.toBe(beforeCheck))
    expect(slot.shown()!.view).toMatchObject({ step: 'namePending', nameTransaction: { hash }, message: expect.stringContaining('retry saving') })
    expect(slot.shown()!.handlers.onCheckAgain).toBeTypeOf('function')
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    set.mockImplementation(write)
    stale()
    await vi.advanceTimersByTimeAsync(0)
    expect(slot.shown()!.view).toMatchObject({ step: 'namePending', nameTransaction: { hash } })
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    // A second tab only sees the durable hashless checkpoint and has no access to the first tab's bindings.
    const [checkpoint] = await journal.read(buyer)
    const otherTab = nameManaJournal(ctx.storage, ctx.locks)
    await expect(otherTab.release(checkpoint, 'hashless', Date.now(), () => true)).rejects.toThrow()
    expect(checkpoint.released).toBeUndefined()
    await vi.advanceTimersByTimeAsync(15_000)
    expect(slot.shown()!.view).toMatchObject({ nameTransaction: { hash, step: 'approve' } })
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    const [bound] = await journal.read(buyer)
    expect(bound.handoffs[0].hash).toBe(hash)
    expect(bound.released).toBeUndefined()
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function'))
    slot.shown()!.handlers.onEndCheckout!()
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect((await journal.read(buyer))[0].released).toMatchObject({ basis: 'missing', hash }))
  })

  it('protects the hash from a sibling when only the sending tab loses lock access after dispatch', async () => {
    const { ctx, terms, provider, slot } = setup('direct')
    const locks = ctx.locks()
    let down = false
    const unavailable = vi.fn(() => Promise.reject(Error('locks unavailable')))
    const writerLocks = { request: (key: string, opts: LockOptions, run: LockGrantedCallback<void>) =>
      down ? unavailable() : locks.request(key, opts, run) } as LockManager
    const writer = createLiveNamePurchase({ ...ctx, locks: () => writerLocks }, terms, async () => null)
    const direct = provider.request.getMockImplementation()!
    provider.request.mockImplementation(req => {
      if (req.method === 'eth_sendTransaction') { down = true; return Promise.resolve(hash) }
      return direct(req)
    })
    await writer.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ nameTransaction: { hash } }))
    const sibling = nameManaJournal(ctx.storage, ctx.locks)
    await vi.waitFor(() => expect(unavailable).toHaveBeenCalled())
    const [durable] = await sibling.read(buyer)
    expect(durable.handoffs[0].hash).toBeNull()
    down = false
    await expect(sibling.release(durable, 'hashless', Date.now(), () => true)).rejects.toThrow()
    expect((await sibling.read(buyer))[0].released).toBeUndefined()
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(async () => expect((await sibling.read(buyer))[0].handoffs[0].hash).toBe(hash))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
  })

  it('requires sender ownership before sending and permits takeover after the owner leaves', async () => {
    const { ctx, terms, provider, slot } = setup('direct')
    const locks = ctx.locks()
    const denied = { request: (key: string, opts: LockOptions, run: LockGrantedCallback<void>) =>
      key.includes(':sender:') ? Promise.reject(Error('ownership unavailable')) : locks.request(key, opts, run) } as LockManager
    const rail = createLiveNamePurchase({ ...ctx, locks: () => denied }, terms, async () => null)
    await rail.buy(request)
    pay(slot)
    const writer = nameManaJournal(ctx.storage, ctx.locks), sibling = nameManaJournal(ctx.storage, ctx.locks)
    await vi.waitFor(async () => expect((await writer.read(buyer))[0]?.handoffs[0].outcome).toBe('rejected'))
    expect(provider.request.mock.calls.some(([r]) => r.method === 'eth_sendTransaction')).toBe(false)
    const pending = await writer.handoff(input(), async () => 'register')
    const release = await writer.claimSender(pending)
    expect(release).toBeTypeOf('function')
    await expect(sibling.release(pending, 'hashless', Date.now(), () => true)).rejects.toThrow()
    release!()
    await vi.waitFor(async () => expect(await sibling.release(pending, 'hashless', Date.now(), () => true)).toMatchObject({ released: { basis: 'hashless' } }))
  })

  it('requires a durable pre-handoff record and retries a failed hash write after close', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const { ctx, slot, provider, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const rpc: NameReadRpc = (method, params) => evidenceChain(journal.peek(buyer)[0]).rpc(method, params)
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    const db = ctx.storage()
    const write = db.setItem.bind(db)
    const set = vi.spyOn(db, 'setItem').mockImplementation(() => { throw Error('unwritable') })
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(slot.shown()?.view.step).toBe('failed'))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
    slot.shown()!.handlers.onClose!()
    set.mockImplementation((key, raw) => {
      if (JSON.parse(raw).handoffs[0].hash) throw Error('hash write failed')
      write(key, raw)
    })
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1))
    expect(slot.shown()?.view.step).toBe('namePending')
    expect((await rail.status(session))[0].handoffs[0].hash).toBeNull()
    slot.shown()!.handlers.onClose()
    set.mockImplementation(write)
    // Only the retry timer can recover the hash. Reading a snapshot never performs a write. The hash it saves is checked
    // at once, with no dialog open.
    const attempt = journal.peek(buyer)[0].handoffs[0].id
    await vi.advanceTimersByTimeAsync(15_000)
    expect(journal.peek(buyer)[0].handoffs[0]).toMatchObject({ id: attempt, hash, outcome: 'confirmed' })
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
  })

  it('suppresses wallet prompts for malformed banned-name data on the live shell path', async () => {
    const { ctx, provider } = setup('direct')
    const read = vi.spyOn(globalThis, 'fetch').mockResolvedValue(Response.json({ data: {} }))
    try {
      // The NAME can't be reviewed: shown as such in the shell's dialog, never handed to Credits or the wallet.
      const rail = createLiveNamePurchase(ctx)
      await expect(rail.buy(request)).resolves.not.toHaveProperty('next')
      expect(ctx.slot.shown()?.view).toMatchObject({ step: 'failed' })
      expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
    } finally { read.mockRestore() }
  })

  it('refuses delegated accounts even when a direct adapter is present, answering Credits', async () => {
    const { rail, provider } = setup('direct', '0xef0100' + '11'.repeat(20))
    await expect(rail.buy(request)).resolves.toMatchObject({ state: 'cancelled', next: 'credits' })
    expect(provider.request).not.toHaveBeenCalled()
  })

  it.each([0n, NAME_PRICE_WEI])('only sends the exact reviewed direct step and can read its hold with sends off', async allowance => {
    const { rail, ctx, slot, provider, terms } = setup('direct')
    terms.mockResolvedValue({ balance: NAME_PRICE_WEI, allowance })
    expect(await rail.eligible()).toBe(true)
    await rail.buy(request)
    expect(provider.request.mock.calls.map(([r]) => r.method)).not.toContain('eth_sendTransaction')
    pay(slot)
    pay(slot)
    const expected = nameManaCalls(1, request.name, buyer)[allowance === 0n ? 'approve' : 'register']
    await vi.waitFor(() => expect(provider.request).toHaveBeenCalledWith({ method: 'eth_sendTransaction', params: [{ from: buyer, chainId: '0x1', ...expected }] }))
    ctx.enabled = () => false
    const records = await rail.status(session)
    expect(records[0].handoffs).toHaveLength(1)
    expect(records[0].handoffs[0].hash).toBe(hash)
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
  })

  it('ends a released checkout when its approval confirms late, and holds the NAME no longer', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    const handed = await journal.handoff(op, async () => 'approve')
    await journal.release(handed, 'hashless', Date.now(), () => true)
    await journal.update(buyer, op.id, op.attempt, { hash })
    await journal.update(buyer, op.id, op.attempt, { hash, outcome: 'confirmed' })
    const [ended] = await journal.read(buyer)
    expect(nameSnapshot(ended).state).toBe('cancelled')
    expect(nameSnapshot(ended).hold).toBeUndefined()
    // It isn't resumed: CLAIM NAME reviews a new checkout, and a new one for the same NAME is admitted.
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    await rail.buy({ ...request, name: op.name })
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'method', items: [expect.objectContaining({ name: op.name })] }))
    slot.shown()!.handlers.onClose()
    await expect(journal.handoff(input(op.name), async () => 'register')).resolves.toMatchObject({ name: op.name })
  })

  it('records an attempt stopped before the wallet as rejected, not pending', async () => {
    const { rail, ctx, slot, provider } = setup('direct')
    const db = ctx.storage()
    const write = db.setItem.bind(db)
    // Its dispatch right can't be saved, so nothing reaches the wallet.
    vi.spyOn(db, 'setItem').mockImplementation((key, raw) => {
      if (raw.includes('"dispatched":true')) throw Error('unwritable')
      write(key, raw)
    })
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'failed', message: expect.stringContaining('Registration cancelled') }))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
    const [stopped] = await rail.status(session)
    expect(stopped.handoffs[0]).toMatchObject({ outcome: 'rejected', hash: null })
    expect(nameSnapshot(stopped).state).toBe('cancelled')
  })

  it('refuses a dispatch the buyer left before the wallet was asked, and never reuses a spent one', async () => {
    const { ctx } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const op = await journal.handoff(input(), async () => 'approve')
    const send = vi.fn(async () => hash)
    await expect(journal.dispatch(op, () => false, send)).rejects.toBeInstanceOf(RefusedBeforeWallet)
    expect(send).not.toHaveBeenCalled()
    await expect(journal.dispatch(op, () => true, send)).resolves.toBe(hash)
    // A spent right may already be with the wallet: busy, never a refusal that would record it unsent.
    await expect(journal.dispatch(op, () => true, send)).rejects.not.toBeInstanceOf(RefusedBeforeWallet)
    expect(send).toHaveBeenCalledOnce()
  })

  it('sends nothing when the wallet answers for another account between review and send', async () => {
    const { rail, slot, provider } = setup('direct')
    const direct = provider.request.getMockImplementation()!
    await rail.buy(request)
    provider.request.mockImplementation(req => req.method === 'eth_accounts' ? Promise.resolve([other]) : direct(req))
    pay(slot)
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'failed', message: expect.stringContaining('Registration cancelled') }))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
    expect((await rail.status(session))[0].handoffs[0]).toMatchObject({ outcome: 'rejected', hash: null })
  })

  it('allows buying an ended checkout’s NAME on the web only on a second consent, and keeps its hold and record', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    const handed = await journal.handoff(op, async () => 'register')
    await journal.release(handed, 'hashless', Date.now(), () => true)
    const before = JSON.stringify(await journal.read(buyer))
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    await rail.buy({ ...request, name: op.name })
    expect(slot.shown()?.view).toMatchObject({ step: 'namePending', ended: true })
    slot.shown()!.handlers.onEndCheckout!()
    expect(slot.shown()?.view).toMatchObject({ step: 'nameExit', ended: true })
    slot.shown()!.handlers.onClose()
    expect(await rail.snapshot((await journal.read(buyer))[0])).not.toHaveProperty('retry')
    await rail.buy({ ...request, name: op.name })
    slot.shown()!.handlers.onEndCheckout!()
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', message: expect.stringContaining('buy this NAME on the website') }))
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    // The journal is untouched: the record stays pending, its label held here, and only the web may retry it.
    expect(JSON.stringify(await journal.read(buyer))).toBe(before)
    const [kept] = await journal.read(buyer)
    expect(await rail.snapshot(kept)).toMatchObject({ state: 'pending', hold: 'label', retry: 'web' })
    // Events never carry the permission: only a fresh status read, which checks it can be used now.
    expect(ctx.post).toHaveBeenLastCalledWith(expect.not.objectContaining({ retry: 'web' }))
    await expect(journal.handoff(input(op.name), async () => 'register')).rejects.toThrow()
    // A hash bound since needs a new consent.
    await journal.update(buyer, op.id, op.attempt, { hash })
    expect(await rail.snapshot((await journal.read(buyer))[0])).toMatchObject({ state: 'pending', hold: 'label' })
    expect(await rail.snapshot((await journal.read(buyer))[0])).not.toHaveProperty('retry')
  })

  it('refuses a web consent shown before a hash was bound, and offers one for a hash only after a missing receipt', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    const handed = await journal.handoff(op, async () => 'register')
    await journal.release(handed, 'hashless', Date.now(), () => true)
    let reads: 'failing' | 'missing' = 'failing'
    const rpc: NameReadRpc = async method => {
      if (reads === 'failing') throw Error('offline')
      if (method === 'eth_getTransactionReceipt') return null
      throw Error('no finalized block here')
    }
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy({ ...request, name: op.name })
    slot.shown()!.handlers.onEndCheckout!()
    expect(slot.shown()?.view).toMatchObject({ step: 'nameExit', ended: true })
    await journal.update(buyer, op.id, op.attempt, { hash })
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash } }))
    expect(await rail.snapshot((await journal.read(buyer))[0])).not.toHaveProperty('retry')
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    const shown = slot.shown()!.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.view).not.toBe(shown))
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    reads = 'missing'
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()?.handlers.onEndCheckout).toBeTypeOf('function'))
    slot.shown()!.handlers.onEndCheckout!()
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect(await rail.snapshot((await journal.read(buyer))[0])).toMatchObject({ retry: 'web' }))
  })

  it('attributes one transaction to one attempt, whichever answer arrives first', async () => {
    for (const first of [0, 1]) {
      const { ctx } = setup('direct')
      const journal = nameManaJournal(ctx.storage, ctx.locks)
      const a = input('Alpha'), b = input('Beta')
      const ended = await journal.handoff(a, async () => 'register')
      await journal.release(ended, 'hashless', Date.now(), () => true)
      await journal.handoff(b, async () => 'register')
      const [winner, loser] = first === 0 ? [a, b] : [b, a]
      await journal.update(buyer, winner.id, winner.attempt, { hash })
      expect((await journal.update(buyer, loser.id, loser.attempt, { hash }))!.handoffs[0]).toMatchObject({ hash: null, ambiguous: hash })
      expect((await journal.read(buyer)).filter(row => row.handoffs.some(h => h.hash === hash)).map(row => row.id)).toEqual([winner.id])
    }
  })

  it('keeps a proven refusal when saving it fails too, and its claim on the attempt until it is saved', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const { rail, ctx, slot, provider } = setup('direct')
    const db = ctx.storage()
    const write = db.setItem.bind(db)
    const set = vi.spyOn(db, 'setItem').mockImplementation((key, raw) => {
      if (raw.includes('"dispatched":true') || raw.includes('"outcome":"rejected"')) throw Error('unwritable')
      write(key, raw)
    })
    await rail.buy(request)
    pay(slot)
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', message: expect.stringContaining('never reached your wallet') }))
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
    // Check again keeps trying; no other tab can end the attempt while this one holds the proof.
    slot.shown()!.handlers.onCheckAgain!()
    await vi.advanceTimersByTimeAsync(0)
    const sibling = nameManaJournal(ctx.storage, ctx.locks)
    const [held] = await sibling.read(buyer)
    expect(held.handoffs[0]).toMatchObject({ outcome: 'pending', hash: null })
    await expect(sibling.release(held, 'hashless', Date.now(), () => true)).rejects.toBeInstanceOf(NameSenderUnavailable)
    set.mockImplementation(write)
    await vi.advanceTimersByTimeAsync(15_000)
    expect((await rail.status(session))[0].handoffs[0]).toMatchObject({ outcome: 'rejected', hash: null })
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'failed', message: expect.stringContaining('Registration cancelled') }))
  })

  it('reads no journal it can’t check, with sends off too: unreadable with a record and no Web Locks, or with no storage', async () => {
    const { ctx, terms } = setup('direct')
    const off = { ...ctx, enabled: () => false }
    const noLocks = createLiveNamePurchase({ ...off, locks: () => null }, terms, async () => null)
    await expect(noLocks.status(session)).resolves.toEqual([])
    await expect(createLiveNamePurchase({ ...off, storage: () => null }, terms, async () => null).status(session)).rejects.toThrow()
    await nameManaJournal(ctx.storage, ctx.locks).handoff(input(), async () => 'register')
    await expect(noLocks.status(session)).rejects.toThrow()
    ctx.storage().setItem(ctx.storage().key(0)!, '{')
    await expect(noLocks.status(session)).rejects.toThrow()
  })

  it('uses a hashless web permission only while no live sender may hold an unsaved answer', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const ui = createShopOverlay(vi.fn())
    const { ctx, slot, terms, provider } = setup('direct', '0x', ui)
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const rpc = vi.fn<NameReadRpc>(async method => {
      if (method === 'eth_getTransactionReceipt') return null
      throw Error('no finalized block here')
    })
    const sender = createLiveNamePurchase(ctx, terms, rpc)
    const direct = provider.request.getMockImplementation()!
    let answer!: (result: string) => void
    provider.request.mockImplementation(req => req.method === 'eth_sendTransaction' ? new Promise(resolve => { answer = resolve }) : direct(req))
    try {
      await act(async () => { await sender.buy(request); pay(slot) })
      await vi.waitFor(() => expect(answer).toBeTypeOf('function'))
      await act(async () => { slot.shown()!.handlers.onEndCheckout!(); slot.shown()!.handlers.onEndCheckout!() })
      await vi.waitFor(async () => expect((await journal.read(buyer))[0].released).toBeDefined())
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', ended: true }))
      await act(async () => { slot.shown()!.handlers.onEndCheckout!(); slot.shown()!.handlers.onEndCheckout!() })
      await vi.waitFor(async () => expect(journal.allowsWeb((await journal.read(buyer))[0])).toBe(true))
      // The wallet answers now, and storage refuses that hash.
      const db = ctx.storage()
      const write = db.setItem.bind(db)
      const set = vi.spyOn(db, 'setItem').mockImplementation((key, raw) => {
        if (raw.includes(hash)) throw Error('unwritable')
        write(key, raw)
      })
      await act(async () => answer(hash))
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash }, message: expect.stringContaining('retry saving') }))
      const [durable] = await journal.read(buyer)
      expect(durable.handoffs[0].hash).toBeNull()
      // Neither the sender nor another tab with sends off may use the permission: the sender holds an unsaved answer.
      // The other tab's check of the sender runs under the grant lock, so the sender can't save in between: pause it
      // there, let storage recover and the retry fire, then resume it.
      let resume!: () => void
      const gate = new Promise<void>(resolve => { resume = resolve })
      const base = ctx.locks()
      const paused = { request: (key: string, opts: LockOptions, run: (lock: object | null) => Promise<void>) =>
        key.includes(':sender:') ? gate.then(() => base.request(key, opts, run)) : base.request(key, opts, run) } as unknown as LockManager
      const sibling = createLiveNamePurchase({ ...ctx, enabled: () => false, locks: () => paused }, terms, rpc)
      expect(await sender.snapshot(durable)).not.toHaveProperty('retry')
      const checking = sibling.snapshot(durable)
      set.mockImplementation(write)
      rpc.mockClear()
      await act(async () => { await vi.advanceTimersByTimeAsync(15_000) })
      expect((await journal.peek(buyer))[0].handoffs[0].hash).toBeNull()
      resume()
      expect(await checking).not.toHaveProperty('retry')
      // Storage recovered: the retry saves the hash and checks it at once, and the old permission no longer applies.
      await act(async () => { await vi.waitFor(async () => expect(journal.peek(buyer)[0].handoffs[0].hash).toBe(hash)) })
      const [bound] = await journal.read(buyer)
      expect(bound.handoffs[0].hash).toBe(hash)
      expect(rpc).toHaveBeenCalledWith('eth_getTransactionReceipt', [hash])
      expect(await sender.snapshot(bound)).not.toHaveProperty('retry')
      expect(await sibling.snapshot(bound)).not.toHaveProperty('retry')
      // The bound hash needs a fresh missing receipt, and a new consent.
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash } }))
      expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
      await act(async () => { slot.shown()!.handlers.onCheckAgain!() })
      await vi.waitFor(() => expect(slot.shown()?.handlers.onEndCheckout).toBeTypeOf('function'))
      await act(async () => { slot.shown()!.handlers.onEndCheckout!(); slot.shown()!.handlers.onEndCheckout!() })
      await vi.waitFor(async () => expect(await sibling.snapshot((await journal.read(buyer))[0])).toMatchObject({ retry: 'web' }))
    } finally { await act(async () => ui.hide()) }
  })

  it.each(['released first', 'new checkout first'] as const)('keeps a duplicate wallet answer as ambiguous, with an exit, when the %s holds the hash', async order => {
    const { ctx, slot, terms, provider } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const alpha = input('Alpha')
    await journal.handoff(alpha, async () => 'register')
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    if (order === 'released first') {
      await journal.update(buyer, alpha.id, alpha.attempt, { hash })
      await journal.release((await journal.read(buyer))[0], 'missing', Date.now(), () => true)
      // A new checkout's wallet answers with the hash Alpha already holds.
      await rail.buy({ ...request, name: 'Beta' })
      pay(slot)
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', message: expect.stringContaining('belongs to another checkout') }))
      const beta = (await journal.read(buyer)).find(row => row.name === 'Beta')!
      expect(beta.handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' })
      expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(1)
      // The buyer can end it, the uncertainty disclosed, and the next NAME is admitted.
      slot.shown()!.handlers.onEndCheckout!()
      expect(slot.shown()?.view).toMatchObject({ step: 'nameExit', message: expect.stringContaining('belongs to another checkout') })
      slot.shown()!.handlers.onEndCheckout!()
      await vi.waitFor(async () => expect((await journal.read(buyer)).find(row => row.name === 'Beta')!.released).toMatchObject({ basis: 'hashless' }))
      await expect(journal.handoff(input('Gamma'), async () => 'register')).resolves.toMatchObject({ name: 'Gamma' })
    } else {
      // Alpha's sender ends its checkout with the wallet still open; Beta then binds the hash first.
      await journal.update(buyer, alpha.id, alpha.attempt, { hash: null, outcome: 'rejected' })
      const direct = provider.request.getMockImplementation()!
      let answer!: (result: string) => void
      provider.request.mockImplementation(req => req.method === 'eth_sendTransaction' ? new Promise(resolve => { answer = resolve }) : direct(req))
      await rail.buy({ ...request, name: 'Alpha' })
      pay(slot)
      await vi.waitFor(() => expect(answer).toBeTypeOf('function'))
      slot.shown()!.handlers.onEndCheckout!()
      slot.shown()!.handlers.onEndCheckout!()
      await vi.waitFor(async () => expect((await journal.read(buyer)).find(row => row.name === 'Alpha' && row.released)).toBeDefined())
      const beta = input('Beta')
      await journal.handoff(beta, async () => 'register')
      await journal.update(buyer, beta.id, beta.attempt, { hash })
      answer(hash)
      // Alpha's own sender saves the answer as ambiguous, settles it (no retry loop) and lets go of the attempt.
      const sent = () => journal.read(buyer).then(rows => rows.find(row => row.name === 'Alpha' && row.released)!)
      await vi.waitFor(async () => expect((await sent()).handoffs.at(-1)).toMatchObject({ hash: null, ambiguous: hash }))
      await vi.waitFor(async () => expect(await nameManaJournal(ctx.storage, ctx.locks).claimSender(await sent())).toBeTypeOf('function'))
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', ended: true, message: expect.stringContaining('belongs to another checkout') }))
      expect(slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
    }
    const rows = await journal.read(buyer)
    expect(rows.filter(row => row.handoffs.some(h => h.hash === hash))).toHaveLength(1)
  })

  it('starts no polling for an ended checkout from a passive read, only while its dialog is open', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.release(await journal.handoff(op, async () => 'register'), 'hashless', Date.now(), () => true)
    const rpc = vi.fn<NameReadRpc>(async () => { throw Error('offline') })
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.status(session)
    rail.peek(buyer)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(rpc).not.toHaveBeenCalled()
    await rail.buy({ ...request, name: op.name })
    await vi.advanceTimersByTimeAsync(15_000)
    expect(rpc).toHaveBeenCalled()
    slot.shown()!.handlers.onClose()
    rpc.mockClear()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(rpc).not.toHaveBeenCalled()
  })

  it('reopens an operation by its ID, and refuses an ID that names none of this NAME', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.release(await journal.handoff(op, async () => 'register'), 'hashless', Date.now(), () => true)
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    await expect(rail.buy({ ...request, name: op.name, operation: op.id })).resolves.toMatchObject({ operation: op.id, state: 'pending' })
    expect(slot.shown()?.view).toMatchObject({ step: 'namePending', ended: true })
    slot.shown()!.handlers.onClose()
    await expect(rail.buy({ ...request, name: 'Other', operation: op.id })).rejects.toThrow()
    expect(parseBuyNameRequest({ ...request, operation: op.id })).toMatchObject({ operation: op.id })
    expect(() => parseBuyNameRequest({ ...request, operation: 'n1' })).toThrow()
    expect(() => parseBuyNameRequest({ v: 1, name: 'MiXed', method: 'credits', mode: 'simulation', operation: op.id })).toThrow()
  })

  it.each(['the wrong checkout', 'the right checkout'] as const)('credits a finalized mint to its own call once when %s holds the hash first, also after reload', async first => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const alpha = input('Alpha'), beta = input('Beta')
    const ended = await journal.handoff(alpha, async () => 'register')
    await journal.release(ended, 'hashless', Date.now(), () => true)
    await journal.handoff(beta, async () => 'register')
    // The hash is Alpha's finalized registration; each wallet answered it.
    const [winner, loser] = first === 'the wrong checkout' ? [beta, alpha] : [alpha, beta]
    await journal.update(buyer, winner.id, winner.attempt, { hash })
    await journal.update(buyer, loser.id, loser.attempt, { hash })
    const alphaCall = (await journal.read(buyer)).find(row => row.id === alpha.id)!
    const { rpc } = evidenceChain({ ...alphaCall, handoffs: [{ ...alphaCall.handoffs[0], hash, ambiguous: undefined }] })
    // A reloaded page, whose Check again settles it from the finalized transaction.
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    const checked = (name: string) => rail.buy({ ...request, name }).then(() => slot.shown()!.handlers.onCheckAgain!())
    if (first === 'the wrong checkout') {
      await checked('Beta')
    } else {
      await checked('Alpha')
      await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'success', items: [expect.objectContaining({ kind: 'name' })] }))
      slot.shown()!.handlers.onClose()
      await rail.buy({ ...request, name: 'Beta' })
    }
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', message: expect.stringContaining('belongs to another checkout') }))
    // Alpha is credited once; Beta keeps the hash as its ambiguous answer, with the disclosed exit.
    await vi.waitFor(async () => expect(nameState((await journal.read(buyer)).find(row => row.id === alpha.id)!)).toBe('succeeded'))
    const rows = await journal.read(buyer)
    expect(rows.find(row => row.id === beta.id)!.handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' })
    expect(rows.filter(row => nameState(row) === 'succeeded').map(row => row.id)).toEqual([alpha.id])
    await expect(journal.handoff(input('Gamma'), async () => 'register')).rejects.toThrow()
    expect(slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
    slot.shown()!.handlers.onEndCheckout!()
    expect(slot.shown()?.view).toMatchObject({ step: 'nameExit', message: expect.stringContaining('belongs to another checkout') })
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect((await journal.read(buyer)).find(row => row.id === beta.id)!.released).toBeDefined())
    await expect(journal.handoff(input('Gamma'), async () => 'register')).resolves.toMatchObject({ name: 'Gamma' })
  })

  it('voids a web permission, granted or still being confirmed, once a new ambiguous answer arrives', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const alpha = input('Alpha'), alef = input('Alef'), beta = input('Beta')
    await journal.release(await journal.handoff(alpha, async () => 'register'), 'hashless', Date.now(), () => true)
    await journal.release(await journal.handoff(alef, async () => 'register'), 'hashless', Date.now(), () => true)
    const rail = createLiveNamePurchase(ctx, terms, async () => null)
    const row = async (id: string) => (await journal.read(buyer)).find(r => r.id === id)!
    // Alpha's permission is granted; Alef's confirmation is open.
    await rail.buy({ ...request, name: 'Alpha' })
    slot.shown()!.handlers.onEndCheckout!()
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect(await rail.snapshot(await row(alpha.id))).toMatchObject({ retry: 'web' }))
    slot.shown()!.handlers.onClose()
    await rail.buy({ ...request, name: 'Alef' })
    slot.shown()!.handlers.onEndCheckout!()
    expect(slot.shown()?.view).toMatchObject({ step: 'nameExit', ended: true })
    // Beta takes the hash; then both silent wallets answer the same one.
    await journal.handoff(beta, async () => 'register')
    await journal.update(buyer, beta.id, beta.attempt, { hash })
    await journal.update(buyer, alpha.id, alpha.attempt, { hash })
    await journal.update(buyer, alef.id, alef.attempt, { hash })
    expect(await createLiveNamePurchase(ctx, terms, async () => null).snapshot(await row(alpha.id))).not.toHaveProperty('retry')
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', message: expect.stringContaining('belongs to another checkout') }))
    expect(journal.allowsWeb(await row(alef.id))).toBe(false)
  })

  it('stops a watcher a passive read started once another tab ends that checkout and no dialog shows it', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const { ctx, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'register')
    const bound = (await journal.update(buyer, op.id, op.attempt, { hash }))!
    const rpc = vi.fn<NameReadRpc>(async () => null)
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.status(session)
    await journal.release(bound, 'missing', Date.now(), () => true)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(rpc).not.toHaveBeenCalled()
  })

  it.each(['a transaction without input', 'a receipt from another sender'] as const)('keeps the right binding through %s, then confirms it from a healthy read', async broken => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'register')
    const bound = (await journal.update(buyer, op.id, op.attempt, { hash }))!
    const { rpc, tx, receipt } = evidenceChain(bound)
    const input0 = tx.input
    if (broken === 'a transaction without input') delete (tx as Partial<typeof tx>).input
    else (receipt as Record<string, unknown>).from = other
    expect(await nameEvidence(bound, rpc)).toBe('pending')
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy({ ...request, name: op.name })
    const shown = slot.shown()!.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.view).not.toBe(shown))
    expect((await journal.read(buyer))[0].handoffs[0]).toMatchObject({ hash, outcome: 'pending' })
    expect((await journal.read(buyer))[0].handoffs[0]).not.toHaveProperty('ambiguous')
    expect(slot.shown()!.handlers.onEndCheckout).toBeUndefined()
    tx.input = input0
    delete (receipt as { from?: string }).from
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'success', items: [expect.objectContaining({ kind: 'name' })] }))
  })

  // Beta holds Alpha's finalized registration hash; Alpha's wallet answered it too.
  async function wrongFirst() {
    const t = setup('direct')
    const journal = nameManaJournal(t.ctx.storage, t.ctx.locks)
    const alpha = input('Alpha'), beta = input('Beta')
    await journal.release(await journal.handoff(alpha, async () => 'register'), 'hashless', Date.now(), () => true)
    await journal.handoff(beta, async () => 'register')
    await journal.update(buyer, beta.id, beta.attempt, { hash })
    await journal.update(buyer, alpha.id, alpha.attempt, { hash })
    const alphaRow = (await journal.read(buyer)).find(row => row.id === alpha.id)!
    const chain = evidenceChain({ ...alphaRow, handoffs: [{ ...alphaRow.handoffs[0], hash, ambiguous: undefined }] })
    const row = async (id: string) => (await journal.read(buyer)).find(r => r.id === id)!
    return { ...t, journal, alpha, beta, chain, row }
  }
  async function settledOnReload(w: Awaited<ReturnType<typeof wrongFirst>>, from: 'Alpha' | 'Beta') {
    const rail = createLiveNamePurchase(w.ctx, w.terms, w.chain.rpc)
    const id = from === 'Alpha' ? w.alpha.id : w.beta.id
    await rail.buy({ ...request, name: from, operation: id })
    w.slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(async () => expect(nameState(await w.row(w.alpha.id))).toBe('succeeded'))
    expect((await w.row(w.beta.id)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' })
    expect((await w.journal.read(buyer)).filter(r => nameState(r) === 'succeeded').map(r => r.id)).toEqual([w.alpha.id])
    w.slot.shown()?.handlers.onClose()
    await rail.buy({ ...request, name: 'Beta', operation: w.beta.id })
    expect(w.slot.shown()?.view).toMatchObject({ step: 'namePending', message: expect.stringContaining('belongs to another checkout') })
    expect(w.slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
  }

  it('settles a move interrupted after crediting the owner, from a reloaded page', async () => {
    const w = await wrongFirst()
    const db = w.ctx.storage()
    const write = db.setItem.bind(db)
    // The owner is written first; the write taking the hash from Beta fails.
    const set = vi.spyOn(db, 'setItem').mockImplementation((key, raw) => {
      if (key.endsWith(w.beta.id) && raw.includes('"ambiguous"')) throw Error('unwritable')
      write(key, raw)
    })
    const rail = createLiveNamePurchase(w.ctx, w.terms, w.chain.rpc)
    await rail.buy({ ...request, name: 'Beta' })
    w.slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(async () => expect((await w.row(w.alpha.id)).handoffs[0].hash).toBe(hash))
    expect((await w.row(w.beta.id)).handoffs[0].hash).toBe(hash)
    w.slot.shown()?.handlers.onClose()
    set.mockImplementation(write)
    await settledOnReload(w, 'Beta')
  })

  it('settles a hash left only as ambiguous answers, from either operation by its ID', async () => {
    for (const from of ['Alpha', 'Beta'] as const) {
      const w = await wrongFirst()
      // The state an interrupted older move leaves: neither holds the hash.
      const beta = await w.row(w.beta.id)
      beta.handoffs[0] = { ...beta.handoffs[0], hash: null, ambiguous: hash }
      const db = w.ctx.storage()
      for (let i = 0; i < db.length; i++) if (db.key(i)!.endsWith(w.beta.id)) db.setItem(db.key(i)!, JSON.stringify(beta))
      expect((await w.journal.read(buyer)).every(r => r.handoffs[0].hash === null)).toBe(true)
      await settledOnReload(w, from)
    }
  })

  it('moves nothing while one claim’s evidence is unreadable, and settles once it reads', async () => {
    const w = await wrongFirst()
    let calls = 0
    // Beta's own check reads three times; the next read is Alpha's evidence, which fails once.
    const flaky: NameReadRpc = (method, params) => ++calls === 4 ? Promise.reject(Error('timeout')) : w.chain.rpc(method, params)
    const rail = createLiveNamePurchase(w.ctx, w.terms, flaky)
    await rail.buy({ ...request, name: 'Beta' })
    const shown = w.slot.shown()!.view
    w.slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(w.slot.shown()!.view).not.toBe(shown))
    expect(calls).toBeGreaterThan(4)
    expect((await w.row(w.beta.id)).handoffs[0].hash).toBe(hash)
    expect((await w.row(w.alpha.id)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash })
    w.slot.shown()?.handlers.onClose()
    await settledOnReload(w, 'Alpha')
  })

  it('shows a hash its watcher moved in the open dialog, with the exit, before any Check again', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const w = await wrongFirst()
    const rail = createLiveNamePurchase(w.ctx, w.terms, w.chain.rpc)
    await rail.buy({ ...request, name: 'Beta' })
    expect(w.slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash } })
    await vi.advanceTimersByTimeAsync(15_000)
    await vi.waitFor(() => expect(w.slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash: null }, message: expect.stringContaining('belongs to another checkout') }))
    expect(w.slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
    expect(nameState(await w.row(w.alpha.id))).toBe('succeeded')
  })

  it('keeps a hash a settled step consumed: a later checkout answered with it stays ambiguous, also after reload', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const first = input('Alpha')
    await journal.handoff(first, async () => 'register')
    const chain = evidenceChain((await journal.update(buyer, first.id, first.attempt, { hash }))!)
    chain.receipt.status = '0x0'
    await journal.update(buyer, first.id, first.attempt, { hash, outcome: 'reverted' })
    // Another Alpha checkout, the same call, whose wallet answers the old hash.
    const again = input('Alpha')
    await journal.handoff(again, async () => 'register')
    expect((await journal.update(buyer, again.id, again.attempt, { hash }))!.handoffs[0]).toMatchObject({ hash: null, ambiguous: hash })
    const rail = createLiveNamePurchase(ctx, terms, chain.rpc)
    await rail.buy({ ...request, name: 'Alpha', operation: again.id })
    const shown = slot.shown()!.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.view).not.toBe(shown))
    const rows = await journal.read(buyer)
    expect(rows.find(row => row.id === again.id)!.handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' })
    expect(rows.filter(row => row.handoffs.some(h => h.hash === hash)).map(row => row.id)).toEqual([first.id])
    expect(slot.shown()?.view).toMatchObject({ message: expect.stringContaining('belongs to another checkout') })
    expect(slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
    await expect(journal.handoff(input('Alpha'), async () => 'register')).rejects.toThrow()
  })

  it.each(['Alpha', 'Beta'] as const)('assigns a disputed hash only where the evidence excludes every other claim, checked from %s', async from => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const alpha = input('Alpha'), beta = input('Beta')
    // The same 100 MANA approval, requested twice: identical calls.
    await journal.release(await journal.handoff(alpha, async () => 'approve'), 'hashless', Date.now(), () => true)
    await journal.handoff(beta, async () => 'approve')
    await journal.update(buyer, alpha.id, alpha.attempt, { hash })
    await journal.update(buyer, beta.id, beta.attempt, { hash })
    const row = async (id: string) => (await journal.read(buyer)).find(r => r.id === id)!
    const chain = evidenceChain(await row(alpha.id))
    // One competitor's receipt read fails once: Alpha's from Beta's side; Beta's (the third receipt read) from Alpha's.
    let receipts = 0
    const failing = from === 'Beta' ? 1 : 3
    const flaky: NameReadRpc = (method, params) =>
      method === 'eth_getTransactionReceipt' && ++receipts === failing ? Promise.reject(Error('timeout')) : chain.rpc(method, params)
    const rail = createLiveNamePurchase(ctx, terms, flaky)
    await rail.buy({ ...request, name: from, operation: from === 'Alpha' ? alpha.id : beta.id })
    const shown = slot.shown()!.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.view).not.toBe(shown))
    expect(receipts).toBeGreaterThanOrEqual(failing)
    // Unread: nothing moves, nothing is recorded.
    expect((await row(alpha.id)).handoffs[0]).toMatchObject({ hash, outcome: 'pending' })
    expect((await row(beta.id)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' })
    // Read: the transaction fits both calls, so neither is credited and both keep it as ambiguous, with the exit.
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(async () => expect((await row(alpha.id)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' }))
    expect((await row(beta.id)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' })
    await vi.waitFor(() => expect(slot.shown()?.handlers.onEndCheckout).toBeTypeOf('function'))
  })

  it('shows a move another tab made in the open dialog, with the exit', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const w = await wrongFirst()
    const rail = createLiveNamePurchase(w.ctx, w.terms, w.chain.rpc)
    await rail.buy({ ...request, name: 'Beta' })
    expect(w.slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash } })
    // The other tab checks Alpha and moves the hash.
    const theirs = createDialogSlot({ show: vi.fn(), hide: vi.fn() })
    await createLiveNamePurchase({ ...w.ctx, slot: theirs }, w.terms, w.chain.rpc).buy({ ...request, name: 'Alpha', operation: w.alpha.id })
    theirs.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(async () => expect(nameState(await w.row(w.alpha.id))).toBe('succeeded'))
    await vi.advanceTimersByTimeAsync(15_000)
    await vi.waitFor(() => expect(w.slot.shown()?.view).toMatchObject({ step: 'namePending', nameTransaction: { hash: null }, message: expect.stringContaining('belongs to another checkout') }))
    expect(w.slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
  })

  // Runs `hook` just before the `at`-th grant-lock request after arming: a wallet answer landing between two journal steps.
  function hookedLocks(base: LockManager) {
    let count = 0, fired = false
    let armed: { at: number; hook: () => Promise<void> } | null = null
    const locks = { request: async (key: string, opts: LockOptions, run: (lock: object | null) => Promise<void>) => {
      if (!key.includes(':sender:') && armed && ++count === armed.at) {
        const { hook } = armed
        armed = null
        await hook()
        fired = true
      }
      return base.request(key, opts, run)
    } } as unknown as LockManager
    return { locks, arm(at: number, hook: () => Promise<void>) { count = 0; armed = { at, hook } }, fired: () => fired }
  }

  it.each(['direct', 'reassigned'] as const)('rechecks every claim when writing the outcome, so an answer landing just before it (%s) keeps it pending', async path => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks)
    const row = async (id: string) => (await journal.read(buyer)).find(r => r.id === id)!
    // Alpha's checkout was ended with its wallet answer outstanding; Alpha and the hash's owner request the same approval.
    const alpha = input('Alpha')
    await journal.release(await journal.handoff(alpha, async () => 'approve'), 'hashless', Date.now(), () => true)
    const beta = input('Beta')
    let chain: ReturnType<typeof evidenceChain>
    let owner: string
    if (path === 'direct') {
      // Beta holds the hash of its finalized, reverted approval.
      await journal.handoff(beta, async () => 'approve')
      chain = evidenceChain((await journal.update(buyer, beta.id, beta.attempt, { hash }))!)
      chain.receipt.status = '0x0'
      owner = beta.id
    } else {
      // Delta answered it as ambiguous; Beta, a registration, holds it bound; the transaction is an approval.
      const delta = input('Delta')
      await journal.release(await journal.handoff(delta, async () => 'approve'), 'hashless', Date.now(), () => true)
      await journal.handoff(beta, async () => 'register')
      await journal.update(buyer, beta.id, beta.attempt, { hash })
      await journal.update(buyer, delta.id, delta.attempt, { hash })
      const d = await row(delta.id)
      chain = evidenceChain({ ...d, handoffs: [{ ...d.handoffs[0], hash, ambiguous: undefined }] })
      owner = delta.id
    }
    const hooked = hookedLocks(ctx.locks())
    const rail = createLiveNamePurchase({ ...ctx, locks: () => hooked.locks }, terms, chain.rpc)
    await rail.buy({ ...request, name: 'Beta', operation: beta.id })
    // Check again: reload, then (direct) claims and the outcome write, or (reassigned) claims, the move, a read and the
    // owner's outcome write. Alpha's original wallet request answers the same hash just before that write.
    hooked.arm(path === 'direct' ? 3 : 5, async () => { await journal.update(buyer, alpha.id, alpha.attempt, { hash }) })
    const shown = slot.shown()!.view
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()!.view).not.toBe(shown))
    await vi.waitFor(async () => expect((await row(owner)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash, outcome: 'pending' }))
    expect(hooked.fired()).toBe(true)
    // The transaction fits Alpha's call as well as the owner's: nobody is credited, and every claim keeps it as ambiguous.
    const rows = await journal.read(buyer)
    expect(rows.filter(r => nameState(r) !== 'pending')).toEqual([])
    expect((await row(alpha.id)).handoffs[0]).toMatchObject({ hash: null, ambiguous: hash })
    expect(rows.filter(r => r.handoffs.some(h => h.hash === hash))).toEqual([])
    // Gamma waits until the buyer ends Beta, having seen the ambiguity.
    await expect(journal.handoff(input('Gamma'), async () => 'register')).rejects.toThrow()
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ message: expect.stringContaining('belongs to another checkout') }))
    slot.shown()!.handlers.onEndCheckout!()
    expect(slot.shown()?.view).toMatchObject({ step: 'nameExit', message: expect.stringContaining('belongs to another checkout') })
    slot.shown()!.handlers.onEndCheckout!()
    await vi.waitFor(async () => expect((await row(beta.id)).released).toBeDefined())
    await expect(journal.handoff(input('Gamma'), async () => 'register')).resolves.toMatchObject({ name: 'Gamma' })
  })

  it('offers Choose your payment method only where Ethereum MANA pays the NAME, with its fixed price and the Credits quote', async () => {
    const { ctx, slot, terms } = setup('direct')
    const rail = createLiveNamePurchase({ ...ctx, credits: async () => ({ price: 94, balance: 700 }) }, terms, async () => null)
    await rail.buy(request)
    expect(slot.shown()?.view).toEqual({
      step: 'method', items: [{ kind: 'name', name: request.name, creator: '', rarity: '', credits: 94 }],
      credits: { price: 94, balance: 700, pays: true },
      mana: { price: NAME_PRICE_WEI, balance: NAME_PRICE_WEI, pays: true, network: 'ethereum' }
    })
    // Credits it can't price or pay are shown off; MANA still pays.
    slot.shown()!.handlers.onClose()
    await createLiveNamePurchase({ ...ctx, credits: async () => { throw Error('offline') } }, terms, async () => null).buy(request)
    expect(slot.shown()?.view).toMatchObject({ step: 'method', items: [{ credits: 0 }], credits: { price: null, balance: null, pays: false }, mana: { pays: true } })
  })

  it('goes straight to Credits without Ethereum MANA that pays the NAME, writing and showing nothing', async () => {
    const { rail, ctx, slot, terms, provider } = setup('direct')
    terms.mockResolvedValue({ balance: NAME_PRICE_WEI - 1n, allowance: 0n })
    await expect(rail.buy(request)).resolves.toMatchObject({ mode: 'live', state: 'cancelled', next: 'credits', name: request.name })
    expect(slot.open()).toBe(false)
    expect(await nameManaJournal(ctx.storage, ctx.locks).read(buyer)).toEqual([])
    expect(ctx.post).not.toHaveBeenCalledWith(expect.objectContaining({ next: 'credits' }))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
  })

  it('hands a Credits pick in Choose your payment method back to the HUD as an event', async () => {
    const { rail, ctx, slot, provider } = setup('direct')
    const opened = await rail.buy(request)
    expect(opened).toMatchObject({ state: 'reviewing' })
    expect(opened).not.toHaveProperty('next')
    slot.shown()!.handlers.onPay!('credits')
    expect(slot.open()).toBe(false)
    const event = { v: 1, type: SHOP_EVENT, buyer, name: request.name, mode: 'live', operation: opened.operation, items: [], state: 'cancelled', next: 'credits' }
    expect(ctx.post).toHaveBeenCalledWith(event)
    expect(parseOperationEvent(event)).toMatchObject({ next: 'credits' })
    expect(parseOperationEvent({ ...event, state: 'pending' })).toBeNull()
    expect(parseOperationEvent({ ...event, mode: 'simulation' })).toBeNull()
    expect(await nameManaJournal(ctx.storage, ctx.locks).read(buyer)).toEqual([])
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
  })

  it('shows the ordinary wait in the dialog’s own words, its step counted, and what else is known as a message', async () => {
    const { ctx, slot, terms } = setup('direct')
    const journal = nameManaJournal(ctx.storage, ctx.locks), op = input()
    await journal.handoff(op, async () => 'approve')
    await journal.update(buyer, op.id, op.attempt, { hash })
    const rpc: NameReadRpc = async method => method === 'eth_getTransactionReceipt' ? null : Promise.reject(Error('unexpected'))
    const rail = createLiveNamePurchase(ctx, terms, rpc)
    await rail.buy({ ...request, name: op.name })
    expect(slot.shown()?.view).toEqual({ step: 'namePending', nameTransaction: { step: 'approve', hash, name: op.name, buyer, total: 2 } })
    slot.shown()!.handlers.onCheckAgain!()
    await vi.waitFor(() => expect(slot.shown()?.view).toMatchObject({ step: 'namePending', message: 'Ethereum returned no receipt for this transaction.' }))
    expect(slot.shown()!.handlers.onEndCheckout).toBeTypeOf('function')
  })

  // A wallet on `chain` that switches to Ethereum when asked, unless `refuse`.
  function onChain(provider: ReturnType<typeof setup>['provider'], chain: string, refuse = () => false) {
    const direct = provider.request.getMockImplementation()!
    provider.request.mockImplementation(async req => {
      if (req.method === 'eth_chainId') return chain
      if (req.method === 'wallet_switchEthereumChain') {
        if (refuse()) throw Object.assign(Error('User rejected the request.'), { code: 4001 })
        chain = '0x1'
        return chain
      }
      return direct(req)
    })
  }
  const switches = (provider: ReturnType<typeof setup>['provider']) => provider.request.mock.calls.filter(([r]) => r.method === 'wallet_switchEthereumChain').length
  const sends = (provider: ReturnType<typeof setup>['provider']) => provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction').length

  it('goes straight to Credits without Ethereum MANA that pays the NAME on any network, in the answer alone', async () => {
    const { rail, ctx, slot, terms, provider } = setup('direct')
    onChain(provider, '0x89')
    terms.mockResolvedValue({ balance: 0n, allowance: 0n })
    await expect(rail.buy(request)).resolves.toMatchObject({ state: 'cancelled', next: 'credits' })
    expect(slot.open()).toBe(false)
    expect(switches(provider)).toBe(0)
    expect(ctx.post).not.toHaveBeenCalledWith(expect.objectContaining({ next: 'credits' }))
  })

  it('offers the selector on the wallet’s network: Credits hands off once, MANA switches to Ethereum first', async () => {
    const credits = setup('direct')
    onChain(credits.provider, '0x89')
    await credits.rail.buy(request)
    expect(credits.slot.shown()?.view).toMatchObject({ step: 'method', mana: { network: 'ethereum' } })
    credits.slot.shown()!.handlers.onPay!('credits')
    expect(vi.mocked(credits.ctx.post).mock.calls.filter(([e]) => (e as { next?: string }).next === 'credits')).toHaveLength(1)
    expect(switches(credits.provider)).toBe(0)

    const mana = setup('direct')
    let refuse = true
    onChain(mana.provider, '0x89', () => refuse)
    await mana.rail.buy(request)
    mana.slot.shown()!.handlers.onPay!('mana')
    // Refused: the switch is offered again, and nothing is sent.
    await vi.waitFor(() => expect(mana.slot.shown()?.view).toMatchObject({ step: 'failed', switchTo: 'Ethereum Mainnet' }))
    expect(sends(mana.provider)).toBe(0)
    refuse = false
    mana.slot.shown()!.handlers.onSwitchNetwork!()
    await vi.waitFor(() => expect(sends(mana.provider)).toBe(1))
    expect(switches(mana.provider)).toBe(2)
    expect(vi.mocked(mana.ctx.post).mock.calls.filter(([e]) => (e as { next?: string }).next === 'credits')).toHaveLength(0)
  })

  it('answers Credits for an underfunded buyer without waiting on the wallet’s network or the Credits quote', async () => {
    const { ctx, slot, terms, provider } = setup('direct')
    const direct = provider.request.getMockImplementation()!
    provider.request.mockImplementation(req => req.method === 'eth_chainId' ? new Promise<never>(() => {}) : direct(req))
    terms.mockResolvedValue({ balance: 0n, allowance: 0n })
    const rail = createLiveNamePurchase({ ...ctx, credits: () => new Promise<never>(() => {}) }, terms, async () => null)
    await expect(rail.buy(request)).resolves.toMatchObject({ next: 'credits' })
    // Funded, the selector shows without the network read too.
    terms.mockResolvedValue({ balance: NAME_PRICE_WEI, allowance: 0n })
    const funded = createLiveNamePurchase({ ...ctx, credits: async () => ({ price: 94, balance: 700 }) }, terms, async () => null)
    await funded.buy(request)
    expect(slot.shown()?.view).toMatchObject({ step: 'method' })
  })

  it('asks the wallet to switch networks once per choice, and never after the review closed', async () => {
    const { rail, slot, provider } = setup('direct')
    const direct = provider.request.getMockImplementation()!
    let answerChain!: (chain: string) => void
    provider.request.mockImplementation(req => req.method === 'eth_chainId' ? new Promise(resolve => { answerChain = resolve }) : direct(req))
    await rail.buy(request)
    slot.shown()!.handlers.onPay!('mana')
    slot.shown()!.handlers.onPay!('mana')
    await vi.waitFor(() => expect(answerChain).toBeTypeOf('function'))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_chainId')).toHaveLength(1)
    slot.shown()!.handlers.onClose()
    answerChain('0x89')
    await new Promise(resolve => setTimeout(resolve, 20))
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'wallet_switchEthereumChain')).toHaveLength(0)
    expect(provider.request.mock.calls.filter(([r]) => r.method === 'eth_sendTransaction')).toHaveLength(0)
  })

  it('carries the HUD’s claim back with a Credits answer or pick, and parses it only there', async () => {
    const claim = '6a1f0c3e-2b7d-4c5e-8f80-91a2b3c4d5e6'
    const under = setup('direct')
    under.terms.mockResolvedValue({ balance: 0n, allowance: 0n })
    await expect(under.rail.buy({ ...request, claim })).resolves.toMatchObject({ next: 'credits', claim })
    // With a claim, the automatic hand-off is an event too: it reaches the HUD even past its wait for the answer.
    expect(vi.mocked(under.ctx.post).mock.calls.filter(([e]) => (e as { next?: string }).next === 'credits')).toEqual([[expect.objectContaining({ claim, state: 'cancelled' })]])
    const funded = setup('direct')
    const opened = await funded.rail.buy({ ...request, claim })
    expect(opened).not.toHaveProperty('claim')
    funded.slot.shown()!.handlers.onPay!('credits')
    expect(funded.ctx.post).toHaveBeenCalledWith(expect.objectContaining({ next: 'credits', claim, operation: opened.operation }))
    const event = { v: 1, type: SHOP_EVENT, buyer, name: request.name, mode: 'live', operation: opened.operation, items: [], state: 'cancelled', next: 'credits', claim }
    expect(parseOperationEvent(event)).toMatchObject({ claim })
    expect(parseOperationEvent({ ...event, next: undefined, state: 'pending' })).toBeNull()
    expect(parseOperationEvent({ ...event, claim: 'n1' })).toBeNull()
    expect(parseBuyNameRequest({ ...request, claim })).toMatchObject({ claim })
    expect(() => parseBuyNameRequest({ ...request, claim, operation: opened.operation })).toThrow()
    expect(() => parseBuyNameRequest({ v: 1, name: 'MiXed', method: 'credits', mode: 'simulation', claim })).toThrow()
  })

  it('shows the selector with Credits unavailable when the Credits read stalls, and a late quote reopens nothing', async ({ onTestFinished }) => {
    vi.useFakeTimers()
    onTestFinished(() => { vi.useRealTimers() })
    const { ctx, slot, terms } = setup('direct')
    const late = new Promise<{ price: number; balance: number }>(resolve => setTimeout(() => resolve({ price: 94, balance: 700 }), 3 * NAME_CREDITS_READ_MS))
    const rail = createLiveNamePurchase({ ...ctx, credits: () => late }, terms, async () => null)
    const opening = rail.buy(request)
    await vi.advanceTimersByTimeAsync(NAME_CREDITS_READ_MS + 10)
    await opening
    expect(slot.shown()?.view).toMatchObject({ step: 'method', credits: { price: null, balance: null, pays: false }, mana: { pays: true } })
    slot.shown()!.handlers.onClose()
    await vi.advanceTimersByTimeAsync(3 * NAME_CREDITS_READ_MS)
    expect(slot.open()).toBe(false)
  })
})
