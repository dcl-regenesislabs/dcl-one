import { PREF } from '@explorer-core/lib/prefs'
// The home a player sets from the map is the home the session uses next: the lobby's home card and
// "Skip goes home" read the engine's answer before the snapshot the web build took at boot.
import { act, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { DEFAULT_REALM } from '@hud-host'
import { FakeDriver, enterAsGuest, renderSession } from '../harness'

describe('home in the session', () => {
  it('uses a home set from the map over the boot snapshot', async () => {
    const h = renderSession()
    Object.assign(h.driver, { homeScene: () => ({ realm: 'boot-home.dcl.eth', parcel: '1,1', pinned: true }) })
    await enterAsGuest(h)
    expect(h.session().homeScene()).toEqual({ realm: 'boot-home.dcl.eth', parcel: '1,1', pinned: true })

    act(() => h.session().map.setHome(DEFAULT_REALM, { x: -20, y: 60 }))
    expect(h.driver.last('setHomeScene')).toEqual({ kind: 'setHomeScene', realm: DEFAULT_REALM, parcel: { x: -20, y: 60 } })
    expect(h.session().map.home).toEqual({ realm: null, parcel: '-20,60', pinned: true })
    expect(h.session().homeScene()).toEqual({ realm: null, parcel: '-20,60', pinned: true })

    // the engine's answer stands, whatever the page showed
    act(() => h.driver.emit({ kind: 'homeScene', realm: 'mansion.dcl.eth', parcel: { x: 0, y: 0 }, pinned: true, pinnable: true }))
    expect(h.session().map.home).toEqual({ realm: 'mansion.dcl.eth', parcel: '0,0', pinned: true })
  })

  it('offers Set as Home only once the engine says a home can be pinned', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    expect(h.session().map.canPinHome).toBe(false)

    act(() => h.driver.emit({ kind: 'homeScene', realm: DEFAULT_REALM, parcel: { x: 3, y: 4 }, pinned: true, pinnable: false }))
    expect(h.session().map.home).toEqual({ realm: null, parcel: '3,4', pinned: true })
    expect(h.session().map.canPinHome).toBe(false)

    act(() => h.driver.emit({ kind: 'homeScene', realm: DEFAULT_REALM, parcel: { x: 3, y: 4 }, pinned: true, pinnable: true }))
    expect(h.session().map.canPinHome).toBe(true)
  })

  it('takes the home back, and holds no home once the engine says the account has none', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().map.setHome(DEFAULT_REALM, { x: -20, y: 60 }))
    act(() => h.session().map.clearHome())
    expect(h.driver.last('clearHomeScene')).toEqual({ kind: 'clearHomeScene' })
    expect(h.session().map.home).toEqual({ realm: null, parcel: '0,0', pinned: false })

    act(() => h.driver.emit({ kind: 'homeScene', realm: DEFAULT_REALM, parcel: { x: 0, y: 0 }, pinned: false, pinnable: true }))
    expect(h.session().map.home).toEqual({ realm: null, parcel: '0,0', pinned: false })
  })

  it("asks for the home again once the sign-in lands, so Skip goes to the signed-in account's", async () => {
    const driver = new FakeDriver()
    let signedIn = (): void => {}
    driver.loginGuest = () => {
      driver.calls.push('loginGuest')
      return new Promise<void>((resolve) => (signedIn = resolve))
    }
    const h = renderSession(undefined, driver)
    await waitFor(() => expect(h.session().login.status).not.toBe('loading'))
    act(() => h.session().login.exploreAsGuest())
    await waitFor(() => expect(driver.calls).toContain('loginGuest'))
    expect(driver.sentOf('getHomeScene')).toHaveLength(1)
    act(() => driver.emit({ kind: 'homeScene', realm: 'theirs.dcl.eth', parcel: { x: 5, y: 6 }, pinned: true, pinnable: true }))
    expect(h.session().homeScene()).toEqual({ realm: 'theirs.dcl.eth', parcel: '5,6', pinned: true })

    await act(async () => signedIn())
    await waitFor(() => expect(h.session().login.busy).toBe(false))
    expect(driver.sentOf('getHomeScene')).toHaveLength(2)
    act(() => driver.emit({ kind: 'homeScene', realm: DEFAULT_REALM, parcel: { x: 0, y: 0 }, pinned: false, pinnable: true }))
    expect(h.session().homeScene()).toEqual({ realm: null, parcel: '0,0', pinned: false })

    act(() => h.session().pickDestination(null))
    expect(driver.last('teleport')).toMatchObject({ kind: 'teleport', realm: DEFAULT_REALM, x: 0, y: 0 })
  })

  it('the lobby stage is ready once the engine says so, and again only after the lobby is closed and reopened', async () => {
    const h = renderSession()
    await enterAsGuest(h)
    act(() => h.session().setEngineViewport('lobby', { x: 0, y: 0, width: 10, height: 10 }, 1))
    act(() => h.driver.emit({ kind: 'lobbyStageReady' }))
    await waitFor(() => expect(h.session().lobbyStageReady).toBe(true))
    act(() => h.session().setEngineViewport('lobby', null))
    expect(h.session().lobbyStageReady).toBe(false)
  })

  it('shows the stored look while the engine offers it, else the default one, and keeps the stored choice', async () => {
    localStorage.setItem(PREF.lobbyStagePreset, 'halloween-2026')
    localStorage.removeItem(PREF.lobbyStageOffered)
    try {
      const h = renderSession()
      await enterAsGuest(h)
      // nothing offered is known yet: no look, and the scene is told the stored choice
      expect(h.session().lobbyStage).toMatchObject({ preset: null, offered: [] })
      act(() => h.session().setEngineViewport('lobby', { x: 0, y: 0, width: 10, height: 10 }, 1))
      expect(h.driver.last('engineViewport')).toMatchObject({ region: 'lobby', stagePreset: 'halloween-2026' })

      act(() => h.driver.emit({ kind: 'lobbyStagePresets', ids: ['holidays-2026', 'game-world', 'not-a-look'] }))
      await waitFor(() => expect(h.session().lobbyStage.preset).toBe('holidays-2026'))
      expect(h.session().lobbyStage.offered).toEqual(['holidays-2026', 'game-world'])
      expect(localStorage.getItem(PREF.lobbyStagePreset)).toBe('halloween-2026')
      expect(JSON.parse(localStorage.getItem(PREF.lobbyStageOffered)!)).toEqual(['holidays-2026', 'game-world'])

      // offered again, the stored look is back
      act(() => h.driver.emit({ kind: 'lobbyStagePresets', ids: ['game-world', 'halloween-2026', 'holidays-2026'] }))
      await waitFor(() => expect(h.session().lobbyStage.preset).toBe('halloween-2026'))

      act(() => h.session().lobbyStage.set({ preset: 'game-world' }))
      await waitFor(() => expect(h.session().lobbyStage.preset).toBe('game-world'))
      expect(localStorage.getItem(PREF.lobbyStagePreset)).toBe('game-world')
      expect(h.driver.last('engineViewport')).toMatchObject({ region: 'lobby', stagePreset: 'game-world' })

      // an answer with no look in it changes nothing
      act(() => h.driver.emit({ kind: 'lobbyStagePresets', ids: [] }))
      expect(h.session().lobbyStage.offered).toEqual(['game-world', 'halloween-2026', 'holidays-2026'])
    } finally {
      localStorage.removeItem(PREF.lobbyStagePreset)
      localStorage.removeItem(PREF.lobbyStageOffered)
    }
  })

  it('draws the stand-in from the looks remembered from the session before', async () => {
    localStorage.setItem(PREF.lobbyStageOffered, JSON.stringify(['holidays-2026', 'game-world']))
    try {
      const h = renderSession()
      await enterAsGuest(h)
      expect(h.session().lobbyStage).toMatchObject({ preset: 'holidays-2026', offered: ['holidays-2026', 'game-world'] })
    } finally {
      localStorage.removeItem(PREF.lobbyStageOffered)
    }
  })

  it('reads a boot snapshot saved on the default realm as Genesis City, on the map too, before the engine answers', async () => {
    const driver = new FakeDriver()
    Object.assign(driver, { homeScene: () => ({ realm: DEFAULT_REALM, parcel: '3,4', pinned: true }) })
    const h = renderSession(undefined, driver)
    await waitFor(() => expect(h.session().map.home).toEqual({ realm: null, parcel: '3,4', pinned: true }))
    expect(h.session().homeScene()).toEqual({ realm: null, parcel: '3,4', pinned: true })
    expect(driver.last('getHomeScene')).toBeUndefined()
  })
})
