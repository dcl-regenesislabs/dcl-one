import { beforeAll, describe, expect, it, vi } from 'vitest'

const { reloadPage } = vi.hoisted(() => ({ reloadPage: vi.fn() }))
vi.mock('@explorer-core/lib/reloadPage', () => ({ reloadPage }))
vi.mock('@explorer-core/lib/prefs', async (original) => ({ ...(await original<object>()), migratePrefs: async () => {} }))
vi.mock('../shell/login', () => ({ request: vi.fn() }))

const ACCOUNT_KEY = 'single-sign-on-0x00000000000000000000000000000000000000aa'
let app: Window

beforeAll(async () => {
  history.replaceState(null, '', '/?realm=main&position=10%2C20&preview=1')
  Object.defineProperty(globalThis, 'crossOriginIsolated', { value: false, configurable: true })
  await import('../shell/main')
  await vi.waitFor(() => expect(document.querySelector('iframe')).not.toBeNull())
  app = document.querySelector('iframe')!.contentWindow!
})

// DOMAIN: the standalone web page around the app.
describe('the web shell', () => {
  it('Connection Error’s Continue drops the place and loads the page again, keeping the sign-in', () => {
    localStorage.setItem(ACCOUNT_KEY, '{}')
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:lobby' }, origin: location.origin, source: app }))
    expect(reloadPage).toHaveBeenCalledTimes(1)
    expect(location.search).toBe('?preview=1')
    expect(localStorage.getItem(ACCOUNT_KEY)).toBe('{}')
    // the engine still runs until the page loads again: its place must not come back
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:url', search: '?realm=main&position=11%2C20&preview=1' }, origin: location.origin, source: app }))
    expect(location.search).toBe('?preview=1')
  })
})
