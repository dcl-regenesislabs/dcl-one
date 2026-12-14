// The shell's answer to the app's sign-in request on an origin with no sign-in page (a build on the
// package CDN, as a pull request's preview is): the browser wallet signs in on the shell page.
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { getStoredLogin } from '@explorer-core/features/auth/sso'
import { personalSign } from '@explorer-core/shell/sign'
import { WALLET_ANSWER_TIMEOUT_MS } from '@explorer-core/shell/walletLogin'
import { recoverSigner } from './recoverSigner'

// jsdom has no navigation
const { reloadPage, openPage } = vi.hoisted(() => ({ reloadPage: vi.fn(), openPage: vi.fn() }))
vi.mock('@explorer-core/lib/reloadPage', () => ({ reloadPage, openPage }))
vi.mock('@explorer-core/lib/prefs', async (original) => ({ ...(await original<object>()), migratePrefs: async () => {} }))

// web3.js docs key and its address
const KEY = '0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318'
const ACCOUNT = '0x2c7536e3605d9c16a7a3d7b1898e529396a65c23'
const ENTRY = '/?realm=main&position=10%2C20'

type Call = { method: string; params?: unknown[] }
let wallet: ReturnType<typeof vi.fn<(call: Call) => Promise<unknown>>>
let app: Window
let heard: unknown[]

function text(hex: string): string {
  return new TextDecoder().decode(Uint8Array.from(hex.slice(2).match(/../g) ?? [], (byte) => parseInt(byte, 16)))
}

function signIn(loginMethod?: string): void {
  window.dispatchEvent(
    new MessageEvent('message', { data: { type: 'bevy-shell:auth-login', session: 'session-1', loginMethod }, origin: location.origin, source: app })
  )
}

function signInPage(status: number): void {
  vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status })))
}

beforeAll(async () => {
  history.replaceState(null, '', ENTRY)
  Object.defineProperty(globalThis, 'crossOriginIsolated', { value: false, configurable: true })
  await import('../shell/main')
  await vi.waitFor(() => expect(document.querySelector('iframe')).not.toBeNull())
  app = document.querySelector('iframe')!.contentWindow!
  app.postMessage = ((message: unknown) => heard.push(message)) as typeof app.postMessage
})

beforeEach(() => {
  heard = []
  reloadPage.mockClear()
  openPage.mockClear()
  localStorage.clear()
  sessionStorage.clear()
  // the engine's url sync has since rewritten the address bar
  history.replaceState(null, '', '/?realm=main&position=11%2C20')
  wallet = vi.fn(async (call: Call) => (call.method === 'eth_requestAccounts' ? [ACCOUNT] : personalSign(KEY, text(String(call.params?.[0])))))
  ;(window as { ethereum?: unknown }).ethereum = { isMetaMask: true, request: wallet }
})

afterEach(() => {
  delete (window as { ethereum?: unknown }).ethereum
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

// DOMAIN: the standalone web page around the app.
describe("the web shell's sign-in where its origin has no sign-in page", () => {
  it('signs in with the browser wallet, keeps the account for this tab and loads again as a return from sign-in', async () => {
    signInPage(404)
    signIn('metamask')
    await vi.waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))

    const login = getStoredLogin()
    expect(login?.address).toBe(ACCOUNT)
    // the origin is shared with other pages: nothing of the account goes where they read
    expect(localStorage.length).toBe(0)
    expect(openPage).not.toHaveBeenCalled()
    // the account's own signature over the key the shell now signs with
    const delegate = login?.identity.authChain[1]
    expect(delegate?.payload).toContain(`Ephemeral address: ${login?.identity.ephemeralIdentity.address}`)
    expect(recoverSigner(delegate?.payload ?? '', delegate?.signature ?? '')).toBe(ACCOUNT)
    // the page as it was entered, marked as the sign-in's return, on the analytics session it left with
    expect(location.search).toBe('?realm=main&position=10%2C20&signedIn=1')
    expect(sessionStorage.getItem('dcl-analytics-session')).toBe('session-1')
    expect(heard).toEqual([])
    // the app still runs until the page loads again: its url sync must not take the mark off
    window.dispatchEvent(new MessageEvent('message', { data: { type: 'bevy-shell:url', search: '?realm=main' }, origin: location.origin, source: app }))
    expect(location.search).toBe('?realm=main&position=10%2C20&signedIn=1')
  })

  it('tells the app why a sign-in came to nothing, and the next one can start', async () => {
    signInPage(404)
    wallet.mockRejectedValueOnce(Object.assign(new Error('User rejected the request.'), { code: 4001 }))
    signIn('metamask')
    await vi.waitFor(() => expect(heard).toEqual([{ type: 'bevy-shell:auth-login-failed', code: 'declined' }]))
    expect(getStoredLogin()).toBeNull()
    expect(sessionStorage.getItem('dcl-analytics-session')).toBeNull()
    expect(reloadPage).not.toHaveBeenCalled()

    // a method only the sign-in page has
    signIn('google')
    await vi.waitFor(() => expect(heard).toHaveLength(2))
    expect(heard[1]).toEqual({ type: 'bevy-shell:auth-login-failed', code: 'unsupported' })

    signIn('metamask')
    await vi.waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
    expect(getStoredLogin()?.address).toBe(ACCOUNT)
  })

  it('one sign-in at a time: a second request while the wallet is open asks nothing more', async () => {
    signInPage(404)
    let connect: (accounts: string[]) => void = () => {}
    wallet.mockImplementationOnce(() => new Promise<string[]>((resolve) => (connect = resolve)))
    signIn('metamask')
    await vi.waitFor(() => expect(wallet).toHaveBeenCalledTimes(1))
    signIn('metamask')
    await Promise.resolve()
    expect(wallet).toHaveBeenCalledTimes(1)
    connect([ACCOUNT])
    await vi.waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
  })
})

describe("the web shell's sign-in where the wallet never answers", () => {
  it('gives the sign-in up, tells the app, and the next one can start', async () => {
    signInPage(404)
    vi.useFakeTimers()
    wallet.mockImplementationOnce(() => new Promise(() => {}))
    signIn('metamask')
    await vi.advanceTimersByTimeAsync(WALLET_ANSWER_TIMEOUT_MS)
    expect(heard).toEqual([{ type: 'bevy-shell:auth-login-failed', code: 'unanswered' }])
    expect(getStoredLogin()).toBeNull()
    vi.useRealTimers()

    signIn('metamask')
    await vi.waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
    expect(getStoredLogin()?.address).toBe(ACCOUNT)
  })
})

describe("the web shell's sign-in beside the sign-in page", () => {
  it('leaves for that page with the method and the way back, and asks the wallet nothing', async () => {
    signInPage(200)
    signIn('metamask')
    await vi.waitFor(() => expect(openPage).toHaveBeenCalledTimes(1))
    const url = new URL(String(openPage.mock.calls[0]?.[0]), location.origin)
    expect(url.pathname).toBe('/auth/login')
    expect(url.searchParams.get('loginMethod')).toBe('metamask')
    // back to the page as it was entered, marked as the sign-in's return
    expect(url.searchParams.get('redirectTo')).toBe(`${location.origin}/?realm=main&position=10%2C20&signedIn=1`)
    expect(sessionStorage.getItem('dcl-analytics-session')).toBe('session-1')
    expect(wallet).not.toHaveBeenCalled()
    expect(getStoredLogin()).toBeNull()
    expect(reloadPage).not.toHaveBeenCalled()
    expect(heard).toEqual([])
  })
})
