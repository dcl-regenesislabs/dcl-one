// The self-replica matrix: scripted movements of the player under `/net_impair` conditions, at
// the `/remote_playback` defaults, each recorded with `/self_replica`, then the table of
// self-replica-table.py.
// See README.md, "Reproducing the measurements".
//
//   node local-harness/replication/self-replica.mjs [--url http://localhost:5173/] [--out <dir>]
//     [--profiles clean,n1-nr,n2-nr,n4-nr]
//     [--scenarios startstop,reverse,turn90,zigzag,turn-stop,cold-start]
//     [--realm sdk7testscenes.dcl.eth] [--base-domain decentraland.zone] [--position 20,40]
//     [--seed 1] [--offset 1] [--fps 60] [--headed] [--no-table] [--dry-run]
//
// One Chrome (the web driver's, a temporary profile, muted) opens the page in preview mode
// (`?preview`, which the commands need) and signs in as a guest (`?guest=1`), and
// plays every cell: profiles x scenarios. A cell
// that fails or comes back incomplete gets a new Chrome and one retry. Per cell it writes
// `<profile>__<scenario>.jsonl` (the recording) and `.meta.json` (the replies, the marks
// of the scenario on the recording's clock, errors); then `matrix.json` and, unless `--no-table`,
// `table.md` from `uv run self-replica-table.py <out>`. Exit 0 when every cell is complete.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { launch } from '../web-driver/driver.mjs'

const HERE = path.dirname(fileURLToPath(import.meta.url))
// /net_impair's names (crates/avatar/src/self_replica/impair.rs); `custom` takes parameters
export const PROFILES = ['clean', 'n0', 'n1', 'n2', 'n3', 'n4', 'n5-livekit-late', 'n5-pulse-late', 'n6', 'n7', 'n8',
  'n9', 'n10', 'weak-sender', 'n1-nr', 'n2-nr', 'n4-nr', 'n5-livekit-late-nr', 'n5-pulse-late-nr', 'n6-nr']
// the flags of the web client's benchmark runs, muted; no vsync or frame cap (the engine's cap is
// /session_graphics fps)
const CHROME_FLAGS = ['--disable-search-engine-choice-screen', '--disable-session-crashed-bubble',
  '--hide-crash-restore-bubble', '--password-store=basic', '--disable-hang-monitor', '--disable-background-mode',
  '--disable-sync', '--disable-default-apps', '--disable-features=CalculateNativeWinOcclusion,LocalNetworkAccessChecks',
  '--autoplay-policy=no-user-gesture-required', '--force-high-performance-gpu', '--mute-audio',
  '--disable-gpu-vsync', '--disable-frame-rate-limit']

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const now = () => performance.now()
const log = (o) => console.log(JSON.stringify(o))

// ---------------------------------------------------------------------------------------------------------
// The scenarios: plain key input relative to the camera the arrival sets, on a fixed timeline (`at` waits
// for an absolute time from the start, so nothing drifts), with a stand at both ends. Each re-applies a
// stalling profile (n4, n4-nr: the stall comes 2.0-2.5 s after the conditions are set) at its first
// sustained motion, so the stall lands in motion. A tap of Control under 0.25 s toggles walking.
// ---------------------------------------------------------------------------------------------------------

function timeline(k) {
  let T = 0
  const at = async (ms) => { T += ms; await k.until(T) }
  const seg = async (label, ms) => { k.mark(label); await at(ms) }
  const hold = async (label, keys, ms) => {
    k.mark(label)
    for (const c of keys) await k.down(c)
    await at(ms)
    for (const c of keys) await k.up(c)
  }
  return { at, seg, hold }
}

export const SCENARIOS = {
  startstop: {
    what: 'jog bursts of 1.2 s with pauses of 0.15, 0.3, 0.6, 1.5, 0.15, 0.3 s, then walk bursts with 0.3 and 0.6 s',
    async script(k) {
      const { seg, hold } = timeline(k)
      await seg('stand', 2000)
      let first = true
      for (const p of [150, 300, 600, 1500, 150, 300]) {
        if (first) { await k.restall(); first = false }
        await hold('jog-burst', ['KeyW'], 1200)
        await seg(`pause-${p}`, p)
      }
      k.mark('walk-on'); await k.tap('ControlLeft')
      for (const p of [300, 600]) { await hold('walk-burst', ['KeyW'], 1200); await seg(`pause-${p}`, p) }
      await k.tap('ControlLeft')
      await seg('stand-end', 2000)
    },
  },
  reverse: {
    what: 'W 2 s, S 2 s, W 2 s (180° turns on the move); stop; W 1.5 s, S 0.6 s, W 1.5 s',
    async script(k) {
      const { seg, at } = timeline(k)
      await seg('stand', 2000)
      k.mark('jog'); await k.restall(); await k.down('KeyW'); await at(2000)
      k.mark('reverse'); await k.up('KeyW'); await k.down('KeyS'); await at(2000)
      k.mark('reverse-back'); await k.up('KeyS'); await k.down('KeyW'); await at(2000); await k.up('KeyW')
      await seg('stop', 1500)
      k.mark('jog2'); await k.down('KeyW'); await at(1500)
      k.mark('reverse-short'); await k.up('KeyW'); await k.down('KeyS'); await at(600)
      k.mark('reverse-short-back'); await k.up('KeyS'); await k.down('KeyW'); await at(1500); await k.up('KeyW')
      await seg('stand-end', 2000)
    },
  },
  turn90: {
    what: 'W 2 s, D 2 s, W 1.5 s (90° turns on the run); stop; W 1.5 s, A 1.5 s',
    async script(k) {
      const { seg, at } = timeline(k)
      await seg('stand', 2000)
      k.mark('jog'); await k.restall(); await k.down('KeyW'); await at(2000)
      k.mark('turn-right'); await k.up('KeyW'); await k.down('KeyD'); await at(2000)
      k.mark('turn-left'); await k.up('KeyD'); await k.down('KeyW'); await at(1500); await k.up('KeyW')
      await seg('stop', 1500)
      k.mark('jog2'); await k.down('KeyW'); await at(1500)
      k.mark('turn-left2'); await k.up('KeyW'); await k.down('KeyA'); await at(1500); await k.up('KeyA')
      await seg('stand-end', 2000)
    },
  },
  zigzag: {
    what: 'W held, A and D swapped every 0.7 s for 5 s; stop; every 0.35 s for 3 s',
    async script(k) {
      const { seg, at } = timeline(k)
      await seg('stand', 2000)
      for (const [label, every, total] of [['zigzag-0.7', 700, 5000], ['zigzag-0.35', 350, 3000]]) {
        k.mark(label)
        if (label === 'zigzag-0.7') await k.restall()
        await k.down('KeyW'); await k.down('KeyA')
        let left = true
        for (let s = every; s < total - 1e-9; s += every) {
          await at(every)
          if (left) { await k.up('KeyA'); await k.down('KeyD') } else { await k.up('KeyD'); await k.down('KeyA') }
          left = !left
        }
        await at(total - every * Math.floor((total - 1e-9) / every))
        await k.up(left ? 'KeyA' : 'KeyD'); await k.up('KeyW')
        await seg('stop', 1500)
      }
      await seg('stand-end', 500)
    },
  },
  'turn-stop': {
    what: 'W 2 s then D 0.3 s and release; W 2 s then S 0.25 s and release; W 2 s then W+D 0.3 s and release',
    async script(k) {
      const { seg, at } = timeline(k)
      await seg('stand', 2000)
      k.mark('jog'); await k.restall(); await k.down('KeyW'); await at(2000)
      k.mark('turn-then-stop'); await k.up('KeyW'); await k.down('KeyD'); await at(300); await k.up('KeyD')
      await seg('stop-after-turn', 1500)
      k.mark('jog2'); await k.down('KeyW'); await at(2000)
      k.mark('reverse-then-stop'); await k.up('KeyW'); await k.down('KeyS'); await at(250); await k.up('KeyS')
      await seg('stop-after-reverse', 1500)
      k.mark('jog3'); await k.down('KeyW'); await at(2000)
      k.mark('diag-then-stop'); await k.down('KeyD'); await at(300); await k.up('KeyD'); await k.up('KeyW')
      await seg('stand-end', 2000)
    },
  },
  'cold-start': {
    what: 'stand 8 s (the ghost has joined, nothing is sent), W 3 s, stand 6 s, W 3 s, stand 3 s',
    async script(k) {
      const { seg, hold } = timeline(k)
      await seg('stand-long', 8000)
      k.mark('first-motion'); await k.restall(); await hold('jog', ['KeyW'], 3000)
      await seg('stand-rest', 6000)
      await hold('jog-after-rest', ['KeyW'], 3000)
      await seg('stand-end', 3000)
    },
  },
}

/** A scenario's marks and length without a browser, for `--dry-run`. */
async function nominal(name) {
  const marks = []
  let t = 0
  const k = {
    down: async () => {}, up: async () => {}, tap: async () => {}, restall: async () => {},
    until: async (T) => { t = Math.max(t, T) }, mark: (label) => marks.push({ label, t: t / 1000 }),
  }
  await SCENARIOS[name].script(k)
  return { seconds: t / 1000, marks }
}

// ---------------------------------------------------------------------------------------------------------

export function parseArgs(argv) {
  const o = {
    url: 'http://localhost:5173/', out: null, profiles: ['clean', 'n1-nr', 'n2-nr', 'n4-nr'],
    scenarios: Object.keys(SCENARIOS), realm: 'sdk7testscenes.dcl.eth', baseDomain: 'decentraland.zone',
    position: [20, 40], seed: 1, offset: 1, fps: 60, drainEvery: 2, headed: false, table: true, dryRun: false,
  }
  const list = (v) => v.split(',').map((s) => s.trim()).filter(Boolean)
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    const v = () => { if (i + 1 >= argv.length) throw new Error(`${a} needs a value`); return argv[++i] }
    switch (a) {
      case '--url': o.url = v(); break
      case '--out': o.out = v(); break
      case '--profiles': o.profiles = list(v()); break
      case '--scenarios': o.scenarios = list(v()); break
      case '--realm': o.realm = v(); break
      case '--base-domain': o.baseDomain = v(); break
      case '--position': o.position = v().split(',').map(Number); break
      case '--seed': o.seed = Number(v()); break
      case '--offset': o.offset = Number(v()); break
      case '--fps': o.fps = Number(v()); break
      case '--headed': o.headed = true; break
      case '--no-table': o.table = false; break
      case '--dry-run': o.dryRun = true; break
      default: throw new Error(`unknown argument ${a}`)
    }
  }
  for (const p of o.profiles) if (!PROFILES.includes(p)) throw new Error(`profile ${p}: one of ${PROFILES.join(', ')}`)
  for (const s of o.scenarios) if (!SCENARIOS[s]) throw new Error(`scenario ${s}: one of ${Object.keys(SCENARIOS).join(', ')}`)
  if (o.position.length !== 2 || !o.position.every(Number.isInteger)) throw new Error('--position takes a parcel x,y')
  if (!Number.isInteger(o.seed) || o.seed < 0) throw new Error('--seed takes a non-negative integer')
  if (!Number.isFinite(o.offset) || Math.abs(o.offset) > 100) throw new Error('--offset takes metres within 100')
  if (!Number.isFinite(o.fps) || o.fps < 10 || o.fps > 240) throw new Error('--fps takes 10 to 240')
  if (!o.out) {
    const d = new Date(), p2 = (n) => String(n).padStart(2, '0')
    o.out = `self-replica-${d.getFullYear()}${p2(d.getMonth() + 1)}${p2(d.getDate())}-${p2(d.getHours())}${p2(d.getMinutes())}`
  }
  o.out = path.resolve(o.out)
  return o
}

export const cellFile = (o, profile, scenario) => path.join(o.out, `${profile}__${scenario}.jsonl`)

/** The cells in run order: per profile every scenario. */
export function cells(o) {
  return o.profiles.flatMap((profile) => o.scenarios.map((scenario) =>
    ({ profile, scenario, out: cellFile(o, profile, scenario) })))
}

export function pageUrl(o) {
  const page = new URL(o.url)
  page.searchParams.set('guest', '1')
  // preview mode: /self_replica and /net_impair are preview-only commands
  page.searchParams.set('preview', '')
  page.searchParams.set('baseDomain', o.baseDomain)
  page.searchParams.set('realm', o.realm)
  page.searchParams.set('position', o.position.join(','))
  return page.href
}

async function waitFor(what, timeoutMs, probe, everyMs = 500) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const v = await probe().catch(() => undefined)
    if (v) return v
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await sleep(everyMs)
  }
}

const sameRealm = (state, want) => {
  const norm = (s) => String(s).trim().toLowerCase().replace(/\/+$/, '')
  return [state.realm, state.realmName].some((r) => r && (norm(r) === norm(want) || norm(r).endsWith(`/world/${norm(want)}`)))
}

/** A driver Chrome signed in as a guest, in the world, on `--realm`. */
async function boot(o) {
  const driver = await launch({ url: pageUrl(o), headless: !o.headed, args: CHROME_FLAGS })
  try {
    await driver.ready({ timeout: 300_000 })
    const world = async () => JSON.parse(await driver.console('/world_state'))
    let state = await waitFor('the world', 300_000, async () => { const s = await world(); return s.inWorld && s })
    if (!sameRealm(state, o.realm)) {
      const before = state.arrivals
      await driver.console(`/changerealm ${o.realm}`, { timeout: 180_000 })
      state = await waitFor(`the arrival in ${o.realm}`, 180_000, async () => { const s = await world(); return s.arrivals > before && s.inWorld && s })
    }
    // the HUD's world is up (the chat that opens focused would take keys sent sooner)
    await driver.console('/hud_wait {"name": "Sidebar settings", "role": "button", "timeout": 60000}', { timeout: 70_000 }).catch(() => {})
    log({ boot: 'in the world', realm: state.realmName ?? state.realm })
    return driver
  } catch (e) {
    await driver.close().catch(() => {})
    throw e
  }
}

const linesOf = (text) => (text ? String(text).split('\n').filter(Boolean) : [])
const safeJson = (s) => { try { return JSON.parse(s) } catch { return s } }
const speedOf = (v) => (Array.isArray(v) ? Math.hypot(v[0], v[2] ?? 0) : 0)

/** One cell on a driver in the world. Returns its meta (also written beside the recording). */
export async function runCell(driver, o, cell) {
  const metaPath = cell.out.replace(/\.jsonl$/, '.meta.json')
  fs.mkdirSync(path.dirname(cell.out), { recursive: true })
  fs.writeFileSync(cell.out, '')
  const meta = { cell: { profile: cell.profile, scenario: cell.scenario }, seed: o.seed, offset: o.offset,
    fps: o.fps, startedAt: new Date().toISOString(), marks: [], replies: {}, errors: [] }
  const con = (line, timeout = 60_000) => driver.console(line, { timeout })
  const json = async (line, timeout) => JSON.parse(await con(line, timeout))
  const still = () => waitFor('the player standing still', 30_000, async () => {
    const a = await json('/movement_state'); await sleep(500); const b = await json('/movement_state')
    return speedOf(a.actual) < 0.05 && speedOf(b.actual) < 0.05
  }).catch((e) => meta.errors.push(e.message))

  // --- before the recording: the movement scene runs, no replica left over, at the spawn point, still
  await waitFor('the movement scene (/live_scenes)', 120_000,
    async () => /Movement Controller \[[^\]]*portable\]/.test(await con('/live_scenes')))
  await con(`/session_graphics fps ${o.fps}`).catch((e) => meta.errors.push(`session_graphics: ${e.message}`))
  if ((await json('/self_replica status')).running) {
    await con('/self_replica stop')
    for (let n = 0; n < 100 && linesOf(await con('/self_replica drain --max-lines 5000')).length; n++);
    meta.errors.push('a replica was running before this cell: stopped and drained away')
  }
  meta.replies.teleportStart = await con(`/teleport ${o.position[0]} ${o.position[1]} --wait --timeout-seconds 90`, 120_000)
  await still()
  if ((await json('/world_state')).keyboardClaimed === true) await con('/press_key Escape')

  // --- the conditions and the playback settings, then the replica
  meta.replies.netImpair = await json(`/net_impair ${cell.profile}`)
  meta.replies.playback = await json('/remote_playback reset')
  let started
  for (let attempt = 0; ; attempt++) {
    try {
      started = await con(`/self_replica start --offset ${o.offset} --seed ${o.seed}`)
      break
    } catch (e) {
      if (!/no avatar yet/.test(e.message) || attempt > 60) throw e
      await sleep(1000)
    }
  }
  const tStart = now()
  meta.replies.start = safeJson(started)

  // --- drain beside the script: the header first, the footer last
  let header = false, footer = false, ghost = false, draining = true, maxSpeed = 0
  const drainOnce = async () => {
    for (let n = 0; n < 50; n++) {
      const got = linesOf(await con('/self_replica drain --max-lines 2000', 120_000))
      if (!got.length) return
      fs.appendFileSync(cell.out, got.join('\n') + '\n')
      for (const l of got) {
        if (l.includes('"type":"header"')) header = true
        else if (l.includes('"type":"footer"')) footer = true
        else if (l.includes('"type":"frame"')) {
          if (!l.includes('"ghost":null')) ghost = true
          const f = safeJson(l)
          maxSpeed = Math.max(maxSpeed, speedOf(f?.player?.vel))
        }
      }
      if (got.length < 2000) return
    }
  }
  const loop = (async () => {
    while (draining) {
      await sleep(o.drainEvery * 1000)
      if (!draining) break
      try { await drainOnce() } catch (e) { meta.errors.push(`drain: ${e.message}`) }
    }
  })()
  const ghostDeadline = now() + 20_000
  while (!ghost && now() < ghostDeadline) await sleep(250)
  if (!ghost) meta.errors.push('no ghost frame within 20 s of the start')

  // --- the scenario
  const held = new Set()
  const key = (code, state) => con(`/press_key ${code} --state ${state}`)
  const t0 = now()
  const k = {
    down: async (code) => { held.add(code); await key(code, 'down') },
    up: async (code) => { held.delete(code); await key(code, 'up') },
    tap: async (code, ms = 80) => { await key(code, 'down'); await sleep(ms); await key(code, 'up') },
    until: async (T) => {
      const left = t0 + T - now()
      if (left > 20) await sleep(left - 15)
      while (now() < t0 + T) await sleep(1)
    },
    mark: (label) => meta.marks.push({ label, t: +((now() - tStart) / 1000).toFixed(3) }),
    restall: async () => {
      if (!meta.replies.netImpair?.stall) return
      try { meta.replies.netRestall = await json(`/net_impair ${cell.profile}`); k.mark('stall-armed') } catch (e) { meta.errors.push(`restall: ${e.message}`) }
    },
  }
  try {
    await SCENARIOS[cell.scenario].script(k)
  } finally {
    for (const code of held) await key(code, 'up').catch(() => {})
    draining = false
    await loop
    meta.replies.stop = safeJson(await con('/self_replica stop').catch((e) => `stop failed: ${e.message}`))
    for (let n = 0; n < 5 && !footer; n++) { await drainOnce(); if (!footer) await sleep(300) }
  }
  if (maxSpeed < 1) meta.errors.push(`the player never ran (top speed ${maxSpeed.toFixed(2)} m/s): the keys did not reach the world`)
  meta.playerTopSpeed = +maxSpeed.toFixed(2)
  meta.complete = header && footer && ghost && maxSpeed >= 1
  meta.endedAt = new Date().toISOString()
  fs.writeFileSync(metaPath, JSON.stringify(meta, null, 1))
  log({ cell: path.basename(cell.out), complete: meta.complete, errors: meta.errors })
  return meta
}

async function record(o) {
  fs.mkdirSync(o.out, { recursive: true })
  const journal = { options: { ...o, url: pageUrl(o) }, started: new Date().toISOString(), cells: [] }
  const save = () => fs.writeFileSync(path.join(o.out, 'matrix.json'), JSON.stringify(journal, null, 1))
  let driver = null
  const fresh = async () => { if (driver) await driver.close().catch(() => {}); driver = null; driver = await boot(o) }
  try {
    await fresh()
    for (const c of cells(o)) {
      const t = Date.now()
      let meta = null, error = null
      for (let attempt = 1; attempt <= 2; attempt++) {
        try {
          meta = await runCell(driver, o, c)
          error = meta.complete ? null : `incomplete: ${meta.errors.join('; ')}`
          if (meta.complete) break
        } catch (e) {
          error = String(e?.message ?? e)
          try { fs.writeFileSync(c.out.replace(/\.jsonl$/, `.error${attempt}.jpg`), await driver.screenshot()) } catch {}
        }
        log({ cell: `${c.profile}/${c.scenario}`, attempt, error })
        if (attempt === 1) await fresh()
      }
      journal.cells.push({ ...c, seconds: (Date.now() - t) / 1000, complete: !!meta?.complete, error })
      save()
    }
  } finally {
    if (driver) await driver.close().catch(() => {})
    journal.ended = new Date().toISOString()
    save()
  }
  return journal
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isMain) {
  let o
  try { o = parseArgs(process.argv.slice(2)) } catch (e) { console.error(e.message); process.exit(2) }
  if (o.dryRun) {
    const timelines = {}
    for (const s of o.scenarios) timelines[s] = { what: SCENARIOS[s].what, ...(await nominal(s)) }
    log({ dryRun: true, url: pageUrl(o), out: o.out, cells: cells(o).map((c) => path.basename(c.out)), timelines })
    process.exit(0)
  }
  let journal
  try { journal = await record(o) } catch (e) { console.error(e?.stack ?? e); process.exit(1) }
  if (o.table) {
    const r = spawnSync('uv', ['run', path.join(HERE, 'self-replica-table.py'), o.out], { encoding: 'utf8' })
    process.stdout.write(r.stdout ?? '')
    if (r.status === 0) fs.writeFileSync(path.join(o.out, 'table.md'), r.stdout)
    else console.error(r.stderr)
  }
  process.exit(journal.cells.every((c) => c.complete) ? 0 : 1)
}
