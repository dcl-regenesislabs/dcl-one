import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Chat } from '../../features/chat/Chat'
import { SettingsPanel } from '../../features/settings/SettingsPanel'
import type { ChatLine, ChatState } from '../../features/session/useEngineSession'
import { TRANSLATE_URL, hasTranslatableText, languageFromSettings, matchLanguage, resetTranslations, setAutoTranslate, setAutoTranslateDefault, splitForTranslation, systemLanguage, translateText } from '@explorer-core/features/chat/translation'
import { PREF, getPref } from '@explorer-core/lib/prefs'
import { pingModeFor, resetPingPrefs, setPingDefault, setPingMode } from '../../features/chat/ping'
import { fakeProfileState, fakeSession } from '../harness'

/** Answers each translate request with `answer(q)`, recording the requests. */
function mockServer(answer: (q: string[]) => { translatedText: string[]; detectedLanguage: { language: string }[] } | number) {
  const requests: { q: string[]; target: string; source: string; format: string }[] = []
  const realFetch = globalThis.fetch
  const spy = vi.spyOn(globalThis, 'fetch').mockImplementation((input, init) => {
    if (String(input) !== TRANSLATE_URL) return realFetch(input, init)
    const body = JSON.parse(String(init?.body)) as (typeof requests)[number]
    requests.push(body)
    const a = answer(body.q)
    return Promise.resolve(typeof a === 'number' ? new Response('', { status: a }) : new Response(JSON.stringify(a)))
  })
  return { requests, spy }
}

const es = (map: Record<string, string>) => (q: string[]) => ({
  translatedText: q.map((s) => map[s] ?? s),
  detectedLanguage: q.map(() => ({ language: 'es' }))
})

beforeEach(() => {
  localStorage.clear()
  resetTranslations()
  resetPingPrefs()
})
afterEach(() => vi.restoreAllMocks())

// The auto-translate row of the open conversation menu: the row is the switch.
const autoTranslateSwitch = (): HTMLElement => screen.getByRole('menuitemcheckbox', { name: /Auto-Translate/ })

describe('translation languages', () => {
  it('matches browser tags to the server languages', () => {
    expect(matchLanguage('es-AR')).toBe('es')
    expect(matchLanguage('pt-BR')).toBe('pt-BR')
    expect(matchLanguage('pt-PT')).toBe('pt')
    expect(matchLanguage('zh-TW')).toBe('zh-Hant')
    expect(matchLanguage('zh-CN')).toBe('zh-Hans')
    expect(matchLanguage('no')).toBe('nb')
    expect(matchLanguage('xx')).toBeNull()
  })

  it('the system language is the first the server has, else English', () => {
    expect(systemLanguage(['gsw', 'de-CH', 'en'])).toBe('de')
    expect(systemLanguage(['xx'])).toBe('en')
  })
})

describe('splitting a message for translation', () => {
  it('keeps links, mentions, coordinates and emoji back from the server', () => {
    const parts = splitForTranslation('hola @Ana 😀 ven a 10,20 https://x.org/a ok')
    expect(parts.filter((p) => p.translate).map((p) => p.value)).toEqual(['hola ', ' ', ' ven a ', ' ', ' ok'].filter((v) => /\p{L}/u.test(v)))
    expect(parts.map((p) => p.value).join('')).toBe('hola @Ana 😀 ven a 10,20 https://x.org/a ok')
  })

  it('keeps bold and italic tags back, around the words they style', () => {
    expect(splitForTranslation('<b>hola</b> a <i>todos</i> <br>')).toEqual([
      { value: '<b>', translate: false },
      { value: 'hola', translate: true },
      { value: '</b>', translate: false },
      { value: ' a ', translate: true },
      { value: '<i>', translate: false },
      { value: 'todos', translate: true },
      { value: '</i>', translate: false },
      { value: ' <br>', translate: true }
    ])
  })

  it('keeps back a tag shown as written, which alone is nothing to translate', () => {
    expect(splitForTranslation('hola amigo</b> <b></b>')).toEqual([
      { value: 'hola amigo', translate: true },
      { value: '</b>', translate: false },
      { value: ' ', translate: false },
      { value: '<b>', translate: false },
      { value: '</b>', translate: false }
    ])
    for (const text of ['</b>', '<b></b>', '<i x>']) expect(hasTranslatableText(text)).toBe(false)
  })

  it('a message of emoji and numbers has nothing to translate', async () => {
    const { requests } = mockServer(es({}))
    expect(await translateText('👍👍 100', 'en')).toBeNull()
    expect(requests).toHaveLength(0)
  })
})

describe('translateText', () => {
  it('sends the text runs in one batch and puts the answers back between the kept parts', async () => {
    const { requests } = mockServer(es({ hola: 'hello', 'que tal': 'how are you' }))
    expect(await translateText('hola 😀 que tal ', 'en')).toEqual({ text: 'hello 😀 how are you ', from: 'es' })
    expect(requests).toEqual([{ q: ['hola', 'que tal'], source: 'auto', target: 'en', format: 'text' }])
  })

  it('a message already in the language is left as it is', async () => {
    mockServer((q) => ({ translatedText: q, detectedLanguage: q.map(() => ({ language: 'en' })) }))
    expect(await translateText('hello there', 'en')).toBeNull()
  })

  it('throws on an error or a malformed answer', async () => {
    mockServer(() => 500)
    await expect(translateText('hola', 'en')).rejects.toThrow()
    vi.restoreAllMocks()
    mockServer(() => ({ translatedText: [], detectedLanguage: [] }))
    await expect(translateText('hola', 'en')).rejects.toThrow()
  })
})

const me = { address: '0xme', name: 'me' }
const line = (over: Partial<ChatLine>): ChatLine => ({
  sender: '0xana',
  message: 'hola',
  channel: 'Nearby',
  messageId: '0xana:45000.5',
  id: 1,
  ts: 1_700_000_000_000,
  ...over
})
const renderChat = (messages: ChatLine[], channel = 'Nearby', nearby = channel === 'Nearby' ? messages : []) => {
  const conversations = channel === 'Nearby' ? [] : [{ address: channel, unread: 0, state: 'connected' as const, online: true }]
  const chat: ChatState = { ...fakeSession().chat, open: true, channel, messages, nearby, conversations }
  return { chat, ...render(<Chat chat={chat} me={me} />) }
}

describe('chat translation', () => {
  it('an auto-translating conversation shows the translation, marked, with the original a click away', async () => {
    mockServer(es({ hola: 'hello' }))
    setAutoTranslate('Nearby', true)
    renderChat([line({})])
    expect(await screen.findByText('hello')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'From Spanish · See original' }))
    expect(screen.getByText('hola')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'See translation' }))
    expect(screen.getByText('hello')).toBeInTheDocument()
  })

  it('a translation in flight is an icon of its own; the tooltip follows it when it lands', async () => {
    let release!: () => void
    const gate = new Promise<void>((r) => {
      release = r
    })
    const realFetch = globalThis.fetch
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      if (String(input) !== TRANSLATE_URL) return realFetch(input, init)
      await gate
      return new Response(JSON.stringify(es({ hola: 'hello' })(['hola'])))
    })
    setAutoTranslate('Nearby', true)
    renderChat([line({})])
    await userEvent.hover(await screen.findByRole('img', { name: 'Waiting for translation' }))
    expect(await screen.findByText('Waiting for translation', { selector: '[role=tooltip]' })).toBeInTheDocument()
    release()
    expect(await screen.findByText('From Spanish · See original', { selector: '[role=tooltip]' })).toBeInTheDocument()
  })

  it('a message already in the language has no icon', async () => {
    const { requests } = mockServer((q) => ({ translatedText: q, detectedLanguage: q.map(() => ({ language: 'en' })) }))
    setAutoTranslate('Nearby', true)
    renderChat([line({ message: 'hello there' })])
    await waitFor(() => expect(requests).toHaveLength(1))
    await act(async () => {})
    expect(screen.queryByRole('img', { name: 'Waiting for translation' })).toBeNull()
    expect(screen.queryByRole('button', { name: /See original|Translate/ })).toBeNull()
  })

  it('never translates your own messages or system lines', async () => {
    const { requests } = mockServer(es({ hola: 'hello' }))
    setAutoTranslate('Nearby', true)
    renderChat([line({ sender: '0xME', id: 1 }), line({ sender: '', messageId: '', id: 2 })])
    await act(async () => {})
    expect(requests).toHaveLength(0)
    // by hand: a system line has the one-click icon, your own message only its menu's row
    expect(screen.getAllByRole('button', { name: 'Translate' })).toHaveLength(1)
  })

  it('auto-translation is off by default; a line is translated by hand from its button', async () => {
    const { requests } = mockServer(es({ hola: 'hello' }))
    renderChat([line({})])
    await act(async () => {})
    expect(requests).toHaveLength(0)
    await userEvent.click(screen.getByRole('button', { name: 'Translate' }))
    expect(await screen.findByText('hello')).toBeInTheDocument()
  })

  it('the default applies to conversations not switched by hand', async () => {
    const { requests } = mockServer(es({ hola: 'hello' }))
    setAutoTranslateDefault(true)
    setAutoTranslate('0xbob', false)
    renderChat([line({ channel: '0xbob' })], '0xbob')
    await act(async () => {})
    expect(requests).toHaveLength(0)
    await userEvent.click(screen.getByRole('button', { name: 'Conversation options' }))
    expect(autoTranslateSwitch()).not.toBeChecked()
    await userEvent.click(autoTranslateSwitch())
    expect(await screen.findByText('hello')).toBeInTheDocument()
    expect(JSON.parse(getPref(PREF.chatAutoTranslateChannels) ?? '{}')).toEqual({ '0xbob': true })
  })

  it('an auto-translating Nearby sends each translation to the bubble over the speaker, once', async () => {
    mockServer(es({ hola: 'hello' }))
    setAutoTranslate('Nearby', true)
    const { chat, rerender } = renderChat([line({})])
    expect(await screen.findByText('hello')).toBeInTheDocument()
    expect(chat.bubbleText).toHaveBeenCalledWith('0xana', '0xana:45000.5', 'hello')
    rerender(<Chat chat={{ ...chat }} me={me} />)
    await userEvent.click(screen.getByRole('button', { name: 'From Spanish · See original' }))
    expect(chat.bubbleText).toHaveBeenCalledTimes(1)
  })

  it('Nearby\'s bubbles are translated while a DM is shown', async () => {
    const { requests } = mockServer(es({ hola: 'hello' }))
    setAutoTranslate('Nearby', true)
    const { chat } = renderChat([], '0xbob', [line({})])
    await waitFor(() => expect(chat.bubbleText).toHaveBeenCalledWith('0xana', '0xana:45000.5', 'hello'))
    expect(requests).toHaveLength(1)
  })

  it('a line translated by hand leaves the bubble alone', async () => {
    mockServer(es({ hola: 'hello' }))
    const { chat } = renderChat([line({})])
    await userEvent.click(screen.getByRole('button', { name: 'Translate' }))
    expect(await screen.findByText('hello')).toBeInTheDocument()
    expect(chat.bubbleText).not.toHaveBeenCalled()
  })

  it('a message asked for by hand that is already in the language gets a grey icon saying so', async () => {
    mockServer((q) => ({ translatedText: q, detectedLanguage: q.map(() => ({ language: 'en' })) }))
    renderChat([line({ message: 'hello there' })])
    await userEvent.click(screen.getByRole('button', { name: 'Translate' }))
    expect(await screen.findByRole('img', { name: 'Already in English' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Translate' })).toBeNull()
  })

  it('switching auto-translation off shows the original words again, and back on the translations', async () => {
    mockServer(es({ hola: 'hello' }))
    setAutoTranslate('Nearby', true)
    renderChat([line({})])
    expect(await screen.findByText('hello')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Conversation options' }))
    expect(autoTranslateSwitch()).toBeChecked()
    await userEvent.click(autoTranslateSwitch())
    expect(screen.getByText('hola')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'See translation' })).toBeInTheDocument()
    expect(autoTranslateSwitch()).not.toBeChecked()
    await userEvent.click(autoTranslateSwitch())
    expect(screen.getByText('hello')).toBeInTheDocument()
  })

  it('deleting a conversation\'s history puts it back on the default', async () => {
    setAutoTranslateDefault(true)
    setAutoTranslate('0xbob', false)
    setAutoTranslate('0xcat', false)
    renderChat([], '0xbob')
    await userEvent.click(screen.getByRole('button', { name: 'Conversation options' }))
    await userEvent.click(screen.getByText('Delete Chat History'))
    await userEvent.click(screen.getByRole('button', { name: 'Conversation options' }))
    expect(autoTranslateSwitch()).toBeChecked()
    expect(JSON.parse(getPref(PREF.chatAutoTranslateChannels) ?? '{}')).toEqual({ '0xcat': false })
  })

  it('an auto-translation that fails leaves the message as it was; a hand one says so', async () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    const { requests } = mockServer(() => 503)
    setAutoTranslate('Nearby', true)
    renderChat([line({})])
    await waitFor(() => expect(requests).toHaveLength(1))
    await waitFor(() => expect(screen.getByRole('button', { name: 'Translate' })).toBeInTheDocument())
    expect(screen.queryByRole('button', { name: /Couldn't translate/ })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Translate' }))
    expect(await screen.findByRole('button', { name: "Couldn't translate · Retry" })).toBeInTheDocument()
    expect(screen.getByText('hola')).toBeInTheDocument()
  })
})

describe('message options', () => {
  // jsdom has no clipboard: a test defines one, and it goes with the test
  const stubClipboard = (): ReturnType<typeof vi.fn> => {
    const writeText = vi.fn(() => Promise.resolve())
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    return writeText
  }
  afterEach(() => {
    Reflect.deleteProperty(navigator, 'clipboard')
  })
  const rows = (): (string | null)[] => screen.getAllByRole('menuitem').map((r) => r.textContent)

  it('every message has the options, others\', your own and system lines alike: Copy, then Translate', async () => {
    renderChat([line({}), line({ sender: '0xME', id: 2, messageId: '0xme:1' }), line({ sender: '', messageId: '', id: 3 })])
    const options = screen.getAllByRole('button', { name: 'Message options' })
    expect(options).toHaveLength(3)
    for (const dots of options) {
      await userEvent.click(dots)
      expect(dots).toHaveAttribute('aria-expanded', 'true')
      expect(rows()).toEqual(['Copy', 'Translate'])
      await userEvent.click(dots)
      expect(screen.queryByRole('menu')).toBeNull()
    }
  })

  it('Copy takes the words the bubble shows and closes the menu', async () => {
    mockServer(es({ hola: 'hello' }))
    const writeText = stubClipboard()
    renderChat([line({})])
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Copy' }))
    expect(writeText).toHaveBeenLastCalledWith('hola')
    expect(screen.queryByRole('menu')).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Translate' }))
    expect(await screen.findByText('hello')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Copy' }))
    expect(writeText).toHaveBeenLastCalledWith('hello')
  })

  it('Copy without a clipboard closes the menu and does nothing else', async () => {
    renderChat([line({})])
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Copy' }))
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('Translate turns to See Original once translated, and back', async () => {
    const { requests } = mockServer(es({ hola: 'hello' }))
    renderChat([line({})])
    const dots = screen.getByRole('button', { name: 'Message options' })
    await userEvent.click(dots)
    await userEvent.click(screen.getByRole('menuitem', { name: 'Translate' }))
    expect(screen.queryByRole('menu')).toBeNull()
    expect(await screen.findByText('hello')).toBeInTheDocument()
    await userEvent.click(dots)
    expect(rows()).toEqual(['Copy', 'See Original'])
    await userEvent.click(screen.getByRole('menuitem', { name: 'See Original' }))
    expect(screen.getByText('hola')).toBeInTheDocument()
    await userEvent.click(dots)
    await userEvent.click(screen.getByRole('menuitem', { name: 'Translate' }))
    expect(screen.getByText('hello')).toBeInTheDocument()
    expect(requests).toHaveLength(1)
  })

  it('your own message is translated from its menu', async () => {
    mockServer(es({ hola: 'hello' }))
    renderChat([line({ sender: '0xME', messageId: '0xme:1' })])
    expect(screen.queryByRole('button', { name: 'Translate' })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    await userEvent.click(screen.getByRole('menuitem', { name: 'Translate' }))
    expect(await screen.findByText('hello')).toBeInTheDocument()
  })

  it('a message with nothing to translate has Copy alone, and no icon', async () => {
    renderChat([line({ message: '👍 123' })])
    expect(screen.queryByRole('button', { name: 'Translate' })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    expect(rows()).toEqual(['Copy'])
  })

  it('system lines of the same millisecond keep a translation each', async () => {
    mockServer(es({ hola: 'hello', adios: 'bye' }))
    renderChat([line({ sender: '', messageId: '', id: 1 }), line({ sender: '', messageId: '', id: 2, message: 'adios' })])
    await userEvent.click(screen.getAllByRole('button', { name: 'Message options' })[0])
    await userEvent.click(screen.getByRole('menuitem', { name: 'Translate' }))
    expect(await screen.findByText('hello')).toBeInTheDocument()
    expect(screen.getByText('adios')).toBeInTheDocument()
  })

  it('opened from the keyboard, the focus goes to Copy and comes back to the dots', async () => {
    stubClipboard()
    renderChat([line({})])
    const dots = screen.getByRole('button', { name: 'Message options' })
    act(() => dots.focus())
    await userEvent.keyboard('{Enter}')
    expect(screen.getByRole('menuitem', { name: 'Copy' })).toHaveFocus()
    await userEvent.keyboard('{ArrowDown}')
    expect(screen.getByRole('menuitem', { name: 'Translate' })).toHaveFocus()
    await userEvent.keyboard('{ArrowUp}{Enter}')
    expect(screen.queryByRole('menu')).toBeNull()
    expect(dots).toHaveFocus()
  })

  it('a press outside closes the menu', async () => {
    renderChat([line({})])
    await userEvent.click(screen.getByRole('button', { name: 'Message options' }))
    expect(screen.getByRole('menu')).toBeInTheDocument()
    await userEvent.click(screen.getByText('hola'))
    expect(screen.queryByRole('menu')).toBeNull()
  })
})

describe('translation settings', () => {
  it('messages are translated into the language the engine setting picks, else the system one', () => {
    const language = (value: number) => ({
      name: 'Language',
      category: 'Chat',
      description: '',
      minValue: 0,
      maxValue: 2,
      namedVariants: [
        { name: 'System (en-GB)', description: '' },
        { name: '日本語', description: '' },
        { name: 'Unknown', description: '' }
      ],
      value,
      default: 0,
      stepSize: 1,
      disabled: false
    })
    expect(languageFromSettings([language(1)])).toBe('ja')
    expect(languageFromSettings([language(0)])).toBe(systemLanguage())
    expect(languageFromSettings([language(2)])).toBe(systemLanguage())
    expect(languageFromSettings([])).toBe(systemLanguage())
  })

  it('the Chat tab holds the auto-translate default, kept as a HUD pref', async () => {
    render(
      <SettingsPanel
        lobbyStage={{ preset: 'halloween-2026', offered: ['game-world', 'halloween-2026', 'holidays-2026'], set: vi.fn() }}
        settings={{ ...fakeSession().settings, open: true, list: [] }}
        bindings={fakeSession().bindings}
        profile={fakeProfileState()}
        onNavigate={vi.fn()}
      />
    )
    await userEvent.click(screen.getByRole('tab', { name: 'Chat' }))
    await userEvent.click(screen.getByRole('switch', { name: 'Auto-Translate New Conversations' }))
    expect(getPref(PREF.chatAutoTranslateDefault)).toBe('true')
  })

  it('the Chat tab holds the notification ping default, which the conversations not set by hand follow', async () => {
    setPingMode('community:c1', 'all')
    render(
      <SettingsPanel
        lobbyStage={{ preset: 'halloween-2026', offered: ['game-world', 'halloween-2026', 'holidays-2026'], set: vi.fn() }}
        settings={{ ...fakeSession().settings, open: true, list: [] }}
        bindings={fakeSession().bindings}
        profile={fakeProfileState()}
        onNavigate={vi.fn()}
      />
    )
    await userEvent.click(screen.getByRole('tab', { name: 'Chat' }))
    await userEvent.click(screen.getByRole('button', { name: 'Notification Ping' }))
    await userEvent.click(screen.getByRole('option', { name: 'Mentions Only' }))
    expect(getPref(PREF.chatPingDefault)).toBe('mentions')
    expect(pingModeFor('Nearby')).toBe('mentions')
    expect(pingModeFor('community:c1')).toBe('all')
  })

  it('resetting the Chat tab resets translation and the ping too, conversations switched by hand included', async () => {
    setAutoTranslateDefault(true)
    setAutoTranslate('0xbob', false)
    setPingDefault('none')
    setPingMode('community:c1', 'mentions')
    render(
      <SettingsPanel
        lobbyStage={{ preset: 'halloween-2026', offered: ['game-world', 'halloween-2026', 'holidays-2026'], set: vi.fn() }}
        settings={{ ...fakeSession().settings, open: true, list: [] }}
        bindings={fakeSession().bindings}
        profile={fakeProfileState()}
        onNavigate={vi.fn()}
      />
    )
    await userEvent.click(screen.getByRole('tab', { name: 'Chat' }))
    await userEvent.click(screen.getByRole('button', { name: /Reset all defaults/ }))
    expect(screen.getByRole('switch', { name: 'Auto-Translate New Conversations' })).not.toBeChecked()
    expect(JSON.parse(getPref(PREF.chatAutoTranslateChannels) ?? '{}')).toEqual({})
    expect(pingModeFor('Nearby')).toBe('all')
    expect(pingModeFor('community:c1')).toBe('all')
    expect(JSON.parse(getPref(PREF.chatPingChannels) ?? '{}')).toEqual({})
  })
})
