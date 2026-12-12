// Same-document engine bootstrap — everything the old boot page (index.html + ui.js + main.js)
// provided, minus its DOM. The React app (react-web) renders the only UI: it injects this module,
// reads the globals below, and drives the launch.
//
// Contract with the host page (react-web/src/engine/engineRpc.ts):
//   set BEFORE injecting:  window.PUBLIC_URL   — base for pkg/ fetches (versioned CDN in prod)
//                          window.__bevyBootConfig — the engine_run options (keyed by the web
//                            param table: systemScene, portables, preview, the
//                            host-resolved baseDomain and service overrides …) minus
//                            realm/position, forwarded verbatim by __bevyLaunch
//                          window.__bevyPulseCertificateHash — OPTIONAL: the SHA-256 (hex or
//                            base64) of a self-signed Pulse server's certificate, pinned in the
//                            wasm before the engine can connect (not a launch option: a page-only
//                            switch, like ?guest=)
//                          window.__bevySceneJs — OPTIONAL: true has javascript scenes run in the
//                            sandbox worker's own javascript engine, for the browser's debugger,
//                            not in the interpreter guest (the entry url's ?sceneJs, which a host
//                            puts to the user before it boots; engine.js hands it to the sandbox
//                            host)
//                          window.__bevyPerfStream — OPTIONAL: { path, csv }, the benchmark stream
//                            (the entry url's ?perfStream and ?perfCsv), which only a host that
//                            acts on the benchmark's switches sets: `path` is a path on this
//                            page's origin, and anything else leaves the stream off
//   provided by this module:
//     __bevyLoadProgress / __bevyLoadStep  — weighted boot progress for the login bar
//     __bevyReadyToLaunch / __bevyLaunch(realm?, position?, host?) — deferred engine_run; `host`
//                            carries the host's own options (holdWorld, sessionId, campaignAnonUserId) for this launch
//     __bevyPanic — readable Rust panic text (the JS throw is a generic "unreachable" trap)
//     __perfAppend / __perfPanic / __perfEnd / __perfStream — the benchmark stream's page side,
//       defined only when the host set window.__bevyPerfStream (above) with a path perf_stream.js
//       accepts: the engine's log and CSV bytes go to the harness through it. The engine's panic
//       hook hands over the panic's own exception block, formatted and scrubbed by the engine
//       (__perfPanic), and the run ends with 101; the engine's __perfEnd (its run is over, an
//       AppExit) ends it with the engine's exit code. A crash that leaves no block of the engine's
//       (a lost GPU device, a flood, a hang, a panic whose block did not arrive) ends it with 101
//       through __perfStream.crash, after taking the bytes the engine still held
//       (engine_perf_take), with a block of the page's own that holds a fixed message
//     __engineExit — the engine ended its own run (an AppExit under the autopilot, with or without
//       a stream): sets __engineExited
//     __engineExited — true once the engine ended its own run (__engineExit, __perfEnd): its
//       heartbeat stops and that is no crash, so the watchdog and the host stand down
//       (library/explorer-core/engine/bridgeChannel.ts reads it, through each host's engineExited)
//     __engineHeartbeat / reportEngineError / __rearmCrashWatchdog — crash watchdog plumbing
//     __engineTextFocus — true while anything claims the keyboard: an engine-rendered text field,
//       press-a-key capture, or the HUD's own declared `text` focus (the wasm keeps it current via
//       __setEngineTextFocus); HUD hotkeys must not fire while set
//     __bevyExitFullscreen — the engine's Cancel with the cursor free: leaves fullscreen, through the
//       web shell (bevy-shell:exit-fullscreen) when the page is its frame
//     __hudTakesCancel() — OPTIONAL, set by the HUD: true while the player's Cancel closes a HUD
//       surface the engine cannot see (one that holds no input), so __bevyExitFullscreen stays
//     __onEngineCrash(message, source) — OPTIONAL host callback; the watchdog calls it instead of
//       rendering any overlay (React owns the error UI). The watchdog also posts the engine's
//       Explorer Error itself (engine_crash_event): the engine can no longer.
//     window.engine / engine_console_command — the console RPC (built by engine.js post-launch)
//     __bevyStartServer(options) — starts a headless scene server for a local preview beside the
//       client (engine.js startServer): for the host that opened the preview. `options` are
//       engine_run launch options naming the preview realm; resolves once it is started, rejects
//       when the realm already has a server in this browser
//     __defaultRealm() / __serviceUrl(name) / __defaultBaseDomain() — HOST-PROVIDED
//       (react-web/src/lib/baseDomain.ts, defined before this module is injected), for the url
//       sync only: the host's default realm, a service's resolved base url (its ?<name>= override,
//       else composed from the base domain), and the domain a url without ?baseDomain= means
//       here. The engine itself takes the domain and the overrides as engine_run options.
//     __hostDefaultOption(name) — OPTIONAL, HOST-PROVIDED, for the url sync only: the value the host
//       passes for a launch option when the entry url does not name it (a service url behind the
//       gateway, the node's imposter source), or null. The sync leaves such a value out of the url.
//     __bevyHomeScene() — the persisted home scene { realm, parcel: "x,y" } (realm null = none
//       pinned), for the host's "Skip to Home"; set alongside __bevyReadyToLaunch
//     __bevyTermsAccepted() — whether the persisted config has accepted the terms (null =
//       unknown), so the host can hold a link's world for its welcome page; set alongside too
import { initEngine, start, prepareRender, applyOptionsToUrlParams, engine_home_scene, engine_terms_accepted, engine_crash_event, engine_set_pulse_certificate_hash, engine_set_perf_stream, engine_perf_take, engine_set_scene_loop_mode } from './engine.js'
import { createPerfStream } from './perf_stream.js'

// ---- boot progress (replaces ui.js's DOM loading steps) -----------------------------------------
// Weight of each step in the overall bar (sums to 100). Step ids are read by the React login bar
// (LoadingAndLogin STEP_LABEL) — keep in sync.
const STEP_WEIGHTS = { download: 80, compile: 5, init: 5, workers: 5, gpu: 5 }
const completed = new Set()
let currentStep = null
let currentProgress = 0

function publish() {
  let total = 0
  for (const s of completed) total += STEP_WEIGHTS[s] ?? 0
  if (currentStep != null) total += ((STEP_WEIGHTS[currentStep] ?? 0) * currentProgress) / 100
  window.__bevyLoadProgress = Math.min(100, Math.round(total))
  window.__bevyLoadStep = currentStep
}
// engine.js calls these as bare globals.
window.setLoadingStepActive = (step) => { currentStep = step; currentProgress = 0; publish() }
window.setLoadingStepProgress = (step, pct) => { currentStep = step; currentProgress = pct; publish() }
window.setLoadingStepCompleted = (step) => { completed.add(step); currentStep = null; currentProgress = 0; publish() }
// Old-page helpers engine.js still references — the canvas is always visible under React.
window.showCanvas = () => {}
window.hideHeader = () => {}
publish()

// ---- crash watchdog + panic capture (ported from the old page, UI-less) -------------------------
// Uncaught errors are only recorded as context; the real "is it dead" signal is the heartbeat the
// Rust loop drives every frame. On a confirmed stall the watchdog calls the HOST's callback
// (window.__onEngineCrash) — React shows the error modal; there is no overlay here.
;(function () {
  let shown = false
  // Set when the crash came from the FLOOD detector: there the heartbeat never stopped, so
  // "frames resumed" is not evidence of recovery — only a host dismiss (__rearmCrashWatchdog)
  // clears this latch. Without it the stall watchdog's auto-rearm would clear `shown` ~4s in,
  // the still-running flood would re-trip, and the crash cycle would repeat forever.
  let floodLatched = false
  let lastError = null
  let lastBeat = 0
  let beatsSeen = false
  let beatCount = 0
  const WATCHDOG_MS = 2000
  const HANG_TICKS = 8 // ~16s with no corroborating error
  const ERROR_CONFIRM_TICKS = 2 // ~4s after a recorded error

  // "Alive but rendering-dead" detector. The stall watchdog above only catches a FROZEN engine (the
  // heartbeat stops). A render loop that keeps beating while every frame throws the SAME error — e.g. a
  // wgpu pipeline/attachment mismatch that blanks the screen and spams the console — sails past it, so
  // catch it by the flood: the same fatal-class engine error repeating FATAL_REPEATS times within
  // FATAL_WINDOW_MS ⇒ runtime crash. Scene (UGC) console.error lives in the sandbox WORKER's own
  // console and never reaches this main-thread patch, so this stream is engine-core only. Signatures are
  // whitespace-normalized but otherwise EXACT (numbers/urls kept) so distinct errors — different assets,
  // different coords — never pool into one false flood; only a truly identical per-frame error trips it.
  const FATAL_REPEATS = 30
  const FATAL_WINDOW_MS = 4000
  // Only these engine messages can trip the flood. A healthy session floods the console with benign
  // ERROR lines at exactly this rate — a 404 asset retried per frame by bevy_asset, comms "channel
  // closed" during startup — so an allowlist, not a denylist, is what keeps the modal off a working
  // world. `uncaptured wgpu error` is the render worker's on_uncaptured_error handler (bevy's
  // web_worker module), mirrored to this console: the device-level GPU fault that blanks the screen
  // while the render loop keeps beating.
  const FATAL_SIGNALS = ['uncaptured wgpu error']
  // signature -> { count, since }. Per-signature counters (not a single last-seen key) so an identical
  // per-frame error still floods even when the loop interleaves it with a second error each frame.
  const floodCounts = new Map()

  const nowMs = () => (window.performance?.now ? performance.now() : Date.now())
  const errMessage = (err) => {
    if (!err) return 'Unknown error'
    if (typeof err === 'string') return err
    return err.message || err.stack || String(err)
  }

  // A benchmark run that hangs or loses its GPU ends here, as a failure (exit code 101): without
  // this it waits for the harness's timeout, and with the device lost the engine's own end reports
  // a success. `why` names what stopped the engine; the stream writes a fixed message for it, never
  // the error's text, which only the engine can scrub.
  function endRun(why) {
    try {
      window.__perfStream?.crash(why)
    } catch (_) {}
  }

  // `endsRun` (a reason for endRun) also ends the benchmark run; a crash without one leaves it going.
  function crash(err, source, latch, endsRun) {
    // the engine ended its own run (an `AppExit`: the benchmark autopilot), so its frames stopping is no crash
    if (shown || window.__engineExited) return
    shown = true
    if (latch) floodLatched = true
    const msg = errMessage(err)
    if (endsRun) endRun(endsRun)
    console.error('[crash watchdog]', source || 'error', err)
    try {
      window.__onEngineCrash?.(msg, source || 'error')
    } catch (_) {}
    // The engine prepared its own crash report (null before the terms are accepted); keepalive
    // so it still goes if the host reloads the page.
    try {
      const event = engine_crash_event(msg, source || 'error')
      if (event) {
        const { url, body } = JSON.parse(event)
        fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body, keepalive: true }).catch(() => {})
      }
    } catch (_) {}
  }

  // Re-arm from a clean slate (host dismissed the modal, or frames resumed).
  function rearm() {
    shown = false
    floodLatched = false
    lastError = null
    lastBeat = nowMs()
    missedTicks = 0
    recoverTicks = 0
    lastBeatCount = beatCount
    floodCounts.clear()
    window.__bevyPanic = undefined
  }
  window.__rearmCrashWatchdog = rearm

  function recordError(err, source) {
    console.error('[engine error]', source || 'error', err)
    // A panic is followed by the generic "unreachable" trap it causes (window 'error' /
    // 'unhandledrejection'); keep the panic text as the crash reason and append later errors.
    if (lastError?.source === 'panic' && source !== 'panic') {
      if (lastError.appended++ < 5) {
        lastError.err = `${errMessage(lastError.err)}\n\nthen (${source || 'error'}): ${errMessage(err)}`
      }
      return
    }
    lastError = { err, source: source || 'error', at: nowMs(), appended: 0 }
  }
  window.reportEngineError = recordError

  // Collapse whitespace only (keep numbers/urls) so "the same error" groups but distinct ones don't.
  const signature = (msg) => String(msg).replace(/\s+/g, ' ').trim().slice(0, 300)

  // Flood detector (see FATAL_REPEATS above): an identical engine-core error repeating every frame is a
  // running-but-dead loop the stall watchdog can't see. Latched via `shown`; rearm() clears the counters.
  function considerFatalRepeat(msg) {
    if (shown) return
    if (!FATAL_SIGNALS.some((s) => msg.indexOf(s) !== -1)) return
    const key = signature(msg)
    const now = nowMs()
    let e = floodCounts.get(key)
    if (!e || now - e.since > FATAL_WINDOW_MS) {
      e = { count: 0, since: now }
      floodCounts.set(key, e)
    }
    if (++e.count >= FATAL_REPEATS) crash(msg, 'runtime', true, 'runtime')
    // Bound memory: drop signatures whose window has lapsed once the map grows.
    if (floodCounts.size > 64) {
      for (const [k, v] of floodCounts) if (now - v.since > FATAL_WINDOW_MS) floodCounts.delete(k)
    }
  }

  // Capture Rust panic text: the wasm panic hook prints "panicked at …" via console.error (the only
  // engine path that uses that channel — wasm-bindgen's __wbg_error), while the throw that surfaces
  // is a generic trap — stash the readable message for the host. The render worker's gpu_cache.js
  // (its console is mirrored to the page) reports a lost WebGPU device here as fatal at once: a lost
  // device no-ops every call while the loop keeps beating, so nothing else would ever show the
  // modal. Keep the prefix in sync.
  const GPU_FATAL_PREFIX = '[gpu fatal]'
  const origConsoleError = console.error.bind(console)
  console.error = function () {
    try {
      const first = arguments[0]
      if (typeof first === 'string' && first.indexOf('panicked at') !== -1) {
        window.__bevyPanic = { message: String(first), at: nowMs() }
        // the benchmark's stream (below): the engine's panic hook handed over the panic's block and
        // the run ended before this line arrived; when the block did not arrive, the page ends it
        endRun('panic')
        recordError(first, 'panic')
      } else if (typeof first === 'string' && first.startsWith(GPU_FATAL_PREFIX)) {
        crash(first, 'gpu', true, 'gpu')
      }
    } catch (_) {}
    return origConsoleError.apply(console, arguments)
  }

  // Engine LOG lines — including every error!() — come through console.LOG, not console.error:
  // bevy_log's wasm path (LogPlugin with no custom_layer) is tracing-wasm, whose only console
  // binding is `log`. Each event is a 4-arg styled call whose first argument starts with the level
  // ("%cERROR%c src/lib.rs:505 …"). So the flood detector has to listen here, or the wgpu storm this
  // watchdog exists for never reaches it. FATAL_SIGNALS keeps the benign ERROR spam out.
  const origConsoleLog = console.log.bind(console)
  console.log = function () {
    try {
      const first = arguments[0]
      if (typeof first === 'string') considerFatalRepeat(first)
    } catch (_) {}
    return origConsoleLog.apply(console, arguments)
  }

  window.__engineHeartbeat = () => {
    lastBeat = nowMs()
    beatsSeen = true
    beatCount++
  }
  // CALLED BY THE WASM (src/web.rs report_app_exit): the autopilot ended the engine's run, so its
  // heartbeat stops now; with or without a benchmark stream
  window.__engineExit = () => {
    window.__engineExited = true
  }

  window.addEventListener('error', (e) => recordError(e.error || e.message, 'error'))
  window.addEventListener('unhandledrejection', (e) => recordError(e.reason, 'unhandledrejection'))

  // Tick-counting (not wall-clock) so throttled background tabs never trip it — see the Rust
  // heartbeat in src/web.rs.
  let lastBeatCount = 0
  let missedTicks = 0
  let recoverTicks = 0
  setInterval(() => {
    if (!beatsSeen || document.hidden) { missedTicks = 0; recoverTicks = 0; return }
    const advanced = beatCount !== lastBeatCount
    lastBeatCount = beatCount

    if (shown) {
      // Frames back for two consecutive ticks → transient stall, re-arm. Never for a flood crash:
      // there the frames never stopped (that's the whole point), so this would clear the latch and
      // let the ongoing flood re-trip every few seconds. Only a host dismiss re-arms that one.
      if (floodLatched) return
      recoverTicks = advanced ? recoverTicks + 1 : 0
      if (recoverTicks >= 2) {
        rearm()
        return
      }
      // A stall shown early, on an error's word, ends the benchmark run once it has lasted as long
      // as a hang: until then it may still recover, and the run with it.
      missedTicks = advanced ? 0 : missedTicks + 1
      if (missedTicks >= HANG_TICKS && !window.__engineExited) endRun('watchdog')
      return
    }
    if (advanced) { missedTicks = 0; return }
    missedTicks++
    const corroborated = lastError && lastError.at >= lastBeat - 1000
    if (missedTicks < (corroborated ? ERROR_CONFIRM_TICKS : HANG_TICKS)) return
    const hung = missedTicks >= HANG_TICKS ? 'watchdog' : null
    if (lastError) crash(lastError.err, lastError.source, false, hung)
    else
      crash(
        `The engine stopped responding (no frames for ~${Math.round((missedTicks * WATCHDOG_MS) / 1000)}s). ` +
          'It may have run out of memory, or a worker thread crashed and deadlocked the main thread.',
        'watchdog',
        false,
        hung
      )
  }, WATCHDOG_MS)
})()

// Host-provided config (set before this module is injected).
const config = window.__bevyBootConfig ?? {}

// ---- engine text focus (CALLED BY THE WASM — src/web.rs update_text_focus) -----------------------
// True while anything claims the keyboard: an engine-rendered text field (e.g. a scene
// textinput), press-a-key capture, or the HUD's declared `text` focus. Engine fields live on the
// canvas, so DOM focus checks can't see them — the HUD's systemAction dispatcher reads this flag
// instead to leave keys alone while the user is typing.
window.__engineTextFocus = false
window.__setEngineTextFocus = (focused) => {
  window.__engineTextFocus = !!focused
}

// gpu_cache.js (on the render worker) shows the page's #shader-compiling indicator while it
// compiles pipelines asynchronously; the HUD's renderBusy probe reads it.
window.__setShaderCompiling = (on) => {
  const el = document.getElementById('shader-compiling')
  if (el) el.style.display = on ? 'flex' : 'none'
}

// ---- keyboard forwarding to the engine -----------------------------------------------------------
// winit attaches its keyboard listeners to the CANVAS element, so the engine only hears keys while
// the canvas holds DOM focus — click any HUD control and movement + every engine binding (which
// also drives the HUD hotkeys via the system-action stream) would go dead. Re-dispatch window-level
// key events to the canvas when focus sits elsewhere. Bubble phase, so a handler that
// stopPropagation()s (chat input, widgets that own a key locally) still withholds keys from the
// engine; text fields are skipped so typing never moves the avatar. Tab is left alone off-canvas —
// there it is focus navigation, not a game key. The re-dispatched clone bubbles back here with the
// canvas as target, which the target check drops (no loop).
const ACTIVATION_KEYS = new Set(['Space', 'Enter', 'NumpadEnter'])
const CONTROLS = 'button, a[href], select, summary, [role="button"], input[type="checkbox"], input[type="radio"]'
// Which focused element keeps the keys from the engine, one rule with the `text` focus the HUD declares
// (isEditableTarget, library/ui/apps/hud/lib/bindingLabels.ts, which states it): change both together.
// A text field keeps every key. So does a slider (a range input): its arrows, Home, End and Page keys
// adjust it, and the HUD itself closes the top layer on its cancel key, which the engine never hears. An
// input that takes no text (the HUD's switches are checkboxes) leaves every other key to the engine, so
// Escape still closes its panel. The rest of a press a field kept (its repeats, its keyup) stays off the
// engine after the field loses the focus: the engine never heard the press, so a repeat would reach it as
// a fresh one (a held Escape that left a slider would close a second layer).
const NON_TEXT_INPUTS = new Set(['checkbox', 'radio'])
const isTextField = (t) =>
  t instanceof HTMLElement && ((t.tagName === 'INPUT' && !NON_TEXT_INPUTS.has(t.type)) || t.tagName === 'TEXTAREA' || t.isContentEditable)
// codes whose keydown pressed a control: their keyup stays off the engine too, so Jump is never half-sent
const pressedControl = new Set()
// codes whose keydown a text field kept, until their keyup
const keptByField = new Set()
const forwardKeyToEngine = (e) => {
  const canvas = document.getElementById('mygame-canvas')
  if (!canvas || e.target === canvas) return
  // the composed path: a field inside a shadow root (the scene editor's UI) is retargeted to its host
  const t = e.composedPath()[0] ?? e.target
  if (isTextField(t)) {
    if (e.type === 'keydown') keptByField.add(e.code)
    else keptByField.delete(e.code)
    return
  }
  if (keptByField.has(e.code)) {
    if (e.type === 'keyup') {
      keptByField.delete(e.code)
      return
    }
    if (e.repeat) return
    keptByField.delete(e.code) // a fresh press: its keyup was lost
  }
  if (e.code === 'Tab') return
  // F11 is the page's own key (fullscreen, below), never an engine binding: the clone would bubble back
  // to window and request fullscreen a second time (or exit it, where the browser already reports the
  // change). The same test as the handler's, so a remapped key that reports only `key` is kept off the
  // engine too
  if (e.code === 'F11' || e.key === 'F11') return
  // Space/Enter press a focused control (the HUD's or the scene editor's), not Jump
  if (e.type === 'keydown' && ACTIVATION_KEYS.has(e.code) && t instanceof Element && t.closest(CONTROLS)) {
    pressedControl.add(e.code)
    return
  }
  if (e.type === 'keyup' && pressedControl.delete(e.code)) return
  canvas.dispatchEvent(new KeyboardEvent(e.type, e))
}
window.addEventListener('keydown', forwardKeyToEngine)
window.addEventListener('keyup', forwardKeyToEngine)

// Wheel likewise: winit's wheel listener also lives on the canvas, so wheel over any HUD element
// would never reach the engine (no camera zoom while the cursor rests on the sidebar). Forward a
// clone; the original still scrolls whatever it was over. Over a SCROLLABLE panel the page
// declares `scroll` focus and the engine stands the Scroll-bound axes down instead — so the wheel
// scrolls chat without zooming, and zooms everywhere else. Same no-loop target check as keys.
const forwardWheelToEngine = (e) => {
  const canvas = document.getElementById('mygame-canvas')
  if (!canvas || e.target === canvas) return
  canvas.dispatchEvent(new WheelEvent('wheel', e))
}
window.addEventListener('wheel', forwardWheelToEngine)

// ---- URL sync (CALLED BY THE WASM — src/web.rs set_url_params) -----------------------------------
// Keeps the browser URL in step with the engine so a reload/share lands back in the same state.
// The wasm sends its CURRENT launch options — the engine_run options object with the live realm,
// position, ui scene, portables and mode swapped in — so every param given at launch is echoed
// back, not just the ones this file knows about. Defaults are omitted so the canonical entry URL
// stays clean; unknown (HUD-only) params are preserved.
// The default realm and service urls are the HUD's call (see the contract above): a ?<service>=
// entry param, else composed from the base domain.
// The engine connects to the EXPANDED world url (ipfs map_realm_name turns `name.dcl.eth` into
// worlds-content-server…/world/name.dcl.eth) and echoes that back here. Reverse it so the address
// bar keeps the short name the user typed; a reload re-expands it the same way.
const WORLDS_PREFIX = `${window.__serviceUrl('worldsServer')}/world/`
// captured from the ENTRY url (later syncs rewrite location.search)
const explicitSystemScene = new URLSearchParams(window.location.search).has('systemScene')
// The values that mean "default" and are dropped from the url — the defaults only this page
// knows (the engine already omits its own, e.g. the default portables). systemScene: null from the
// engine = NO ui scene (systemScene=none); an explicit ?systemScene= boot override stays across
// reloads, only the host's default scene is omitted. baseDomain: the host always passes the
// resolved domain, so it is a url param only when it differs from what this origin derives.
// Any other option (a service url, the imposter source): omitted when it repeats the value the host
// passes when the link does not name it (__hostDefaultOption), so the url keeps only what a link set.
const urlValue = (name, value) => {
  switch (name) {
    case 'realm':
      if (typeof value === 'string' && value.startsWith(WORLDS_PREFIX)) value = value.slice(WORLDS_PREFIX.length)
      return value === window.__defaultRealm() ? null : value
    case 'baseDomain':
      return value === window.__defaultBaseDomain() ? null : value
    case 'systemScene':
      value = value ?? 'none'
      return explicitSystemScene || value !== (config.systemScene ?? 'none') ? value : null
    default:
      // an option the host passes on its own: a reload passes it again, so the url does not carry it
      return value != null && value === window.__hostDefaultOption?.(name) ? null : value
  }
}
window.set_url_params = (optionsJson) => {
  try {
    const urlParams = new URLSearchParams(window.location.search)
    const options = Object.fromEntries(Object.entries(JSON.parse(optionsJson)).map(([name, raw]) => [name, urlValue(name, raw)]))
    applyOptionsToUrlParams(urlParams, options)
    // a `world=` link named the realm the sync now writes; one destination in the url
    urlParams.delete('world')
    // a comma stays as it is (position=4,5): legal in a query, and a %2C in the output is always a comma
    const search = '?' + urlParams.toString().replace(/%2C/g, ',')
    history.replaceState(null, '', window.location.pathname + search)
    // inside the web shell (react-web/index.html) this page is an iframe; the shell owns the address bar
    if (window.parent !== window && !window.credentialless) {
      window.parent.postMessage({ type: 'bevy-shell:url', search }, window.location.origin)
    }
  } catch (e) {
    console.log(`set url params failed: ${e}`)
  }
}

// ---- F11 fullscreen -----------------------------------------------------------------------------
// The page goes fullscreen, not the canvas: the HUD is DOM beside the canvas (EngineHost), and a
// fullscreen element shows only itself and what it holds, so a fullscreen canvas hid every panel.
// It is element fullscreen, not the browser window's. There the browser keeps only its fullscreen
// keys, so Ctrl+W and the other chords it keeps in a window reach the engine, and inside the web
// shell the shell locks the bound keys and Escape (navigator.keyboard.lock, top-level only), so
// Escape reaches the engine too.
window.addEventListener('keydown', (event) => {
  if (event.key === 'F11' || event.code === 'F11') {
    event.preventDefault()
    // a refusal (an embedder without allow="fullscreen", a pending request, a user setting) is not an
    // engine error: the unhandledrejection listener above would record it as one
    if (!document.fullscreenElement) document.documentElement.requestFullscreen?.()?.catch(() => {})
    else document.exitFullscreen?.()?.catch(() => {})
  }
})

// CALLED BY THE WASM (src/web.rs page_exit_fullscreen): the player's Cancel found the cursor free and
// nothing to close. With the keys locked the browser no longer leaves fullscreen on Escape, so the
// engine asks; inside the web shell the shell leaves it, since it holds the lock. The engine sees only
// the HUD surfaces that hold input: one that holds none (the debug panel) says through
// __hudTakesCancel that this Cancel closes it.
window.__bevyExitFullscreen = () => {
  if (!document.fullscreenElement || window.__hudTakesCancel?.()) return
  if (window.parent !== window && !window.credentialless) {
    window.parent.postMessage({ type: 'bevy-shell:exit-fullscreen' }, window.location.origin)
  } else {
    document.exitFullscreen?.()
  }
}

// ---- boot: compile WASM + warm the GPU cache, then wait for the host to launch -------------------
initEngine()
  .then(() => {
    // An invalid hash throws here and fails the boot, rather than the engine quietly connecting
    // on CA trust.
    if (window.__bevyPulseCertificateHash) engine_set_pulse_certificate_hash(window.__bevyPulseCertificateHash)
    // the scene loop's scheduling mode, a diagnostic switch read once per page load
    // (crates/dcl_wasm/src/scene_loop_mode.rs)
    const sceneLoop = new URLSearchParams(window.location.search).get('sceneLoop')
    if (sceneLoop && !engine_set_scene_loop_mode(sceneLoop)) console.warn(`[engine] unknown sceneLoop=${sceneLoop}`)
    // The harness's benchmark stream (react-web EngineHost: ?perfStream, and ?perfCsv for the CSV): the
    // engine hands its log and CSV bytes, its panic's block and its end to these page functions, and
    // perf_stream.js sends them.
    const perf = window.__bevyPerfStream
    // null for a path that is not on this page's origin: no stream, and the engine is not told of one
    const stream = perf ? createPerfStream(perf, { take: () => engine_perf_take() }) : null
    if (perf && stream) {
      window.__perfStream = stream
      window.__perfAppend = (name, text) => stream.append(name, text)
      // the engine's panic hook, before its thread traps: the panic's block, after what it still held
      window.__perfPanic = (block) => {
        stream.panicked(block)
      }
      window.__perfEnd = (exitCode) => {
        // the engine's own exit, not a panic: its heartbeat stops now
        window.__engineExited = true
        stream.end(exitCode)
      }
      engine_set_perf_stream(perf.path, perf.csv)
    }
    window.setLoadingStepActive('gpu')
    // spawns the render worker; gpu_cache.js warms its device there before the launch
    return prepareRender()
  })
  .then(() => {
    window.setLoadingStepCompleted('gpu')
    // Deferred launch: the host calls this once the user picks a destination — avoiding a wasted
    // default-realm load. One engine per page (see start()'s __bevyStarted guard).
    window.__bevyLaunch = (realm, position, host) => start({ ...config, holdWorld: host?.holdWorld === true, sessionId: host?.sessionId, campaignAnonUserId: host?.campaignAnonUserId, realm, position })
    // The home that applies at startup ({ realm (null = none pinned), parcel: "x,y", pinned }), valid once
    // engine_init has loaded the config — the host's places picker targets it from "Skip to
    // Home" before launching.
    window.__bevyHomeScene = () => { try { return JSON.parse(engine_home_scene()) } catch { return null } }
    // Whether this install has accepted the terms (null = unknown), so a link can launch holding
    // the world for the welcome page.
    window.__bevyTermsAccepted = () => { try { return engine_terms_accepted() } catch { return null } }
    window.__bevyReadyToLaunch = true
  })
  .catch((e) => {
    console.error('[boot] engine init failed', e)
    window.reportEngineError?.(e, 'boot')
  })
