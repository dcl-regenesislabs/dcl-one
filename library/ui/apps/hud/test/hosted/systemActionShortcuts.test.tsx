// Engine-driven menu hotkeys: systemAction stream messages toggle the panels (replacing the
// old DOM keydown table in useMenuShortcuts), with the same guards applied at event receipt —
// plus the bindings slice (table state, whole-table set, press-a-key capture id round-trip).
import { describe, it, expect, afterEach, vi } from 'vitest'
import { act, render, screen, waitFor } from '@testing-library/react'
import { renderSession, enterAsGuest, type Harness } from '../harness'
import { hasOpenPopup, openPopup, resetPopups, PopupHost, ToastHost } from '../../design'
import { setBindingsSnapshot } from '../../lib/bindingLabels'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { lockInput } from '@explorer-core/lib/inputLock'
import { closeDebugPanel, isDebugPanelOpen, toggleDebugPanel } from '../../features/debug/useDebugPanel'
import { pending } from '@explorer-core/lib/analytics'
import { MainMenuShell } from '../../features/menu/MainMenuShell'

async function world(): Promise<Harness> {
  const h = renderSession({ userId: null })
  await enterAsGuest(h)
  return h
}

const action = (name: string, pressed = true): { kind: 'systemAction'; action: string; pressed: boolean } => ({
  kind: 'systemAction',
  action: name,
  pressed
})

afterEach(() => {
  resetPopups()
  act(() => closeDebugPanel())
  act(() => setBindingsSnapshot([])) // module store leaks across tests
  document.body.innerHTML = ''
})

describe('system-action menu shortcuts', () => {
  it('toggles the matching panel on a pressed edge', async () => {
    const h = await world()
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(true)
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(false)
    h.driver.emit(action('Map'))
    expect(h.session().map.open).toBe(true)
    // exclusive: opening another panel closes the previous one
    h.driver.emit(action('Gallery'))
    expect(h.session().map.open).toBe(false)
    expect(h.session().gallery.open).toBe(true)
    h.driver.emit(action('ChatPanel'))
    expect(h.session().gallery.open).toBe(false)
    expect(h.session().chat.open).toBe(true)
  })

  it('opens Events on its key, reports the shortcut, and shows the key beside the tab', async () => {
    const h = await world()
    const before = pending().length
    h.driver.emit(action('Events'))
    expect(h.session().events.open).toBe(true)
    expect(pending().slice(before).filter((e) => e.event === 'events_section_opened').map((e) => e.properties.source)).toEqual(['shortcut'])
    h.driver.emit(action('Places'))
    expect(h.session().events.open).toBe(false)
    h.driver.emit(action('Events'))
    h.driver.emit(action('Events'))
    expect(h.session().events.open).toBe(false)

    act(() => setBindingsSnapshot([[{ System: 'Events' }, ['KeyX']]]))
    render(<MainMenuShell active="places" onNavigate={vi.fn()} onClose={vi.fn()}>{null}</MainMenuShell>)
    expect(screen.getByRole('button', { name: (name) => name.replace(/\s+/g, '') === 'Events[X]' })).toBeInTheDocument()
  })

  it("stands down for the scene editor: no page hotkeys or Enter-to-chat in 'edit', the emote wheel in 'play'", async () => {
    const h = await world()
    h.driver.emit(action('Map'))
    act(() => h.session().editor.setMode('edit'))
    expect(h.session().map.open).toBe(false)
    h.driver.emit(action('Places'))
    h.driver.emit(action('Emote'))
    expect(h.session().places.open).toBe(false)
    expect(h.session().emotes.open).toBe(false)
    const focusTick = h.session().chat.focusTick
    h.driver.emit({ kind: 'focusChat' })
    expect(h.session().chat.focusTick).toBe(focusTick)

    act(() => h.session().editor.setMode('play'))
    h.driver.emit(action('Places'))
    h.driver.emit(action('Emote'))
    expect(h.session().places.open).toBe(false)
    expect(h.session().emotes.open).toBe(true)

    act(() => h.session().editor.setMode('off'))
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(true)
  })

  it('HideUi cycles: Explorer HUD hidden, then the scene UI too, then everything back', async () => {
    const h = await world()
    render(<ToastHost />)
    const showUi = (): string[][] => h.driver.sentOf('consoleCommand').filter((m) => m.command === 'show_ui').map((m) => m.args ?? [])
    h.driver.emit(action('HideUi'))
    expect(h.session().hudHidden).toBe(true)
    // Explorer HUD hidden, scene UI (and the pointer/hover prompt) still shown — only the second press hides it.
    expect(h.session().sceneUiHidden).toBe(false)
    expect(showUi()).toEqual([])
    expect(screen.getByText(/to hide the scene UI/)).toBeInTheDocument()
    h.driver.emit(action('HideUi'))
    expect(h.session().hudHidden).toBe(true)
    expect(h.session().sceneUiHidden).toBe(true)
    expect(showUi()).toEqual([['all', 'false']])
    expect(screen.getByText(/to show the UI again/)).toBeInTheDocument()
    h.driver.emit(action('HideUi'))
    expect(h.session().hudHidden).toBe(false)
    expect(h.session().sceneUiHidden).toBe(false)
    expect(showUi()).toEqual([['all', 'false'], ['all', 'true']])
  })

  it('a panel shortcut brings the whole UI back with its panel', async () => {
    const h = await world()
    h.driver.emit(action('HideUi'))
    h.driver.emit(action('HideUi'))
    h.driver.emit(action('Map'))
    expect(h.session().hudHidden).toBe(false)
    expect(h.session().map.open).toBe(true)
    expect(h.driver.sentOf('consoleCommand').filter((m) => m.command === 'show_ui').map((m) => m.args ?? []).at(-1)).toEqual(['all', 'true'])
  })

  it('ignores release edges', async () => {
    const h = await world()
    h.driver.emit(action('Places', false))
    expect(h.session().places.open).toBe(false)
  })

  it('does nothing outside the world phase', async () => {
    const h = renderSession({ userId: null })
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(false)
  })

  it('is inert while a popup is open (modal owns the keyboard)', async () => {
    const h = await world()
    render(<PopupHost />)
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    expect(screen.getByText('a popup')).toBeTruthy()
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(false)
  })

  it('is inert while a text input holds focus (the engine cannot see DOM focus)', async () => {
    const h = await world()
    const input = document.createElement('input')
    document.body.appendChild(input)
    act(() => input.focus())
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(false)
  })

  it("a 'Cancel' action (the gamepad route) closes the topmost popup, then open panels", async () => {
    const h = await world()
    render(<PopupHost />)
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    act(() => h.driver.emit(action('Cancel')))
    expect(screen.queryByText('a popup')).toBeNull()
    // No popup left → the same action closes whatever panel is open.
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(true)
    h.driver.emit(action('Cancel'))
    expect(h.session().places.open).toBe(false)
  })

  it("a 'Cancel' action peels one registered leaf layer (lightbox/dropdown) before panels", async () => {
    const h = await world()
    h.driver.emit(action('Gallery'))
    expect(h.session().gallery.open).toBe(true)
    const closed = vi.fn()
    const unregister = registerCancelLayer(() => {
      closed()
      unregister() // the layer closes → it leaves the stack, like a real widget unmounting
    })
    h.driver.emit(action('Cancel'))
    expect(closed).toHaveBeenCalledTimes(1)
    expect(h.session().gallery.open).toBe(true) // one layer per press — the panel survives
    h.driver.emit(action('Cancel'))
    expect(h.session().gallery.open).toBe(false) // next press falls through to the panel
  })

  it("a popup wins over a registered leaf layer (it renders on top of everything)", async () => {
    const h = await world()
    render(<PopupHost />)
    const closed = vi.fn()
    const unregister = registerCancelLayer(closed)
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    act(() => h.driver.emit(action('Cancel')))
    expect(screen.queryByText('a popup')).toBeNull()
    expect(closed).not.toHaveBeenCalled() // the layer waits its turn
    unregister()
  })

  it("a leaf layer opened inside a popup (the passport's options menu) closes before the popup", async () => {
    const h = await world()
    render(<PopupHost />)
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    const closed = vi.fn()
    const unregister = registerCancelLayer(() => {
      closed()
      unregister()
    })
    act(() => h.driver.emit(action('Cancel')))
    expect(closed).toHaveBeenCalledTimes(1)
    expect(screen.getByText('a popup')).toBeTruthy() // one layer per press — the popup survives
    act(() => h.driver.emit(action('Cancel')))
    expect(screen.queryByText('a popup')).toBeNull()
  })

  it("a 'Cancel' action is ignored while the input lock is held (crash modal)", async () => {
    const h = await world()
    render(<PopupHost />)
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    let unlock!: () => void
    act(() => { unlock = lockInput() })
    act(() => h.driver.emit(action('Cancel')))
    expect(screen.getByText('a popup')).toBeTruthy() // frozen — nothing closes invisibly
    act(() => unlock())
    act(() => h.driver.emit(action('Cancel')))
    expect(screen.queryByText('a popup')).toBeNull()
  })

  it('pre-world, the cancel key closes popups straight from the DOM (no stream exists yet)', async () => {
    const h = renderSession({ userId: null }) // login phase — installs the fallback handler
    await waitFor(() => expect(h.session().login.status).toBe('sign-in-or-guest'))
    render(<PopupHost />)
    act(() => {
      openPopup(() => <div>realm error</div>)
    })
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(screen.queryByText('realm error')).toBeNull()
  })

  it('Cancel closes what the in-world lobby opened before the lobby itself', async () => {
    const h = renderSession({ userId: null })
    await enterAsGuest(h)
    act(() => h.session().lobbyPage.toggle())
    act(() => h.session().profile.toggle())
    expect(h.session().lobbyPage.open).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(h.session().profile.open).toBe(false)
    expect(h.session().lobbyPage.open).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(h.session().lobbyPage.open).toBe(false)
  })

  it('declares the lobby and the loading overlay as covered until the world is revealed', async () => {
    const h = renderSession({ userId: null })
    await enterAsGuest(h, { keepSent: true })
    const focus = h.driver.sent.filter((m) => m.kind === 'uiFocus').map((m) => m.covered)
    // the welcome stage while sign-in is answered, the lobby, the loading overlay, then the world
    expect(focus).toEqual([true, true, true, false])
  })

  it('reports the Events page as the open menu, so a scene can open it with openExplorerUi', async () => {
    const h = await world()
    h.driver.clearSent()
    h.driver.emit(action('Events'))
    await waitFor(() => expect(h.driver.last('uiFocus')).toMatchObject({ kind: 'uiFocus', covered: true, menu: 'Events' }))
    h.driver.emit(action('Events'))
    await waitFor(() => expect(h.driver.last('uiFocus')).toMatchObject({ kind: 'uiFocus', covered: false, menu: null }))
  })

  it("declares uiFocus to the engine: panels/popups set ui, a full-screen page sets covered, a focused text field sets text", async () => {
    const h = await world()
    h.driver.clearSent()
    h.driver.emit(action('Places'))
    await waitFor(() =>
      expect(h.driver.last('uiFocus')).toEqual({ kind: 'uiFocus', ui: true, text: false, scroll: false, covered: true, menu: 'Places' })
    )
    h.driver.emit(action('Places'))
    await waitFor(() =>
      expect(h.driver.last('uiFocus')).toEqual({ kind: 'uiFocus', ui: false, text: false, scroll: false, covered: false, menu: null })
    )

    const input = document.createElement('input')
    document.body.appendChild(input)
    act(() => input.focus())
    await waitFor(() =>
      expect(h.driver.last('uiFocus')).toEqual({ kind: 'uiFocus', ui: false, text: true, scroll: false, covered: false, menu: null })
    )
  })

  it('an open debug panel declares no ui focus and lets hotkeys through', async () => {
    const h = await world()
    act(() => toggleDebugPanel())
    h.driver.clearSent()
    h.driver.emit(action('Places'))
    expect(h.session().places.open).toBe(true)
    h.driver.emit(action('Places'))
    await waitFor(() =>
      expect(h.driver.last('uiFocus')).toEqual({ kind: 'uiFocus', ui: false, text: false, scroll: false, covered: false, menu: null })
    )
    expect(isDebugPanelOpen()).toBe(true)
  })

  it("a 'Cancel' action closes a popup, then a panel opened over the debug panel, then the debug panel", async () => {
    const h = await world()
    act(() => toggleDebugPanel())
    h.driver.emit(action('Places'))
    act(() => {
      openPopup(() => <div>a popup</div>)
    })
    act(() => h.driver.emit(action('Cancel')))
    expect(hasOpenPopup()).toBe(false)
    expect(h.session().places.open).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(h.session().places.open).toBe(false)
    expect(isDebugPanelOpen()).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(isDebugPanelOpen()).toBe(false)
  })

  it('tells the page the debug panel takes a Cancel, which holds no input, so fullscreen stays (boot.js)', async () => {
    const h = await world()
    const takes = (): boolean | undefined => (window as Window & { __hudTakesCancel?: () => boolean }).__hudTakesCancel?.()
    expect(takes()).toBe(false)
    act(() => toggleDebugPanel())
    expect(takes()).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(takes()).toBe(false)
  })

  it("a 'Cancel' action closes the in-world lobby before the debug panel under it", async () => {
    const h = await world()
    act(() => toggleDebugPanel())
    act(() => h.session().lobbyPage.toggle())
    expect(h.session().lobbyPage.open).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(h.session().lobbyPage.open).toBe(false)
    expect(isDebugPanelOpen()).toBe(true)
    act(() => h.driver.emit(action('Cancel')))
    expect(isDebugPanelOpen()).toBe(false)
  })

  it('Scroll edges scroll the hovered scrollable panel while held (gamepad/key scrolling)', async () => {
    const h = await world()
    const panel = document.createElement('div')
    document.body.appendChild(panel)
    Object.defineProperty(panel, 'scrollHeight', { value: 200 })
    Object.defineProperty(panel, 'clientHeight', { value: 100 })
    const scrollBy = vi.fn()
    ;(panel as unknown as { scrollBy: typeof scrollBy }).scrollBy = scrollBy
    const style = vi
      .spyOn(window, 'getComputedStyle')
      .mockReturnValue({ overflowY: 'auto', overflowX: 'hidden' } as unknown as CSSStyleDeclaration)
    act(() => {
      panel.dispatchEvent(new Event('pointerover', { bubbles: true })) // hover the panel
    })
    h.driver.emit(action('ScrollDown'))
    await waitFor(() =>
      expect(scrollBy.mock.calls.some((c) => (c[0] as { top: number }).top > 0)).toBe(true)
    )
    h.driver.emit(action('ScrollDown', false)) // release stops the loop
    style.mockRestore()
  })

  it('quick emotes: QuickEmoteN plays that slot, but only while the wheel is open', async () => {
    const h = await world()
    h.driver.emit({ kind: 'emotes', emotes: [{ slot: 3, urn: 'urn:emote:three', name: 'Three' }] })

    // Wheel closed → nothing plays.
    h.driver.emit(action('QuickEmote3'))
    expect(h.driver.last('triggerEmote')).toBeUndefined()

    // Wheel open → slot 3 plays (and the wheel closes); an empty slot (7) is a no-op.
    act(() => h.session().emotes.toggle())
    h.driver.emit(action('QuickEmote3'))
    expect(h.driver.last('triggerEmote')).toEqual({ kind: 'triggerEmote', urn: 'urn:emote:three' })
    h.driver.clearSent()
    act(() => h.session().emotes.toggle())
    h.driver.emit(action('QuickEmote7'))
    expect(h.driver.last('triggerEmote')).toBeUndefined()
  })
})

describe('bindings slice', () => {
  it('requests the table on world entry and mirrors the bindings message', async () => {
    const h = renderSession({ userId: null })
    await enterAsGuest(h, { keepSent: true }) // keep the world-entry auto-fetches visible
    expect(h.driver.sentOf('getBindings').length).toBeGreaterThan(0)
    h.driver.emit({ kind: 'bindings', bindings: [[{ System: 'Places' }, ['KeyZ']]], defaults: [] })
    expect(h.session().bindings.list).toEqual([[{ System: 'Places' }, ['KeyZ']]])
  })

  it('set posts the whole table; reset posts resetBindings', async () => {
    const h = await world()
    act(() => h.session().bindings.set([[{ System: 'Places' }, ['KeyX']]]))
    expect(h.driver.last('setBindings')).toEqual({
      kind: 'setBindings',
      bindings: [[{ System: 'Places' }, ['KeyX']]]
    })
    act(() => h.session().bindings.reset())
    expect(h.driver.last('resetBindings')).toBeTruthy()
  })

  it('capture resolves on the matching id and drops stale/cancelled ones', async () => {
    const h = await world()
    const first = h.session().bindings.capture()
    const firstId = h.driver.last('captureInput')?.id
    // Superseded by a second capture: the first must never resolve.
    const second = h.session().bindings.capture()
    const secondId = h.driver.last('captureInput')?.id
    expect(firstId).not.toBe(secondId)
    let firstResolved: string | null = null
    void first.input.then((v) => (firstResolved = v))
    h.driver.emit({ kind: 'inputCaptured', id: firstId ?? '', input: 'KeyQ' }) // stale → dropped
    h.driver.emit({ kind: 'inputCaptured', id: secondId ?? '', input: 'KeyX' })
    await expect(second.input).resolves.toBe('KeyX')
    expect(firstResolved).toBeNull()

    // A cancelled capture drops the engine's late resolution.
    const third = h.session().bindings.capture()
    const thirdId = h.driver.last('captureInput')?.id
    let thirdResolved: string | null = null
    void third.input.then((v) => (thirdResolved = v))
    third.cancel()
    h.driver.emit({ kind: 'inputCaptured', id: thirdId ?? '', input: 'KeyY' })
    await waitFor(() => expect(thirdResolved).toBeNull())
  })
})
