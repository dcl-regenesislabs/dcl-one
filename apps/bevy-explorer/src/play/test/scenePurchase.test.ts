// A purchase a scene asked for (library/ui/apps/shop/scenePurchase): what the shell is asked, and what the
// scene is told as the operation ends.
import { afterEach, describe, expect, it, vi } from 'vitest'
import { BUY_TIMEOUT_MS, followedByHud, openItemPurchase, purchaseSceneItem, sceneOutcome, type SceneShell } from '@dcl/one-ui/apps/shop/scenePurchase'
import { OPERATION_STATES, SHOP_EVENT, SHOP_METHODS, shopBusy } from '@dcl/one-ui/apps/shop/shopProtocol'
import { ShellError } from '@explorer-core/lib/shellReply'

const CONTRACT = '0x' + 'ab'.repeat(20)
const ITEM = { contract: '0x' + 'AB'.repeat(20), itemId: '7' }
const operation = (state: string, id = 'op-1'): Record<string, unknown> => ({ v: 1, operation: id, buyer: null, state, items: [{ contract: CONTRACT, itemId: '7', quantity: 1 }] })

/** A shell whose answer to shop.buy the test gives, and whose events it posts. */
function fakeShell(): { shell: SceneShell; answer: (value: unknown) => void; refuse: (e: Error) => void; post: (message: Record<string, unknown>) => void; request: ReturnType<typeof vi.fn>; listening: () => number } {
  let answer!: (value: unknown) => void
  let refuse!: (e: Error) => void
  const handlers = new Set<(message: Record<string, unknown>) => void>()
  const request = vi.fn(
    () =>
      new Promise((resolve, reject) => {
        answer = resolve
        refuse = reject
      })
  )
  const shell: SceneShell = {
    request: request as unknown as SceneShell['request'],
    listen: (_type, handler) => {
      handlers.add(handler)
      return () => handlers.delete(handler)
    }
  }
  return { shell, answer: (v) => answer(v), refuse: (e) => refuse(e), post: (m) => handlers.forEach((h) => h({ ...m, type: SHOP_EVENT })), request, listening: () => handlers.size }
}

describe('a purchase a scene asked for', () => {
  afterEach(() => vi.useRealTimers())

  it('is dismissed, claiming nothing, when the shell has not answered in time', async () => {
    vi.useFakeTimers()
    const s = fakeShell()
    const outcome = purchaseSceneItem(ITEM, s.shell)
    await vi.advanceTimersByTimeAsync(BUY_TIMEOUT_MS)
    expect(await outcome).toBe('dismissed')
    expect(s.listening()).toBe(0)
  })

  it('stays dismissed and quiet when the shell refuses after it was given up on', async () => {
    vi.useFakeTimers()
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const s = fakeShell()
    const outcome = purchaseSceneItem(ITEM, s.shell)
    await vi.advanceTimersByTimeAsync(BUY_TIMEOUT_MS)
    s.refuse(new Error('no answer from the shell to shop.buy'))
    await vi.advanceTimersByTimeAsync(0)
    expect(await outcome).toBe('dismissed')
    expect(warn).not.toHaveBeenCalled()
    warn.mockRestore()
  })

  it('waits as long as the dialog is open once the shell has answered', async () => {
    vi.useFakeTimers()
    const s = fakeShell()
    const outcome = purchaseSceneItem(ITEM, s.shell)
    s.answer(operation('reviewing'))
    await vi.advanceTimersByTimeAsync(BUY_TIMEOUT_MS * 10)
    expect(s.listening()).toBe(1)
    s.post(operation('failed'))
    expect(await outcome).toBe('failed')
  })

  it('tells the scene only a verdict', () => {
    expect(OPERATION_STATES.map((s) => [s, sceneOutcome(s)])).toEqual([
      ['reviewing', null],
      ['processing', null],
      ['pending', 'dismissed'],
      ['succeeded', 'purchased'],
      ['failed', 'failed'],
      ['cancelled', 'dismissed']
    ])
  })

  it('asks the shell for one unit of the item in Credits and follows its operation', async () => {
    const { shell, answer, post, request, listening } = fakeShell()
    const outcome = purchaseSceneItem(ITEM, shell)
    expect(request).toHaveBeenCalledWith(SHOP_METHODS.buy, { v: 1, items: [{ contract: CONTRACT, itemId: '7', quantity: 1 }], method: 'credits' }, expect.any(Number))
    answer(operation('reviewing'))
    // past every microtask, so the shell's answer has been read before its events arrive
    await new Promise((resolve) => setTimeout(resolve))
    post(operation('succeeded', 'another'))
    post(operation('processing'))
    expect(listening()).toBe(1)
    post(operation('succeeded'))
    expect(await outcome).toBe('purchased')
    expect(listening()).toBe(0)
  })

  it('hears an end that arrives before the answer naming the operation', async () => {
    const { shell, answer, post } = fakeShell()
    const outcome = purchaseSceneItem(ITEM, shell)
    post(operation('cancelled'))
    answer(operation('reviewing'))
    expect(await outcome).toBe('dismissed')
  })

  it.each(['processing', 'pending', 'succeeded', 'failed', 'cancelled'])('dismisses an earlier purchase of the item the shell answers with (%s)', async (state) => {
    const s = fakeShell()
    const outcome = purchaseSceneItem(ITEM, s.shell)
    s.answer(operation(state))
    expect(await outcome).toBe('dismissed')
    expect(s.listening()).toBe(0)
  })

  it.each([
    ['another item', { items: [{ contract: CONTRACT, itemId: '8', quantity: 1 }] }],
    ['another collection', { items: [{ contract: '0x' + 'cd'.repeat(20), itemId: '7', quantity: 1 }] }],
    ['more than the item', { items: [{ contract: CONTRACT, itemId: '7', quantity: 1 }, { contract: CONTRACT, itemId: '8', quantity: 1 }] }]
  ])('fails when the shell answers with a purchase of %s', async (_, other) => {
    const s = fakeShell()
    const outcome = purchaseSceneItem(ITEM, s.shell)
    s.answer({ ...operation('reviewing'), ...other })
    expect(await outcome).toBe('failed')
    expect(s.listening()).toBe(0)
  })

  it.each([
    ['the shell refuses', (s: ReturnType<typeof fakeShell>) => s.refuse(new Error('a purchase is already open'))],
    ['the shell answers nothing it can read', (s: ReturnType<typeof fakeShell>) => s.answer({ v: 2, operation: 'op-1' })],
    ['the shell answers nothing', (s: ReturnType<typeof fakeShell>) => s.answer(null)]
  ])('fails when %s', async (_, act) => {
    const s = fakeShell()
    const outcome = purchaseSceneItem(ITEM, s.shell)
    act(s)
    expect(await outcome).toBe('failed')
    expect(s.listening()).toBe(0)
  })
})

describe('a purchase a HUD surface opens over itself', () => {
  const shellAnswering = (answer: () => Promise<unknown>): SceneShell => ({ request: vi.fn(answer) as unknown as SceneShell['request'], listen: () => () => {} })

  it('asks the shell for one unit of the item in Credits, saying how BUY was pressed, and is done once the dialog opens', async () => {
    const shell = shellAnswering(async () => operation('reviewing'))
    expect(await openItemPurchase(ITEM, 'keyboard', undefined, shell)).toBe('opened')
    expect(shell.request).toHaveBeenCalledWith(SHOP_METHODS.buy, { v: 1, items: [{ contract: CONTRACT, itemId: '7', quantity: 1 }], method: 'credits', input: 'keyboard' }, BUY_TIMEOUT_MS)
    expect(await openItemPurchase(ITEM, undefined, undefined, shell)).toBe('opened')
    expect(shell.request).toHaveBeenLastCalledWith(SHOP_METHODS.buy, { v: 1, items: [{ contract: CONTRACT, itemId: '7', quantity: 1 }], method: 'credits' }, BUY_TIMEOUT_MS)
  })

  it("sends the player where the surface says on the purchase's Go to backpack, which the Shop's page then leaves alone", async () => {
    const s = fakeShell()
    const onBackpack = vi.fn()
    const opening = openItemPurchase(ITEM, 'pointer', onBackpack, s.shell)
    s.answer(operation('reviewing', 'op-hud'))
    expect(await opening).toBe('opened')
    expect(followedByHud('op-hud')).toBe(true)
    expect(followedByHud('op-shop')).toBe(false)
    // another operation's step, and this one's events without it, are not its
    s.post({ ...operation('succeeded', 'op-shop'), next: 'backpack' })
    s.post(operation('succeeded', 'op-hud'))
    expect(onBackpack).not.toHaveBeenCalled()
    s.post({ ...operation('succeeded', 'op-hud'), next: 'backpack' })
    expect(onBackpack).toHaveBeenCalledTimes(1)
    expect(s.listening()).toBe(0)
    // still the surface's, so a repeat of the step is not the Shop's either
    expect(followedByHud('op-hud')).toBe(true)
  })

  it('follows only the latest purchase a HUD surface opened', async () => {
    const first = fakeShell()
    const firstBackpack = vi.fn()
    const opening = openItemPurchase(ITEM, 'pointer', firstBackpack, first.shell)
    first.answer(operation('reviewing', 'op-1'))
    await opening
    const second = fakeShell()
    const secondBackpack = vi.fn()
    const next = openItemPurchase(ITEM, 'pointer', secondBackpack, second.shell)
    second.answer(operation('reviewing', 'op-2'))
    await next
    expect(first.listening()).toBe(0)
    expect([followedByHud('op-1'), followedByHud('op-2')]).toEqual([false, true])
    second.post({ ...operation('succeeded', 'op-2'), next: 'backpack' })
    expect([firstBackpack.mock.calls.length, secondBackpack.mock.calls.length]).toEqual([0, 1])
  })

  it('follows nothing when the surface has nowhere to send the player, or the dialog did not open', async () => {
    const s = fakeShell()
    const opening = openItemPurchase(ITEM, 'pointer', undefined, s.shell)
    s.answer(operation('reviewing', 'op-quiet'))
    await opening
    expect([s.listening(), followedByHud('op-quiet')]).toEqual([0, false])
    const refused = fakeShell()
    const busy = openItemPurchase(ITEM, 'pointer', vi.fn(), refused.shell)
    refused.refuse(shopBusy())
    expect(await busy).toBe('busy')
    expect(refused.listening()).toBe(0)
  })

  it.each([
    ['in its code', () => shopBusy()],
    ['in a shell from before codes, in words only', () => new Error('a purchase is already open')]
  ])('is busy when the shell says another purchase is open %s', async (_, refusal) => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    expect(await openItemPurchase(ITEM, 'pointer', undefined, shellAnswering(() => Promise.reject(refusal())))).toBe('busy')
    expect(warn).not.toHaveBeenCalled()
    warn.mockRestore()
  })

  it.each([
    ['refuses with another code', () => Promise.reject(new ShellError('shop.unavailable', 'a purchase is already open'))],
    ['refuses', () => Promise.reject(new Error('no answer from the shell to shop.buy'))],
    ['answers another protocol', async () => ({ v: 2, operation: 'op-1' })],
    ['answers nothing', async () => null]
  ])('is unavailable, and says why, when the shell %s', async (_, answer) => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    expect(await openItemPurchase(ITEM, 'pointer', undefined, shellAnswering(answer))).toBe('unavailable')
    expect(String(warn.mock.calls[0]?.[0])).toContain('[shop]')
    warn.mockRestore()
  })
})
