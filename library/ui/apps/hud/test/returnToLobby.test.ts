import { beforeEach, describe, expect, it, vi } from 'vitest'

const { shell, postToShell, reloadPage } = vi.hoisted(() => ({ shell: { inside: false }, postToShell: vi.fn(), reloadPage: vi.fn() }))
vi.mock('@explorer-core/lib/shell', async (original) => ({
  ...(await original<object>()),
  get inShell() {
    return shell.inside
  },
  postToShell
}))
vi.mock('@explorer-core/lib/reloadPage', () => ({ reloadPage }))

const { returnToLobby } = await import('../features/gate/returnToLobby')

const ACCOUNT_KEY = 'single-sign-on-0x00000000000000000000000000000000000000aa'

beforeEach(() => {
  shell.inside = false
  postToShell.mockReset()
  reloadPage.mockReset()
  localStorage.clear()
  history.replaceState(null, '', '/play/?position=10,20')
})

// DOMAIN: Connection Error's Continue — back to the lobby, still signed in.
describe('returning to the lobby', () => {
  it('drops the place and loads the page again, keeping the stored sign-in', () => {
    localStorage.setItem(ACCOUNT_KEY, '{}')
    returnToLobby()
    expect(location.search).not.toContain('position')
    expect(reloadPage).toHaveBeenCalledTimes(1)
    expect(localStorage.getItem(ACCOUNT_KEY)).toBe('{}')
  })

  it('inside the shell it asks the shell', () => {
    shell.inside = true
    returnToLobby()
    expect(postToShell).toHaveBeenCalledWith({ type: 'bevy-shell:lobby' })
    expect(reloadPage).not.toHaveBeenCalled()
  })
})
