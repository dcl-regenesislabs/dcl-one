// The shell's side of the chords the browser keeps from the page. The walk key is left Ctrl and
// forward is W, and Ctrl+W closes the tab: a page cannot stop it (preventDefault is ignored, and the
// page never even hears the W), so while the app says a bound Ctrl or Cmd is held
// (bevy-shell:modifier) the page asks before it goes, and a mouse close or a reload at any other
// time stays silent. The app is told as the page asks (bevy-shell:browser-chord), so it can say what
// happened if the player stays: if the tab closes, the app goes with it.
//
// In fullscreen Chrome keeps only its own fullscreen keys, so Ctrl+W and the rest already reach the
// engine. There the bound keys and Escape are locked (navigator.keyboard.lock, which only the
// top-level page may call; Escape alone if the browser refuses the list) so that Escape does too:
// the browser no longer leaves fullscreen on a single Escape (holding it does), and the engine asks
// for it (bevy-shell:exit-fullscreen) when the player's Cancel found nothing to close. Escape is
// locked whatever Cancel is bound to: the engine decides what it does, and F11 leaves fullscreen as
// well. The app (library/ui/apps/hud/features/browserKeys/browserKeyGuard.tsx) sends the bound keys
// and the hold.

/** navigator.keyboard's lock (Chromium only). */
export interface KeyboardLock {
  lock(codes?: string[]): Promise<void>
  unlock(): void
}

export interface ShellKeyGuard {
  /** The app's bound keys, as KeyboardEvent codes (bevy-shell:bindings). */
  bindings(codes: unknown): void
  /** A bound Ctrl or Cmd went down or up in the app (bevy-shell:modifier). */
  modifier(held: unknown): void
  /** The page asks before it goes for this: a bound modifier is held. */
  armed(): boolean
  /** The page asks before it goes because of the hold: the app hears of it as it asks. */
  asked(): void
  /** The engine's Cancel found the cursor free and nothing to close (bevy-shell:exit-fullscreen). */
  exitFullscreen(): void
}

export interface ShellKeyGuardOptions {
  /** Posts to the app's frame. */
  post: (message: { type: string }) => void
  doc?: Document
  /** The shell's own window: its presses are outside the app's frame. */
  win?: EventTarget
  keyboard?: KeyboardLock | undefined
}

/** A KeyboardEvent code: letters and digits only. */
const CODE = /^[A-Za-z0-9]{1,32}$/
const MAX_CODES = 256

export function createShellKeyGuard({
  post,
  doc = document,
  win = window,
  keyboard = (navigator as Navigator & { keyboard?: KeyboardLock }).keyboard
}: ShellKeyGuardOptions): ShellKeyGuard {
  let codes: string[] = []
  let held = false
  // the latest lock or unlock: a refusal that comes after a newer one is stale
  let attempt = 0

  // Locks the bound keys and Escape while the page is fullscreen. No codes would lock every key, so
  // the lock waits for the app's list.
  const relock = (): void => {
    if (!keyboard) return
    const mine = ++attempt
    if (doc.fullscreenElement == null || codes.length === 0) {
      keyboard.unlock()
      return
    }
    const list = codes.includes('Escape') ? codes : [...codes, 'Escape']
    keyboard.lock(list).catch((error: unknown) => {
      console.warn('[shell] the keyboard lock was refused:', error)
      // Chromium refuses the whole list for one code it does not know: Escape alone still keeps a
      // single Escape from leaving fullscreen
      if (mine !== attempt || doc.fullscreenElement == null || list.length === 1) return
      keyboard.lock(['Escape']).catch((retry: unknown) => {
        console.warn('[shell] the Escape lock was refused:', retry)
      })
    })
  }
  doc.addEventListener('fullscreenchange', relock)

  // A press on the shell's own page takes the keys from the app's frame, which says the hold ended
  // as it loses the focus. A frame that crashed says nothing, and its hold would ask before every
  // exit: the shell drops it itself on a press that shows neither Ctrl nor Cmd held. The focus
  // drops nothing: it also comes back after the question, with the modifier still held.
  const drop = (event: Event): void => {
    const { ctrlKey, metaKey } = event as MouseEvent
    if (!ctrlKey && !metaKey) held = false
  }
  win.addEventListener('pointerdown', drop, true)

  return {
    bindings(list) {
      if (!Array.isArray(list)) return
      const next = list.filter((c): c is string => typeof c === 'string' && CODE.test(c)).slice(0, MAX_CODES)
      if (next.join() === codes.join()) return
      codes = next
      if (doc.fullscreenElement != null) relock()
    },
    modifier(value) {
      held = value === true
    },
    armed: () => held,
    asked() {
      post({ type: 'bevy-shell:browser-chord' })
    },
    exitFullscreen() {
      if (doc.fullscreenElement != null) void doc.exitFullscreen().catch(() => {})
    }
  }
}
