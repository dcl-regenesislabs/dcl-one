import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

describe("the native bridge's clipboard", () => {
  // jsdom has no clipboard: each test defines the webview's, and it goes with the test
  const browserWrite = vi.fn(async (_text: string) => undefined)
  let emitted: unknown[]
  let hear: (id: string, payload: unknown) => void
  // the bridge listens on the document for the page's life: a test takes its listeners away
  let listening: [string, EventListenerOrEventListenerObject][]
  // each test is one load of the page: the bridge sets the clipboard up once per document
  let installCefNativeBridge: () => void

  const asked = { to: 'engine', kind: 'engineClipboard' }
  const copied = (text: string): object => ({ to: 'engine', kind: 'copyToClipboard', text })
  const pastePayload = (id: number, text: string): string => JSON.stringify({ id, text })

  const installNative = (): void => {
    const listeners = new Map<string, (payload: unknown) => void>()
    hear = (id, payload) => listeners.get(id)?.(payload)
    ;(window as unknown as { cef: unknown }).cef = {
      emit: (payload: unknown) => emitted.push(payload),
      listen: (id: string, cb: (payload: unknown) => void) => listeners.set(id, cb)
    }
    vi.stubGlobal('BroadcastChannel', class { postMessage() {} })
    installCefNativeBridge()
  }
  /** The engine's window is on Wayland: it answers the page's request. */
  const installOnWayland = (): void => {
    installNative()
    expect(emitted.splice(0)).toEqual([asked])
    hear('engineClipboard', '')
  }

  beforeEach(async () => {
    vi.resetModules()
    ;({ installCefNativeBridge } = await import('../lib/cefNativeBridge'))
    emitted = []
    listening = []
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: browserWrite }, configurable: true })
    const listen = document.addEventListener.bind(document)
    vi.spyOn(document, 'addEventListener').mockImplementation((type: string, listener: EventListenerOrEventListenerObject) => {
      listening.push([type, listener])
      listen(type, listener)
    })
  })
  afterEach(() => {
    for (const [type, listener] of listening) document.removeEventListener(type, listener)
    delete (window as unknown as { cef?: unknown }).cef
    Reflect.deleteProperty(navigator, 'clipboard')
    browserWrite.mockClear()
    document.body.innerHTML = ''
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
  })

  it('sends what the page copies to the engine: a written text, and a copied or cut selection', async () => {
    installOnWayland()

    await expect(navigator.clipboard.writeText('0xabc')).resolves.toBeUndefined()
    expect(browserWrite).not.toHaveBeenCalled()

    document.body.innerHTML = '<p>picked words</p>'
    document.dispatchEvent(new Event('copy'))
    document.getSelection()!.selectAllChildren(document.body.firstElementChild!)
    document.dispatchEvent(new Event('copy'))
    document.dispatchEvent(new Event('cut'))

    expect(emitted).toEqual([copied('0xabc'), copied('picked words'), copied('picked words')])
  })

  it("copies the text a handler put on a cancelled copy, and nothing from a password field", () => {
    installOnWayland()
    document.body.innerHTML = '<p>picked words</p><input id="secret" type="password" value="hunter2">'
    document.getSelection()!.selectAllChildren(document.body.firstElementChild!)

    const own = new Event('copy', { cancelable: true })
    Object.defineProperty(own, 'clipboardData', { value: { getData: (type: string) => (type === 'text/plain' ? 'own text' : '') } })
    own.preventDefault()
    document.dispatchEvent(own)
    expect(emitted.splice(0)).toEqual([copied('own text')])

    document.getElementById('secret')!.focus()
    document.dispatchEvent(new Event('copy'))
    document.dispatchEvent(new Event('cut'))
    expect(emitted).toEqual([])
  })

  it('copies nothing when a handler cancels the copy and sets no text', () => {
    installOnWayland()
    document.body.innerHTML = '<p>picked words</p>'
    const field = document.body.firstElementChild!
    document.getSelection()!.selectAllChildren(field)
    // jsdom has no ClipboardEvent or DataTransfer. In the webview the event's data gives '' for a type no handler set.
    const copy = (): void => {
      const e = new Event('copy', { bubbles: true, cancelable: true })
      Object.defineProperty(e, 'clipboardData', { value: { getData: () => '' } })
      field.dispatchEvent(e)
    }

    const cancel = (e: Event): void => e.preventDefault()
    field.addEventListener('copy', cancel)
    copy()
    expect(emitted).toEqual([])

    // the same event with no handler: the selection is copied
    field.removeEventListener('copy', cancel)
    copy()
    expect(emitted).toEqual([copied('picked words')])
  })

  it("never asks the engine for the clipboard: it stops the webview's paste and types the text into editable fields", () => {
    vi.useFakeTimers()
    try {
      installOnWayland()
      const execCommand = vi.fn(() => true)
      document.execCommand = execCommand
      document.body.innerHTML =
        '<input id="chat"><textarea id="bio"></textarea><div id="rich" contenteditable="true" tabindex="0"></div>'

      // pasteStart before DOM paste (input): inserts immediately on paste reply.
      document.getElementById('chat')!.focus()
      hear('pasteStart', '1')
      expect(document.dispatchEvent(new Event('paste', { cancelable: true }))).toBe(false)
      expect(emitted).toEqual([])
      expect(execCommand).not.toHaveBeenCalled()
      hear('paste', pastePayload(1, 'from the session'))
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'from the session')

      // pasteStart before DOM paste (textarea)
      document.getElementById('bio')!.focus()
      hear('pasteStart', '2')
      expect(document.dispatchEvent(new Event('paste', { cancelable: true }))).toBe(false)
      hear('paste', pastePayload(2, 'in textarea'))
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'in textarea')

      // Uncanceled DOM paste beating pasteStart (contenteditable): still delivers cleanly via the
      // 50ms fallback timer while focus remains in the field.
      document.getElementById('rich')!.focus()
      expect(document.dispatchEvent(new Event('paste', { cancelable: true }))).toBe(false)
      hear('pasteStart', '3')
      hear('paste', pastePayload(3, 'in rich'))
      expect(execCommand).toHaveBeenCalledTimes(2)
      vi.advanceTimersByTime(50)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'in rich')
      expect(execCommand).toHaveBeenCalledTimes(3)
    } finally {
      vi.useRealTimers()
    }
  })

  it('buffers a fast paste reply until DOM paste so cancellation wins, and flushes on uncanceled DOM paste or fallback timer', () => {
    vi.useFakeTimers()
    try {
      installOnWayland()
      const execCommand = vi.fn(() => true)
      document.execCommand = execCommand
      document.body.innerHTML = '<input id="chat"><input id="search">'
      const chat = document.getElementById('chat')!
      const search = document.getElementById('search')!

      // Fast reply followed by canceled DOM paste: must produce 0 insertions even after timers.
      let cancelChat = true
      chat.addEventListener('paste', (e) => {
        if (cancelChat) e.preventDefault()
      })
      chat.focus()
      hear('pasteStart', '1')
      hear('paste', pastePayload(1, 'must be canceled'))
      expect(execCommand).not.toHaveBeenCalled()
      chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
      vi.advanceTimersByTime(3_000)
      expect(execCommand).not.toHaveBeenCalled()

      // Fast reply followed by uncanceled DOM paste: delivers immediately on DOM paste.
      cancelChat = false
      hear('pasteStart', '2')
      hear('paste', pastePayload(2, 'fast then dom'))
      expect(execCommand).not.toHaveBeenCalled()
      expect(chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))).toBe(false)
      expect(execCommand).toHaveBeenCalledTimes(1)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'fast then dom')

      // Fast reply when Blink never dispatches DOM paste: flushes after the fallback timer,
      // leaving no blocker behind for the next paste.
      search.focus()
      hear('pasteStart', '3')
      hear('paste', pastePayload(3, 'fallback flush'))
      expect(execCommand).toHaveBeenCalledTimes(1)
      vi.advanceTimersByTime(50)
      expect(execCommand).toHaveBeenCalledTimes(2)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'fallback flush')
    } finally {
      vi.useRealTimers()
    }
  })

  it('does not let an earlier rejected key DOM paste leak domSeen or cancellation into the next paste', () => {
    vi.useFakeTimers()
    try {
      installOnWayland()
      const execCommand = vi.fn(() => true)
      document.execCommand = execCommand
      document.body.innerHTML = '<input id="chat">'
      const chat = document.getElementById('chat')!
      let cancelNext = false
      chat.addEventListener('paste', (e) => {
        if (cancelNext) e.preventDefault()
      })

      // Scenario 1: Uncanceled DOM paste from rejected key #1 must NOT set domSeen=true for key #2,
      // so a fast paste(2) still waits for key #2's DOM paste and honours its preventDefault().
      chat.focus()
      expect(chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))).toBe(false)
      cancelNext = true
      hear('pasteStart', '2')
      hear('paste', pastePayload(2, 'must still be canceled'))
      expect(execCommand).not.toHaveBeenCalled()
      chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
      vi.advanceTimersByTime(3_000)
      expect(execCommand).not.toHaveBeenCalled()

      // Scenario 2a: Canceled DOM paste from rejected key must NOT suppress key #3 (DOM-before-reply).
      cancelNext = true
      chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
      cancelNext = false
      hear('pasteStart', '3')
      expect(chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))).toBe(false)
      hear('paste', pastePayload(3, 'valid dom before reply'))
      expect(execCommand).toHaveBeenCalledTimes(1)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'valid dom before reply')

      // Scenario 2b: Canceled DOM paste from rejected key must NOT suppress key #4 (reply-before-DOM).
      cancelNext = true
      chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
      cancelNext = false
      hear('pasteStart', '4')
      hear('paste', pastePayload(4, 'valid reply before dom'))
      expect(chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))).toBe(false)
      expect(execCommand).toHaveBeenCalledTimes(2)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'valid reply before dom')
    } finally {
      vi.useRealTimers()
    }
  })

  it('does not let a pasteStart on a non-editable HUD surface hijack a later focused field', () => {
    installOnWayland()
    const execCommand = vi.fn(() => true)
    document.execCommand = execCommand
    document.body.innerHTML = '<button id="hud-btn">ok</button><input id="search">'
    const btn = document.getElementById('hud-btn')!
    const search = document.getElementById('search')!

    // User presses Ctrl+V on a non-editable HUD surface; engine starts read #1 (no DOM paste).
    btn.focus()
    hear('pasteStart', '1')

    // While read #1 is still in flight, user focuses search and hits Ctrl+V (engine drops key #2).
    search.focus()
    document.dispatchEvent(new Event('paste', { cancelable: true }))

    // Read #1 finishes: must be dropped, never inserted into search.
    hear('paste', pastePayload(1, 'from non-editable surface'))
    expect(execCommand).not.toHaveBeenCalled()

    // Subsequent valid paste in search succeeds.
    hear('pasteStart', '2')
    document.dispatchEvent(new Event('paste', { cancelable: true }))
    hear('paste', pastePayload(2, 'for search'))
    expect(execCommand).toHaveBeenCalledTimes(1)
    expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'for search')
  })

  it('drops stale replies when focus leaves a field even if focus returns before the reply arrives', () => {
    vi.useFakeTimers()
    try {
      installOnWayland()
      const execCommand = vi.fn(() => true)
      document.execCommand = execCommand
      document.body.innerHTML = '<input id="chat"><input id="search">'
      const chat = document.getElementById('chat')!
      const search = document.getElementById('search')!

      // Unsolicited paste reply with no prior pasteStart is discarded.
      chat.focus()
      hear('paste', pastePayload(1, 'unsolicited'))
      expect(execCommand).not.toHaveBeenCalled()

      // Focus leaves chat to search, then returns to chat before reply arrives: reply is dropped.
      hear('pasteStart', '2')
      document.dispatchEvent(new Event('paste', { cancelable: true }))
      search.focus()
      chat.focus()
      hear('paste', pastePayload(2, 'stale after leaving chat'))
      vi.advanceTimersByTime(100)
      expect(execCommand).not.toHaveBeenCalled()

      // Focus leaves during the 50ms fallback wait and returns: buffered reply is also dropped.
      hear('pasteStart', '3')
      hear('paste', pastePayload(3, 'buffered then left'))
      search.focus()
      chat.focus()
      vi.advanceTimersByTime(100)
      expect(execCommand).not.toHaveBeenCalled()

      // Matching gesture without leaving focus succeeds.
      hear('pasteStart', '4')
      document.dispatchEvent(new Event('paste', { cancelable: true }))
      hear('paste', pastePayload(4, 'for the chat'))
      expect(execCommand).toHaveBeenCalledTimes(1)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'for the chat')
    } finally {
      vi.useRealTimers()
    }
  })

  it('drops an expired chat paste reply even after a new paste starts in a search field', () => {
    vi.useFakeTimers()
    try {
      installOnWayland()
      const execCommand = vi.fn(() => true)
      document.execCommand = execCommand
      document.body.innerHTML = '<input id="chat"><input id="search">'
      const chat = document.getElementById('chat')!
      const search = document.getElementById('search')!

      // Gesture #1 in chat expires after PASTE_FIELD_MS.
      chat.focus()
      hear('pasteStart', '1')
      document.dispatchEvent(new Event('paste', { cancelable: true }))
      vi.advanceTimersByTime(2_501)

      // User focuses search and starts gesture #2.
      search.focus()
      // Late paste #1 from chat arrives before pasteStart #2: must be dropped.
      hear('paste', pastePayload(1, 'expired chat secret'))
      expect(execCommand).not.toHaveBeenCalled()
      hear('pasteEnd', '1')

      hear('pasteStart', '2')
      document.dispatchEvent(new Event('paste', { cancelable: true }))
      // Even after pasteStart #2, a late reply or pasteEnd for #1 cannot affect #2.
      hear('paste', pastePayload(1, 'still expired'))
      hear('pasteEnd', '1')
      expect(execCommand).not.toHaveBeenCalled()

      // Search's own reply #2 succeeds.
      hear('paste', pastePayload(2, 'for search'))
      expect(execCommand).toHaveBeenCalledTimes(1)
      expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'for search')
    } finally {
      vi.useRealTimers()
    }
  })

  it('does not clobber an in-flight paste target when focus moves, and clears on matching pasteEnd', () => {
    installOnWayland()
    const execCommand = vi.fn(() => true)
    document.execCommand = execCommand
    document.body.innerHTML = '<input id="chat"><input id="search">'
    const chat = document.getElementById('chat')!
    const search = document.getElementById('search')!

    // Paste #1 started in chat; before it finishes, user focuses search and hits paste again.
    chat.focus()
    hear('pasteStart', '1')
    document.dispatchEvent(new Event('paste', { cancelable: true }))
    search.focus()
    document.dispatchEvent(new Event('paste', { cancelable: true }))
    // Engine delivers paste #1 (for chat): must be dropped, not pasted into search.
    hear('paste', pastePayload(1, 'from chat paste'))
    expect(execCommand).not.toHaveBeenCalled()

    // Empty paste in chat ends with correlated pasteEnd, allowing an immediate paste into search.
    chat.focus()
    hear('pasteStart', '2')
    document.dispatchEvent(new Event('paste', { cancelable: true }))
    hear('pasteEnd', '2')
    search.focus()
    hear('pasteStart', '3')
    document.dispatchEvent(new Event('paste', { cancelable: true }))
    hear('paste', pastePayload(3, 'for search'))
    expect(execCommand).toHaveBeenCalledTimes(1)
    expect(execCommand).toHaveBeenCalledWith('insertText', false, 'for search')
  })

  it('drops paste replies when the focused element is not a text-editable field', () => {
    installOnWayland()
    const execCommand = vi.fn(() => true)
    document.execCommand = execCommand
    document.body.innerHTML =
      '<button id="btn">ok</button>' +
      '<input id="ro" readonly>' +
      '<input id="dis" disabled>' +
      '<input id="cb" type="checkbox">' +
      '<input id="rad" type="radio">' +
      '<input id="ibtn" type="button">' +
      '<input id="rng" type="range">' +
      '<textarea id="taro" readonly></textarea>' +
      '<textarea id="tadis" disabled></textarea>'

    let id = 1
    for (const elId of ['btn', 'ro', 'dis', 'cb', 'rad', 'ibtn', 'rng', 'taro', 'tadis']) {
      document.getElementById(elId)!.focus()
      hear('pasteStart', String(id))
      document.dispatchEvent(new Event('paste', { cancelable: true }))
      hear('paste', pastePayload(id, 'secret'))
      id++
      expect(execCommand).not.toHaveBeenCalled()
    }
  })

  it('honours e.preventDefault() and keeps cancellation intact across an overlapping uncanceled gesture', () => {
    installOnWayland()
    const execCommand = vi.fn(() => true)
    document.execCommand = execCommand
    document.body.innerHTML = '<input id="chat">'
    const chat = document.getElementById('chat')!
    let cancelNext = true
    chat.addEventListener('paste', (e) => {
      if (cancelNext) e.preventDefault()
    })

    chat.focus()
    hear('pasteStart', '1')
    chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
    cancelNext = false
    chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
    hear('paste', pastePayload(1, 'from canceled first paste'))
    expect(execCommand).not.toHaveBeenCalled()

    // Next uncanceled gesture with its own pasteStart succeeds.
    hear('pasteStart', '2')
    chat.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
    hear('paste', pastePayload(2, 'allowed'))
    expect(execCommand).toHaveBeenCalledTimes(1)
    expect(execCommand).toHaveBeenLastCalledWith('insertText', false, 'allowed')
  })

  it('sets the clipboard up once in a document, however often the page mounts and the engine answers', () => {
    installOnWayland()
    installCefNativeBridge()
    expect(emitted.splice(0)).toEqual([asked])
    hear('engineClipboard', '')
    hear('engineClipboard', '')
    const execCommand = vi.fn(() => true)
    document.execCommand = execCommand

    document.body.innerHTML = '<p>picked words</p><input id="chat">'
    document.getSelection()!.selectAllChildren(document.body.firstElementChild!)
    document.dispatchEvent(new Event('copy'))
    document.getElementById('chat')!.focus()
    hear('pasteStart', '1')
    document.dispatchEvent(new Event('paste', { cancelable: true }))
    hear('paste', pastePayload(1, 'from the session'))

    expect(emitted).toEqual([copied('picked words')])
    expect(execCommand).toHaveBeenCalledTimes(1)
  })

  it.each([
    ['until the engine answers (a window on X11, macOS, Windows)', installNative, [asked]],
    ['where window.cef is absent (the web)', () => installCefNativeBridge(), []]
  ])("keeps the webview's clipboard %s", async (_where, install, requests) => {
    install()

    await navigator.clipboard.writeText('0xabc')
    expect(browserWrite).toHaveBeenCalledWith('0xabc')
    expect(document.dispatchEvent(new Event('paste', { cancelable: true }))).toBe(true)
    expect(emitted).toEqual(requests)
  })
})
