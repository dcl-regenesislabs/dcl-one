import { act, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { AuthIdentity } from '@explorer-core/features/auth/sso'
import { shellCommerceMessage } from '@explorer-core/features/shop/commerceAnalytics'
import { pending, sessionId } from '@explorer-core/lib/analytics'
import { FakeDriver, renderSession } from '../harness'

vi.mock('@explorer-core/lib/shell', async (importOriginal) => ({
  ...await importOriginal<typeof import('@explorer-core/lib/shell')>(),
  inShell: true,
  shellRequest: vi.fn(async () => null)
}))

const EMAIL_WALLET = `0x${'a1'.repeat(20)}`
const GUEST_WALLET = `0x${'b2'.repeat(20)}`
const EMAIL_IDENTITY: AuthIdentity = {
  ephemeralIdentity: { address: `0x${'c3'.repeat(20)}`, publicKey: '0x04' },
  expiration: new Date(Date.now() + 3_600_000).toISOString(),
  authChain: [{ type: 'SIGNER', payload: EMAIL_WALLET, signature: '' }]
}

class CommerceDriver extends FakeDriver {
  emailApproval = Promise.resolve()

  async emailSendCode(): Promise<void> {}

  async emailVerify(): Promise<AuthIdentity> {
    return EMAIL_IDENTITY
  }

  async loginEmail(): Promise<void> {
    this.calls.push('loginEmail')
    await this.emailApproval
  }

  async loginPersistentGuest(): Promise<string> {
    this.calls.push('loginPersistentGuest')
    return GUEST_WALLET
  }
}

function send(account: string, event: Parameters<typeof shellCommerceMessage>[1], properties: Record<string, unknown> = {}): void {
  window.dispatchEvent(new MessageEvent('message', {
    source: window.parent,
    origin: location.origin,
    data: shellCommerceMessage(account, event, properties)
  }))
}

const queued = (from: number, event: string) => pending().slice(from).filter((entry) => entry.event === event)

describe('hosted commerce signed-in account', () => {
  it('accepts a cold email login only after the engine confirms it, before the profile arrives', async () => {
    const driver = new CommerceDriver()
    let approve!: () => void
    driver.emailApproval = new Promise((resolve) => { approve = resolve })
    const h = renderSession({ userId: null }, driver)
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length
    const event = 'Shop Completed Purchase'
    await act(() => h.session().login.sendEmailCode('player@example.com'))
    await act(() => h.session().login.verifyEmailCode('player@example.com', '123456'))
    await waitFor(() => expect(driver.calls).toContain('loginEmail'))
    send(EMAIL_WALLET, event, { items_count: 7 })
    expect(queued(from, event)).toEqual([])

    await act(async () => approve())
    await waitFor(() => expect(h.session().login.authenticated).toBe(true))
    expect(h.session().login.account).toBeNull()
    expect(h.session().profile.data).toBeNull()
    send(EMAIL_WALLET.toUpperCase(), event, { items_count: 2, wallet: EMAIL_WALLET, order_id: 'private' })

    const entries = queued(from, event)
    expect(entries.map((entry) => entry.properties)).toEqual([{ items_count: 2, platform: 'explorer', session_id: sessionId() }])
    expect(JSON.stringify(entries)).not.toContain(EMAIL_WALLET)
  })

  it('accepts a cold persistent guest without a stored account or profile snapshot', async () => {
    const h = renderSession({ userId: null }, new CommerceDriver())
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().login.authenticated).toBe(true))
    expect(h.session().login.account).toBeNull()
    expect(h.session().profile.data).toBeNull()
    send(GUEST_WALLET, 'Shop Completed Buy Credits', { credits: 40, provider: 'stripe', wallet: GUEST_WALLET })

    expect(queued(from, 'Shop Completed Buy Credits').map((entry) => entry.properties)).toEqual([
      { credits: 40, provider: 'stripe', platform: 'explorer', session_id: sessionId() }
    ])
  })

  it('uses the engine profile as a fallback for an accepted login without an address', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    const from = pending().length
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().login.authenticated).toBe(true))
    expect(h.driver.sentOf('getProfile')).toHaveLength(1)
    send(GUEST_WALLET, 'donation_started')
    expect(queued(from, 'donation_started')).toEqual([])

    h.driver.emit({ kind: 'profile', profile: { address: GUEST_WALLET, name: 'Guest', hasClaimedName: false, isGuest: true } })
    send(GUEST_WALLET, 'donation_started')
    expect(queued(from, 'donation_started').map((entry) => entry.properties)).toEqual([{ session_id: sessionId() }])
  })

  it('rejects stale shell outcomes during sign-out and after switching to a new wallet', async () => {
    const h = renderSession({ userId: null }, new CommerceDriver())
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().login.authenticated).toBe(true))
    const from = pending().length
    send(GUEST_WALLET, 'donation_ended', { outcome: 'sent' })

    act(() => h.session().logout())
    await waitFor(() => expect(h.session().login.authenticated).toBe(false))
    send(GUEST_WALLET, 'donation_ended', { outcome: 'failed' })
    send(EMAIL_WALLET, 'donation_ended', { outcome: 'failed' })
    await act(() => h.session().login.verifyEmailCode('player@example.com', '123456'))
    await waitFor(() => expect(h.session().login.authenticated).toBe(true))
    h.driver.emit({ kind: 'profile', profile: { address: GUEST_WALLET, name: 'Previous', hasClaimedName: false, isGuest: true } })
    send(GUEST_WALLET, 'donation_ended', { outcome: 'failed' })
    send(EMAIL_WALLET, 'donation_ended', { outcome: 'unknown', wallet: EMAIL_WALLET, transaction_hash: 'private' })

    expect(queued(from, 'donation_ended').map((entry) => entry.properties)).toEqual([
      { outcome: 'sent', session_id: sessionId() },
      { outcome: 'unknown', session_id: sessionId() }
    ])
  })
})
