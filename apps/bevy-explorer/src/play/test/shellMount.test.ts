// The shell page's answers to the app's requests, through mount.ts's own message listener: what a request
// came to, or how it failed, with the shell's code when it threw one, so the app can tell a busy shell by
// its code. The purchases module and Buy Credits, which loads with it, are faked; jsdom has no service worker, so
// the shell mounts the app at once.

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'

const shop = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock('../shell/shop/purchase', () => ({ createShellShop: () => ({ request: shop.request }) }))
// The dialog's line to the app for its avatar (shop/purchaseAvatar), kept as the Shop's code gets it.
const dialog = vi.hoisted(() => ({ preview: undefined as undefined | import('../shell/shop/purchaseAvatar').ShopPreviewLink }))
vi.mock('../shell/shop/overlay', () => ({
  createShopOverlay: (_restoreFocus: unknown, preview: typeof dialog.preview) => {
    dialog.preview = preview
    return {}
  }
}))
const topUp = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock('../shell/credits/topUp', () => ({ createShellTopUp: () => ({ request: topUp.request, open: () => false, dialogOpen: () => false }) }))
vi.mock('../shell/credits/overlay', () => ({ createTopUpOverlay: () => ({}) }))
const light = vi.hoisted(() => ({ readShellBalance: vi.fn() }))
vi.mock('../shell/shop/balance', () => ({ readShellBalance: light.readShellBalance }))
const session = vi.hoisted(() => ({ login: null as null | { guest?: boolean } }))
vi.mock('../shell/login', async (original) => ({ ...(await original<object>()), currentLogin: () => session.login }))
// jsdom has no navigation
const page = vi.hoisted(() => ({ reload: vi.fn() }))
vi.mock('@explorer-core/lib/reloadPage', () => ({ reloadPage: page.reload }))

import { SHOP_BUSY, shopBusy } from '@dcl/one-ui/apps/shop/shopProtocol'
import { SHOP_PREVIEW_EVENT, SHOP_PREVIEW_STATE } from '@dcl/one-ui/apps/shop/purchasePreview'
import { mountPlayShell } from '../shell/mount'

let app: Window
let nextId = 1

/** The app says a session runs or not: only the question before the page goes reads it. */
function sessionLive(live: boolean): void {
  window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:session', live }, origin: location.origin, source: app }))
}

/** Posts a request from the app's frame, as the app does, and returns the response the shell posts back to it. */
async function ask(method: string, params: unknown = {}): Promise<unknown> {
  const posted = vi.spyOn(app, 'postMessage').mockImplementation(() => {})
  const id = nextId++
  window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:request', id, method, params }, origin: location.origin, source: app }))
  await vi.waitFor(() => expect(posted).toHaveBeenCalled())
  const [response, origin] = posted.mock.calls[0]
  expect(origin).toBe(location.origin)
  expect(response).toMatchObject({ type: 'bevy-shell:response', id })
  return response
}

beforeAll(async () => {
  vi.stubGlobal('crossOriginIsolated', false)
  mountPlayShell()
  app = await vi.waitFor(() => {
    const frame = document.querySelector('iframe')
    if (!frame?.contentWindow) throw new Error('the app is not mounted yet')
    return frame.contentWindow
  })
})

afterEach(() => {
  shop.request.mockReset()
  topUp.request.mockReset()
  light.readShellBalance.mockReset()
  session.login = null
  page.reload.mockReset()
  sessionLive(false)
  // one shell for the file: an exit of one test must not hold the question of the next
  window.dispatchEvent(new Event('pageshow'))
  localStorage.clear()
  vi.restoreAllMocks()
})

// These come first: they are about the shell before its Shop code is loaded, which the first other shop request does.
describe('the Credits balance before the Shop is loaded', () => {
  it.each([
    ['nobody', null],
    ['a guest', { guest: true }]
  ])('is none for %s, with nothing loaded to say so', async (_who, login) => {
    session.login = login
    expect(await ask('shop.balance')).toMatchObject({ result: null })
    expect(light.readShellBalance).not.toHaveBeenCalled()
    expect(shop.request).not.toHaveBeenCalled()
  })

  it('is read for a signed-in account without the Shop’s purchase code', async () => {
    session.login = {}
    light.readShellBalance.mockResolvedValue({ v: 1, credits: 700 })
    expect(await ask('shop.balance')).toMatchObject({ result: { v: 1, credits: 700 } })
    expect(shop.request).not.toHaveBeenCalled()
  })

  // Last here: it loads the Shop's code.
  it('loads the Shop’s code for the header’s ask, which wants the MANA too', async () => {
    session.login = {}
    shop.request.mockResolvedValue({ v: 1, credits: 700, mana: '1' })
    expect(await ask('shop.balance', { mana: true })).toMatchObject({ result: { v: 1, credits: 700, mana: '1' } })
    expect(shop.request).toHaveBeenCalledWith('shop.balance', { mana: true })
    expect(light.readShellBalance).not.toHaveBeenCalled()
  })
})

describe('the purchase dialog’s avatar', () => {
  it('asks the app’s frame, and hears only the app’s own well-formed answers while listened to', async () => {
    shop.request.mockResolvedValue([])
    await ask('shop.status')
    const link = dialog.preview!
    const posted = vi.spyOn(app, 'postMessage').mockImplementation(() => {})
    const event = { type: SHOP_PREVIEW_EVENT, v: 1, open: null } as const
    link.post(event)
    expect(posted).toHaveBeenCalledWith(event, location.origin)
    const heard = vi.fn()
    const stop = link.listen(heard)
    const answer = { type: SHOP_PREVIEW_STATE, v: 1, id: 3, state: 'ready' }
    const from = (data: unknown, source: Window = app): void => void window.dispatchEvent(new MessageEvent('message', { data, origin: location.origin, source }))
    from(answer)
    expect(heard).toHaveBeenCalledWith(answer)
    from({ ...answer, state: 'maybe' })
    from({ ...answer, v: 2 })
    from(answer, window)
    expect(heard).toHaveBeenCalledTimes(1)
    stop()
    from(answer)
    expect(heard).toHaveBeenCalledTimes(1)
  })
})

describe('the shell’s answers to the app', () => {
  it('posts back what a shop request came to', async () => {
    shop.request.mockResolvedValue([])
    expect(await ask('shop.status')).toEqual({ type: 'bevy-shell:response', id: expect.any(Number), result: [] })
  })

  it('answers the balance through the Shop once its code is loaded', async () => {
    session.login = {}
    shop.request.mockResolvedValue({ v: 1, credits: 55 })
    expect(await ask('shop.balance')).toMatchObject({ result: { v: 1, credits: 55 } })
    expect(shop.request).toHaveBeenCalledWith('shop.balance', {})
    expect(light.readShellBalance).not.toHaveBeenCalled()
  })

  it('hands a shop request to the shop as the app sent it: its method and its params', async () => {
    const params = { v: 1, items: [{ contract: '0x' + '11'.repeat(20), itemId: '1', quantity: 2 }], method: 'credits', cart: true }
    shop.request.mockResolvedValue({ v: 1, operation: 'op', state: 'reviewing' })
    await ask('shop.buy', params)
    expect(shop.request).toHaveBeenCalledTimes(1)
    expect(shop.request).toHaveBeenCalledWith('shop.buy', params)
  })

  it('hands a credits request to Buy Credits, not to the shop', async () => {
    topUp.request.mockResolvedValue({ v: 1, available: true })
    expect(await ask('credits.capabilities')).toMatchObject({ result: { v: 1, available: true } })
    expect(topUp.request).toHaveBeenCalledWith('credits.capabilities', {})
    expect(shop.request).not.toHaveBeenCalled()
  })

  it('posts back a busy shop’s code with its message', async () => {
    shop.request.mockRejectedValue(shopBusy())
    expect(await ask('shop.buy')).toEqual({ type: 'bevy-shell:response', id: expect.any(Number), error: 'a purchase is already open', code: SHOP_BUSY })
  })

  it('posts back any other failure as its message alone', async () => {
    shop.request.mockRejectedValue(new Error('this item is not sold here'))
    expect(await ask('shop.buy')).toEqual({ type: 'bevy-shell:response', id: expect.any(Number), error: 'this item is not sold here' })
  })
})

describe('the question before the page goes', () => {
  /** True when the browser would ask before it leaves the page. */
  const asks = (): boolean => !window.dispatchEvent(new Event('beforeunload', { cancelable: true }))
  const fromApp = (type: string): void => {
    window.dispatchEvent(new MessageEvent('message', { data: { type }, origin: location.origin, source: app }))
  }

  it('comes only while the app says a session runs: the start screen has none to lose', () => {
    expect(asks()).toBe(false)
    sessionLive(true)
    expect(asks()).toBe(true)
    sessionLive(false)
    expect(asks()).toBe(false)
  })

  it('takes the word of the app’s frame only', () => {
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:session', live: true }, origin: location.origin, source: window }))
    expect(asks()).toBe(false)
  })

  it('comes while the app says a bound Ctrl or Cmd is held, when Ctrl+W would close the tab, and not after', () => {
    const modifier = (held: boolean): void => {
      window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:modifier', held }, origin: location.origin, source: app }))
    }
    modifier(true)
    expect(asks()).toBe(true)
    modifier(false)
    expect(asks()).toBe(false)
  })

  it('does not come after the app reloads with the hold it said on: the keyup went unheard', () => {
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:modifier', held: true }, origin: location.origin, source: app }))
    expect(asks()).toBe(true)
    document.querySelector('iframe')?.dispatchEvent(new Event('load'))
    expect(asks()).toBe(false)
  })

  it('tells the app as it asks after a question the held Ctrl armed, and not after a session’s', () => {
    const posted = vi.spyOn(app, 'postMessage').mockImplementation(() => {})
    const told = (): unknown[] => posted.mock.calls.filter(([m]) => (m as { type?: string }).type === 'bevy-shell:browser-chord')
    sessionLive(true)
    expect(asks()).toBe(true)
    expect(told()).toEqual([])
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:modifier', held: true }, origin: location.origin, source: app }))
    expect(asks()).toBe(true)
    expect(told()).toEqual([[{ type: 'bevy-shell:browser-chord' }, location.origin]])
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:modifier', held: false }, origin: location.origin, source: app }))
  })

  it('does not come on the page’s own exit, and comes again when Back shows the page as it was left', () => {
    sessionLive(true)
    vi.spyOn(window, 'close').mockImplementation(() => {})
    // jsdom has no navigation: the exit's replace() only logs
    vi.spyOn(console, 'error').mockImplementation(() => {})
    fromApp('bevy-shell:exit')
    expect(asks()).toBe(false)
    window.dispatchEvent(new Event('pageshow'))
    expect(asks()).toBe(true)
  })
})

describe('the app’s sign-out in world', () => {
  const ACCOUNT_KEY = 'single-sign-on-0x00000000000000000000000000000000000000aa'
  const signOut = (source: Window): void => {
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:sign-out' }, origin: location.origin, source }))
  }

  const urlSync = (search: string): void => {
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:url', search }, origin: location.origin, source: app }))
  }

  // in this order: after a sign-out from the app this shell takes no more of that app's URL sync
  it('takes it only from the app’s frame', async () => {
    localStorage.setItem(ACCOUNT_KEY, '{}')
    signOut(window)
    await Promise.resolve()
    expect(page.reload).not.toHaveBeenCalled()
    expect(localStorage.getItem(ACCOUNT_KEY)).toBe('{}')
  })

  it('keeps the session and the URL sync when the stored sign-in cannot be removed', async () => {
    localStorage.setItem(ACCOUNT_KEY, '{}')
    const failed = vi.spyOn(console, 'error').mockImplementation(() => {})
    vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(() => {
      throw new Error('storage is blocked')
    })
    const posted = vi.spyOn(app, 'postMessage').mockImplementation(() => {})
    signOut(app)
    await vi.waitFor(() => expect(failed).toHaveBeenCalledTimes(1))
    expect(page.reload).not.toHaveBeenCalled()
    // the app tells the player: its menu is closed and the player is still in world
    expect(posted).toHaveBeenCalledWith({ type: 'bevy-shell:sign-out-failed' }, location.origin)
    urlSync('?realm=main&position=9%2C20')
    expect(location.search).toBe('?realm=main&position=9%2C20')
  })

  it('removes the stored account sign-in and the place in the address, then loads the page again once', async () => {
    localStorage.setItem(ACCOUNT_KEY, '{}')
    urlSync('?realm=main&position=10%2C20&preview=1')
    expect(location.search).toBe('?realm=main&position=10%2C20&preview=1')
    page.reload.mockImplementation(() => expect(location.search).toBe('?preview=1'))
    signOut(app)
    // the engine still runs until the page loads again: its place must not come back
    urlSync('?realm=main&position=11%2C20&preview=1')
    await vi.waitFor(() => expect(page.reload).toHaveBeenCalledTimes(1))
    expect(localStorage.getItem(ACCOUNT_KEY)).toBeNull()
    // the page goes at once: the session ended on the player's own word
    sessionLive(true)
    expect(!window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(false)
    urlSync('?realm=main&position=12%2C20&preview=1')
    expect(location.search).toBe('?preview=1')
  })
  it('Connection Error’s Continue drops the place and loads the page again once, keeping the sign-in', async () => {
    localStorage.setItem(ACCOUNT_KEY, '{}')
    urlSync('?realm=main&position=10%2C20&preview=1')
    page.reload.mockImplementation(() => expect(location.search).toBe('?preview=1'))
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:lobby' }, origin: location.origin, source: app }))
    urlSync('?realm=main&position=11%2C20&preview=1')
    await vi.waitFor(() => expect(page.reload).toHaveBeenCalledTimes(1))
    expect(localStorage.getItem(ACCOUNT_KEY)).toBe('{}')
    expect(location.search).toBe('?preview=1')
  })
})
