// /play's Credits balance for the shared HUD (lib/credits): asked of the web shell, which signs the read.
import { beforeEach, describe, expect, it, vi } from 'vitest'

const shell = vi.hoisted(() => ({ handlers: new Map<string, (message: Record<string, unknown>) => void>(), request: vi.fn() }))
vi.mock('@explorer-core/lib/shell', () => ({
  inShell: true,
  postToShell: vi.fn(),
  shellRequest: (method: string, params?: unknown, timeout?: number) => shell.request(method, params, timeout),
  onShellMessage: (type: string, handler: (message: Record<string, unknown>) => void) => {
    shell.handlers.set(type, handler)
    return () => shell.handlers.delete(type)
  }
}))

import type { HostCredits } from '@explorer-core/hostContract'
import { CREDITS_EVENT, CREDITS_PROTOCOL } from '@dcl/one-ui/apps/shop/creditsProtocol'
import { SHOP_EVENT, SHOP_PROTOCOL } from '@dcl/one-ui/apps/shop/shopProtocol'

const BUYER = '0x' + 'a'.repeat(40)
const operation = (state: string): Record<string, unknown> => ({ type: SHOP_EVENT, v: SHOP_PROTOCOL, operation: 'op1', buyer: BUYER, state, items: [{ contract: '0x' + 'b'.repeat(40), itemId: '0', quantity: 1 }] })

let credits: HostCredits
beforeEach(async () => {
  shell.request.mockReset()
  shell.handlers.clear()
  // The suite's setup loads the host, and with it this module, before the shell above is faked: load it again.
  vi.resetModules()
  credits = (await import('../lib/credits')).credits!
})

describe("/play's Credits balance", () => {
  it("is the shell's shop.balance answer", async () => {
    shell.request.mockResolvedValue({ v: SHOP_PROTOCOL, credits: 1250 })
    expect(await credits.balance()).toBe(1250)
    expect(shell.request.mock.calls.map(([method]) => method)).toEqual(['shop.balance'])
    // The Credits alone: no MANA read from the chain for the counter.
    expect(shell.request.mock.calls[0]?.[1]).toEqual({ mana: false })
  })

  it('is none for a guest or nobody, another protocol version, a malformed answer, and a shell that fails', async () => {
    for (const answer of [null, { v: SHOP_PROTOCOL + 1, credits: 5 }, { v: SHOP_PROTOCOL, credits: 'many' }, { v: SHOP_PROTOCOL }]) {
      shell.request.mockResolvedValue(answer)
      expect(await credits.balance()).toBeNull()
    }
    shell.request.mockRejectedValue(new Error('timeout'))
    expect(await credits.balance()).toBeNull()
  })

  it('changes when a purchase succeeds, and at no other step of one', () => {
    const changed = vi.fn()
    const stop = credits.onChange(changed)
    const post = shell.handlers.get(SHOP_EVENT)!
    for (const state of ['reviewing', 'processing', 'pending', 'failed', 'cancelled']) post(operation(state))
    post({ type: SHOP_EVENT, v: SHOP_PROTOCOL + 1, operation: 'op1', buyer: BUYER, state: 'succeeded' })
    expect(changed).not.toHaveBeenCalled()
    post(operation('succeeded'))
    expect(changed).toHaveBeenCalledTimes(1)
    // the shell repeats an operation's event (its success dialog's choice): it is one purchase
    post({ ...operation('succeeded'), next: 'backpack' })
    expect(changed).toHaveBeenCalledTimes(1)
    post({ ...operation('succeeded'), operation: 'op2' })
    expect(changed).toHaveBeenCalledTimes(2)
    stop()
    expect(shell.handlers.has(SHOP_EVENT)).toBe(false)
  })

  it('changes when a pack order is granted', () => {
    const changed = vi.fn()
    const stop = credits.onChange(changed)
    const post = shell.handlers.get(CREDITS_EVENT)!
    post({ type: CREDITS_EVENT, v: CREDITS_PROTOCOL + 1, state: 'credited' })
    post({ type: CREDITS_EVENT, v: CREDITS_PROTOCOL, state: 'failed' })
    expect(changed).not.toHaveBeenCalled()
    post({ type: CREDITS_EVENT, v: CREDITS_PROTOCOL, state: 'credited' })
    expect(changed).toHaveBeenCalledTimes(1)
    stop()
    expect(shell.handlers.has(CREDITS_EVENT)).toBe(false)
  })

  it("buys in the shell's dialog where the shell says this session can, and nowhere on any failure", async () => {
    shell.request.mockResolvedValue({ v: CREDITS_PROTOCOL, available: true })
    expect(await credits.canBuy()).toBe(true)
    for (const answer of [{ v: CREDITS_PROTOCOL, available: false, reason: 'guest' }, { v: CREDITS_PROTOCOL + 1, available: true }, null]) {
      shell.request.mockResolvedValue(answer)
      expect(await credits.canBuy()).toBe(false)
    }
    // a shell from before Buy Credits knows no such request
    shell.request.mockRejectedValue(new Error('unknown request credits.capabilities'))
    expect(await credits.canBuy()).toBe(false)
    shell.request.mockResolvedValue({ v: CREDITS_PROTOCOL })
    await credits.buy('keyboard')
    expect(shell.request).toHaveBeenLastCalledWith('credits.open', { v: CREDITS_PROTOCOL, input: 'keyboard' }, 30_000)
  })

  it('does not change for a NAME’s rehearsal, which spends nothing', () => {
    const changed = vi.fn()
    credits.onChange(changed)
    const post = shell.handlers.get(SHOP_EVENT)!
    post({ type: SHOP_EVENT, v: SHOP_PROTOCOL, operation: 'name1', buyer: BUYER, state: 'succeeded', items: [], name: 'somename', mode: 'simulation' })
    expect(changed).not.toHaveBeenCalled()
    post({ type: SHOP_EVENT, v: SHOP_PROTOCOL, operation: 'name2', buyer: BUYER, state: 'succeeded', items: [], name: 'somename', mode: 'live' })
    expect(changed).toHaveBeenCalledTimes(1)
  })

  it('changes when the page shows again (Credits bought in another tab), and not as it is hidden', () => {
    const changed = vi.fn()
    const stop = credits.onChange(changed)
    const visibility = vi.spyOn(document, 'visibilityState', 'get')
    visibility.mockReturnValue('hidden')
    document.dispatchEvent(new Event('visibilitychange'))
    expect(changed).not.toHaveBeenCalled()
    visibility.mockReturnValue('visible')
    document.dispatchEvent(new Event('visibilitychange'))
    expect(changed).toHaveBeenCalledTimes(1)
    stop()
    document.dispatchEvent(new Event('visibilitychange'))
    expect(changed).toHaveBeenCalledTimes(1)
    visibility.mockRestore()
  })
})
