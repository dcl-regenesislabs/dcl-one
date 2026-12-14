// A wallet sign-in made by the shell page itself, for an origin with no sign-in page beside it: a
// build served from the package CDN (a pull request's preview), where `/auth/login` is a 404 and
// the identity the sign-in page keeps belongs to another origin. The browser wallet signs the same
// delegation the sign-in page asks it for, and the shell keeps the identity for its own tab
// (src/shell/main.ts in the host, features/auth/sso.ts storeTabLogin).
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils.js'
import { newEphemeralDelegation, signedIdentity } from '../features/auth/guest'
import type { AuthIdentity, LoginMethod } from '../features/auth/sso'
import { DECENTRALAND_DOMAINS } from '../lib/gateway'
import { personalSigner } from './sign'

/** A sign-in made here lasts a day: its origin is shared with pages that are not the Explorer's, so
 *  the key is kept for one tab and a short while. The sign-in page's own lasts 30 days. */
export const WALLET_IDENTITY_LIFETIME_MS = 24 * 3600 * 1000

/** How long the wallet has to answer. A locked or dismissed extension can leave a request open for
 *  good, and the methods screen waits on this sign-in. */
export const WALLET_ANSWER_TIMEOUT_MS = 3 * 60 * 1000

const SIGN_IN_PAGE = '/auth/login'
const PROBE_TIMEOUT_MS = 4000

/**
 * Whether this origin has no sign-in page. Decentraland's own sites have it and are not asked. On
 * any other origin only the page's 404 says so: there the redirect would end on that 404. Any other
 * answer, or none in time, keeps the redirect.
 */
export async function signInPageMissing(hostname: string = location.hostname): Promise<boolean> {
  if (DECENTRALAND_DOMAINS.includes(hostname)) return false
  try {
    const response = await fetch(SIGN_IN_PAGE, { method: 'HEAD', cache: 'no-store', signal: AbortSignal.timeout(PROBE_TIMEOUT_MS) })
    return response.status === 404
  } catch {
    return false
  }
}

/** Why a wallet sign-in came to nothing: that wallet is not in this browser, the player declined
 *  its request, the wallet left it unanswered, the method needs the sign-in page (a social account,
 *  WalletConnect, or no method at all), or anything else. */
export type WalletLoginErrorCode = 'no-wallet' | 'declined' | 'unanswered' | 'unsupported' | 'failed'

export class WalletLoginError extends Error {
  constructor(readonly code: WalletLoginErrorCode) {
    super(`wallet sign-in: ${code}`)
    this.name = 'WalletLoginError'
  }
}

/** The code of a failed `walletSignIn`; `failed` for anything else thrown. */
export function walletLoginErrorCode(error: unknown): WalletLoginErrorCode {
  return error instanceof WalletLoginError ? error.code : 'failed'
}

interface Wallet {
  request(args: { method: string; params?: unknown[] }): Promise<unknown>
}
interface Announced {
  info?: { rdns?: string }
  provider?: Wallet
}

// The methods a wallet extension answers: the name it announces itself under (EIP-6963), and the
// flag an extension that only sets `window.ethereum` names itself with.
const EXTENSIONS: Partial<Record<LoginMethod, { rdns: string; flag: string }>> = {
  metamask: { rdns: 'io.metamask', flag: 'isMetaMask' },
  coinbase: { rdns: 'com.coinbase.wallet', flag: 'isCoinbaseWallet' }
}

// The extensions answer the request as it is dispatched, so the list is whole on return.
function announcedWallets(): Map<string, Wallet> {
  const found = new Map<string, Wallet>()
  const hear = (event: Event): void => {
    const detail = (event as CustomEvent<Announced | undefined>).detail
    if (typeof detail?.info?.rdns === 'string' && detail.provider != null) found.set(detail.info.rdns, detail.provider)
  }
  window.addEventListener('eip6963:announceProvider', hear)
  window.dispatchEvent(new Event('eip6963:requestProvider'))
  window.removeEventListener('eip6963:announceProvider', hear)
  return found
}

// The extension the method names: the one announcing itself under that name, else the page's
// `window.ethereum` when it says it is that wallet. Another wallet's is never asked in its place.
function browserWallet(extension: { rdns: string; flag: string }): Wallet | null {
  const announced = announcedWallets().get(extension.rdns)
  if (announced != null) return announced
  const injected = (window as { ethereum?: Wallet & Record<string, unknown> }).ethereum
  return injected != null && injected[extension.flag] === true ? injected : null
}

// EIP-1193's "user rejected the request"
function declined(error: unknown): boolean {
  return (error as { code?: unknown } | null)?.code === 4001
}

async function signWith(wallet: Wallet): Promise<AuthIdentity> {
  try {
    const accounts = await wallet.request({ method: 'eth_requestAccounts' })
    const account: unknown = Array.isArray(accounts) ? accounts[0] : null
    if (typeof account !== 'string' || !/^0x[0-9a-fA-F]{40}$/.test(account)) throw new WalletLoginError('failed')
    const delegation = newEphemeralDelegation(WALLET_IDENTITY_LIFETIME_MS)
    const message = `0x${bytesToHex(utf8ToBytes(delegation.payload))}`
    const signature = await wallet.request({ method: 'personal_sign', params: [message, account] })
    // the account that signed is the one connected: another (the player switched meanwhile), or a
    // contract wallet's signature, would make an identity no server takes
    if (typeof signature !== 'string' || personalSigner(delegation.payload, signature) !== account.toLowerCase()) throw new WalletLoginError('failed')
    return signedIdentity(delegation, account.toLowerCase(), signature)
  } catch (error) {
    if (error instanceof WalletLoginError) throw error
    throw new WalletLoginError(declined(error) ? 'declined' : 'failed')
  }
}

/**
 * Sign `method`'s account in with its browser extension: it connects, then signs a new ephemeral
 * key's delegation. Fails with a WalletLoginError; one that gave up on a wallet that did not answer
 * takes nothing from an answer that comes later.
 */
export async function walletSignIn(method?: LoginMethod, timeoutMs: number = WALLET_ANSWER_TIMEOUT_MS): Promise<AuthIdentity> {
  const extension = method != null ? EXTENSIONS[method] : undefined
  if (extension == null) throw new WalletLoginError('unsupported')
  const wallet = browserWallet(extension)
  if (wallet == null) throw new WalletLoginError('no-wallet')
  let timer: ReturnType<typeof setTimeout> | undefined
  const unanswered = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new WalletLoginError('unanswered')), timeoutMs)
  })
  const signed = signWith(wallet)
  // given up on: its late failure has no one to tell
  signed.catch(() => {})
  try {
    return await Promise.race([signed, unanswered])
  } finally {
    clearTimeout(timer)
  }
}
