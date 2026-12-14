// NATIVE via CEF (feature react-hud-cef): the HUD runs in a CEF offscreen webview composited by
// the engine, and window.cef.{emit,listen} (injected by cef_offscreen's render process at
// document start) is the transport. This shim rides the page's Envelopes over it — the app
// itself stays transport-agnostic.
//
// No-op when window.cef is absent (web).

import { bridgeChannelName } from '../engine/protocol'
import { answerHudRequest, answerHudWait, type HudRequest } from './hudAutomation'

interface CefApi {
  emit: (payload: unknown) => void
  listen: (id: string, cb: (payload: unknown) => void) => void
}

function cefApi(): CefApi | null {
  const cef = (window as Window & { cef?: CefApi }).cef
  if (!cef?.emit || !cef?.listen) return null
  return cef
}

let clipboardGoesToEngine = false
// Kept slightly above the engine's PASTE_TIME_LIMIT (2000ms in
// rendering/bevy-explorer/source/src/wayland_clipboard.rs) so the engine emits `paste` or
// `pasteEnd` before this fallback clears a pending gesture record.
const PASTE_FIELD_MS = 2500
const TEXT_INPUT_TYPES = new Set(['text', 'search', 'url', 'tel', 'email', 'password', 'number'])

// A window on Wayland (rendering/bevy-explorer/source/src/wayland_clipboard.rs): this webview
// draws offscreen, and there a client with no focused surface can neither set nor read the
// session's clipboard. The engine can. Every copy goes to it. A paste is the engine's to start,
// from the paste keys of the window: no message of this page makes it read the clipboard. The
// engine correlates each read with a monotonic id (`pasteStart`, `paste`, `pasteEnd`) so a late
// reply or end notice from an earlier gesture can never insert into or cancel a later one. Once
// per document.
function routeClipboardToEngine(cef: CefApi): void {
  if (clipboardGoesToEngine) return
  clipboardGoesToEngine = true
  const copy = (text: string): void => cef.emit({ to: 'engine', kind: 'copyToClipboard', text })
  const clipboard: Clipboard | undefined = navigator.clipboard
  if (clipboard != null) {
    clipboard.writeText = (text) => {
      copy(text)
      return Promise.resolve()
    }
  }
  for (const type of ['copy', 'cut']) {
    document.addEventListener(type, (e) => {
      // As the webview's own copy: nothing leaves a password field, and a handler that cancelled
      // the event has put its own text on it.
      const active = document.activeElement
      if (active instanceof HTMLInputElement && active.type === 'password') return
      const own = e.defaultPrevented ? (e as ClipboardEvent).clipboardData?.getData('text/plain') : undefined
      const text = own ?? document.getSelection()?.toString() ?? ''
      if (text !== '') copy(text)
    })
  }
  const isEditableElement = (el: Element | null): boolean => {
    if (el == null || !el.isConnected) return false
    if (el instanceof HTMLInputElement) {
      return !el.disabled && !el.readOnly && TEXT_INPUT_TYPES.has(el.type.toLowerCase())
    }
    if (el instanceof HTMLTextAreaElement) return !el.disabled && !el.readOnly
    if (el instanceof HTMLElement) {
      if (el.isContentEditable) return true
      const attr = el.getAttribute('contenteditable')
      return attr === '' || attr?.toLowerCase() === 'true' || attr?.toLowerCase() === 'plaintext-only'
    }
    return false
  }
  const editableActiveElement = (): Element | null => {
    const active = document.activeElement
    return isEditableElement(active) ? active : null
  }
  const PASTE_DOM_WAIT_MS = 50

  // Engine `pasteStart(id)` is the sole gesture anchor: DOM `paste` never creates an unbound
  // blocker or leaks pre-start state across gestures. If `paste({ id, text })` arrives before
  // Blink dispatches DOM `paste`, hold the text for up to PASTE_DOM_WAIT_MS so a page `onPaste`
  // calling `e.preventDefault()` still cancels it, then flush on uncanceled DOM `paste` or when
  // the wait expires while the field keeps focus. A DOM `paste` that fires before `pasteStart`
  // belongs to no gesture, so a cancel there is not kept: HUD fields do not handle `onPaste`.
  let activePaste: {
    id: number
    field: Element
    domSeen: boolean
    cancelled: boolean
    pendingText?: string
  } | null = null
  let activePasteTimer: ReturnType<typeof setTimeout> | null = null
  let pendingFlushTimer: ReturnType<typeof setTimeout> | null = null
  const clearPendingFlush = (): void => {
    if (pendingFlushTimer != null) {
      clearTimeout(pendingFlushTimer)
      pendingFlushTimer = null
    }
  }
  const clearActivePaste = (): void => {
    activePaste = null
    if (activePasteTimer != null) {
      clearTimeout(activePasteTimer)
      activePasteTimer = null
    }
    clearPendingFlush()
  }

  const insertIfFocused = (field: Element, text: string): void => {
    if (field === document.activeElement && isEditableElement(field)) {
      document.execCommand('insertText', false, text)
    }
  }

  document.addEventListener('focusout', (e) => {
    const next = (e as FocusEvent).relatedTarget
    if (activePaste != null && !(next instanceof Node && activePaste.field.contains(next))) {
      clearActivePaste()
    }
  })

  document.addEventListener('paste', (e) => {
    const target = editableActiveElement()
    const matchesActive =
      activePaste != null &&
      (activePaste.field === target ||
        (e.target instanceof Node && activePaste.field.contains(e.target)))
    if (e.defaultPrevented) {
      if (matchesActive && activePaste != null) {
        if (activePaste.pendingText !== undefined) {
          // Fast reply had already arrived: drop it and finish this gesture now.
          clearActivePaste()
        } else {
          // Keep the canceled activePaste slot until its engine reply arrives so an overlapping
          // uncanceled DOM paste cannot re-arm insertion for this read.
          activePaste.domSeen = true
          activePaste.cancelled = true
          clearPendingFlush()
        }
      }
      return
    }
    e.preventDefault()
    if (matchesActive && activePaste != null && !activePaste.domSeen) {
      activePaste.domSeen = true
      if (!activePaste.cancelled && activePaste.pendingText !== undefined) {
        const { field, pendingText } = activePaste
        clearActivePaste()
        insertIfFocused(field, pendingText)
      }
    }
  })
  cef.listen('pasteStart', (payload) => {
    const id = Number(payload)
    if (!Number.isInteger(id) || id <= 0) return
    // Engine runs at most one paste at a time, so a new `pasteStart` supersedes any stale record.
    clearActivePaste()
    const field = editableActiveElement()
    if (field == null) return
    activePaste = { id, field, domSeen: false, cancelled: false }
    activePasteTimer = setTimeout(clearActivePaste, PASTE_FIELD_MS)
  })
  cef.listen('pasteEnd', (payload) => {
    const id = Number(payload)
    if (!Number.isInteger(id) || id <= 0) return
    if (activePaste?.id === id) clearActivePaste()
  })
  cef.listen('paste', (payload) => {
    let id: number
    let text: string
    try {
      const parsed = (typeof payload === 'string' ? JSON.parse(payload) : payload) as {
        id?: unknown
        text?: unknown
      }
      if (
        typeof parsed?.id !== 'number' ||
        !Number.isInteger(parsed.id) ||
        parsed.id <= 0 ||
        typeof parsed.text !== 'string'
      ) {
        return
      }
      id = parsed.id
      text = parsed.text
    } catch {
      return
    }
    if (activePaste == null || activePaste.id !== id) return
    if (activePaste.cancelled) {
      clearActivePaste()
      return
    }
    if (activePaste.domSeen) {
      const { field } = activePaste
      clearActivePaste()
      insertIfFocused(field, text)
      return
    }
    // Reply arrived before Blink dispatched DOM `paste`: buffer briefly so a page `onPaste`
    // handler calling `e.preventDefault()` can still cancel it, and flush otherwise.
    activePaste.pendingText = text
    clearPendingFlush()
    pendingFlushTimer = setTimeout(() => {
      if (
        activePaste == null ||
        activePaste.id !== id ||
        activePaste.cancelled ||
        activePaste.pendingText === undefined
      ) {
        return
      }
      const { field, pendingText } = activePaste
      clearActivePaste()
      insertIfFocused(field, pendingText)
    }, PASTE_DOM_WAIT_MS)
  })
}

export function installCefNativeBridge(): void {
  const cef = cefApi()
  if (cef == null) return

  const ch = new BroadcastChannel(bridgeChannelName())
  // page -> engine: only scene-bound Envelopes cross the boundary
  ch.onmessage = (e) => {
    const env = e.data as { to?: string } | undefined
    if (env?.to === 'scene') cef.emit(env)
  }
  // engine -> page: the native relay emits full Envelopes as JSON strings
  cef.listen('bridge', (payload) => {
    try {
      ch.postMessage(typeof payload === 'string' ? JSON.parse(payload) : payload)
    } catch {
      /* malformed envelope; drop */
    }
  })
  // (HUD focus — including text focus — now flows through the bridge scene as a 'uiFocus'
  // message on every platform; see useEngineSession. The only engine-addressed messages are the
  // clipboard and the console command below, and the stored values further down.)
  // The engine of a window on Wayland answers this, once per load of the page: on X11, macOS and
  // Windows the webview keeps its own clipboard.
  cef.listen('engineClipboard', () => routeClipboardToEngine(cef))
  cef.emit({ to: 'engine', kind: 'engineClipboard' })
  // Engine fps for the perf overlay (see useFps). HUD geometry does NOT come through here:
  // --ui-scale and the engine cutout rects are keyed off the scene's canvas report on every
  // platform (see lib/uiCanvasStore.ts).
  cef.listen('engineFps', (v) => {
    ;(window as Window & { __nativeEngineFps?: number }).__nativeEngineFps = Number(v)
  })
  // Engine-side text focus (scene textinput / engine text box): keys forward to this page
  // unconditionally, so the systemAction dispatcher needs the same don't-treat-keys-as-shortcuts
  // signal boot.js provides on web (see push_text_focus in src/react_hud_cef.rs).
  cef.listen('engineTextFocus', (v) => {
    ;(window as Window & { __engineTextFocus?: boolean }).__engineTextFocus = v === 'true'
  })

  // `window.engine_console_command(line)`: the promise-returning console RPC web.rs exports on web,
  // relayed by src/react_hud_cef.rs (resolves with the command output, rejects with its error).
  const pending = new Map<number, { resolve: (output: string) => void; reject: (e: Error) => void }>()
  let nextId = 1
  cef.listen('consoleReply', (payload) => {
    try {
      const r = JSON.parse(String(payload)) as { id: number; ok: boolean; output: string }
      const call = pending.get(r.id)
      if (call == null) return
      pending.delete(r.id)
      if (r.ok) call.resolve(r.output)
      else call.reject(new Error(r.output))
    } catch {
      /* malformed reply; drop */
    }
  })
  ;(window as Window & { engine_console_command?: (line: string) => Promise<string> }).engine_console_command = (line) =>
    new Promise((resolve, reject) => {
      const id = nextId++
      pending.set(id, { resolve, reject })
      cef.emit({ to: 'engine', kind: 'consoleCommand', id, line })
    })

  // The engine's /hud_* test commands (src/react_hud_cef/automation.rs): it asks which control a
  // selector names and whether a user could click it, then clicks and types through CEF itself.
  // A wait is answered when its state holds, or with an error when its time is up.
  cef.listen('hudAutomation', (payload) => {
    let request: HudRequest
    try {
      request = JSON.parse(String(payload)) as HudRequest
    } catch {
      return /* malformed request; the engine times it out */
    }
    // JSON.parse('null') and JSON.parse('7') succeed: not a request either
    if (!request || typeof request !== 'object' || Array.isArray(request)) return
    const reply = (fields: object): void => cef.emit({ to: 'engine', kind: 'hudAutomationReply', id: request.id, ...fields })
    if (request.op === 'wait') void answerHudWait(request).then(reply)
    else reply({ result: answerHudRequest(request) })
  })
}

export interface CefDownload {
  ok: boolean
  /** The folder it was saved to. */
  dir?: string
}

const downloads = new Map<string, (outcome: CefDownload) => void>()
let hearsDownloads = false

/** How the native download of `url` ended (the engine's CEF download handler reports each one), or
 *  not ok when nothing is heard within `timeoutMs`. Call it before starting the download. Null when
 *  window.cef is absent. */
export function cefDownloadOutcome(url: string, timeoutMs: number): Promise<CefDownload> | null {
  const cef = cefApi()
  if (cef == null) return null
  if (!hearsDownloads) {
    hearsDownloads = true
    cef.listen('download', (payload) => {
      try {
        const r = (typeof payload === 'string' ? JSON.parse(payload) : payload) as { url?: string; ok?: boolean; dir?: string | null }
        if (typeof r.url === 'string') downloads.get(r.url)?.({ ok: r.ok === true, dir: typeof r.dir === 'string' ? r.dir : undefined })
      } catch {
        /* malformed report; the wait times out */
      }
    })
  }
  return new Promise((resolve) => {
    const settle = (outcome: CefDownload): void => {
      clearTimeout(timer)
      downloads.delete(url)
      resolve(outcome)
    }
    const timer = setTimeout(() => settle({ ok: false }), timeoutMs)
    downloads.set(url, settle)
  })
}

export function cefOpenDownloads(): void {
  cefApi()?.emit({ to: 'engine', kind: 'openDownloads' })
}

/** Asks the engine to quit. No session is behind the request: the launch gate's Exit comes before
 *  any driver exists, and every other Exit goes the same way. False when window.cef is absent. */
export function cefQuit(): boolean {
  const cef = cefApi()
  if (cef == null) return false
  cef.emit({ to: 'engine', kind: 'quit' })
  return true
}

// The HUD's stored values (lib/prefs). Natively the engine keeps them: CEF's profile is per client
// and deleted when it exits. Null when window.cef is absent.
export function cefPrefs(): { load: () => Promise<Record<string, string>>; set: (key: string, value: string) => void } | null {
  const cef = cefApi()
  if (cef == null) return null
  return {
    load: () =>
      new Promise((resolve) => {
        cef.listen('prefs', (payload) => {
          try {
            resolve(JSON.parse(String(payload)) as Record<string, string>)
          } catch {
            resolve({})
          }
        })
        cef.emit({ to: 'engine', kind: 'prefsLoad' })
      }),
    set: (key, value) => cef.emit({ to: 'engine', kind: 'prefSet', key, value })
  }
}
