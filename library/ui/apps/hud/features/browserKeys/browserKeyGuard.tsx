// The chords the browser keeps from the page while the player holds a bound modifier: Ctrl+W
// closes the tab when the walk key (left Ctrl) is down with forward (W). Inside the web shell this
// page tells the shell which keys are bound and when a bound modifier that the browser's shortcuts
// take is held (Ctrl, or Cmd on macOS, where Ctrl+W closes nothing), so the shell asks before the
// page goes then (apps/bevy-explorer/src/play/shell/keyGuard.ts) and locks the bound keys in
// fullscreen. After a kept chord the HUD says what happened, once the player is back on the page.
//
// A kept chord never reaches the page: Chrome takes the ones it reserves (Chromium
// chrome/browser/ui/accelerator_table.cc, kReservedCommandIds: close tab or window, new tab or
// window, next and previous tab) before the page sees the keydown. So the notice follows what the
// chord did instead. Ctrl+W, Ctrl+Shift+W and Ctrl+F4 go to leave the page: the shell asks first and
// says so as it asks (bevy-shell:browser-chord), and the notice shows if the player stays. The shell
// asks however the page goes with the modifier held (a reload or a mouse close too) and cannot tell
// how, so that notice says what Ctrl+W does, not that it was pressed. Ctrl+T,
// Ctrl+N and Ctrl+Tab take the player to another tab or window: the page is hidden or loses the focus
// with the bound modifier held. The shell's word can come after the page has the focus back, so the
// notice for another tab or window waits one task and gives way to it. In fullscreen Chrome keeps only
// its fullscreen keys, so the chords reach the page and no notice comes.
//
// The question takes the focus from the page, so the keyup of a modifier let go meanwhile never
// comes, and one still held after Stay sends no new keydown. So after the question the hold counts
// until the page sees the modifier let go or pressed anew: its keyup or keydown, or a key or mouse
// event without it.

import { KeyCap } from '@dcl/one-ui'
import { showToast } from '../../design'
import {
  bindingsForAction,
  getBindingsSnapshot,
  isKeyWire,
  isMac,
  labelForInput,
  onBindingsChange,
  type BindingsSnapshot
} from '../../lib/bindingLabels'
import { onShellMessage, postToShell } from '@explorer-core/lib/shell'

/** The engine names the OS key Super; a KeyboardEvent's `code` says Meta. */
export const domCode = (wire: string): string => wire.replace(/^Super(Left|Right)$/, 'Meta$1')
const wireCode = (code: string): string => code.replace(/^Meta(Left|Right)$/, 'Super$1')

/** Every key bound to an action, as KeyboardEvent codes, sorted. */
export function boundKeyCodes(snap: BindingsSnapshot): string[] {
  const codes = new Set<string>()
  for (const [, inputs] of snap.bindings) for (const input of inputs) if (isKeyWire(input)) codes.add(domCode(input))
  return [...codes].sort()
}

const CTRL = new Set(['ControlLeft', 'ControlRight'])
const META = new Set(['MetaLeft', 'MetaRight'])
/** The modifiers whose hold arms the shell's question: the one the browser's shortcuts take. */
const guardModifiers = (): Set<string> => (isMac() ? META : CTRL)
/** A modifier's key as `getModifierState` names it. */
const modifierKey = (code: string): string => (CTRL.has(code) ? 'Control' : 'Meta')

export interface BrowserChord {
  /** the bound modifier the player held */
  modifier: string
  /** the page went to leave with the modifier held (Ctrl+W, or a reload or a mouse close: which, the page cannot
   *  tell) and the player stayed, rather than to another tab or window */
  leave: boolean
}

/** The notice after a kept chord: what the browser did, and how to walk without the chord. */
export function showBrowserChordToast(chord: BrowserChord): void {
  const snap = getBindingsSnapshot()
  const modifier = labelForInput(snap, wireCode(chord.modifier))
  const walks = bindingsForAction(snap, { Scene: 'IaWalk' }).map(domCode).includes(chord.modifier)
  // on macOS F11 shows the desktop: Chrome goes fullscreen on Ctrl+Cmd+F there
  const fullscreen = isMac() ? (
    <>
      <KeyCap label="Ctrl" />+<KeyCap label="Cmd" />+<KeyCap label="F" />
    </>
  ) : (
    <KeyCap label="F11" />
  )
  showToast(
    <span>
      {chord.leave ? (
        <>
          <KeyCap label={modifier} />+<KeyCap label="W" /> closes the browser tab.{' '}
        </>
      ) : (
        <>
          <KeyCap label={modifier} />+<KeyCap label="T" /> and other <KeyCap label={modifier} /> shortcuts belong to the browser.{' '}
        </>
      )}
      {walks ? (
        <>
          Tap <KeyCap label={modifier} /> to toggle walking, or go fullscreen ({fullscreen}) to hold it.
        </>
      ) : (
        <>
          Go fullscreen ({fullscreen}) to use <KeyCap label={modifier} />.
        </>
      )}
    </span>,
    { key: 'browser-chord', duration: 8000 }
  )
}

export interface BrowserKeyGuardOptions {
  post?: (message: { type: string; [key: string]: unknown }) => void
  listen?: typeof onShellMessage
  toast?: (chord: BrowserChord) => void
}

/** Starts relaying the bound keys and the bound modifier's hold to the shell, and the notice after a kept chord. Returns the stop. */
export function startBrowserKeyGuard({
  post = postToShell,
  listen = onShellMessage,
  toast = showBrowserChordToast
}: BrowserKeyGuardOptions = {}): () => void {
  const modifiers = guardModifiers()
  let codes = ''
  let bound = new Set<string>()
  const held = new Set<string>()
  let armed = false
  // the bound modifier last held: the shell's word can come after the question's blur let it go
  let lastModifier = [...modifiers][0]
  let waiting: BrowserChord | null = null
  // the bound modifier held when the shell asked, until the page sees it let go
  let asked: string | null = null
  // the notice for another tab or window, a task after the player is back
  let later: ReturnType<typeof setTimeout> | undefined

  const sync = (): void => {
    const holding = [...held].find((m) => bound.has(m)) ?? (asked != null && bound.has(asked) ? asked : undefined)
    if (holding != null) lastModifier = holding
    const next = holding != null
    if (next === armed) return
    armed = next
    post({ type: 'bevy-shell:modifier', held: armed })
  }
  const relayBindings = (): void => {
    const next = boundKeyCodes(getBindingsSnapshot())
    if (next.join() === codes) return
    codes = next.join()
    bound = new Set(next)
    post({ type: 'bevy-shell:bindings', codes: next })
    sync()
  }

  const back = (): boolean => document.visibilityState === 'visible' && document.hasFocus()
  const showWhenBack = (): void => {
    if (waiting == null || !back()) return
    const chord = waiting
    waiting = null
    if (chord.leave) return toast(chord)
    // the shell's word that it asked (Ctrl+W) may come after the focus: it has this task to come
    clearTimeout(later)
    later = setTimeout(() => {
      later = undefined
      toast(chord)
    }, 0)
  }
  // the page went from the player with the bound modifier held: a chord took them to another tab
  // or window. Not in fullscreen, where the chords reach the page, and not for the hold the
  // shell's question already told of (its dialog takes the focus too)
  const away = (): void => {
    if (armed && asked == null && document.fullscreenElement == null && waiting == null) waiting = { modifier: lastModifier, leave: false }
  }
  const released = (e: KeyboardEvent | MouseEvent): void => {
    if (asked == null) return
    // a keydown of the modifier is a new press, whose hold counts as usual
    if ((e instanceof KeyboardEvent && e.code === asked) || !e.getModifierState(modifierKey(asked))) {
      asked = null
      sync()
    }
  }

  const onKey = (e: KeyboardEvent): void => {
    // the press first, so a new press that ends the question's hold leaves the modifier held
    if (modifiers.has(e.code)) {
      if (e.type === 'keydown') held.add(e.code)
      else held.delete(e.code)
    }
    released(e)
    sync()
  }
  // a keyup the page never hears (the browser took the chord, another window took the focus)
  const onBlur = (): void => {
    away()
    held.clear()
    sync()
  }
  const onVisibility = (): void => {
    if (document.visibilityState === 'hidden') away()
    else showWhenBack()
  }

  relayBindings()
  const offBindings = onBindingsChange(relayBindings)
  // the shell asks before the page goes while the modifier is held: if the page stays, the player did
  const offLeave = listen('bevy-shell:browser-chord', () => {
    clearTimeout(later)
    later = undefined
    asked = lastModifier
    sync()
    waiting = { modifier: lastModifier, leave: true }
    showWhenBack()
  })
  window.addEventListener('keydown', onKey, true)
  window.addEventListener('keyup', onKey, true)
  window.addEventListener('pointerdown', released, true)
  window.addEventListener('pointermove', released, true)
  window.addEventListener('blur', onBlur)
  window.addEventListener('focus', showWhenBack)
  document.addEventListener('visibilitychange', onVisibility)
  return () => {
    clearTimeout(later)
    // the keyup of a hold still on would never be relayed: the shell would ask before every exit
    if (armed) {
      armed = false
      post({ type: 'bevy-shell:modifier', held: false })
    }
    offBindings()
    offLeave()
    window.removeEventListener('keydown', onKey, true)
    window.removeEventListener('keyup', onKey, true)
    window.removeEventListener('pointerdown', released, true)
    window.removeEventListener('pointermove', released, true)
    window.removeEventListener('blur', onBlur)
    window.removeEventListener('focus', showWhenBack)
    document.removeEventListener('visibilitychange', onVisibility)
  }
}
