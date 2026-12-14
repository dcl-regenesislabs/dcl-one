// A scene's request to open the Shop on a section (openExplorerUi with EU_SHOP or EU_SHOP_NAMES):
// the session opens the Shop and reports it as the open menu page, which is the engine's answer to
// the scene, or refuses.
import { describe, it, expect, afterEach, vi } from 'vitest'
import { act, render, screen, waitFor } from '@testing-library/react'
import { renderSession, enterAsGuest, FakeDriver, type Harness } from '../harness'
import { openPopup, resetPopups, PopupHost } from '../../design'
import { lockInput } from '@explorer-core/lib/inputLock'
import { pending } from '@explorer-core/lib/analytics'
import type { PhotoModeSnapshot, ShopRequestMessage } from '@explorer-core/engine/protocol'

const host = vi.hoisted(() => ({ inWorldShop: true }))
vi.mock('@hud-host', async (original) => ({
  ...(await original<object>()),
  get IN_WORLD_SHOP() {
    return host.inWorldShop
  }
}))

const NAMES: ShopRequestMessage = { kind: 'shopRequest', id: 4, section: 'names' }

const refusals = (driver: FakeDriver): unknown[] => driver.sent.filter((m) => m.kind === 'shopRequestRefused')

async function world(sessionHost?: Parameters<typeof renderSession>[2]): Promise<Harness> {
  const h = sessionHost == null ? renderSession({ userId: null }) : renderSession({ userId: null }, new FakeDriver(), sessionHost)
  await enterAsGuest(h)
  return h
}

afterEach(() => {
  host.inWorldShop = true
  resetPopups()
  document.body.innerHTML = ''
})

describe('shop request domain', () => {
  it('opens the Shop on the section asked for and reports it as the open menu page', async () => {
    const h = await world()
    h.driver.clearSent()
    h.driver.emit(NAMES)
    await waitFor(() => expect(h.driver.last('uiFocus')).toMatchObject({ kind: 'uiFocus', covered: true, menu: 'Shop' }))
    expect(h.session().shop).toMatchObject({ open: true, request: NAMES })
    expect(refusals(h.driver)).toEqual([])
  })

  it('clears the scene section on close and records only player opens with their entry surface', async () => {
    const h = await world()
    const from = pending().length
    const openings = () => pending().slice(from).filter((entry) => entry.event === 'shop_section_opened')
    h.driver.emit(NAMES)
    await waitFor(() => expect(h.session().shop.open).toBe(true))
    expect(openings()).toEqual([])
    act(() => h.session().shop.toggle('start_menu'))
    await waitFor(() => expect(h.session().shop.request).toBeNull())
    expect(h.driver.last('uiFocus')).toMatchObject({ kind: 'uiFocus', covered: false, menu: null })
    expect(openings()).toEqual([])

    act(() => h.session().shop.toggle('start_menu'))
    expect(h.session().shop).toMatchObject({ open: true, request: null })
    expect(openings().map((entry) => entry.properties.source)).toEqual(['start_menu'])

    act(() => h.session().shop.toggle('lobby')) // closing the panel
    expect(openings()).toHaveLength(1)
    act(() => h.session().shop.toggle('lobby'))
    expect(openings().map((entry) => entry.properties.source)).toEqual(['start_menu', 'lobby'])
  })

  it('reports the Shop a player opened by hand as the open menu page too', async () => {
    const h = await world()
    act(() => h.session().shop.toggle())
    await waitFor(() => expect(h.driver.last('uiFocus')).toMatchObject({ kind: 'uiFocus', menu: 'Shop' }))
    expect(h.session().shop.request).toBeNull()
  })

  it('refuses as unavailable where the host has no in-world Shop', async () => {
    host.inWorldShop = false
    const h = await world()
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'unavailable' }])
    expect(h.session().shop.open).toBe(false)
  })

  it('refuses as busy while a popup is open', async () => {
    const h = await world()
    render(<PopupHost />)
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    expect(screen.getByText('a popup')).toBeTruthy()
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
    expect(h.session().shop.open).toBe(false)
  })

  it('refuses as busy while another panel is open, and leaves that panel open', async () => {
    const h = await world()
    h.driver.emit({ kind: 'systemAction', action: 'Places', pressed: true })
    expect(h.session().places.open).toBe(true)
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
    expect(h.session().places.open).toBe(true)
    expect(h.session().shop.open).toBe(false)
  })

  it('refuses as busy while the Shop is open by hand, and leaves it open with no section asked', async () => {
    const h = await world()
    act(() => h.session().shop.toggle())
    expect(h.session().shop.open).toBe(true)
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
    expect(h.session().shop.open).toBe(true)
    expect(h.session().shop.request).toBeNull()
  })

  it('refuses as busy when a panel key in the same tick opened that panel first, and leaves it open', async () => {
    const h = await world()
    // both messages are handled before the session renders again
    act(() => {
      h.driver.emit({ kind: 'systemAction', action: 'Places', pressed: true })
      h.driver.emit(NAMES)
    })
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
    expect(h.session().places.open).toBe(true)
    expect(h.session().shop.open).toBe(false)
  })

  it('refuses as busy while a text field holds the focus, and leaves the focus there', async () => {
    const h = await world()
    const input = document.createElement('input')
    document.body.appendChild(input)
    act(() => input.focus())
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
    expect(h.session().shop.open).toBe(false)
    expect(document.activeElement).toBe(input)
  })

  it('refuses as busy while input is locked', async () => {
    const h = await world()
    let unlock!: () => void
    act(() => {
      unlock = lockInput()
    })
    try {
      h.driver.emit(NAMES)
      expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
      expect(h.session().shop.open).toBe(false)
    } finally {
      act(() => unlock())
    }
  })

  it('refuses as busy in photo mode', async () => {
    const h = await world()
    const state: PhotoModeSnapshot = {
      active: true,
      hudHidden: false,
      cursorLocked: true,
      phase: 'idle',
      storageCurrent: 1,
      storageMax: 500,
      storageLoaded: true,
      event: 'none',
      eventSeq: 0,
      previewJpegBase64: '',
      message: ''
    }
    h.driver.emit({ kind: 'photoMode', state })
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
    expect(h.session().shop.open).toBe(false)
  })

  it('refuses as unavailable while the scene editor holds the HUD', async () => {
    const h = await world()
    act(() => h.session().editor.setMode('edit'))
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'unavailable' }])
    expect(h.session().shop.open).toBe(false)
  })

  it('refuses as busy before the world', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    h.driver.emit(NAMES)
    expect(refusals(h.driver)).toEqual([{ kind: 'shopRequestRefused', id: 4, reason: 'busy' }])
  })

  it('acts once on a request relayed again', async () => {
    const h = await world()
    h.driver.emit(NAMES)
    await waitFor(() => expect(h.session().shop.open).toBe(true))
    h.driver.emit(NAMES)
    expect(h.session().shop.open).toBe(true)
    expect(refusals(h.driver)).toEqual([])
  })
})

// Another HUD surface (the passport's SHOP) opening the Shop on an item: the session opens the Shop
// with the item for it, and drops the item once that Shop closes.
describe('shop opened on an item', () => {
  const HAT = 'urn:decentraland:matic:collections-v2:0x1111111111111111111111111111111111111111:3'

  it('opens the Shop with the item asked for, and clears it on close', async () => {
    const h = await world()
    act(() => h.session().shop.openItem?.(HAT, 'emote'))
    await waitFor(() => expect(h.driver.last('uiFocus')).toMatchObject({ kind: 'uiFocus', covered: true, menu: 'Shop' }))
    expect(h.session().shop).toMatchObject({ open: true, item: { urn: HAT, kind: 'emote' }, request: null })
    act(() => h.session().shop.toggle())
    await waitFor(() => expect(h.session().shop).toMatchObject({ open: false, item: null }))
  })

  it('makes each ask a new one, the same item included', async () => {
    const h = await world()
    act(() => h.session().shop.openItem?.(HAT, 'wearable'))
    const first = h.session().shop.item
    act(() => h.session().shop.openItem?.(HAT, 'wearable'))
    expect(h.session().shop.item).toEqual(first)
    expect(h.session().shop.item).not.toBe(first)
    expect(h.session().shop.open).toBe(true)
  })

  it('offers no opener where the host has no in-world Shop', async () => {
    host.inWorldShop = false
    const h = await world()
    expect(h.session().shop.openItem).toBeUndefined()
  })
})

// The passport's BUY: the host's purchase confirmation over the HUD for the item's collection line, the Shop left shut.
describe('shop item bought over the HUD', () => {
  const HAT = 'urn:decentraland:matic:collections-v2:0x1111111111111111111111111111111111111111:3'

  it("opens the host's purchase for the item's collection line, how BUY was pressed, and leaves the Shop shut", async () => {
    const openItemPurchase = vi.fn(async () => 'opened' as const)
    const h = await world({ openItemPurchase })
    const onBackpack = vi.fn()
    const life = new AbortController()
    let opening: unknown
    await act(async () => {
      opening = await h.session().shop.buyItem?.(HAT.replace('0x1111111111111111111111111111111111111111', '0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'), 'keyboard', onBackpack, life.signal)
    })
    expect(opening).toBe('opened')
    // the surface's Go to backpack goes to the host with the purchase, for as long as the surface lasts
    expect(openItemPurchase).toHaveBeenCalledWith({ contract: '0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', itemId: '3' }, 'keyboard', onBackpack, life.signal)
    expect(h.session().shop).toMatchObject({ open: false, item: null })
  })

  it("answers the host's busy and unavailable as they are", async () => {
    const openItemPurchase = vi.fn<() => Promise<'busy' | 'unavailable'>>().mockResolvedValueOnce('busy').mockResolvedValueOnce('unavailable')
    const h = await world({ openItemPurchase })
    expect(await h.session().shop.buyItem?.(HAT)).toBe('busy')
    expect(await h.session().shop.buyItem?.(HAT)).toBe('unavailable')
  })

  it('answers unavailable for a urn the Shop does not sell, without asking the host', async () => {
    const openItemPurchase = vi.fn(async () => 'opened' as const)
    const h = await world({ openItemPurchase })
    expect(await h.session().shop.buyItem?.('urn:decentraland:off-chain:base-avatars:eyebrows_00')).toBe('unavailable')
    expect(openItemPurchase).not.toHaveBeenCalled()
  })

  it('answers unavailable when the host throws or rejects', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const openItemPurchase = vi
      .fn<() => Promise<'opened'>>()
      .mockImplementationOnce(() => {
        throw new Error('no shell')
      })
      .mockRejectedValueOnce(new Error('gone'))
    const h = await world({ openItemPurchase })
    expect(await h.session().shop.buyItem?.(HAT)).toBe('unavailable')
    expect(await h.session().shop.buyItem?.(HAT)).toBe('unavailable')
    warn.mockRestore()
  })

  it('offers no BUY over the HUD where the host cannot buy there, or has no in-world Shop', async () => {
    expect((await world()).session().shop.buyItem).toBeUndefined()
    host.inWorldShop = false
    expect((await world({ openItemPurchase: vi.fn(async () => 'opened' as const) })).session().shop.buyItem).toBeUndefined()
  })
})
