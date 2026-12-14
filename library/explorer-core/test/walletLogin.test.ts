import { afterEach, describe, expect, it, vi } from 'vitest'
import { clearStoredLogins, getStoredLogin, getTabLogin, storeAccountLogin, storeTabLogin } from '../features/auth/sso'
import { personalSign, personalSigner } from '../shell/sign'
import { signInPageMissing, WALLET_ANSWER_TIMEOUT_MS, WALLET_IDENTITY_LIFETIME_MS, walletLoginErrorCode, walletSignIn } from '../shell/walletLogin'

// web3.js docs key and its address
const KEY = '0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318'
const ACCOUNT = '0x2c7536E3605D9C16a7a3D7b1898e529396a65c23'
// another account's key
const OTHER_KEY = '0x0000000000000000000000000000000000000000000000000000000000000001'

type Call = { method: string; params?: unknown[] }
type Extension = { request: (call: Call) => Promise<unknown>; calls: Call[]; [flag: string]: unknown }

function text(hex: string): string {
  return new TextDecoder().decode(Uint8Array.from(hex.slice(2).match(/../g) ?? [], (byte) => parseInt(byte, 16)))
}

/** A wallet extension holding `key`: it connects ACCOUNT and signs what it is asked to. `flags` are
 *  what it names itself with on `window.ethereum`. */
function extension(flags: Record<string, boolean> = { isMetaMask: true }, key = KEY): Extension {
  const calls: Call[] = []
  return {
    ...flags,
    calls,
    request: async (call) => {
      calls.push(call)
      if (call.method === 'eth_requestAccounts') return [ACCOUNT]
      if (call.method === 'personal_sign') return personalSign(key, text(String(call.params?.[0])))
      throw new Error(`unexpected ${call.method}`)
    }
  }
}

function install(wallet: unknown): void {
  ;(window as { ethereum?: unknown }).ethereum = wallet
}

/** Announce `wallet` under `rdns` whenever a page asks, as an EIP-6963 extension does. */
function announce(rdns: string, wallet: unknown): () => void {
  const answer = (): void => {
    window.dispatchEvent(new CustomEvent('eip6963:announceProvider', { detail: { info: { rdns }, provider: wallet } }))
  }
  window.addEventListener('eip6963:requestProvider', answer)
  return () => window.removeEventListener('eip6963:requestProvider', answer)
}

const code = (attempt: Promise<unknown>): Promise<string> => attempt.then(() => 'signed in', walletLoginErrorCode)

afterEach(() => {
  delete (window as { ethereum?: unknown }).ethereum
  localStorage.clear()
  sessionStorage.clear()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

describe('the shell signing in with the browser wallet', () => {
  it('has the wallet sign a new key for a day', async () => {
    const wallet = extension()
    install(wallet)
    const identity = await walletSignIn('metamask')

    const [signer, delegate] = identity.authChain
    expect(signer).toEqual({ type: 'SIGNER', payload: ACCOUNT.toLowerCase(), signature: '' })
    expect(delegate?.type).toBe('ECDSA_EPHEMERAL')
    expect(delegate?.payload).toBe(`Decentraland Login\nEphemeral address: ${identity.ephemeralIdentity.address}\nExpiration: ${identity.expiration}`)
    // the wallet got the delegation itself, as hex, for the account it connected
    expect(wallet.calls.map((call) => call.method)).toEqual(['eth_requestAccounts', 'personal_sign'])
    expect(wallet.calls[1]?.params?.[1]).toBe(ACCOUNT)
    expect(text(String(wallet.calls[1]?.params?.[0]))).toBe(delegate?.payload)
    expect(delegate?.signature).toBe(personalSign(KEY, delegate?.payload ?? ''))
    expect(identity.ephemeralIdentity.privateKey).toMatch(/^0x[0-9a-f]{64}$/)
    const lifetime = new Date(identity.expiration).getTime() - Date.now()
    expect(WALLET_IDENTITY_LIFETIME_MS).toBe(24 * 3600 * 1000)
    expect(lifetime).toBeGreaterThan(WALLET_IDENTITY_LIFETIME_MS - 60_000)
    expect(lifetime).toBeLessThanOrEqual(WALLET_IDENTITY_LIFETIME_MS)
  })

  it("asks only the method's own extension: the one announcing itself, else the page's wallet when it is that one", async () => {
    const metamask = extension({ isMetaMask: true })
    const coinbase = extension({ isCoinbaseWallet: true })
    install(metamask)
    // Coinbase is not in this browser: MetaMask is not asked in its place
    expect(await code(walletSignIn('coinbase'))).toBe('no-wallet')
    expect(metamask.calls).toHaveLength(0)

    const quiet = announce('com.coinbase.wallet', coinbase)
    try {
      await walletSignIn('coinbase')
      expect(coinbase.calls).toHaveLength(2)
      expect(metamask.calls).toHaveLength(0)
      // MetaMask did not announce itself, and the page's wallet says it is MetaMask
      await walletSignIn('metamask')
      expect(metamask.calls).toHaveLength(2)
    } finally {
      quiet()
    }
    // an older Coinbase extension, which only sets the page's wallet
    install(coinbase)
    await walletSignIn('coinbase')
    expect(coinbase.calls).toHaveLength(4)
    expect(await code(walletSignIn('metamask'))).toBe('no-wallet')
  })

  it('says why it came to nothing', async () => {
    expect(await code(walletSignIn('metamask'))).toBe('no-wallet')
    // a social account, WalletConnect and a sign-in that names no method need the sign-in page; no wallet is asked
    const wallet = extension()
    install(wallet)
    expect(await code(walletSignIn('google'))).toBe('unsupported')
    expect(await code(walletSignIn('wallet-connect'))).toBe('unsupported')
    expect(await code(walletSignIn())).toBe('unsupported')
    expect(wallet.calls).toHaveLength(0)
    // EIP-1193's user rejection, at the connection or at the signature
    install({ isMetaMask: true, request: async () => Promise.reject(Object.assign(new Error('User rejected the request.'), { code: 4001 })) })
    expect(await code(walletSignIn('metamask'))).toBe('declined')
    install({
      isMetaMask: true,
      request: async (call: Call) =>
        call.method === 'eth_requestAccounts' ? [ACCOUNT] : Promise.reject(Object.assign(new Error('User denied message signature.'), { code: 4001 }))
    })
    expect(await code(walletSignIn('metamask'))).toBe('declined')
    install({ isMetaMask: true, request: async () => Promise.reject(new Error('the extension broke')) })
    expect(await code(walletSignIn('metamask'))).toBe('failed')
    // a locked wallet that connects no account, and an answer that is no signature
    install({ isMetaMask: true, request: async () => [] })
    expect(await code(walletSignIn('metamask'))).toBe('failed')
    install({ isMetaMask: true, request: async (call: Call) => (call.method === 'eth_requestAccounts' ? [ACCOUNT] : null) })
    expect(await code(walletSignIn('metamask'))).toBe('failed')
    expect(walletLoginErrorCode(new Error('anything else'))).toBe('failed')
  })

  it('takes no signature but the connected account’s own', async () => {
    // the player switched account between connecting and signing
    install(extension({ isMetaMask: true }, OTHER_KEY))
    expect(await code(walletSignIn('metamask'))).toBe('failed')
    // a contract wallet's signature is not an account key's 65 bytes
    install({ isMetaMask: true, request: async (call: Call) => (call.method === 'eth_requestAccounts' ? [ACCOUNT] : `0x${'ab'.repeat(96)}`) })
    expect(await code(walletSignIn('metamask'))).toBe('failed')
  })

  it('gives up on a wallet that never answers, and takes nothing from a late answer', async () => {
    vi.useFakeTimers()
    let connect: (accounts: string[]) => void = () => {}
    const wallet = { isMetaMask: true, request: vi.fn(() => new Promise<string[]>((resolve) => (connect = resolve))) }
    install(wallet)
    const attempt = code(walletSignIn('metamask'))
    await vi.advanceTimersByTimeAsync(WALLET_ANSWER_TIMEOUT_MS - 1)
    expect(wallet.request).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(await attempt).toBe('unanswered')
    // the player gets to the wallet after all: the sign-in was given up, and its failure is no one's
    connect([])
    await vi.advanceTimersByTimeAsync(0)
  })
})

describe('the address a personal_sign signature recovers to', () => {
  it('is the signing account’s, for either form of the recovery byte, and none for anything else', () => {
    const signature = personalSign(KEY, 'Some data')
    expect(personalSigner('Some data', signature)).toBe(ACCOUNT.toLowerCase())
    expect(personalSigner('Other data', signature)).not.toBe(ACCOUNT.toLowerCase())
    // some wallets answer the bare recovery bit
    const bare = signature.slice(0, -2) + (parseInt(signature.slice(-2), 16) - 27).toString(16).padStart(2, '0')
    expect(personalSigner('Some data', bare)).toBe(ACCOUNT.toLowerCase())
    expect(personalSigner('Some data', '0x1234')).toBeNull()
    expect(personalSigner('Some data', 'not hex')).toBeNull()
  })
})

describe("a sign-in kept for the shell's own tab", () => {
  it('is the tab’s sign-in ahead of the origin’s, touches no shared storage and goes with a sign-out', async () => {
    install(extension())
    const identity = await walletSignIn('metamask')
    storeTabLogin(identity)
    expect(localStorage.length).toBe(0)
    expect(getTabLogin()).toEqual({ address: ACCOUNT.toLowerCase(), identity })
    // with a day to run it is under the margin a stored sign-in is forgotten at, and still signs in
    expect(getStoredLogin()).toEqual({ address: ACCOUNT.toLowerCase(), identity })

    clearStoredLogins()
    expect(getTabLogin()).toBeNull()
    expect(getStoredLogin()).toBeNull()
  })

  it('gives way to an account that signs in on the origin afterwards, and is forgotten once expired', async () => {
    install(extension())
    const identity = await walletSignIn('metamask')
    storeTabLogin(identity)
    const later = { ...identity, expiration: new Date(Date.now() + 7 * 86_400_000).toISOString() }
    storeAccountLogin(later)
    expect(getTabLogin()).toBeNull()
    expect(getStoredLogin()?.identity.expiration).toBe(later.expiration)

    localStorage.clear()
    storeTabLogin({ ...identity, expiration: new Date(Date.now() - 1000).toISOString() })
    expect(getStoredLogin()).toBeNull()
  })
})

describe("whether the shell's origin has a sign-in page", () => {
  it("only the page's 404 says it is missing", async () => {
    const fetched = vi.fn(async (_url: string, _init?: RequestInit) => new Response(null, { status: 404 }))
    vi.stubGlobal('fetch', fetched)
    expect(await signInPageMissing('cdn.decentraland.org')).toBe(true)
    expect(fetched.mock.calls[0]?.[0]).toBe('/auth/login')
    expect(fetched.mock.calls[0]?.[1]?.method).toBe('HEAD')

    for (const status of [200, 403, 500]) {
      vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status })))
      expect(await signInPageMissing('cdn.decentraland.org')).toBe(false)
    }
    // no answer: the redirect stays
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('Failed to fetch'))))
    expect(await signInPageMissing('cdn.decentraland.org')).toBe(false)
  })

  it("Decentraland's own sites have it and are not asked", async () => {
    const fetched = vi.fn(async () => new Response(null, { status: 404 }))
    vi.stubGlobal('fetch', fetched)
    expect(await signInPageMissing('decentraland.org')).toBe(false)
    expect(await signInPageMissing('decentraland.zone')).toBe(false)
    expect(fetched).not.toHaveBeenCalled()
  })
})
