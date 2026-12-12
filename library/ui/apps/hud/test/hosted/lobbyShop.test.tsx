// DOMAIN: where the HUD's Shop buttons go (the navigation bar's, the lobby's pill, the top navigation's Shop tab over the
// startup lobby): the in-world Shop where the host runs it, or in the mock HUD, else the web Shop in a new tab; and the Shop
// tab's round trip through another page over the startup lobby.
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, renderHook } from '@testing-library/react'
import { menuPageRoute } from '../../features/menu/menuPageRoute'
import { useEngineSession } from '../../features/session/useEngineSession'
import { FakeDriver } from '../harness'

// The host's capability, as each test says: the module reads it where it is asked.
const host = vi.hoisted(() => ({ inWorldShop: false }))
vi.mock('@hud-host', async (importOriginal) => {
  const real = await importOriginal<Record<string, unknown>>()
  return {
    ...real,
    get IN_WORLD_SHOP() {
      return host.inWorldShop
    }
  }
})
import { openWebShop, shopInWorld } from '../../features/shop/whereShopOpens'

afterEach(() => {
  history.replaceState(null, '', location.pathname)
  vi.restoreAllMocks()
})

describe('where the Shop buttons go', () => {
  it('is the in-world Shop on a host that runs it, and the web Shop on one that doesn’t, on an ordinary page', () => {
    host.inWorldShop = true
    expect(shopInWorld()).toBe(true)
    host.inWorldShop = false
    expect(shopInWorld()).toBe(false)
  })

  it('is the in-world Shop in the mock HUD (`?mock=1`), even on a host without one', () => {
    host.inWorldShop = false
    history.replaceState(null, '', `${location.pathname}?mock=1`)
    expect(shopInWorld()).toBe(true)
  })

  it('opens the web Shop in a new tab, with its tracking, and nothing to reach back', () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    openWebShop()
    expect(open).toHaveBeenCalledWith(expect.stringMatching(/\/shop(\?|$)/), '_blank', 'noopener')
  })
})

describe('the Shop tab over the startup lobby', () => {
  it('goes where the lobby’s pill goes, and LOBBY and pages with no destination behave as before', () => {
    expect(menuPageRoute('lobby', 'shop', true)).toBe('toggle')
    expect(menuPageRoute('lobby', 'shop', false)).toBe('webShop')
    expect(menuPageRoute('lobby', 'map', false)).toBe('toggle')
    expect(menuPageRoute('lobby', 'lobby', true)).toBe('closeAll')
    expect(menuPageRoute('lobby', 'create', true)).toBe('drop')
    // In the world, every tab toggles its page, the Shop's included.
    expect(menuPageRoute('world', 'shop', false)).toBe('toggle')
  })

  it('opens the Shop again after another page was opened from it', async () => {
    const { result } = await act(async () => renderHook(() => useEngineSession(() => new FakeDriver())))
    // Shop, then Map from its top navigation, then Shop again: each a toggle the startup lobby lets through.
    for (const page of ['shop', 'map', 'shop']) expect(menuPageRoute('lobby', page, true)).toBe('toggle')
    act(() => result.current.shop.toggle())
    expect(result.current.shop.open).toBe(true)
    act(() => result.current.map.toggle())
    expect(result.current.map.open).toBe(true)
    expect(result.current.shop.open).toBe(false)
    act(() => result.current.shop.toggle())
    expect(result.current.shop.open).toBe(true)
    expect(result.current.map.open).toBe(false)
  })
})
