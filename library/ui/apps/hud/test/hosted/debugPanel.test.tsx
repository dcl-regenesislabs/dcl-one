import { act, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { installHudLogRing, resetHudLogRing } from '@explorer-core/lib/hudLogRing'
import { hasOpenPopup } from '../../design/popups'
import { dismissToast, ToastHost } from '../../design'
import { ENGINE_LOGS_COMMAND, buildDiagnosticLogs } from '../../features/debug/copyLogs'
import { DebugPanelHost } from '../../features/debug/DebugPanel'
import { Sidebar } from '../../features/sidebar/Sidebar'
import { requestDebugPanel } from '../../features/debug/useDebugPanel'
import { fakeSession } from '../harness'

const host = vi.hoisted(() => ({ revision: null as string | null, native: false }))
vi.mock('@hud-host', async (original) => ({
  ...(await original<object>()),
  siteRevision: () => host.revision,
  isNativeHud: () => host.native
}))

afterEach(() => {
  resetHudLogRing()
  dismissToast('debug-copy-logs')
  host.revision = null
  host.native = false
  window.history.replaceState(null, '', '/')
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it.each([
  ['/', true, false],
  ['/?debugPanel=0', true, false],
  ['/?debugPanel=1', false, true],
  ['/?native=1&debugPanel=1', false, true]
] as const)('shows the launcher at %s (development build %s) only when opted in', async (url, development, optedIn) => {
  window.history.replaceState(null, '', url)
  const session = fakeSession()
  session.runDebugCommand = vi.fn(async (line: string) =>
    line === '/debug_panel --dev-build' ? String(development) : '[]')
  render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  const button = { name: 'Toggle debug panel' }
  expect(session.runDebugCommand).not.toHaveBeenCalled()
  if (!optedIn) {
    expect(screen.queryByRole('button', button)).toBeNull()
    await act(async () => requestDebugPanel('', vi.fn()))
    expect(screen.getByRole('dialog', { name: 'Debug panel' })).toBeInTheDocument()
    return
  }
  const launcher = () => screen.getByRole('button', button)
  expect(await screen.findByRole('button', button)).toHaveAttribute('aria-pressed', 'false')
  await act(async () => { fireEvent.click(launcher()) })
  expect(screen.getByRole('dialog', { name: 'Debug panel' })).toBeInTheDocument()
  expect(launcher()).toHaveAttribute('aria-pressed', 'true')
  fireEvent.click(launcher())
  expect(screen.queryByRole('dialog', { name: 'Debug panel' })).toBeNull()
  await act(async () => requestDebugPanel('', vi.fn()))
  expect(launcher()).toHaveAttribute('aria-pressed', 'true')
  fireEvent.click(screen.getByRole('button', { name: 'Close' }))
  expect(launcher()).toHaveAttribute('aria-pressed', 'false')
})

it('discovers plugin sections, samples expanded sections and dispatches their actions', async () => {
  vi.useFakeTimers()
  const session = fakeSession()
  const sections = [
    { title: 'Transport', query: '/transport_test', fields: [['Connected', 'room.connected']], actions: [] },
    { title: 'Clock', query: '/clock_test', fields: [['Seconds', 'seconds']], actions: [['Advance', '/advance_test']] }
  ]
  let seconds = 1
  const command = vi.fn(async (line: string) => {
    if (line === '/debug_panel') return JSON.stringify(sections)
    if (line === '/clock_test') return JSON.stringify({ seconds })
    if (line === '/advance_test') { seconds += 10; return 'Clock advanced' }
    throw new Error('Unexpected command ' + line)
  })
  session.runDebugCommand = command
  try {
    render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
    fireEvent.click(screen.getByRole('button', { name: 'Sidebar settings' }))
    await act(async () => { fireEvent.click(screen.getByRole('menuitem', { name: 'Open Debug Panel' })) })
    expect(screen.getByRole('dialog', { name: 'Debug panel' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Transport' })).toHaveAttribute('aria-expanded', 'false')
    expect(command.mock.calls).toEqual([['/debug_panel']])
    const clock = screen.getByRole('button', { name: 'Clock' })
    const sectionHeaders = () => screen.getAllByRole('button', { name: /^(Transport|Clock|Session)$/ })
    const originalOrder = sectionHeaders()
    await act(async () => { fireEvent.click(clock) })
    expect(sectionHeaders()).toEqual(originalOrder)
    expect(screen.getByText('1')).toBeInTheDocument()
    seconds = 2
    await act(async () => { await vi.advanceTimersByTimeAsync(1000) })
    expect(screen.getByText('2')).toBeInTheDocument()
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Advance' })) })
    expect(command).toHaveBeenCalledWith('/advance_test')
    await act(async () => { await vi.advanceTimersByTimeAsync(1000) })
    expect(screen.getByText('12')).toBeInTheDocument()
    fireEvent.click(clock)
    expect(sectionHeaders()).toEqual(originalOrder)
    command.mockClear()
    await act(async () => { await vi.advanceTimersByTimeAsync(3000) })
    expect(command).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(screen.queryByRole('dialog', { name: 'Debug panel' })).toBeNull()
  } finally {
    vi.useRealTimers()
  }
})

it('opens a named section from chat and applies plugin-declared values', async () => {
  const session = fakeSession()
  const section = { title: 'Graphics', query: '/metrics', fields: [['GPU', 'gpu']], actions: [], inputs: [
    { label: 'Scale', field: 'scale', command: '/scale {value}', kind: { type: 'number', options: { min: 0.01, max: 10, step: 0.01 } } },
    { label: 'Fog', field: 'fog', command: '/fog {value}', kind: { type: 'toggle' } },
    { label: 'Mode', field: 'mode', command: '/mode {value}', kind: { type: 'select', options: [['Low', 'low'], ['High', 'high']] } }
  ] }
  session.runDebugCommand = vi.fn(async (line: string) => line === '/debug_panel' ? JSON.stringify([section]) :
    line === '/metrics' ? JSON.stringify({ scale: 0.800000011920929, fog: true, mode: 'low', gpu: { samples: [1, 3, 2], unit: 'ms' } }) : 'Updated')
  render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  await act(async () => requestDebugPanel('Graphics', vi.fn()))
  expect(screen.getByRole('img', { name: 'GPU history' })).toBeInTheDocument()
  expect(screen.getByRole('spinbutton', { name: 'Scale' })).toHaveDisplayValue('0.8')
  fireEvent.change(screen.getByRole('spinbutton', { name: 'Scale' }), { target: { value: '4' } })
  await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Apply Scale' })) })
  expect(session.runDebugCommand).toHaveBeenCalledWith('/scale 4')
  await act(async () => { fireEvent.click(screen.getByRole('switch', { name: 'Fog' })) })
  expect(session.runDebugCommand).toHaveBeenCalledWith('/fog false')
  fireEvent.click(screen.getByRole('button', { name: 'Mode' }))
  await act(async () => { fireEvent.click(screen.getByRole('option', { name: 'High' })) })
  expect(session.runDebugCommand).toHaveBeenCalledWith('/mode high')
  fireEvent.click(screen.getByRole('button', { name: 'Close' }))
})

it('shows only the next connection action and follows changes from the engine', async () => {
  vi.useFakeTimers()
  const session = fakeSession()
  let enabled: boolean | null = true
  let refuseDisconnect = true
  const input = { label: 'Connection', field: 'enabled', command: '/connection {value}', kind: {
    type: 'actionButton', options: { enable: ['Connect', 'connect'], disable: ['Disconnect', 'disconnect'] }
  } }
  session.runDebugCommand = vi.fn(async (line: string) => {
    if (line === '/debug_panel') return JSON.stringify([{ title: 'Pulse', query: '/state', fields: [], actions: [], inputs: [input] }])
    if (line === '/state') return JSON.stringify({ enabled, unavailable: { enabled: 'No session' } })
    if (line === '/connection disconnect') {
      if (refuseDisconnect) throw new Error('Connection policy changed')
      enabled = false
    }
    if (line === '/connection connect') enabled = true
    return 'Applied'
  })
  try {
    render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
    await act(async () => requestDebugPanel('Pulse', vi.fn()))
    const action = (name: string) => screen.queryByRole('button', { name })
    expect(action('Connect')).toBeNull()
    const click = (name: string) => act(async () => { fireEvent.click(screen.getByRole('button', { name })) })
    await click('Disconnect')
    expect(screen.getByText(/Connection policy changed/)).toBeInTheDocument()
    expect(action('Disconnect')).toBeEnabled()
    expect(action('Connect')).toBeNull()
    refuseDisconnect = false
    await click('Disconnect')
    expect(enabled).toBe(false)
    expect(action('Disconnect')).toBeNull()
    await click('Connect')
    expect(enabled).toBe(true)
    expect(action('Disconnect')).toBeEnabled()
    enabled = null
    await act(async () => { await vi.advanceTimersByTimeAsync(1000) })
    expect(action('Connect')).toBeDisabled()
    expect(screen.getByText(/No session/)).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Close' }))
  } finally {
    vi.useRealTimers()
  }
})

it('keeps the caption with each number and separates unlabelled tuples too', async () => {
  const session = fakeSession()
  const fields = [['Scene definitions per batch (min / mean / max)', 'batch'], ['Samples', 'pair']]
  session.runDebugCommand = vi.fn(async (line: string) => line === '/debug_panel'
    ? JSON.stringify([{ title: 'Entity Requests', query: '/counts', fields, actions: [] }])
    : JSON.stringify({ batch: [9, 269.114, 430], pair: [0, -2.5] }))
  render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  await act(async () => requestDebugPanel('Entity Requests', vi.fn()))
  const group = within(screen.getByRole('list', { name: 'Scene definitions per batch' })).getAllByRole('listitem')
  expect(group.map(cell => cell.textContent?.trim())).toEqual(['min 9', 'mean 269.11', 'max 430'])
  expect(within(screen.getByRole('list', { name: 'Samples' })).getAllByRole('listitem')).toHaveLength(2)
  fireEvent.click(screen.getByRole('button', { name: 'Close' }))
})

it('explains absent readings once per cause and replaces the explanation when data arrives', async () => {
  const session = fakeSession()
  const fields = [['Peer', 'room.peer'], ['Rate', 'room.rate'], ['Peak rate', 'room.peak'],
    ['Other room', 'roommate'], ['Packets', 'count'], ['Muted', 'muted']]
  let room: Record<string, unknown> | null = null
  session.runDebugCommand = vi.fn(async (line: string) => line === '/debug_panel'
    ? JSON.stringify([{ title: 'Room', query: '/metrics', fields, actions: [] }])
    : JSON.stringify({ room, count: 0, muted: false, unavailable: {
      'room.peer': 'Select a peer', room: 'Waiting for a room', '': 'No sample yet'
    } }))
  render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  await act(async () => requestDebugPanel('Room', vi.fn()))
  expect(screen.getAllByText('Waiting for a room')).toHaveLength(1)
  expect(screen.getByText('Select a peer')).toBeInTheDocument()
  expect(screen.getByText('No sample yet')).toBeInTheDocument()
  expect(screen.getByText('0')).toBeInTheDocument()
  expect(screen.getByText('No')).toBeInTheDocument()
  room = { peer: 'Dawn', rate: 5, peak: 6 }
  expect(await screen.findByText('Dawn', {}, { timeout: 2500 })).toBeInTheDocument()
  expect(screen.queryByText('Waiting for a room')).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Close' }))
})

it('opens as a non-modal card off the popup stack and leaves the sidebar usable', async () => {
  const session = fakeSession()
  session.runDebugCommand = vi.fn(async () => '[]')
  render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  await act(async () => requestDebugPanel('', vi.fn()))
  const dialog = screen.getByRole('dialog', { name: 'Debug panel' })
  expect(dialog).toHaveAttribute('aria-modal', 'false')
  expect(hasOpenPopup()).toBe(false)
  fireEvent.click(screen.getByRole('button', { name: 'Sidebar settings' }))
  expect(screen.getByRole('menuitem', { name: 'Open Debug Panel' })).toBeInTheDocument()
  expect(screen.getByRole('dialog', { name: 'Debug panel' })).toBe(dialog)
  fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }))
  expect(screen.queryByRole('dialog', { name: 'Debug panel' })).toBeNull()
})

it('drops focus from a control clicked with the pointer and keeps it in the search field', async () => {
  const session = fakeSession()
  session.runDebugCommand = vi.fn(async (line: string) => line === '/debug_panel'
    ? JSON.stringify([{ title: 'Clock', query: '/clock', fields: [], actions: [] }]) : '{}')
  render(<DebugPanelHost session={session} />)
  await act(async () => requestDebugPanel('', vi.fn()))
  const header = screen.getByRole('button', { name: 'Clock' })
  act(() => header.focus())
  fireEvent.click(header, { detail: 1 })
  expect(document.activeElement).not.toBe(header)
  act(() => header.focus())
  fireEvent.click(header, { detail: 0 })
  expect(document.activeElement).toBe(header)
  const search = screen.getByRole('searchbox', { name: 'Find debug controls' })
  act(() => search.focus())
  fireEvent.click(search, { detail: 1 })
  expect(document.activeElement).toBe(search)
})

it('keeps the panel open when the world sidebar unmounts and closes it with its host', async () => {
  const session = fakeSession()
  session.runDebugCommand = vi.fn(async () => '[]')
  const tree = render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  fireEvent.click(screen.getByRole('button', { name: 'Sidebar settings' }))
  await act(async () => { fireEvent.click(screen.getByRole('menuitem', { name: 'Open Debug Panel' })) })
  expect(screen.getByRole('button', { name: 'Session' })).toBeInTheDocument()
  tree.rerender(<>{null}<DebugPanelHost session={session} /></>)
  expect(screen.getByRole('dialog', { name: 'Debug panel' })).toBeInTheDocument()
  tree.rerender(<></>)
  expect(screen.queryByRole('dialog', { name: 'Debug panel' })).toBeNull()
})

const statusReply = (reply: () => Promise<unknown>) =>
  vi.fn<typeof globalThis.fetch>(async (input) => String(input).endsWith('/content/status')
    ? reply() as Promise<Response>
    : ({ ok: true, status: 200, json: async () => ({}) }) as unknown as Response)

const statusReads = (fetch: ReturnType<typeof statusReply>) =>
  fetch.mock.calls.filter(([url]) => String(url).endsWith('/content/status')).length

const openDeployment = async () => {
  const session = fakeSession()
  session.runDebugCommand = vi.fn(async (line: string) => line === '/debug_panel' ? '[]' : 'false')
  render(<><Sidebar session={session} /><DebugPanelHost session={session} /></>)
  await act(async () => requestDebugPanel('Deployment', vi.fn()))
  return within(screen.getByRole('dialog', { name: 'Debug panel' }))
}

const committed = () =>
  statusReply(async () => ({ ok: true, status: 200, json: async () => ({ commitHash: 'c0ffee' }) }))

it('shows the Catalyst commit and no Sites row where no Sites serves the HUD', async () => {
  vi.stubGlobal('fetch', committed())
  const panel = await openDeployment()
  expect(panel.getByText(/^Catalyst \(.+\)$/)).toBeInTheDocument()
  expect(panel.getByText('c0ffee')).toBeInTheDocument()
  expect(panel.queryByText('Sites')).toBeNull()
})

it.each([
  ['abc123', 'abc123'],
  ['', 'not reported by Sites'],
  ['unversioned', 'unversioned build']
])('shows the Sites build serving the page (%j)', async (revision, shown) => {
  host.revision = revision
  vi.stubGlobal('fetch', committed())
  const panel = await openDeployment()
  expect(panel.getByText('Sites')).toBeInTheDocument()
  expect(panel.getByText(shown)).toBeInTheDocument()
})

it('reads the Catalyst once while expanded, not every second', async () => {
  vi.useFakeTimers()
  const fetch = committed()
  vi.stubGlobal('fetch', fetch)
  await openDeployment()
  await act(async () => { await vi.advanceTimersByTimeAsync(3000) })
  expect(statusReads(fetch)).toBe(1)
})

it('reads the Catalyst again when the section is expanded again', async () => {
  const fetch = committed()
  vi.stubGlobal('fetch', fetch)
  const panel = await openDeployment()
  const header = panel.getByRole('button', { name: 'Deployment' })
  fireEvent.click(header)
  await act(async () => { fireEvent.click(header) })
  expect(statusReads(fetch)).toBe(2)
})

it.each([
  ['a refused request', 'no answer from the node', () => Promise.reject(new TypeError('Failed to fetch'))],
  ['a failed status', 'status 502', async () => ({ ok: false, status: 502, json: async () => ({}) })],
  ['an HTML page', 'answered without a status', async () => ({ ok: true, status: 200, json: async () => { throw new SyntaxError('HTML') } })],
  ['a JSON null', 'answered without a status', async () => ({ ok: true, status: 200, json: async () => null })],
  ['no commitHash', 'not reported by the node', async () => ({ ok: true, status: 200, json: async () => ({}) })],
  ['an Unknown commit', 'not reported by the node', async () => ({ ok: true, status: 200, json: async () => ({ commitHash: 'Unknown' }) })],
  ['an unversioned build', 'unversioned build', async () => ({ ok: true, status: 200, json: async () => ({ commitHash: 'unversioned' }) })],
  ['a reset mid-body', 'no answer from the node', async () => ({ ok: true, status: 200, json: async () => { throw new TypeError('terminated') } })]
])('explains a Catalyst commit it cannot read: %s', async (_case, reason, reply) => {
  vi.stubGlobal('fetch', statusReply(reply))
  const panel = await openDeployment()
  expect(panel.getByText(reason)).toBeInTheDocument()
})

it('releases the body of a failed status', async () => {
  const cancel = vi.fn(async () => { throw new TypeError('locked') })
  vi.stubGlobal('fetch', statusReply(async () => ({ ok: false, status: 502, body: { cancel }, json: async () => ({}) })))
  const panel = await openDeployment()
  expect(panel.getByText('status 502')).toBeInTheDocument()
  expect(cancel).toHaveBeenCalledOnce()
})

it('reports a status read that times out as no answer', async () => {
  vi.stubGlobal('fetch', statusReply(async () => ({
    ok: true, status: 200, json: async () => { throw new DOMException('The operation timed out.', 'TimeoutError') }
  })))
  const panel = await openDeployment()
  expect(panel.getByText('no answer from the node')).toBeInTheDocument()
})

it('renders Copy all logs above the search bar and copies debug sections, engine logs, and HUD logs', async () => {
  const writeText = vi.fn(async (_text: string) => undefined)
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
  vi.stubGlobal('fetch', committed())
  const origWarn = vi.spyOn(console, 'warn').mockImplementation(() => {})
  installHudLogRing()
  console.warn('hud warning with access_token=HUDSECRET')

  const session = fakeSession()
  const sections = [
    { title: 'Transport', query: '/transport_test', fields: [['Connected', 'ok']], actions: [] },
    { title: 'Broken', query: '/broken_test', fields: [['State', 'state']], actions: [] }
  ]
  session.runDebugCommand = vi.fn(async (line: string) => {
    if (line === '/debug_panel') return JSON.stringify(sections)
    if (line === '/transport_test') return JSON.stringify({ ok: true, access_token: 'SECTIONSECRET' })
    if (line === '/broken_test') throw new Error('plugin offline')
    if (line === ENGINE_LOGS_COMMAND) {
      return 'latestSeq=2 dropped=0 source=scene+client\n1 [0.10] [client:boot] info started\n2 [1.00] [scene:Plaza (0,0)] info hi'
    }
    throw new Error('Unexpected command ' + line)
  })

  try {
    render(<><DebugPanelHost session={session} /><ToastHost /></>)
    await act(async () => requestDebugPanel('', vi.fn()))
    const dialog = screen.getByRole('dialog', { name: 'Debug panel' })
    const copyButton = within(dialog).getByRole('button', { name: 'Copy all logs' })
    const search = within(dialog).getByRole('searchbox', { name: 'Find debug controls' })
    expect(Boolean(copyButton.compareDocumentPosition(search) & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(true)

    await act(async () => { fireEvent.click(copyButton) })
    expect(writeText).toHaveBeenCalledOnce()
    const copied = String(writeText.mock.calls[0]?.[0] ?? '')
    expect(copied).toContain('=== Decentraland Explorer Diagnostics ===')
    expect(copied).toContain('=== Debug sections ===')
    expect(copied).toContain('--- Transport (/transport_test) ---')
    expect(copied).toContain('"access_token": "REDACTED"')
    expect(copied).toContain('--- Broken (/broken_test) ---\nError: plugin offline')
    expect(copied).not.toContain('Error: Error:')
    expect(copied).toContain('=== Engine & scene logs ===')
    expect(copied).toContain('1 [0.10] [client:boot] info started')
    expect(copied).toContain('2 [1.00] [scene:Plaza (0,0)] info hi')
    expect(copied).toContain('=== HUD console logs ===')
    expect(copied).toContain('hud warning with access_token=REDACTED')
    expect(copied).not.toContain('HUDSECRET')
    expect(copied).not.toContain('SECTIONSECRET')
    expect(screen.getByText('Copied all logs')).toBeInTheDocument()
  } finally {
    origWarn.mockRestore()
    Reflect.deleteProperty(navigator, 'clipboard')
  }
})

it('reports an error toast when copying all logs fails or clipboard is unavailable', async () => {
  vi.stubGlobal('fetch', committed())
  const session = fakeSession()
  session.runDebugCommand = vi.fn(async (line: string) =>
    line === '/debug_panel' ? '[]' : 'latestSeq=0 dropped=0 source=scene+client')

  Reflect.deleteProperty(navigator, 'clipboard')
  render(<><DebugPanelHost session={session} /><ToastHost /></>)
  await act(async () => requestDebugPanel('', vi.fn()))
  const dialog = screen.getByRole('dialog', { name: 'Debug panel' })
  await act(async () => { fireEvent.click(within(dialog).getByRole('button', { name: 'Copy all logs' })) })
  expect(screen.getByText(/Could not copy logs: Clipboard is unavailable/)).toBeInTheDocument()

  Object.defineProperty(navigator, 'clipboard', {
    value: { writeText: vi.fn(async () => { throw new Error('clipboard denied') }) },
    configurable: true
  })
  try {
    await act(async () => { fireEvent.click(within(dialog).getByRole('button', { name: 'Copy all logs' })) })
    expect(screen.getByText(/Could not copy logs: clipboard denied/)).toBeInTheDocument()
  } finally {
    Reflect.deleteProperty(navigator, 'clipboard')
  }
})

it('handles unloaded/non-array /debug_panel replies, query timeouts, and native CEF host cleanly', async () => {
  vi.useFakeTimers()
  try {
    // Non-array /debug_panel reply falls back cleanly instead of throwing in .map.
    const badPanel = await buildDiagnosticLogs(async (line) =>
      line === '/debug_panel' ? '{"not":"an array"}' : 'latestSeq=0 dropped=0 source=scene+client')
    expect(badPanel).toContain('Could not load debug sections: Unexpected non-array /debug_panel reply')

    // Hung section query times out after 5 s while other sections and logs still succeed.
    const bundlePromise = buildDiagnosticLogs(async (line) => {
      if (line === '/debug_panel') {
        return JSON.stringify([{ title: 'Slow', query: '/slow_state', fields: [], actions: [] }])
      }
      if (line === '/slow_state') return new Promise<string>(() => {})
      if (line === ENGINE_LOGS_COMMAND) return 'latestSeq=1 dropped=0 source=scene+client\n1 [0.10] [client:boot] info ok'
      return '{}'
    })
    await vi.advanceTimersByTimeAsync(5000)
    const timedOut = await bundlePromise
    expect(timedOut).toContain('--- Slow (/slow_state) ---\nError: /slow_state timed out after 5000ms')
    expect(timedOut).toContain('1 [0.10] [client:boot] info ok')

    // Section replies sanitize bidi/control chars and guard against fake `=== ` headers.
    host.native = false
    const sanitized = await buildDiagnosticLogs(
      async (line) => {
        if (line === '/chat_state') return JSON.stringify({ msg: 'hi\u202e\x1b' })
        if (line === '/plain_state') return '=== Fake header ===\nok\x1b'
        return 'latestSeq=0 dropped=0 source=scene+client'
      },
      [
        { title: 'Chat', query: '/chat_state', fields: [], actions: [] },
        { title: 'Plain', query: '/plain_state', fields: [], actions: [] }
      ]
    )
    expect(sanitized).toContain('"msg": "hi\\u{202e}\\u001b"')
    expect(sanitized).toContain('  === Fake header ===\nok\\u{1b}')

    // Native host omits redundant HUD console section because CEF already forwards into engine logs.
    host.native = true
    const nativeBundle = await buildDiagnosticLogs(async () => 'latestSeq=0 dropped=0 source=scene+client', [])
    expect(nativeBundle).toContain('host: native')
    expect(nativeBundle).not.toContain('=== HUD console logs ===')
  } finally {
    vi.useRealTimers()
  }
})

it('copies logs via the button even if clicked before /debug_panel finishes loading', async () => {
  const writeText = vi.fn(async (_text: string) => undefined)
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
  vi.stubGlobal('fetch', committed())

  let resolveInitialPanel!: (value: string) => void
  let panelCalls = 0
  const session = fakeSession()
  session.runDebugCommand = vi.fn((line: string) => {
    if (line === '/debug_panel') {
      panelCalls += 1
      if (panelCalls === 1) return new Promise<string>((resolve) => { resolveInitialPanel = resolve })
      return Promise.resolve('[]')
    }
    if (line === ENGINE_LOGS_COMMAND) return Promise.resolve('latestSeq=0 dropped=0 source=scene+client')
    return Promise.resolve('{}')
  })

  try {
    render(<><DebugPanelHost session={session} /><ToastHost /></>)
    act(() => requestDebugPanel('', vi.fn()))
    const dialog = screen.getByRole('dialog', { name: 'Debug panel' })
    expect(within(dialog).getByText('Loading debug sections…')).toBeInTheDocument()

    await act(async () => { fireEvent.click(within(dialog).getByRole('button', { name: 'Copy all logs' })) })
    expect(panelCalls).toBe(2)
    expect(writeText).toHaveBeenCalledOnce()
    expect(screen.getByText('Copied all logs')).toBeInTheDocument()
    await act(async () => { resolveInitialPanel('[]') })
  } finally {
    Reflect.deleteProperty(navigator, 'clipboard')
  }
})

it('starts ClipboardItem write synchronously inside the click gesture and falls back to writeText on rejection', async () => {
  vi.stubGlobal('fetch', committed())
  const origClipboardItem = globalThis.ClipboardItem
  class FakeClipboardItem {
    items: Record<string, Blob | Promise<Blob>>
    constructor(items: Record<string, Blob | Promise<Blob>>) {
      this.items = items
    }
  }
  Object.defineProperty(globalThis, 'ClipboardItem', { value: FakeClipboardItem, configurable: true })

  let resolveLogs!: (value: string) => void
  const write = vi.fn(async (items: FakeClipboardItem[]) => {
    const blob = await items[0].items['text/plain']
    expect(await blob.text()).toContain('1 [0.10] [client:boot] info synced')
  })
  const writeText = vi.fn(async (_text: string) => undefined)
  Object.defineProperty(navigator, 'clipboard', { value: { write, writeText }, configurable: true })

  const session = fakeSession()
  session.runDebugCommand = vi.fn((line: string) => {
    if (line === '/debug_panel') return Promise.resolve('[]')
    if (line === ENGINE_LOGS_COMMAND) return new Promise<string>((resolve) => { resolveLogs = resolve })
    return Promise.resolve('{}')
  })

  try {
    render(<><DebugPanelHost session={session} /><ToastHost /></>)
    await act(async () => requestDebugPanel('', vi.fn()))
    const dialog = screen.getByRole('dialog', { name: 'Debug panel' })

    // Firing the click synchronously invokes navigator.clipboard.write BEFORE engine logs resolve.
    fireEvent.click(within(dialog).getByRole('button', { name: 'Copy all logs' }))
    expect(write).toHaveBeenCalledOnce()
    expect(writeText).not.toHaveBeenCalled()

    await act(async () => { resolveLogs('latestSeq=1 dropped=0 source=scene+client\n1 [0.10] [client:boot] info synced') })
    expect(screen.getByText('Copied all logs')).toBeInTheDocument()

    // If ClipboardItem write fails (e.g. older browser), falls back to writeText.
    write.mockRejectedValueOnce(new Error('ClipboardItem unsupported'))
    session.runDebugCommand = vi.fn(async () => 'latestSeq=0 dropped=0 source=scene+client')
    await act(async () => { fireEvent.click(within(dialog).getByRole('button', { name: 'Copy all logs' })) })
    expect(writeText).toHaveBeenCalledOnce()
  } finally {
    Reflect.deleteProperty(navigator, 'clipboard')
    if (origClipboardItem === undefined) Reflect.deleteProperty(globalThis, 'ClipboardItem')
    else Object.defineProperty(globalThis, 'ClipboardItem', { value: origClipboardItem, configurable: true })
  }
})
