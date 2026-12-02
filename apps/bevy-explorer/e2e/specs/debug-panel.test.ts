import assert from 'node:assert/strict'
import { readTarget, spec, until } from '../driver/index.ts'

const scenario = spec(import.meta.url)
const panel = { role: 'dialog', name: 'Debug panel' } as const
const button = (name: string) => ({ role: 'button', name } as const)
const imposterDebug = { role: 'switch', name: 'Debug imposters' } as const

scenario('every registered debug reading resolves or explains what it is waiting for', async ({ explorer }) => {
  const sections = await explorer.json<{ title: string; query: string; fields: [string, string][] }[]>('/debug_panel')
  assert.ok(sections.length > 0)
  const replies = new Map<string, Record<string, unknown>>()
  for (const section of sections) {
    if (!replies.has(section.query)) replies.set(section.query, await explorer.json(section.query))
    const reply = replies.get(section.query)!
    for (const [label, path] of section.fields) {
      let value: unknown = reply
      for (const key of path.split('.')) value = value && typeof value === 'object'
        ? (value as Record<string, unknown>)[key] : undefined
      if (value != null) continue
      const explained = Object.entries(reply.unavailable ?? {}).some(([prefix, reason]) =>
        typeof reason === 'string' && reason.trim() && (prefix === '' || path === prefix || path.startsWith(prefix + '.')))
      assert.ok(explained, `${section.title} → ${label}: ${section.query} returned no value or explanation for ${path}`)
    }
  }
}, { session: { signIn: 'guest' }, closeSession: true })

scenario('the debug panel shows live plugin data and can play an avatar emote', async ({ explorer }) => {
  const filter = { name: 'Find debug controls' }
  const expand = async (title: string) => {
    await explorer.hud.fill(filter, title)
    await explorer.hud.click(button(title))
  }
  const before = await explorer.json<{ overrideFps: number | null }>('/performance_state')
  // the Profiler section and its commands exist only in a `performance-profiler` build, which
  // release builds (CI's among them) leave out
  const profilerBuild = (await explorer.json<{ title: string }[]>('/debug_panel'))
    .some((section) => section.title === 'Profiler')
  const target = readTarget()
  const nativeHud = explorer.console.kind === 'native'
  const sidebarSettings = button('Sidebar settings')
  await explorer.hud.wait(sidebarSettings)
  const launcher = button('Toggle debug panel')
  const launcherEnabled = await explorer.hud.isVisible(launcher)
  if (!nativeHud) {
    const requested = target.webUrl != null && new URL(target.webUrl).searchParams.get('debugPanel') === '1'
    assert.equal(launcherEnabled, requested)
  } else if (target.native.bin) {
    assert.equal(launcherEnabled, target.native.args.includes('--debug-panel'))
  }
  if (nativeHud) {
    await explorer.hud.click(sidebarSettings)
    await explorer.hud.wait(button('Debug panel'))
    const cef = await until(() => explorer.json<{
      paintSize: [number, number] | null
      bitmapMiBPerSecond: number | null
    }>('/cef_hud_perf'), (reading) => (reading.bitmapMiBPerSecond ?? 0) > 0,
    { timeoutMs: 10_000, what: 'a CEF repaint while the debug panel is closed' })
    assert.ok(cef.paintSize?.every(size => size > 0))
    // the open popup's backdrop covers its handle: Escape closes the popup
    if (launcherEnabled) await explorer.escape()
  }
  const waitTarget = (fps: number) => until(() => explorer.hud.get(panel),
    (read) => read.text.includes('Target frame rate (FPS) ' + fps),
    { timeoutMs: 10_000, what: 'the open panel to show a target of ' + fps + ' FPS' })
  if (launcherEnabled) {
    await explorer.hud.click(launcher)
  } else {
    if (!nativeHud) await explorer.hud.click(sidebarSettings)
    await explorer.hud.click(button('Debug panel'))
  }
  try {
    await explorer.hud.wait(panel)
    if (nativeHud) {
      await expand('CEF HUD')
      await until(() => explorer.hud.get(panel), (read) => {
        const text = read.text.replace(/\s+/g, ' ')
        return /Bitmap traffic \(MiB\/s, last 2 s\) \d+(?:\.\d+)?\b/.test(text)
      }, { timeoutMs: 10_000, what: 'the panel to display measured CEF bitmap traffic' })
    }
    await expand('World')
    const world = await explorer.worldState()
    await until(() => explorer.hud.get(panel), (read) => read.text.includes(new URL(world.realm).origin), {
      timeoutMs: 10_000, what: 'the panel to display the current realm'
    })
    await expand('LOD')
    const lodState = () => explorer.json<{ debug_imposters: boolean }>('/lod_state')
    const { debug_imposters: initialImposterDebug } = await lodState()
    assert.equal(
      await explorer.run(`/debug_imposters ${initialImposterDebug}`),
      `debug imposters: ${initialImposterDebug}`,
    )
    const waitImposterDebug = (enabled: boolean) => until(lodState, (state) => state.debug_imposters === enabled,
      { timeoutMs: 10_000, what: `imposter coloring to be ${enabled ? 'on' : 'off'}` })
    try {
      await explorer.hud.click(imposterDebug)
      await waitImposterDebug(!initialImposterDebug)
      await explorer.hud.click(imposterDebug)
      await waitImposterDebug(initialImposterDebug)
    } finally {
      if ((await lodState()).debug_imposters !== initialImposterDebug) {
        await explorer.run(`/debug_imposters ${initialImposterDebug}`)
      }
    }
    await explorer.run('/session_graphics fps 47')
    await expand('Performance')
    await waitTarget(47)
    await explorer.hud.click(button('Limit to 30 FPS'))
    await waitTarget(30)
    assert.equal(await explorer.hud.isVisible(button('Limit to 30 FPS')), false)
    await explorer.hud.click(button('Use configured FPS'))
    await explorer.hud.wait(button('Limit to 30 FPS'))
    assert.equal((await explorer.json<{ overrideFps: number | null }>('/performance_state')).overrideFps, null)
    // the freeze report offer, fed by the engine's detector (/simulate_freeze)
    await explorer.hud.click(button('Simulate a freeze'))
    await explorer.hud.wait(button('Report the performance issue'), { timeoutMs: 10_000 })
    await explorer.hud.click(button('Dismiss the performance issue offer'))
    await explorer.hud.wait(button('Report the performance issue'), { state: 'hidden' })
    if (profilerBuild) {
      await expand('Profiler')
      await explorer.hud.click(button('Enable profiler'))
      await until(() => explorer.hud.get(panel), (read) => read.text.includes('Disable profiler'), {
        timeoutMs: 10_000, what: 'the profiler to report itself enabled'
      })
      const top = await until(() => explorer.json<ProfileTop>('/profile_top 5'),
        (reading) => reading.enabled && reading.scopeSummaries.length === 5,
        { timeoutMs: 10_000, what: 'five profiled scopes' })
      for (const row of top.scopeSummaries) {
        assert.ok(['ecs_system', 'schedule', 'render_graph_node', 'bevy_internal', 'explorer_span'].includes(row.scopeKind), row.scopeKind)
        assert.ok(row.callCount > 0 && row.selfTimeMs >= 0 && row.inclusiveTimeMs >= row.selfTimeMs, JSON.stringify(row))
      }
      await explorer.hud.click(button('Disable profiler'))
      await explorer.hud.wait(button('Enable profiler'))
      const off = await explorer.json<ProfileTop>('/profile_top')
      assert.equal(off.enabled, false)
      assert.match(String(off.unavailable.scopeSummary), /disabled/)
    }
    // walk, click the world and use Sidebar settings with the panel open
    const start = await explorer.position()
    await explorer.key('KeyW', 'down')
    try {
      await until(() => explorer.position(), (now) => Math.hypot(now.x - start.x, now.z - start.z) > 0.5,
        { timeoutMs: 10_000, intervalMs: 100, what: 'the player to walk while the debug panel is open' })
    } finally {
      await explorer.key('KeyW', 'up')
    }
    // The world, high in the sky left of the panel: mid-height, another session's avatar can stand
    // under the pointer, and a click on it opens its menu over the rail.
    const open = await explorer.hud.get(panel)
    await explorer.clickAt(open.x / 2, open.y + 10)
    await explorer.hud.click(sidebarSettings)
    await explorer.hud.wait(button('Debug panel'))
    // Escape closes the popup first, and the debug panel stays
    await explorer.escape()
    await explorer.hud.waitHidden(button('Debug panel'))
    assert.equal(await explorer.hud.isVisible(panel), true)
    await expand('Avatar')
    // a scene's movement animation outranks a triggered emote while it is not idle (the scene
    // under the player can drive one): the wave goes out once the avatar would take it
    await until(async () => (await explorer.myAvatar()).emote, (emote) => !(emote?.source === 'sceneMovementAnim' && emote.idle === false),
      { timeoutMs: 20_000, intervalMs: 100, what: "the scene under the player to let its movement animation go (it outranks a triggered emote)" })
    await explorer.hud.click(button('Play wave'))
    await until(async () => (await explorer.myAvatar()).emote, (emote) =>
      emote?.source === 'triggeredEmote' && !emote.finished && /(?:^|:)wave$/i.test(emote.urn),
      { timeoutMs: 20_000, intervalMs: 100, what: 'the debug action to play the wave emote' })
  } finally {
    if (profilerBuild) await explorer.run('/profile_enable off')
    await explorer.run(before.overrideFps == null ? '/session_graphics fps' : '/session_graphics fps ' + before.overrideFps)
    // The panel's own Close button, not Escape: with the filter field focused the HUD leaves Cancel
    // to the field, and a panel left open would stay over every later scenario. The panel comes
    // after the rail in document order, so its Close is the last match.
    if (await explorer.hud.isVisible(panel)) {
      const closes = (await explorer.hud.list('button')).filter((entry) => entry.name === 'Close').length
      await explorer.hud.click({ ...button('Close'), index: closes - 1 })
    }
    await explorer.hud.waitHidden(panel)
  }
  assert.equal(await explorer.hud.isVisible(button('Play wave')), false)
})

type ProfileTop = {
  enabled: boolean
  scopeSummaries: { scopeName: string; scopeKind: string; callCount: number; selfTimeMs: number; inclusiveTimeMs: number }[]
  unavailable: Record<string, string>
}

type PerformanceState = {
  sampling: { status: 'sampling' | 'paused'; pausedReason: string | null }
  inProgressSample: { sampledSeconds: number }
  cpuFrameTimes: { hiccupThresholdMs: number; sampleCount: number; p99Ms: number } | null
  frameTimeBreakdown: (number | null)[]
  bottleneck: string | null
  hudMainThreadCost: (number | null)[] | null
  entityCount: number | null
  unavailable: Record<string, string>
}

scenario('the performance sampler samples in world and scales the hiccup threshold to the target', async ({ explorer }) => {
  const state = await until(() => explorer.json<PerformanceState>('/performance_state'),
    (reading) => reading.sampling.status === 'sampling' && reading.inProgressSample.sampledSeconds > 0,
    { timeoutMs: 20_000, what: 'the sampler to run in world' })
  assert.equal(state.sampling.pausedReason, null)
  assert.equal(state.frameTimeBreakdown.length, 6)
  assert.ok(state.frameTimeBreakdown.slice(0, 4).every((ms) => typeof ms === 'number' && ms >= 0), JSON.stringify(state.frameTimeBreakdown))
  assert.ok(state.bottleneck === null || ['main_thread_cpu', 'render_thread_cpu', 'gpu', 'swapchain_present_wait', 'frame_rate_limiter', 'cpu_and_gpu_balanced'].includes(state.bottleneck), String(state.bottleneck))
  assert.ok((state.entityCount ?? 0) > 0)
  if (explorer.console.kind === 'native') {
    assert.equal(state.hudMainThreadCost, null)
    assert.equal(state.unavailable.hudMainThreadCost, '-')
  } else {
    // React commits (the first two cells) only from a HUD built with HUD_REACT_PROFILING=1
    const withHud = await until(() => explorer.json<PerformanceState>('/performance_state'),
      (reading) => reading.hudMainThreadCost != null,
      { timeoutMs: 10_000, what: 'a HUD main-thread cost window' })
    assert.equal(withHud.hudMainThreadCost!.length, 5, JSON.stringify(withHud.hudMainThreadCost))
    const [commitCount, commitMs] = withHud.hudMainThreadCost!
    assert.equal(commitCount == null, commitMs == null, JSON.stringify(withHud.hudMainThreadCost))
    if (commitCount != null) assert.ok(commitCount >= 0 && commitMs! >= 0, JSON.stringify(withHud.hudMainThreadCost))
  }
  if (state.cpuFrameTimes == null) assert.match(String(state.unavailable.cpuFrameTimes), /sampled time/)
  const before = await explorer.json<{ overrideFps: number | null }>('/performance_state')
  try {
    await explorer.run('/session_graphics fps 30')
    const capped = await until(() => explorer.json<PerformanceState>('/performance_state'),
      (reading) => reading.cpuFrameTimes != null && Math.abs(reading.cpuFrameTimes.hiccupThresholdMs - 66.7) < 0.1,
      { timeoutMs: 40_000, what: 'a snapshot taken at the 30 FPS cap, with its 66.7 ms threshold' })
    assert.ok(capped.cpuFrameTimes!.sampleCount > 0)
    assert.ok(capped.cpuFrameTimes!.p99Ms > 0)
  } finally {
    await explorer.run(before.overrideFps == null ? '/session_graphics fps' : '/session_graphics fps ' + before.overrideFps)
  }
}, { session: { signIn: 'guest' } })

// An unsigned guest, the session-only one the engine's `/login_guest` signs in (as a scene
// preview's `?guest=1` does), has no signed identity to send a client login with. The HUD's
// Continue as guest makes a guest account, which signs and sends them like any account. The
// session's HUD stays on its start page, so the scenario gets no opening Escape.
scenario('an unsigned guest does not produce authenticated client login events', async ({ explorer }) => {
  const world = await explorer.worldState()
  assert.ok(world.signedIn && world.address, 'the unsigned guest should be signed in')
  assert.equal(world.guest, false, 'an unsigned guest is not a guest account')
  const state = await explorer.json<{ active: boolean; inFlight: boolean; pending: number; memoryOnly: boolean; storageFailures: number }>('/client_login_state')
  assert.equal(typeof state.memoryOnly, 'boolean')
  assert.equal(typeof state.storageFailures, 'number')
  assert.equal(state.active, false)
  assert.equal(state.inFlight, false)
  assert.ok(Number.isInteger(state.pending) && state.pending >= 0)
}, { session: { signIn: 'unsigned-guest' }, noEscape: true, closeSession: true })
