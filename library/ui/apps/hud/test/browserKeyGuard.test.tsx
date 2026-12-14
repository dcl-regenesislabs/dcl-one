import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import { dismissToast, ToastHost } from '../design'
import { setBindingsSnapshot } from '../lib/bindingLabels'
import type { BindingEntry } from '@explorer-core/engine/protocol'
import { boundKeyCodes, showBrowserChordToast, startBrowserKeyGuard, type BrowserChord } from '../features/browserKeys/browserKeyGuard'

// The app page's side of the chords the browser keeps (features/browserKeys/browserKeyGuard.tsx): what it tells the
// shell (the bound keys, a bound Ctrl or Cmd held) and the notice after a kept chord, once the player is back. A kept
// chord never reaches the page: the notice follows the shell's word that the player stayed after its question
// (Ctrl+W), or the page going hidden or losing the focus with the bound modifier held (Ctrl+T, Ctrl+Tab).

const WALK_ON_CTRL: BindingEntry[] = [
  [{ Scene: 'IaForward' }, ['KeyW', 'GamepadLeft Up']],
  [{ Scene: 'IaWalk' }, ['ControlLeft']],
  [{ Scene: 'IaJump' }, ['Space', 'Gamepad North']],
  [{ System: 'Cancel' }, ['Escape']],
  [{ System: 'ToggleNametags' }, ['SuperLeft']]
]
const WALK_ON_C: BindingEntry[] = WALK_ON_CTRL.map(([action, inputs]) =>
  'Scene' in action && action.Scene === 'IaWalk' ? [action, ['KeyC']] : [action, inputs]
)

const key = (type: 'keydown' | 'keyup', code: string, init: KeyboardEventInit = {}): void => {
  window.dispatchEvent(new KeyboardEvent(type, { code, ...init }))
}

interface Rig {
  posted: { type: string; [key: string]: unknown }[]
  toasts: BrowserChord[]
  shell: (message: Record<string, unknown>) => void
  stop: () => void
}

function start(): Rig {
  const rig: Rig = { posted: [], toasts: [], shell: () => {}, stop: () => {} }
  rig.stop = startBrowserKeyGuard({
    post: (m) => rig.posted.push(m),
    listen: (_type, handler) => {
      rig.shell = handler
      return () => {}
    },
    toast: (chord) => rig.toasts.push(chord)
  })
  return rig
}

const modifierPosts = (rig: Rig): unknown[] => rig.posted.filter((m) => m.type === 'bevy-shell:modifier').map((m) => m.held)

/** The page runs on macOS from here on. */
const onMac = (): void => {
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel')
}

let rig: Rig
beforeEach(() => {
  vi.useFakeTimers()
  vi.spyOn(document, 'hasFocus').mockReturnValue(true)
  setBindingsSnapshot(WALK_ON_CTRL)
  rig = start()
})

afterEach(() => {
  rig.stop()
  window.dispatchEvent(new Event('blur'))
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('what the shell hears', () => {
  it('the bound keys as KeyboardEvent codes, Super as Meta, and again only when they change', () => {
    expect(rig.posted).toEqual([{ type: 'bevy-shell:bindings', codes: ['ControlLeft', 'Escape', 'KeyW', 'MetaLeft', 'Space'] }])
    setBindingsSnapshot([...WALK_ON_CTRL])
    expect(rig.posted).toHaveLength(1)
    setBindingsSnapshot(WALK_ON_C)
    expect(rig.posted[1]).toEqual({ type: 'bevy-shell:bindings', codes: ['Escape', 'KeyC', 'KeyW', 'MetaLeft', 'Space'] })
  })

  it('a bound Ctrl held and let go', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    key('keydown', 'ControlLeft', { ctrlKey: true, repeat: true })
    key('keyup', 'ControlLeft')
    expect(modifierPosts(rig)).toEqual([true, false])
  })

  it('the hold over when the guard stops with the bound Ctrl still held: its keyup would never be relayed', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    rig.stop()
    expect(modifierPosts(rig)).toEqual([true, false])
  })

  it('nothing for a bound Cmd off macOS: Cmd+W closes nothing there', () => {
    key('keydown', 'MetaLeft', { metaKey: true })
    expect(modifierPosts(rig)).toEqual([])
  })

  it('on macOS a bound Cmd held and let go, and nothing for the bound Ctrl: Ctrl+W closes nothing there', () => {
    rig.stop()
    onMac()
    rig = start()
    key('keydown', 'ControlLeft', { ctrlKey: true })
    key('keyup', 'ControlLeft')
    expect(modifierPosts(rig)).toEqual([])
    key('keydown', 'MetaLeft', { metaKey: true })
    key('keyup', 'MetaLeft')
    expect(modifierPosts(rig)).toEqual([true, false])
  })

  it('nothing for a Ctrl no action is bound to: Ctrl+W closes the tab as usual', () => {
    setBindingsSnapshot(WALK_ON_C)
    key('keydown', 'ControlLeft', { ctrlKey: true })
    expect(modifierPosts(rig)).toEqual([])
  })

  it('the hold over when the page loses the focus, which the keyup may never reach', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    window.dispatchEvent(new Event('blur'))
    expect(modifierPosts(rig)).toEqual([true, false])
  })

  it('the hold kept after the question until the page sees the modifier let go: Ctrl still held after Stay sends no keydown', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    window.dispatchEvent(new Event('blur'))
    rig.shell({ type: 'bevy-shell:browser-chord' })
    window.dispatchEvent(new Event('focus'))
    key('keydown', 'KeyW', { ctrlKey: true, repeat: true })
    window.dispatchEvent(new MouseEvent('pointermove', { ctrlKey: true }))
    expect(modifierPosts(rig).at(-1)).toBe(true)
    window.dispatchEvent(new MouseEvent('pointermove'))
    expect(modifierPosts(rig).at(-1)).toBe(false)
  })

  it('the hold kept after the question over at the modifier’s keyup or a key without it', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    rig.shell({ type: 'bevy-shell:browser-chord' })
    window.dispatchEvent(new Event('blur'))
    expect(modifierPosts(rig)).toEqual([true])
    key('keyup', 'ControlLeft')
    expect(modifierPosts(rig)).toEqual([true, false])

    key('keydown', 'ControlLeft', { ctrlKey: true })
    rig.shell({ type: 'bevy-shell:browser-chord' })
    window.dispatchEvent(new Event('blur'))
    key('keydown', 'KeyW')
    expect(modifierPosts(rig)).toEqual([true, false, true, false])
  })

  it('the hold kept after the question over at a new press of the modifier, which counts as usual from then on', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    // the question's dialog takes the focus, and the player presses Ctrl again
    rig.shell({ type: 'bevy-shell:browser-chord' })
    window.dispatchEvent(new Event('blur'))
    key('keydown', 'ControlLeft', { ctrlKey: true })
    expect(modifierPosts(rig)).toEqual([true])
    // the press's own hold ends with the focus, which the question's hold would outlast
    window.dispatchEvent(new Event('blur'))
    expect(modifierPosts(rig)).toEqual([true, false])
  })
})

describe('the notice after a kept chord', () => {
  const focus = vi.fn(() => true)
  beforeEach(() => {
    vi.mocked(document.hasFocus).mockImplementation(focus)
    focus.mockReturnValue(true)
  })
  /** The page loses the focus to the browser or another window, and gets it back. */
  const leaveFocus = (): void => {
    focus.mockReturnValue(false)
    window.dispatchEvent(new Event('blur'))
  }
  const regainFocus = (): void => {
    focus.mockReturnValue(true)
    window.dispatchEvent(new Event('focus'))
  }

  it('comes once, for Ctrl+W, when the player stays after the question a held Ctrl armed', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    // the question takes the focus from the page, and the shell says it asked
    leaveFocus()
    rig.shell({ type: 'bevy-shell:browser-chord' })
    regainFocus()
    expect(rig.toasts).toEqual([{ modifier: 'ControlLeft', leave: true }])
  })

  it('comes once, for Ctrl+W, when the shell’s word comes before the question takes the focus', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    rig.shell({ type: 'bevy-shell:browser-chord' })
    leaveFocus()
    regainFocus()
    expect(rig.toasts).toEqual([{ modifier: 'ControlLeft', leave: true }])
  })

  it('comes once, for Ctrl+W, when the page has the focus back before the shell’s word', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    leaveFocus()
    regainFocus()
    rig.shell({ type: 'bevy-shell:browser-chord' })
    vi.runAllTimers()
    expect(rig.toasts).toEqual([{ modifier: 'ControlLeft', leave: true }])
  })

  it('waits for the player to be back on the page when the shell says it', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    leaveFocus()
    rig.shell({ type: 'bevy-shell:browser-chord' })
    expect(rig.toasts).toEqual([])
    regainFocus()
    expect(rig.toasts).toEqual([{ modifier: 'ControlLeft', leave: true }])
  })

  it('comes for Ctrl+T after a new press of Ctrl ends the hold the question kept', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    rig.shell({ type: 'bevy-shell:browser-chord' })
    leaveFocus()
    regainFocus()
    key('keydown', 'ControlLeft', { ctrlKey: true })
    leaveFocus()
    regainFocus()
    vi.runAllTimers()
    expect(rig.toasts).toEqual([
      { modifier: 'ControlLeft', leave: true },
      { modifier: 'ControlLeft', leave: false }
    ])
  })

  it('does not come once the guard stops while it waits a task for the shell’s word', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    leaveFocus()
    regainFocus()
    rig.stop()
    vi.runAllTimers()
    expect(rig.toasts).toEqual([])
  })

  it('comes once the player is back after the page lost the focus with the bound Ctrl held (Ctrl+N)', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    leaveFocus()
    vi.advanceTimersByTime(5000)
    expect(rig.toasts).toEqual([])
    regainFocus()
    // a task later: the shell's word for a Ctrl+W can still be on its way
    expect(rig.toasts).toEqual([])
    vi.advanceTimersByTime(0)
    expect(rig.toasts).toEqual([{ modifier: 'ControlLeft', leave: false }])
  })

  it('comes once the page is shown again after it was hidden with the bound Ctrl held (Ctrl+T)', () => {
    const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
    key('keydown', 'ControlLeft', { ctrlKey: true })
    document.dispatchEvent(new Event('visibilitychange'))
    visibility.mockReturnValue('visible')
    document.dispatchEvent(new Event('visibilitychange'))
    vi.advanceTimersByTime(0)
    expect(rig.toasts).toEqual([{ modifier: 'ControlLeft', leave: false }])
  })

  it('does not come from a keydown: the page hears no kept chord, and one it hears was not kept', () => {
    key('keydown', 'ControlLeft', { ctrlKey: true })
    key('keydown', 'KeyW', { ctrlKey: true })
    vi.advanceTimersByTime(5000)
    expect(rig.toasts).toEqual([])
  })

  it('does not come when the focus goes with nothing bound held', () => {
    setBindingsSnapshot(WALK_ON_C)
    key('keydown', 'ControlLeft', { ctrlKey: true })
    leaveFocus()
    regainFocus()
    vi.runAllTimers()
    expect(rig.toasts).toEqual([])
  })

  it('does not come when the focus goes in fullscreen, where the chords reach the page', () => {
    Object.defineProperty(document, 'fullscreenElement', { configurable: true, get: () => document.body })
    try {
      key('keydown', 'ControlLeft', { ctrlKey: true })
      leaveFocus()
      regainFocus()
      vi.runAllTimers()
      expect(rig.toasts).toEqual([])
    } finally {
      delete (document as { fullscreenElement?: unknown }).fullscreenElement
    }
  })
})

describe('the bound keys', () => {
  it('bound keys only: a pad or a stick binding has no code', () => {
    expect(boundKeyCodes({ bindings: [[{ Scene: 'IaJump' }, ['Gamepad North', 'MouseWheel Up', 'Mouse Left']]], defaults: [], layout: null })).toEqual([])
  })
})

describe('the notice’s words', () => {
  afterEach(() => {
    act(() => dismissToast('browser-chord'))
  })

  it('says what Ctrl+W does after the question, which a reload or a mouse close brings too, and how to walk without the chord', () => {
    render(<ToastHost />)
    act(() => showBrowserChordToast({ modifier: 'ControlLeft', leave: true }))
    expect(screen.getByRole('status').textContent).toBe(
      'Ctrl+W closes the browser tab. Tap Ctrl to toggle walking, or go fullscreen (F11) to hold it.'
    )
  })

  it('names the browser’s other shortcuts when the chord took the player away', () => {
    render(<ToastHost />)
    act(() => showBrowserChordToast({ modifier: 'ControlLeft', leave: false }))
    expect(screen.getByRole('status').textContent).toBe(
      'Ctrl+T and other Ctrl shortcuts belong to the browser. Tap Ctrl to toggle walking, or go fullscreen (F11) to hold it.'
    )
  })

  it('points to fullscreen alone for another modifier, with macOS’s own fullscreen keys there', () => {
    onMac()
    render(<ToastHost />)
    act(() => showBrowserChordToast({ modifier: 'MetaLeft', leave: true }))
    expect(screen.getByRole('status').textContent).toBe(
      'Cmd+W closes the browser tab. Go fullscreen (Ctrl+Cmd+F) to use Cmd.'
    )
  })

  it('names macOS’s fullscreen keys for a walk key on Cmd', () => {
    onMac()
    setBindingsSnapshot(
      WALK_ON_CTRL.map(([action, inputs]) => ('Scene' in action && action.Scene === 'IaWalk' ? [action, ['SuperLeft']] : [action, inputs]))
    )
    render(<ToastHost />)
    act(() => showBrowserChordToast({ modifier: 'MetaLeft', leave: false }))
    expect(screen.getByRole('status').textContent).toBe(
      'Cmd+T and other Cmd shortcuts belong to the browser. Tap Cmd to toggle walking, or go fullscreen (Ctrl+Cmd+F) to hold it.'
    )
  })

  it('names the modifier as the binding labels do', () => {
    render(<ToastHost />)
    act(() => showBrowserChordToast({ modifier: 'ControlRight', leave: true }))
    expect(screen.getByRole('status').textContent).toBe(
      'R-Ctrl+W closes the browser tab. Go fullscreen (F11) to use R-Ctrl.'
    )
  })

  it('keeps the key caps in the sentence’s line: one run of text and inline caps, no cap on a line of its own', () => {
    render(<ToastHost />)
    act(() => showBrowserChordToast({ modifier: 'ControlLeft', leave: true }))
    const sentence = screen.getByText(/closes the browser tab/)
    const parts = [...sentence.childNodes]
    const caps = parts.filter((n): n is HTMLElement => n instanceof HTMLElement)
    expect(caps.map((c) => c.textContent)).toEqual(['Ctrl', 'W', 'Ctrl', 'F11'])
    expect(parts.every((n) => n.nodeType === Node.TEXT_NODE || (n instanceof HTMLSpanElement && n.childElementCount === 0))).toBe(true)
    // the caps are KeyCap's: an inline box that a longer key name widens, not a block of a letter's width
    const keyCap = /\n\.keyCap \{([^}]*)\}/.exec(readFileSync(join(__dirname, '../../../components/HintsButton/HintsButton.module.css'), 'utf8'))?.[1] ?? ''
    expect(keyCap).toMatch(/\bdisplay:\s*inline-flex;/)
    expect(keyCap).not.toMatch(/(^|[^-])width:/)
  })
})
