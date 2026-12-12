import { Profiler, StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import '@fontsource-variable/inter/index.css' // self-hosted Inter (matches the Figma type)
// The shared design system's tokens and fonts (library/ui), loaded once for the whole HUD. Its rules sit in
// cascade layers, so this app's own unlayered styles keep precedence.
import '@dcl/one-ui/foundations.css'
import { App } from './App'
import { installHudMainThreadCostMeter, recordHudReactCommit } from './lib/hudMainThreadCost'
import { registerCoiServiceWorker } from '@explorer-core/lib/coiServiceWorker'
import { installCefNativeBridge } from '@explorer-core/lib/cefNativeBridge'
import { installHudAutomation } from '@explorer-core/lib/hudAutomation'
import { installHudLogRing } from '@explorer-core/lib/hudLogRing'
import { installLocalNetworkFetch } from '@explorer-core/lib/localNetworkFetch'
import { installHudScale } from '@explorer-core/lib/hudScale'
import { countLaunch } from '@explorer-core/lib/launchCount'
import { isNativeHud } from './lib/bootMode'
import { publicUrl } from './lib/publicUrl'
import { inShell } from '@explorer-core/lib/shell'
import { loadPrefs } from '@explorer-core/lib/prefs'
import { bootAnalytics, dropAttributionParams, listenForGoogleTag } from '@explorer-core/lib/analytics'
import { AUTH_RETURN_PARAM } from '@explorer-core/features/auth/sso'
import './styles/global.css'

// Capture HUD console output and uncaught errors from boot for `/debug` diagnostics (web only;
// on native CEF `on_console_message` already forwards HUD console lines into engine tracing).
if (!isNativeHud()) installHudLogRing()

// Before anything fetches: annotate loopback/local-network requests so Chrome's Local Network
// Access permission (142+) prompts instead of silently blocking — preview realms live on localhost.
installLocalNetworkFetch()

// Keep --ui-scale in sync with the viewport (DPI-correct, like Unity's CanvasScaler).
installHudScale()

// The HUD's test commands: on the web engine.js runs them in this page (natively the engine asks
// over window.cef, see cefNativeBridge).
if (!isNativeHud()) installHudAutomation()

// The HUD's main-thread cost meter (web only): the HUD's scripts are the bundle under assets/ in
// a build and Vite's module URLs on the dev server.
installHudMainThreadCostMeter(
  import.meta.env.DEV
    ? ['src/', '@fs/', '@id/', '@vite/', '@react-refresh', 'node_modules/'].map(publicUrl)
    : [publicUrl('assets/')]
)

let redirecting = false
// NATIVE (?native=1): bevy renders the 3D world *behind* this transparent webview, so the page must
// be transparent (in web mode the engine canvas lives in this document at z-0, so the body
// background is fine).
if (isNativeHud()) {
  document.documentElement.style.background = 'transparent'
  document.body.style.background = 'transparent'
  // No webview context menu (Back/Reload) on right-click — that gesture is the engine's camera.
  window.addEventListener('contextmenu', (e) => e.preventDefault())
  // CEF host (react-hud-cef): bridge Envelopes over window.cef (no-op when it's absent).
  installCefNativeBridge()
  // Some webview backends treat a GPU-overlay webview as a background page and throttle rendering;
  // report the page as always visible so rAF/paint keep running.
  try {
    Object.defineProperty(document, 'visibilityState', { get: () => 'visible', configurable: true })
    Object.defineProperty(document, 'hidden', { get: () => false, configurable: true })
    document.dispatchEvent(new Event('visibilitychange'))
  } catch {
    /* defineProperty can throw if already overridden; non-fatal */
  }
} else if (window.parent === window && import.meta.env.PROD) {
  // On the web the app belongs inside the shell (index.html), which keeps the sign-in key out of
  // this page's process; opened on its own it would read the key itself.
  redirecting = true
  location.replace(new URL('./', location.href).href + location.search + location.hash)
} else if (!inShell) {
  // Dev, and the credentialless embed: swap the host's COEP require-corp for credentialless via
  // the shared root SW (catalyst <img> thumbnails send no CORP). Never in the native webview.
  // Inside the shell, the shell registers it.
  registerCoiServiceWorker()
}

// App picks the mode: ?mock=1 → login UI against the fake bridge (no engine);
// default → real engine in a same-document canvas driven over console commands.
// The HUD's stored values are read before it renders (lib/prefs).
if (!redirecting) void loadPrefs().then(() => {
  countLaunch()
  bootAnalytics()
  if (inShell) listenForGoogleTag()
  // the auth return marker too (sso.ts has read it): the engine's url sync rebuilds the shell's
  // address bar from this frame's search, and a reload must not read as a return from the auth site
  dropAttributionParams([AUTH_RETURN_PARAM])
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <Profiler id="hud" onRender={recordHudReactCommit}>
        <App />
      </Profiler>
    </StrictMode>
  )
})
