import { expectConsoleOutput } from '@explorer-core/test/console'
import { act, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { LaunchHostOptions } from '@explorer-core/engine/engineRpc'
import { FakeDriver, renderSession, type Harness } from '../harness'

// The web engine: launched by the page, which reads the terms state before it does.
class LaunchRecordingDriver extends FakeDriver {
  hosts: Array<LaunchHostOptions | undefined> = []
  constructor(private readonly terms: boolean | null) {
    super()
    this.welcome = null
  }
  launch(_realm?: string, _position?: string, host?: LaunchHostOptions): void {
    this.hosts.push(host)
  }
  termsAccepted(): boolean | null {
    return this.terms
  }
}

// A driver whose getWelcome the test answers itself.
function manual(): FakeDriver {
  const driver = new FakeDriver()
  driver.welcome = null
  return driver
}

async function signIn(h: Harness): Promise<void> {
  await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
  act(() => h.session().login.exploreAsGuest())
  await waitFor(() => expect(h.session().login.busy).toBe(false))
  await waitFor(() => expect(h.driver.sentOf('getWelcome')).toHaveLength(1))
}

async function withUrl(search: string, run: () => Promise<void>): Promise<void> {
  const url = new URL(location.href)
  history.replaceState(null, '', search)
  try {
    await run()
  } finally {
    history.replaceState(null, '', url.pathname + url.search)
  }
}

describe('welcome page', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })
  it('shows for a new account after sign-in, then goes straight in (no lobby) once accepted', async () => {
    const h = renderSession(undefined, manual())
    await signIn(h)
    // the lobby waits for the answer, behind the bare stage
    expect(h.session().phase).toBe('welcome')
    expect(h.session().welcome.pending).toBe(true)

    h.driver.emit({ kind: 'welcome', terms: true, newProfile: true })
    await waitFor(() => expect(h.session().phase).toBe('welcome'))
    // the page shows the name the new profile offers
    expect(h.driver.sentOf('getProfile')).toHaveLength(1)
    const offered = { address: '0xguest', name: 'MicaGreywood', hasClaimedName: false, isGuest: true }
    h.driver.emit({ kind: 'profile', profile: offered })
    act(() => h.session().welcome.openLegal('terms'))
    expect(h.driver.last('openLegal')).toEqual({ kind: 'openLegal', doc: 'terms' })

    act(() => h.session().welcome.accept('NewName'))
    expect(h.driver.last('acceptWelcome')).toEqual({ kind: 'acceptWelcome', name: 'NewName' })
    expect(h.session().welcome.saving).toBe(true)

    h.driver.emit({ kind: 'welcomeAccepted', ok: true })
    // a new account made here skips the lobby: it travels to its home (Genesis Plaza) at once
    await waitFor(() => expect(h.session().phase).toBe('entering'))
    expect(h.driver.last('teleport')).toMatchObject({ x: 0, y: 0 })
    // the page's read held the offered name: the chosen one is read again, and the Me panel shows it
    expect(h.session().profile.data?.name).toBe('MicaGreywood')
    expect(h.driver.sentOf('getProfile')).toHaveLength(2)
    h.driver.emit({ kind: 'profile', profile: { ...offered, name: 'NewName' } })
    await waitFor(() => expect(h.session().profile.data?.name).toBe('NewName'))
  })

  it('runs a PLAY AS GUEST clicked before the engine was ready once it is', async () => {
    class BootingDriver extends FakeDriver {
      ready = false
      engineReady(): boolean {
        return this.ready
      }
      launch(): void {
        this.calls.push('launch')
      }
    }
    const driver = new BootingDriver()
    driver.welcome = null
    const h = renderSession({ userId: null }, driver)
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    expect(h.session().login.engineReady).toBe(false)
    act(() => h.session().login.exploreAsGuest())
    expect(h.session().login.acceptQueued).toBe(true)
    expect(driver.calls.filter((c) => /login|launch/i.test(c) && c !== 'getPreviousLogin')).toEqual([])
    driver.ready = true
    await waitFor(() => expect(h.session().login.acceptQueued).toBe(false))
    await waitFor(() => expect(driver.calls).toContain('loginGuest'))
    expect(driver.calls).toContain('launch')
  })

  // A failed guest sign-in leaves nothing for the account signed in next on the page: it gets its own page.
  it('shows the page to an account signed in after a failed guest sign-in', async () => {
    expectConsoleOutput('error', [['[login] post-launch login failed:', new Error('guest wallet unavailable')]])
    class FailingGuestNative extends FakeDriver {
      async loginGuest(): Promise<void> {
        throw new Error('guest wallet unavailable')
      }
      async loginNew(): Promise<void> {
        this.calls.push('loginNew')
      }
    }
    const driver = new FailingGuestNative()
    driver.welcome = null
    const h = renderSession({ userId: null }, driver)
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(h.session().login.error).toBe('guest wallet unavailable'))
    expect(h.session().login.authenticated).toBe(false)

    act(() => h.session().login.startWithAccount())
    await waitFor(() => expect(h.driver.sentOf('getWelcome')).toHaveLength(1))
    expect(h.session().login.authenticated).toBe(true)
    h.driver.emit({ kind: 'welcome', terms: true, newProfile: true })
    await waitFor(() => expect(h.session().welcome.pending).toBe(false))
    expect(h.driver.sentOf('acceptWelcome')).toEqual([])
  })

  it('stays on the page with the error when the save fails', async () => {
    const h = renderSession(undefined, manual())
    await signIn(h)
    h.driver.emit({ kind: 'welcome', terms: false, newProfile: true })
    await waitFor(() => expect(h.session().phase).toBe('welcome'))

    act(() => h.session().welcome.accept('NewName'))
    h.driver.emit({ kind: 'welcomeAccepted', ok: false, error: 'failed to deploy to server.' })
    await waitFor(() => expect(h.session().welcome.error).toBe('failed to deploy to server.'))
    expect(h.session().welcome.saving).toBe(false)
    expect(h.session().phase).toBe('welcome')
  })

  it('shows the lobby once there is nothing to accept', async () => {
    const h = renderSession(undefined, manual())
    await signIn(h)
    expect(h.session().phase).toBe('welcome')
    h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })
    await waitFor(() => expect(h.session().phase).toBe('lobby'))
  })

  it('travels to a realm link held for the terms once they are accepted', async () => {
    await withUrl('/?realm=foo.dcl.eth&position=3,4', async () => {
      const h = renderSession({ userId: null }, manual())
      await signIn(h)
      h.driver.emit({ kind: 'welcome', terms: true, newProfile: false })
      // an existing account has no terms step: they are accepted for it, with no page
      await waitFor(() => expect(h.driver.last('acceptWelcome')).toEqual({ kind: 'acceptWelcome', name: undefined }))
      expect(h.session().welcome.newProfile).toBe(false)
      expect(h.driver.sentOf('getProfile')).toHaveLength(0)
      h.driver.emit({ kind: 'welcomeAccepted', ok: true })
      await waitFor(() => expect(h.session().phase).toBe('entering'))
      expect(h.driver.last('teleport')).toMatchObject({ realm: 'foo.dcl.eth', x: 3, y: 4 })
    })
  })

  // Desktop: the engine holds the world on its home realm rather than enter a launch realm its rule
  // does not trust, and says so with realmHeld (lib/trustedRealm.ts). The launch gate let the realm
  // through before the session existed, so the session travels there, as for a link held for the terms.
  it('travels to a realm the engine held the world over, with nothing to accept', async () => {
    await withUrl('/?realm=https%3A%2F%2Frealm.example&realmHeld=1', async () => {
      const h = renderSession({ userId: null }, manual())
      await signIn(h)
      expect(h.driver.sentOf('changeRealm')).toHaveLength(0)
      h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })
      await waitFor(() => expect(h.driver.last('changeRealm')).toMatchObject({ realm: 'https://realm.example' }))
    })
  })

  it('travels to a realm the engine held the world over once the terms are accepted', async () => {
    await withUrl('/?realm=https%3A%2F%2Frealm.example&position=3,4&realmHeld=1', async () => {
      const h = renderSession({ userId: null }, manual())
      await signIn(h)
      h.driver.emit({ kind: 'welcome', terms: true, newProfile: false })
      await waitFor(() => expect(h.driver.last('acceptWelcome')).toEqual({ kind: 'acceptWelcome', name: undefined }))
      expect(h.driver.sentOf('teleport')).toHaveLength(0)
      h.driver.emit({ kind: 'welcomeAccepted', ok: true })
      await waitFor(() => expect(h.driver.last('teleport')).toMatchObject({ realm: 'https://realm.example', x: 3, y: 4 }))
    })
  })

  it('keeps the realm the engine booted into: without the mark there is nowhere to travel', async () => {
    await withUrl('/?realm=https%3A%2F%2Frealm.example', async () => {
      const h = renderSession({ userId: null }, manual())
      await signIn(h)
      // the answer releases a held realm as it is handled (the two tests above): none is held here
      h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })
      expect(h.driver.sentOf('changeRealm')).toHaveLength(0)
      expect(h.driver.sentOf('teleport')).toHaveLength(0)
    })
  })

  it('travels to a held realm itself when no welcome page will', async () => {
    await withUrl('/?hud=0&guest=1&realm=https%3A%2F%2Frealm.example&realmHeld=1', async () => {
      const h = renderSession({ userId: null }, manual())
      await waitFor(() => expect(h.driver.last('changeRealm')).toMatchObject({ realm: 'https://realm.example' }))
      expect(h.driver.sentOf('getWelcome')).toHaveLength(0)
    })
  })

  // a link (or, on desktop, the realm the engine puts in the address) still shows Verifying, and a
  // new account its look and name, before the world: never the loading screen first
  it('a sign-in with a link shows Verifying, then a new account its page, then goes to the link', async () => {
    await withUrl('/?position=10,20', async () => {
      const driver = new LaunchRecordingDriver(false)
      const h = renderSession({ userId: null }, driver)
      await signIn(h)
      expect(h.session().phase).toBe('welcome')
      expect(h.session().welcome.pending).toBe(true)
      h.driver.emit({ kind: 'welcome', terms: true, newProfile: true })
      await waitFor(() => expect(h.session().welcome.newProfile).toBe(true))
      expect(h.session().phase).toBe('welcome')
      expect(h.driver.sentOf('teleport')).toHaveLength(0)
      act(() => h.session().welcome.accept('NovaRiver'))
      h.driver.emit({ kind: 'welcomeAccepted', ok: true })
      await waitFor(() => expect(h.session().phase).toBe('entering'))
      expect(h.driver.last('teleport')).toMatchObject({ x: 10, y: 20 })
    })
  })

  it('holds a web link for terms not yet accepted, and goes there once they are', async () => {
    await withUrl('/?position=10,20', async () => {
      const driver = new LaunchRecordingDriver(false)
      const h = renderSession({ userId: null }, driver)
      await signIn(h)
      expect(driver.hosts).toEqual([{ holdWorld: true }])
      h.driver.emit({ kind: 'welcome', terms: true, newProfile: false })
      await waitFor(() => expect(h.driver.sentOf('acceptWelcome')).toHaveLength(1))
      h.driver.emit({ kind: 'welcomeAccepted', ok: true })
      await waitFor(() => expect(h.session().phase).toBe('entering'))
      expect(h.driver.last('teleport')).toMatchObject({ x: 10, y: 20 })
    })
  })

  it('releases a held web link straight away when there is nothing to show', async () => {
    await withUrl('/?position=10,20', async () => {
      const driver = new LaunchRecordingDriver(false)
      const h = renderSession({ userId: null }, driver)
      await signIn(h)
      h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })
      await waitFor(() => expect(h.driver.last('teleport')).toMatchObject({ x: 10, y: 20 }))
    })
  })

  it("doesn't hold a web link once the terms are accepted", async () => {
    await withUrl('/?position=10,20', async () => {
      const driver = new LaunchRecordingDriver(true)
      const h = renderSession({ userId: null }, driver)
      await signIn(h)
      expect(driver.hosts).toEqual([undefined])
      h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })
      await waitFor(() => expect(h.session().welcome.terms).toBe(false))
      expect(h.driver.sentOf('teleport')).toHaveLength(0)
    })
  })

  it("doesn't hold a web link in preview, which can't release it", async () => {
    await withUrl('/?position=10,20&preview', async () => {
      const driver = new LaunchRecordingDriver(false)
      const h = renderSession({ userId: null }, driver)
      await signIn(h)
      expect(driver.hosts).toEqual([undefined])
      // the engine doesn't ask for the terms in preview
      h.driver.emit({ kind: 'welcome', terms: false, newProfile: false })
      await waitFor(() => expect(h.session().welcome.terms).toBe(false))
      expect(h.driver.sentOf('teleport')).toHaveLength(0)
    })
  })

  it('neither holds nor asks for the sites embed', async () => {
    await withUrl('/?hud=0&guest=1', async () => {
      const driver = new LaunchRecordingDriver(false)
      const h = renderSession({ userId: null }, driver)
      await waitFor(() => expect(driver.hosts).toHaveLength(1))
      await waitFor(() => expect(h.session().login.busy).toBe(false))
      expect(driver.hosts).toEqual([undefined])
      expect(h.driver.sentOf('getWelcome')).toHaveLength(0)
    })
  })

  it('forgets the page on sign-out', async () => {
    const h = renderSession(undefined, manual())
    await signIn(h)
    h.driver.emit({ kind: 'welcome', terms: true, newProfile: true })
    await waitFor(() => expect(h.session().phase).toBe('welcome'))
    act(() => h.session().logout())
    await waitFor(() => expect(h.session().phase).toBe('login'))
    expect(h.session().welcome.terms).toBe(false)
  })
})
