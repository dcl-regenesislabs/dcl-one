// DOMAIN: the page→shell protocol behind an account sign-in on the web — the methods screen posts
// `bevy-shell:auth-login` and the shell leaves for the sign-in page, or, where its origin has none,
// signs in with the browser wallet and loads the page again. It answers only a wallet sign-in that
// came to nothing (`bevy-shell:auth-login-failed`): the reason is told and the methods work again.

import { describe, expect, it, vi } from 'vitest'
import { act, waitFor } from '@testing-library/react'
import { screenViewed } from '@explorer-core/lib/analytics'
import { postToShell } from '@explorer-core/lib/shell'
import { renderSession } from '../harness'

const shell = vi.hoisted(() => ({ handlers: new Map<string, (message: Record<string, unknown>) => void>() }))
vi.mock('@explorer-core/lib/shell', () => ({
  inShell: true,
  postToShell: vi.fn(),
  shellRequest: vi.fn(async () => null),
  onShellMessage: (type: string, handler: (message: Record<string, unknown>) => void) => {
    shell.handlers.set(type, handler)
    return () => shell.handlers.delete(type)
  }
}))

const showToast = vi.hoisted(() => vi.fn())
vi.mock('../../design', async (original) => ({ ...(await original<object>()), showToast }))
vi.mock('@explorer-core/lib/analytics', async (original) => ({ ...(await original<object>()), screenViewed: vi.fn() }))

const signIns = (): unknown[] => vi.mocked(postToShell).mock.calls.map(([m]) => m).filter((m) => m.type === 'bevy-shell:auth-login')
const failed = (code: unknown): void => act(() => shell.handlers.get('bevy-shell:auth-login-failed')?.({ type: 'bevy-shell:auth-login-failed', code }))

describe('an account sign-in the shell makes with the browser wallet', () => {
  it('a failed one says why and lets the player pick a method again', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))

    act(() => h.session().login.startWithAccount('metamask'))
    expect(signIns()).toEqual([expect.objectContaining({ type: 'bevy-shell:auth-login', loginMethod: 'metamask' })])
    // the shell is at it: another pick starts nothing
    act(() => h.session().login.startWithAccount('google'))
    expect(signIns()).toHaveLength(1)

    failed('declined')
    expect(showToast).toHaveBeenLastCalledWith('The wallet request was declined.', { tone: 'error' })
    expect(screenViewed).toHaveBeenLastCalledWith('AUTH_ERROR', { error: 'wallet sign-in: declined' })
    act(() => h.session().login.startWithAccount('google'))
    expect(signIns()).toHaveLength(2)

    failed('unsupported')
    expect(showToast).toHaveBeenLastCalledWith('This sign-in option is not available on this page. Use MetaMask or Coinbase instead.', { tone: 'error' })
    failed('no-wallet')
    expect(showToast).toHaveBeenLastCalledWith('That wallet was not found in this browser. Install its extension and try again.', { tone: 'error' })
    // the wallet left the request open: the shell gave it up, and the methods are not left waiting
    failed('unanswered')
    expect(showToast).toHaveBeenLastCalledWith('The wallet did not answer. Open it and try again.', { tone: 'error' })
    // a code this page does not know reads as the general failure
    failed('something-new')
    expect(showToast).toHaveBeenLastCalledWith('Could not sign in with the wallet. Try again in a moment.', { tone: 'error' })
    expect(screenViewed).toHaveBeenLastCalledWith('AUTH_ERROR', { error: 'wallet sign-in: failed' })
  })
})
