// Hosts the engine IN THIS DOCUMENT (Approach A — no iframe, no old boot page): renders the
// canvas the wasm attaches to (#mygame-canvas) at z-0 behind the HUD, injects the engine's boot
// module (deploy/web/engine/boot.js) plus its CDN media libs, and hands the EngineRpc this very
// window — all the engine globals (__bevyLaunch, __bevyLoadProgress, __bevyPanic, window.engine)
// live here now. Same-origin/same-document, so no postMessage or contentWindow plumbing.

import { useEffect } from 'react'
import type { EngineRpc } from '@explorer-core/engine/engineRpc'
import { bridgeChannelName } from '@explorer-core/engine/protocol'
import { engineLaunch, PAGE_DIR, seedBridgeSession } from '@hud-host'
import { inShell, shellRequest } from '@explorer-core/lib/shell'
import type { LaunchOptions } from '@explorer-core/lib/webParams'

// Engine media libs the wasm expects as globals (LivekitClient) — loaded from CDNs like the
// old boot page did. Pinned with integrity hashes: they run in the app, which the shell signs for.
const CDN_LIBS = [
  {
    src: 'https://cdn.jsdelivr.net/npm/livekit-client@2.22.4/dist/livekit-client.umd.min.js',
    integrity: 'sha384-JNwhkdJAnQYgi7FD+ASalB7FiUYwy+oCbt+5PgiIKYp7//rkJN4Gm8JGw2/13hit'
  }
]

/** The engine's wasm under the host's engine dir, as deploy/web/engine/engine.js names it in
 *  initEngine: change both together (react-web's enginePreload test compares them). */
export const ENGINE_WASM_PATH = 'pkg/webgpu_build_bg.wasm'

let preloaded = false
/** Starts the engine wasm's download without booting anything, for a page that holds the boot on a
 *  question to the user (App.tsx's launch gate). No query param moves the address, and the bytes
 *  are only fetched: nothing of the engine runs. The host's launch options are built to reach the
 *  engine dir and discarded, never handed to the page. initEngine's own fetch of the same address
 *  then takes this response instead of starting over. */
export function preloadEngine(): void {
  // as injectEngine: a host page that set the boot config itself loads the engine itself
  if (preloaded || window.__bevyBootConfig != null) return
  preloaded = true
  const link = document.createElement('link')
  link.rel = 'preload'
  link.setAttribute('as', 'fetch')
  // a fetch() only takes a preload made in its own mode: cors, with no credentials across origins
  link.crossOrigin = 'anonymous'
  link.href = `${engineLaunch(new URLSearchParams(location.search)).engineDir}/${ENGINE_WASM_PATH}`
  document.head.appendChild(link)
}

let injected = false
function injectEngine(): void {
  // Seed window.__bridgeSession BEFORE the engine boots: engine.js forwards it to the scene
  // sandbox, which then scopes the bridge BroadcastChannel to this tab (issue #1089). The suffix
  // is opt-in per host page — engine.js never generates one — so this call is what turns it on.
  // Above the guard so a host page that pre-set __bevyBootConfig (and bails below) still seeds
  // the id the page-side channel constructors will use.
  seedBridgeSession()
  bridgeChannelName()

  // Once per page — the engine is a singleton (StrictMode remounts and HMR must not double-boot).
  if (injected || window.__bevyBootConfig != null) return
  injected = true

  const params = new URLSearchParams(location.search)
  // The host's launch (`@hud-host`'s engineLaunch): the engine's options, where its pkg/ files are
  // fetched from, and any page switch of its own.
  const launch = engineLaunch(params)
  window.PUBLIC_URL = launch.engineDir
  window.__bevyBootConfig = launch.options
  launch.pageSwitches?.()
  // A page switch, not a launch option (native could never use it): boot.js hands it to the wasm
  // directly. Gated like a service override (lib/launchGate.ts). A query value decodes `+` as a
  // space; base64 has no spaces, so each one was a `+`.
  const pulseCertificateHash = params.get('pulseCertificateHash')?.replaceAll(' ', '+')
  if (pulseCertificateHash) window.__bevyPulseCertificateHash = pulseCertificateHash
  // Another page switch, gated the same way: engine.js hands it to the scene sandboxes, which
  // then run scenes in their own javascript engine, for the browser's debugger.
  if (params.has('sceneJs')) window.__bevySceneJs = true

  // The engine's signer for an identity whose key the web shell holds (crates/wallet remote_signer):
  // the ephemeral address and the message to sign, answered with the signature's hex.
  if (inShell) {
    window.__signMessage = (signer, message) => shellRequest<string>('sign', { signer, message })
  }

  for (const lib of CDN_LIBS) {
    const s = document.createElement('script')
    s.src = lib.src
    s.integrity = lib.integrity
    s.crossOrigin = 'anonymous'
    document.head.appendChild(s)
  }
  const boot = document.createElement('script')
  boot.type = 'module'
  boot.src = new URL('engine/boot.js', PAGE_DIR).href
  document.head.appendChild(boot)
}

declare global {
  interface Window {
    PUBLIC_URL?: string
    // Forwarded verbatim to the engine's launch options (src/web_options.rs, keyed by the web
    // param table) — an unknown key fails the launch.
    __bevyBootConfig?: LaunchOptions
    // The SHA-256 (hex or base64) of a self-signed Pulse server's certificate to pin the
    // WebTransport connection to; boot.js passes it to engine_set_pulse_certificate_hash.
    __bevyPulseCertificateHash?: string
    // Has the scene sandboxes run scenes in their own javascript engine, not the scene container
    // (deploy/web/engine/sandbox_host.js `sceneJs`).
    __bevySceneJs?: boolean
    __signMessage?: (signer: string, message: string) => Promise<string>
  }
}

export function EngineHost({ rpc }: { rpc: EngineRpc }): React.JSX.Element {
  useEffect(() => {
    injectEngine()
    rpc.setWindow(window)
    return () => rpc.setWindow(null)
  }, [rpc])

  return (
    <div
      id="canvas-parent"
      style={{ position: 'fixed', inset: 0, width: '100%', height: '100%', zIndex: 0 }}
    >
      {/* The wasm attaches to this canvas (bevy's canvas selector). */}
      <canvas id="mygame-canvas" style={{ width: '100%', height: '100%', display: 'block' }} />
      {/* gpu_cache.js flips this to flex while shaders compile; engineRpc.renderBusy() reads it
          to hold the loading overlay until the first real frame. No visual — React owns the UI. */}
      <div id="shader-compiling" style={{ display: 'none' }} />
    </div>
  )
}
