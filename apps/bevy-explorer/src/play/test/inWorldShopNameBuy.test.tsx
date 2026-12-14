// The in-world Shop's CLAIM NAME in the web shell: where the shell rehearses NAME purchases
// (`namesMode: 'simulation'`) it opens that rehearsal there (the shell, faked here, owns the dialog), and
// what the page does as the rehearsal ends: PREVIEW ON AVATAR shows the NAME over the avatar, once, saving
// nothing. Anywhere else, CLAIM NAME registers the NAME on the web Shop. Each operation's outcome is acted
// on once, and a NAME's never reaches the items' handling.
import { describe, it, expect, vi, afterEach } from 'vitest'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'

const shell = vi.hoisted(() => ({
  handlers: new Map<string, (message: Record<string, unknown>) => void>(),
  request: vi.fn()
}))
vi.mock('@explorer-core/lib/shell', () => ({
  inShell: true,
  postToShell: vi.fn(),
  shellRequest: (method: string, params?: unknown) => shell.request(method, params),
  onShellMessage: (type: string, handler: (message: Record<string, unknown>) => void) => {
    shell.handlers.set(type, handler)
    return () => shell.handlers.delete(type)
  }
}))

import InWorldShop, { type InWorldShopProps } from '@dcl/one-ui/apps/shop/InWorldShop'
import { webNameUrl } from '@dcl/one-ui/apps/shop/itemLinks'
import { primeRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { ShellError } from '@explorer-core/lib/shellReply'
import { nameFallbackStatus, ObservedNamePurchases } from '@dcl/one-ui/apps/shop/purchaseQuery'
import { LEGACY_SHOP_BUSY_MESSAGE, SHOP_NAME_JOURNAL_DAMAGED, SHOP_EVENT, shopBusy } from '@dcl/one-ui/apps/shop/shopProtocol'
import type { Profile } from '@explorer-core/engine/protocol'
import * as hudDesign from '@hud/design'
import { PopupHost, resetPopups, ToastHost } from '@hud/design'
import { fakeProfileState } from '@hud/test/harness'

const BUYER = '0x00000000000000000000000000000000000ab47f'
const CONTRACT = '0x1111111111111111111111111111111111111111'
const ME: Profile = { address: BUYER, name: 'Mojito', hasClaimedName: true, isGuest: false }
const TRUE_WORD = `0x${'0'.repeat(63)}1`

/** The NAME check's reads: no banned NAMEs, 94 Credits for a NAME, every NAME free at the registrar. */
function serve(): void {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = new URL(String(input instanceof Request ? input.url : input), location.href).pathname
      if (path.endsWith('/dapps.json')) return Response.json({ flags: {}, variants: {} })
      if (path.endsWith('/dcl-lists/banned-names')) return Response.json({ data: [] })
      if (path.endsWith('/shop-api/v1/credit-quotes')) return Response.json({ items: [], amounts: ['94'] })
      if (path.includes('/rpc/')) {
        const body = JSON.parse(String(init?.body)) as { id: number }
        return Response.json({ jsonrpc: '2.0', id: body.id, result: TRUE_WORD })
      }
      return new Response('', { status: 404 })
    })
  )
}

let balanceReads = 0
/**
 * The shell's answers: its capabilities (`namesMode` as given; refusals with a code unless `codedErrors` is false,
 * a shell from before codes), and BUY NAME refused when said, or busy (`busy`, SHOP_BUSY's coded answer unless
 * said) once `busyAfter` of them have opened (their dialog is up).
 */
function answerShell(namesMode?: string, opts: { refuse?: boolean; busyAfter?: number; busy?: () => Error; codedErrors?: boolean; status?: unknown[]; legacyJournal?: boolean; readJournal?: () => Promise<unknown>; ethereumMana?: 'selector' | 'credits'; liveReply?: (params?: Record<string, unknown>) => Promise<unknown>; refuseLive?: boolean } = {}): void {
  let opened = 0
  shell.request.mockImplementation(async (method: string, params?: Record<string, unknown>) => {
    if (method === 'shop.capabilities') {
      return { v: 1, buyer: BUYER, wallet: 'web3', credits: true, marketplace: false, ...(namesMode ? { namesMode } : {}), ...(opts.codedErrors === false ? {} : { codedErrors: true }), ...(opts.ethereumMana ? { nameEthereumMana: true } : {}) }
    }
    if (method === 'shop.balance') {
      balanceReads++
      return { v: 1, credits: 700 }
    }
    if (method === 'shop.buyName') {
      if (opts.refuse) throw new Error('NAMEs are not bought here')
      if (opts.busyAfter != null && opened >= opts.busyAfter) throw (opts.busy ?? shopBusy)()
      opened++
      if (params?.mode === 'live' && opts.refuseLive) throw new Error('This wallet can’t register a NAME with Ethereum MANA here.')
      if (params?.mode === 'live' && opts.liveReply) return opts.liveReply(params)
      if (params?.mode === 'live' && opts.ethereumMana === 'credits') return { v: 1, operation: 'n1', buyer: BUYER, state: 'cancelled', items: [], name: params?.name, mode: 'live', next: 'credits', claim: params?.claim }
      return { v: 1, operation: 'n1', buyer: BUYER, state: 'reviewing', items: [], name: params?.name, mode: params?.mode }
    }
    if (method === 'shop.nameStatus' && !opts.legacyJournal) return opts.readJournal?.() ?? { v: 1, buyer: BUYER, operations: [] }
    if (method === 'shop.status') return opts.status ?? []
    throw new Error(`unexpected ${method}`)
  })
}

function renderShop(profile: Profile = ME) {
  const props: InWorldShopProps = {
    shop: { open: true, toggle: vi.fn() },
    profile: fakeProfileState({ data: profile }),
    onNavigate: vi.fn(),
    setEngineViewport: vi.fn(),
    equipped: [],
    preview: vi.fn(),
    focus: vi.fn(),
    stage: vi.fn(),
    nametag: vi.fn(),
    emote: vi.fn(),
    rotate: vi.fn(),
    zoom: vi.fn()
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const tree = () => (
    <QueryClientProvider client={client}>
      <InWorldShop {...props} />
      <PopupHost />
      <ToastHost />
    </QueryClientProvider>
  )
  const mounted = render(tree())
  return { ...props, switchBuyer: (address: string) => {
    props.profile = fakeProfileState({ data: { ...ME, address } })
    mounted.rerender(tree())
  } }
}

const claim = (): HTMLButtonElement => screen.getByRole('button', { name: /^Claim name/ })
const nameEvent = (event: Record<string, unknown>): void =>
  act(() => shell.handlers.get(SHOP_EVENT)?.({ type: SHOP_EVENT, v: 1, operation: 'n1', buyer: BUYER, items: [], name: 'Carolo', mode: 'simulation', ...event }))
const itemEvent = (event: Record<string, unknown>): void =>
  act(() => shell.handlers.get(SHOP_EVENT)?.({ type: SHOP_EVENT, v: 1, operation: 'i1', buyer: BUYER, items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }], ...event }))

/** Names, a NAME typed, and CLAIM NAME once it is priced. */
async function claimName(name = 'Carolo'): Promise<void> {
  await userEvent.click(screen.getByRole('tab', { name: 'Names' }))
  await userEvent.type(screen.getByRole('textbox', { name: 'Your NAME' }), name)
  await waitFor(() => expect(claim()).toBeEnabled())
  await userEvent.click(claim())
}

const buyNameCalls = () => shell.request.mock.calls.filter(([m]) => m === 'shop.buyName')
/** The claim the latest live NAME request sent. */
const sentClaim = (): string | undefined => (buyNameCalls().at(-1)?.[1] as { claim?: string } | undefined)?.claim
/** On a catalogue tab: a preview would take the page to Names. */
async function awayFromNames(): Promise<void> {
  await userEvent.click(screen.getByRole('tab', { name: 'Wearables' }))
  expect(screen.queryByRole('textbox', { name: 'Your NAME' })).toBeNull()
}
/** Whatever the shell sent has been heard. */
const settle = async (): Promise<void> => {
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 10)))
}

afterEach(() => {
  resetPopups()
  primeRemoteFlags(null)
  shell.request.mockReset()
  shell.handlers.clear()
  balanceReads = 0
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe('CLAIM NAME in the web shell', () => {
  it('stays in place when another tab handed off a NAME and the legacy shell can only return an empty v1 list', async () => {
    serve()
    const { nameManaJournal } = await import('../shell/shop/nameManaJournal')
    const locks = { request: async (_key: string, _opts: unknown, run: (lock: object) => Promise<void>) => run({}) } as unknown as LockManager
    const journal = nameManaJournal(() => localStorage, () => locks)
    const record = await journal.handoff({ buyer: BUYER, name: 'Carolo', id: crypto.randomUUID(), attempt: crypto.randomUUID(), now: Date.now() }, async () => 'register')
    expect(record.handoffs[0].hash).toBeNull()
    try {
      answerShell(undefined, { legacyJournal: true, status: [] })
      const open = vi.spyOn(window, 'open').mockReturnValue(null)
      renderShop()
      await claimName()
      expect(await screen.findByText('Refresh the Explorer to check your Ethereum NAME purchases before continuing.')).toBeInTheDocument()
      expect(buyNameCalls()).toHaveLength(0)
      expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
      expect(open).not.toHaveBeenCalled()
    } finally { localStorage.clear() }
  })

  const pending = { v: 1, buyer: BUYER, name: 'Carolo', mode: 'live', items: [], state: 'pending', operation: 'n1' }
  const refreshMessage = 'Refresh the Explorer to check your Ethereum NAME purchases before continuing.'

  it.each(['shop.status', 'event', 'event during journal read'])('keeps a missing pending NAME from %s until that operation is terminal', async source => {
    serve()
    const notice = vi.spyOn(hudDesign, 'showToast')
    let resolve!: (reply: unknown) => void
    const read = vi.fn(() => Promise.resolve<unknown>({ v: 1, buyer: BUYER, operations: [] }))
    if (source === 'event during journal read') read.mockImplementationOnce(() => new Promise(done => { resolve = done }))
    answerShell(undefined, { status: source === 'shop.status' ? [pending] : [], readJournal: read })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await waitFor(() => expect(shell.handlers.has(SHOP_EVENT)).toBe(true))
    if (source === 'event') nameEvent(pending)
    await claimName()
    if (source === 'event during journal read') {
      await waitFor(() => expect(read).toHaveBeenCalled())
      nameEvent(pending)
      await act(async () => resolve({ v: 1, buyer: BUYER, operations: [] }))
    }
    await waitFor(() => expect(notice).toHaveBeenCalledWith(refreshMessage))
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    expect(open).not.toHaveBeenCalled()
    expect(buyNameCalls()).toHaveLength(0)
    notice.mockClear()
    nameEvent({ ...pending, operation: 'different', state: 'failed' })
    nameEvent({ ...pending, buyer: CONTRACT, state: 'cancelled' })
    await userEvent.click(claim())
    await waitFor(() => expect(notice).toHaveBeenCalledWith(refreshMessage))
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    nameEvent({ ...pending, state: 'cancelled' })
    // An older pending snapshot cannot undo affirmative terminal evidence.
    nameEvent(pending)
    await userEvent.click(claim())
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText('You will be redirected to the web Shop')).toBeVisible()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CANCEL' }))
  })

  it('blocks Continue if the HUD learns of a pending NAME after opening the fallback dialog', async () => {
    serve()
    const notice = vi.spyOn(hudDesign, 'showToast')
    answerShell()
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await claimName()
    const dialog = await screen.findByRole('dialog')
    nameEvent(pending)
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    await waitFor(() => expect(notice).toHaveBeenCalledWith(refreshMessage))
    expect(open).not.toHaveBeenCalled()
  })

  it.each([
    { guest: true, legacyJournal: false, allowed: true },
    { guest: false, legacyJournal: false, allowed: false },
    { guest: true, legacyJournal: true, allowed: false }
  ])('checks the null-buyer response for an addressed profile (guest $guest, legacy reader $legacyJournal)', async ({ guest, legacyJournal, allowed }) => {
    serve()
    const notice = vi.spyOn(hudDesign, 'showToast')
    answerShell(undefined, { legacyJournal, readJournal: async () => ({ v: 1, buyer: null, operations: [] }) })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop({ ...ME, isGuest: guest })
    await claimName()
    if (allowed) {
      const dialog = await screen.findByRole('dialog')
      await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
      expect(open).toHaveBeenCalledWith(webNameUrl('Carolo'), '_blank', 'noopener')
    } else {
      await waitFor(() => expect(notice).toHaveBeenCalledWith(refreshMessage))
      expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
      expect(open).not.toHaveBeenCalled()
    }
  })

  it('clears only the NAME of an ended checkout the buyer allowed on the web, and reads no malformed permission', async () => {
    serve()
    const released = { v: 1, buyer: BUYER, name: 'Other', mode: 'live', items: [], state: 'pending', operation: 'old', hold: 'label' } as const
    let rows: unknown[] = [released]
    answerShell(undefined, { readJournal: async () => ({ v: 1, buyer: BUYER, operations: rows }) })
    const known = new ObservedNamePurchases()
    await expect(nameFallbackStatus(BUYER, 'other', known)).resolves.toBe('held')
    rows = [{ ...released, retry: 'web' }]
    await expect(nameFallbackStatus(BUYER, 'other', known)).resolves.toBe('retry')
    expect(known.retryFor(BUYER, 'OTHER')).toBe('old')
    rows = [{ ...released, retry: 'web' }, { ...released, name: 'Third', operation: 'new', hold: undefined }]
    await expect(nameFallbackStatus(BUYER, 'other', known)).resolves.toBe('held')
    rows = [{ ...released, retry: 'web', hold: undefined }]
    await expect(nameFallbackStatus(BUYER, 'other', known)).resolves.toBe('unreadable')
    rows = [{ ...released, retry: 'later' }]
    await expect(nameFallbackStatus(BUYER, 'other', known)).resolves.toBe('unreadable')
  })

  it.each(['check', 'continue'] as const)('offers to check an ended checkout allowed on the web by its ID, or continue to the web: %s', async pick => {
    serve()
    const operation = '0b6f2d9e-3c1a-4f7e-9a2b-5c8d1e4f6a7b'
    const allowed = { v: 1, buyer: BUYER, name: 'Carolo', mode: 'live', items: [], state: 'pending', operation, hold: 'label', retry: 'web' }
    answerShell(undefined, { readJournal: async () => ({ v: 1, buyer: BUYER, operations: [allowed] }) })
    const buyNames = () => shell.request.mock.calls.filter(([method]) => method === 'shop.buyName').map(([, params]) => params)
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await claimName()
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText(/earlier Ethereum checkout of this NAME is still followed/)).toBeVisible()
    await userEvent.click(within(dialog).getByRole('button', { name: pick === 'check' ? 'CHECK EARLIER REQUEST' : 'CONTINUE' }))
    if (pick === 'check') {
      await waitFor(() => expect(buyNames()).toEqual([expect.objectContaining({ name: 'Carolo', method: 'mana', mode: 'live', operation })]))
      expect(open).not.toHaveBeenCalled()
    } else {
      await waitFor(() => expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/names?name=Carolo'), '_blank', 'noopener'))
      expect(buyNames()).toEqual([])
    }
  })

  it.each(['selector', 'credits'] as const)('asks the shell first when the wallet can pay a NAME with Ethereum MANA: %s', async answer => {
    serve()
    answerShell(undefined, { ethereumMana: answer })
    renderShop()
    await claimName()
    await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.buyName', expect.objectContaining({ name: 'Carolo', method: 'mana', mode: 'live' })))
    if (answer === 'selector') {
      // The shell shows Choose your payment method; the HUD leaves the web alone until the buyer picks Credits there.
      expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
      await waitFor(() => expect(shell.handlers.has(SHOP_EVENT)).toBe(true))
      nameEvent({ mode: 'live', state: 'cancelled', next: 'credits', claim: sentClaim() })
    }
    expect(await screen.findByText('You will be redirected to the web Shop')).toBeVisible()
  })

  const nameRequests = () => buyNameCalls().map(([, params]) => params)
  const nameReads = () => shell.request.mock.calls.filter(([method]) => method === 'shop.nameStatus').length

  it.each(['check', 'continue'] as const)('sends an allowed same-NAME web retry to its own choice even with Ethereum MANA offered: %s', async pick => {
    serve()
    const operation = '0b6f2d9e-3c1a-4f7e-9a2b-5c8d1e4f6a7b'
    const allowed = { v: 1, buyer: BUYER, name: 'Carolo', mode: 'live', items: [], state: 'pending', operation, hold: 'label', retry: 'web' }
    answerShell(undefined, { ethereumMana: 'selector', readJournal: async () => ({ v: 1, buyer: BUYER, operations: [allowed] }) })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await claimName()
    const dialog = await screen.findByRole('dialog')
    expect(nameRequests()).toEqual([])
    const reads = nameReads()
    await userEvent.click(within(dialog).getByRole('button', { name: pick === 'check' ? 'CHECK EARLIER REQUEST' : 'CONTINUE' }))
    if (pick === 'check') {
      await waitFor(() => expect(nameRequests()).toEqual([expect.objectContaining({ mode: 'live', operation })]))
      expect(open).not.toHaveBeenCalled()
    } else {
      await waitFor(() => expect(open).toHaveBeenCalledWith(expect.stringContaining('/shop/names?name=Carolo'), '_blank', 'noopener'))
      expect(nameReads()).toBeGreaterThan(reads)
      expect(nameRequests()).toEqual([])
    }
  })

  it('drops a Credits pick, as an event or as the answer, that arrives after an account change', async () => {
    serve()
    answerShell(undefined, { ethereumMana: 'selector' })
    const shop = renderShop()
    await claimName()
    await waitFor(() => expect(nameRequests()).toHaveLength(1))
    const asked = sentClaim()
    shop.switchBuyer('0x' + '9'.repeat(40))
    nameEvent({ mode: 'live', state: 'cancelled', next: 'credits', claim: asked })
    await settle()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
  })

  it('drops a Credits answer delayed past an account change', async () => {
    serve()
    let answer!: (reply: unknown) => void
    answerShell(undefined, { ethereumMana: 'selector', liveReply: () => new Promise(resolve => { answer = resolve }) })
    const shop = renderShop()
    await claimName()
    await waitFor(() => expect(answer).toBeTypeOf('function'))
    shop.switchBuyer('0x' + '9'.repeat(40))
    await act(async () => answer({ v: 1, operation: 'n1', buyer: BUYER, state: 'cancelled', items: [], name: 'Carolo', mode: 'live', next: 'credits' }))
    await settle()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
  })

  it.each([
    ['another buyer', { buyer: '0x' + '9'.repeat(40) }],
    ['another NAME', { name: 'Someone' }],
    ['a pending review', { state: 'pending' }],
    ['another claim', { claim: '0b6f2d9e-3c1a-4f7e-9a2b-5c8d1e4f6a7b' }]
  ] as const)('takes a direct Credits answer only for this NAME, its buyer, its claim and an ended review: not %s', async (_, change) => {
    serve()
    answerShell(undefined, { ethereumMana: 'selector', liveReply: async (params) => ({ v: 1, operation: 'n1', buyer: BUYER, state: 'cancelled', items: [], name: 'Carolo', mode: 'live', next: 'credits', claim: params?.claim, ...change }) })
    renderShop()
    await claimName()
    await waitFor(() => expect(buyNameCalls()).toHaveLength(1))
    await settle()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
  })

  it('starts nothing else on a timeout, yet a later Credits hand-off from that review (a pick, or an underfunded buyer’s) still counts', async () => {
    serve()
    answerShell(undefined, { ethereumMana: 'selector', refuseLive: true })
    renderShop()
    await claimName()
    expect(await screen.findByText(/couldn’t open this NAME’s checkout/)).toBeVisible()
    await settle()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    // The review the shell kept showing: its Credits pick, with this claim, continues once.
    nameEvent({ operation: 'late', mode: 'live', state: 'cancelled', next: 'credits', claim: sentClaim() })
    expect(await screen.findByText('You will be redirected to the web Shop')).toBeVisible()
  })

  it.each(['event first', 'answer first'] as const)('continues once when both the answer and the event bring Credits: %s', async order => {
    serve()
    let answer!: () => void
    answerShell(undefined, {
      ethereumMana: 'selector',
      liveReply: (params) => new Promise(resolve => {
        answer = () => resolve({ v: 1, operation: 'n1', buyer: BUYER, state: 'cancelled', items: [], name: 'Carolo', mode: 'live', next: 'credits', claim: params?.claim })
      })
    })
    renderShop()
    await claimName()
    await waitFor(() => expect(answer).toBeTypeOf('function'))
    const asked = sentClaim()
    const event = () => nameEvent({ mode: 'live', state: 'cancelled', next: 'credits', claim: asked })
    if (order === 'event first') event()
    else await act(async () => answer())
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText('You will be redirected to the web Shop')).toBeVisible()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CANCEL' }))
    await waitFor(() => expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull())
    if (order === 'event first') await act(async () => answer())
    else event()
    await settle()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
  })

  it('says nothing about a timeout once a hand-off from that review already continued', async () => {
    serve()
    let timeOut!: () => void
    answerShell(undefined, { ethereumMana: 'selector', liveReply: () => new Promise((_, reject) => { timeOut = () => reject(new Error('timed out')) }) })
    renderShop()
    await claimName()
    await waitFor(() => expect(timeOut).toBeTypeOf('function'))
    nameEvent({ mode: 'live', state: 'cancelled', next: 'credits', claim: sentClaim() })
    expect(await screen.findByText('You will be redirected to the web Shop')).toBeVisible()
    // Toasts outlive a test (one store), so this counts the ones shown from here.
    const notice = vi.spyOn(hudDesign, 'showToast')
    await act(async () => timeOut())
    await settle()
    expect(notice).not.toHaveBeenCalled()
  })

  it('binds a Credits pick to its CLAIM NAME: other claims and buyers, and a busy second claim, leave it waiting', async () => {
    serve()
    answerShell(undefined, { ethereumMana: 'selector', busyAfter: 1 })
    renderShop()
    await claimName()
    await waitFor(() => expect(buyNameCalls()).toHaveLength(1))
    const asked = sentClaim()
    await settle()
    nameEvent({ operation: 'older', mode: 'live', state: 'cancelled', next: 'credits', claim: '0b6f2d9e-3c1a-4f7e-9a2b-5c8d1e4f6a7b' })
    nameEvent({ buyer: '0x' + '9'.repeat(40), mode: 'live', state: 'cancelled', next: 'credits', claim: asked })
    nameEvent({ mode: 'live', state: 'cancelled', next: 'credits' })
    // A second CLAIM NAME while the review is open: busy, and the first claim still waits.
    await userEvent.click(claim())
    await waitFor(() => expect(buyNameCalls()).toHaveLength(2))
    await settle()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    nameEvent({ mode: 'live', state: 'cancelled', next: 'credits', claim: asked })
    expect(await screen.findByText('You will be redirected to the web Shop')).toBeVisible()
  })

  it('takes a Credits pick that arrives before the review’s opening answer', async () => {
    serve()
    answerShell(undefined, { ethereumMana: 'selector', liveReply: () => new Promise(() => {}) })
    renderShop()
    await claimName()
    await waitFor(() => expect(sentClaim()).toBeTypeOf('string'))
    nameEvent({ mode: 'live', state: 'cancelled', next: 'credits', claim: sentClaim() })
    expect(await screen.findByText('You will be redirected to the web Shop')).toBeVisible()
  })

  it('narrows only the holds present in a fresh journal and rechecks on web Continue', async () => {
    serve()
    const released = { v: 1, buyer: BUYER, name: 'Other', mode: 'live', items: [], state: 'pending', operation: 'old', hold: 'label' } as const
    const global = { ...released, name: 'Third', operation: 'new', hold: undefined }
    let rows: unknown[] = [released]
    answerShell(undefined, { readJournal: async () => ({ v: 1, buyer: BUYER, operations: rows }) })
    const known = new ObservedNamePurchases()
    await expect(nameFallbackStatus(BUYER, 'other', known)).resolves.toBe('held')
    rows = []
    await expect(nameFallbackStatus(BUYER, 'Carolo', known)).resolves.toBe('unreadable')
    rows = [{ ...released, hold: 'unknown' }]
    await expect(nameFallbackStatus(BUYER, 'Carolo', known)).resolves.toBe('unreadable')
    rows = [released, { ...released, name: 'Fourth', operation: 'fourth' }]
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await claimName()
    const dialog = await screen.findByRole('dialog')
    rows.push(global)
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    await waitFor(() => expect(buyNameCalls()).toHaveLength(1))
    expect(open).not.toHaveBeenCalled()
  })

  it('keeps damaged journals distinct from an empty read or missing pending operation', async () => {
    const known = new ObservedNamePurchases()
    answerShell(undefined, { readJournal: async () => { throw new ShellError(SHOP_NAME_JOURNAL_DAMAGED, 'damaged') } })
    await expect(nameFallbackStatus(BUYER, 'Carolo', known)).resolves.toBe('damaged')
    answerShell()
    known.observe({ v: 1, buyer: BUYER, name: 'Carolo', mode: 'live', items: [], state: 'pending', operation: 'own' })
    await expect(nameFallbackStatus(BUYER, 'Carolo', known)).resolves.toBe('unreadable')
    known.observe({ v: 1, buyer: BUYER, name: 'Carolo', mode: 'live', items: [], state: 'cancelled', operation: 'own' })
    await expect(nameFallbackStatus(BUYER, 'Carolo', known)).resolves.toBe('clear')
  })

  it('discards the preceding buyer’s journal response if they switch accounts during Claim', async () => {
    serve()
    let answer!: (result: unknown) => void
    const lookup = new Promise(resolve => { answer = resolve })
    answerShell(undefined, { readJournal: () => lookup })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    const shop = renderShop()
    await claimName()
    await waitFor(() => expect(shell.request.mock.calls.some(([method]) => method === 'shop.nameStatus')).toBe(true))
    shop.switchBuyer(CONTRACT)
    await act(async () => answer({ v: 1, buyer: BUYER, operations: [{
      v: 1, buyer: BUYER, name: 'PrivateLabel', mode: 'live', items: [], state: 'pending', operation: 'own'
    }] }))
    expect(buyNameCalls()).toHaveLength(0)
    expect(screen.queryByText(/PrivateLabel/)).toBeNull()
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    expect(open).not.toHaveBeenCalled()
  })

  it('opens the shell’s rehearsal where it simulates NAMEs: the NAME and the mode it said, nothing else', async () => {
    serve()
    answerShell('simulation')
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await claimName()
    await waitFor(() => expect(buyNameCalls()).toHaveLength(1))
    expect(buyNameCalls()[0][1]).toEqual({ v: 1, name: 'Carolo', method: 'credits', mode: 'simulation', input: 'pointer' })
    // No web Shop on the way.
    expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    expect(open).not.toHaveBeenCalled()
  })

  it.each([
    ['reads an empty buyer journal while live sends are off', undefined, false],
    ['buys them live, which this page can’t wear yet', 'live', false],
    ['names a mode it doesn’t know', 'dry-run', false],
    ['refuses BUY NAME', 'simulation', true]
  ])('registers the NAME on the web Shop where the shell %s', async (_, mode, refuse) => {
    serve()
    answerShell(mode, { refuse })
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    renderShop()
    await claimName()
    const dialog = await screen.findByRole('dialog', {}, { timeout: 5000 })
    expect(within(dialog).getByText('You will be redirected to the web Shop')).toBeInTheDocument()
    await userEvent.click(within(dialog).getByRole('button', { name: 'CONTINUE' }))
    expect(open).toHaveBeenCalledWith(webNameUrl('Carolo'), '_blank', 'noopener')
    expect(buyNameCalls()).toHaveLength(refuse ? 1 : 0)
  })

  /** CLAIM NAME twice, the shell busy with the first's rehearsal as it answers the second. */
  const claimTwice = async (opts: { busy?: () => Error; codedErrors?: boolean }): Promise<void> => {
    serve()
    answerShell('simulation', { busyAfter: 1, ...opts })
    renderShop()
    await claimName()
    await waitFor(() => expect(buyNameCalls()).toHaveLength(1))
    await userEvent.click(claim())
    await waitFor(() => expect(buyNameCalls()).toHaveLength(2))
  }

  // Both shells this HUD may be hosted by: this one, busy by its code, and one from before codes (#444's), busy
  // in the same words alone, whose page this HUD may outlive (it reloads in its frame while the page stays).
  for (const [host, opts] of [
    ['the shell', {}],
    ['a shell from before codes', { codedErrors: false, busy: () => new Error(LEGACY_SHOP_BUSY_MESSAGE) }]
  ] as const) {
    it(`sends nowhere when ${host} is busy with another purchase: a second CLAIM NAME while the rehearsal’s dialog is up`, async () => {
      await claimTwice(opts)
      // Long enough for a refusal to have asked about the web Shop.
      await act(() => new Promise((resolve) => setTimeout(resolve, 50)))
      expect(screen.queryByText('You will be redirected to the web Shop')).toBeNull()
    })
  }

  it('takes the busy words without their code as a refusal from a shell whose refusals carry one: the web Shop', async () => {
    await claimTwice({ busy: () => new Error(LEGACY_SHOP_BUSY_MESSAGE) })
    expect(await screen.findByText('You will be redirected to the web Shop')).toBeInTheDocument()
  })

  it('previews a rehearsed NAME over the avatar once, however often its choice is heard, and saves nothing', async () => {
    serve()
    answerShell('simulation')
    const props = renderShop()
    await waitFor(() => expect(shell.handlers.has(SHOP_EVENT)).toBe(true))
    await awayFromNames()
    nameEvent({ state: 'succeeded' })
    nameEvent({ state: 'succeeded', next: 'previewName' })
    expect(await screen.findByRole('textbox', { name: 'Your NAME' })).toHaveValue('Carolo')
    // over the avatar, in the engine's nametag
    expect(vi.mocked(props.nametag).mock.lastCall?.[0]).toEqual({ name: 'Carolo', claimed: true })
    expect(await screen.findByText('Preview only: your profile’s name hasn’t changed.')).toBeInTheDocument()
    // The same choice again (a replayed event, or shop.status) previews nothing more.
    await awayFromNames()
    nameEvent({ state: 'succeeded', next: 'previewName' })
    await settle()
    expect(screen.queryByRole('textbox', { name: 'Your NAME' })).toBeNull()
    // Nothing of the profile is saved, and a NAME is no item: no Backpack.
    expect(props.profile.save).not.toHaveBeenCalled()
    expect(props.onNavigate).not.toHaveBeenCalled()
  })

  it('previews nothing for a choice made before the app came up', async () => {
    serve()
    answerShell('simulation', { status: [{ v: 1, operation: 'n1', buyer: BUYER, state: 'succeeded', items: [], name: 'Carolo', mode: 'simulation', next: 'previewName' }] })
    renderShop()
    await waitFor(() => expect(shell.request).toHaveBeenCalledWith('shop.status', {}))
    await settle()
    await awayFromNames()
    nameEvent({ state: 'succeeded', next: 'previewName' })
    await settle()
    expect(screen.queryByRole('textbox', { name: 'Your NAME' })).toBeNull()
  })

  it.each([
    ['another account’s rehearsal', { buyer: '0x' + '9'.repeat(40) }],
    ['a live NAME previewed', { mode: 'live' }],
    ['a preview before it succeeded', { state: 'processing' }],
    ['a NAME with items', { items: [{ contract: CONTRACT, itemId: '1', quantity: 1 }] }]
  ])('previews nothing from %s', async (_, over) => {
    serve()
    answerShell('simulation')
    renderShop()
    await waitFor(() => expect(shell.handlers.has(SHOP_EVENT)).toBe(true))
    await awayFromNames()
    nameEvent({ state: 'succeeded', next: 'previewName', ...over })
    await settle()
    expect(screen.queryByRole('textbox', { name: 'Your NAME' })).toBeNull()
  })

  it('keeps the items’ handling to items: a NAME between two of an item’s events doesn’t repeat its Backpack', async () => {
    serve()
    answerShell('simulation')
    const props = renderShop()
    await screen.findByRole('status', { name: 'Credits balance: 700' })
    const reads = balanceReads
    // A rehearsed NAME succeeding reads no balance again: it spent nothing.
    nameEvent({ state: 'succeeded' })
    await settle()
    expect(balanceReads).toBe(reads)
    itemEvent({ state: 'succeeded', next: 'backpack' })
    expect(props.onNavigate).toHaveBeenCalledTimes(1)
    nameEvent({ state: 'succeeded', next: 'previewName' })
    itemEvent({ state: 'succeeded', next: 'backpack' })
    expect(props.onNavigate).toHaveBeenCalledTimes(1)
  })
})
