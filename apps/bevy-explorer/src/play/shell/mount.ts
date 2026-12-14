// The web shell (index.html): the top-level page that embeds the app (app.html: HUD + engine) in
// an iframe. app.html is served with Document-Isolation-Policy, which makes it cross-origin
// isolated on its own; this page is deliberately NOT isolated, so the browser keeps the two in
// separate processes. The signed-in identity's key stays here: the app asks for the public
// identity and for signatures, and never reads the origin's localStorage itself.
import { exitUrl } from '../host'
import { authLoginUrl, isLoginMethod, authReturnUrl, rootAddress } from '@explorer-core/features/auth/sso'
import { ANALYTICS_SESSION_PARAM, ANON_USER_ID_PARAM, dropAttributionParams } from '@explorer-core/lib/analytics'
import { shellCommerceMessage, type ShellCommerceAnalytics } from '@explorer-core/features/shop/commerceAnalytics'
import { AUTH_RETURN_PARAM } from '@explorer-core/features/auth/sso'
import { migratePrefs } from '@explorer-core/lib/prefs'
import { currentLogin, request } from './login'
import { framedByAnotherOrigin } from './framing'
import { createShellKeyGuard } from './keyGuard'
import { onInWorld } from '@explorer-core/shell/googleTag'
import { PAGE_DIR } from '../lib/publicUrl'
import { loadOnce } from '../lib/loadOnce'
import { reloadPage } from '@explorer-core/lib/reloadPage'
import { dropDestination } from '@explorer-core/lib/startScreenUrl'
import { shellResponse } from '@explorer-core/lib/shellReply'
import type { ShellShop, ShellShopWallet } from './shop/purchase'
import type { ShopPreviewLink } from './shop/purchaseAvatar'
import { parsePreviewState, SHOP_PREVIEW_STATE, type ShopPreviewState } from '@dcl/one-ui/apps/shop/purchasePreview'
import type { ShellDonate } from './donate/donation'
import type { ShellGift } from './gift/gifting'
import type { ShellTopUp } from './credits/topUp'

// Runs the web shell on Sites' /play page: mounts the app document (/play/app.html) in an iframe of its
// own process, answers its identity/sign requests, and registers the service worker that gives the
// app document its isolation header. Upstream this was the module body of react-web/src/shell/main.ts
// (index.html); `app.html` is the /play/app.html route and the service worker lives at
// /play/service_worker.js, both resolved against the page directory.
// Once per document: React's StrictMode runs the mounting effect twice in development, and a second
// mount would start a second app, with a second engine, beside the first.
let shellMounted = false

export interface PlayShellOptions {
  /** Loads the buyer's wallet for the in-world Shop's purchases, as the host page resolves it, on the
   *  app's first shop request (with the purchase code, and like it loaded again after a failed load).
   *  Without one the Shop can't buy here (its dialog says so). */
  shopWallet?: () => Promise<ShellShopWallet | null>
}

/** Shown instead of the app inside another site's frame: a link that opens /play in a tab of its own. */
function refuseFramed(): void {
  console.error('[shell] a page of another origin frames this one, so the app does not start')
  const p = document.createElement('p')
  p.append("Decentraland can't run inside another site. ")
  const open = document.createElement('a')
  open.href = location.href
  open.target = '_blank'
  open.rel = 'noopener noreferrer'
  open.style.color = 'inherit'
  open.textContent = 'Open it in a tab of its own.'
  p.append(open)
  document.body.appendChild(p)
}

export function mountPlayShell(options: PlayShellOptions = {}): void {
  if (shellMounted) return
  shellMounted = true
  // In another site's frame nothing starts: no app, no sign-in, no service worker (framing.ts says why).
  if (framedByAnotherOrigin()) return refuseFramed()
  // The service worker's scope is the package DIRECTORY, but the production entry URL has no
  // trailing slash, which puts this page outside it: the worker never sees the request, so the
  // host's COEP isolates this page, and a reload keeps it that way. Navigate to the directory form
  // instead, where the worker serves the page.
  const outOfScope = !location.pathname.endsWith('/') && !location.pathname.endsWith('.html')
  if (outOfScope) location.replace(location.pathname + '/' + location.search + location.hash)

  // Where the sign-in redirect returns to: this page as it was entered, before the attribution
  // params were taken off the address bar (and the engine's url sync rewrote the rest), so the
  // return lands with everything the entry had.
  const entryUrl = location.href

  let frame: HTMLIFrameElement | null = null
  let mounting = false
  // Set by the app's sign-out and its return to the lobby: the old app's URL sync must not write its
  // place back before the reload.
  let signedOut = false
  const commerceAnalytics: ShellCommerceAnalytics = (account, event, properties) => {
    const login = currentLogin()
    if (signedOut || !login || rootAddress(login.identity).toLowerCase() !== account.toLowerCase()) return
    frame?.contentWindow?.postMessage(shellCommerceMessage(account, event, properties), location.origin)
  }
  // Back, a closed tab or a typed address would drop the session: while the app says one runs
  // (bevy-shell:session, said only when the player turned Ask Before Leaving the Page on in
  // Settings), the browser asks first. It asks too while the app says a bound Ctrl or Cmd is held,
  // when Ctrl+W would close the tab mid-walk, and tells the app as it asks (keyGuard.ts).
  // The page's own exits (sign-in, the untrusted-link gate) go through leave().
  const keys = createShellKeyGuard({ post: (message) => frame?.contentWindow?.postMessage(message, location.origin) })
  let live = false
  let leaving = false
  function leave(go: () => void): void {
    leaving = true
    go()
  }
  // Back from the sign-in site can show this page again as it was left: it asks again from then on.
  addEventListener('pageshow', () => {
    leaving = false
  })
  function confirmLeave(e: BeforeUnloadEvent): void {
    const held = keys.armed()
    if (leaving || !(live || held)) return
    e.preventDefault()
    e.returnValue = ''
    // most likely Ctrl+W: the app hears of it now, and says what the browser did if the player stays
    if (held) keys.asked()
  }
  function mount(): void {
    if (mounting) return
    mounting = true
    // the app can't read localStorage, so hand it whatever an earlier version kept there first
    void migratePrefs()
      .catch((e: unknown) => console.warn('[shell] could not move stored preferences:', e))
      .then(mountApp)
  }

  // Segment's anonymous id for this browser, the cookie decentraland.org's pages set: the app
  // stamps it on its analytics so the warehouse joins the session to the landing visit.
  function segmentAnonymousId(): string | null {
    const raw = document.cookie
      .split('; ')
      .find((c) => c.startsWith('ajs_anonymous_id='))
      ?.slice('ajs_anonymous_id='.length)
    if (!raw) return null
    const value = decodeURIComponent(raw)
    return value.startsWith('"') ? value.slice(1, -1) : value
  }

  const ANALYTICS_SESSION_KEY = 'dcl-analytics-session'

  function mountApp(): void {
    const f = document.createElement('iframe')
    const q = new URLSearchParams(location.search)
    // the return from the sign-in redirect continues the analytics session the app left with
    const resumed = sessionStorage.getItem(ANALYTICS_SESSION_KEY)
    sessionStorage.removeItem(ANALYTICS_SESSION_KEY)
    if (resumed) q.set(ANALYTICS_SESSION_PARAM, resumed)
    const anonymous = segmentAnonymousId()
    if (anonymous && !q.has(ANON_USER_ID_PARAM)) q.set(ANON_USER_ID_PARAM, anonymous)
    f.src = 'app.html' + (q.size > 0 ? '?' + q.toString() : '') + location.hash
    f.title = 'Decentraland'
    f.allow = 'fullscreen; microphone; clipboard-read; clipboard-write; autoplay; gamepad'
    f.addEventListener('load', () => {
      // a reloaded app starts with no modifier held: the one it said was held let go unheard
      keys.modifier(false)
      f.focus()
    })
    document.body.appendChild(f)
    frame = f
    addEventListener('beforeunload', confirmLeave)
    dropAttributionParams([AUTH_RETURN_PARAM])
  }

  // The in-world Shop's purchases (shop/purchase), loaded on the app's first shop.* request: this page
  // holds the login and the wallet, shows the buyer the purchase dialog over the app and signs.
  // Shop, Donate, Gift and Buy Credits share the one dialog over the app: each refuses as busy while another's is up.
  let loadedShop: ShellShop | null = null
  let loadedDonate: ShellDonate | null = null
  let loadedGift: ShellGift | null = null
  let loadedCredits: ShellTopUp | null = null
  const shopWallet = loadOnce(async () => (await options.shopWallet?.()) ?? null)
  // Buy Credits (shell/credits), loaded on the app's first credits.* request and with the Shop, whose purchase
  // dialog opens it. It signs the pack order with the login alone: no wallet.
  const shellCredits: () => Promise<ShellTopUp> = loadOnce(() =>
    Promise.all([import('./credits/topUp'), import('./credits/overlay')]).then(([topUp, overlay]) => {
      loadedCredits = topUp.createShellTopUp({
        login: currentLogin,
        ui: overlay.createTopUpOverlay(() => frame?.focus()),
        post: (event) => frame?.contentWindow?.postMessage(event, location.origin),
        analytics: commerceAnalytics,
        openPayment: () => {
          const tab = window.open('', '_blank')
          return {
            go: (url) => {
              if (!tab || tab.closed) return false
              // The payment page gets no handle on this page.
              tab.opener = null
              tab.location.replace(url)
              return true
            },
            close: () => tab?.close()
          }
        },
        otherDialogOpen: () => loadedShop?.dialogOpen() === true || loadedDonate?.dialogOpen() === true || loadedGift?.dialogOpen() === true
      })
      return loadedCredits
    })
  )
  // The Credits balance before the Shop's code is loaded (the lobby asks as it shows, at every start): read without
  // the purchase code, its dialog or the wallet (shop/balance). Nobody and a guest have none, and load nothing.
  const balanceRead = loadOnce(() => import('./shop/balance'))
  async function balanceBeforeShop(): Promise<unknown> {
    const login = currentLogin()
    if (!login || login.guest) return null
    return (await balanceRead()).readShellBalance(currentLogin)
  }
  // The purchase dialog's line to the app for its avatar (shop/purchaseAvatar): its event out, the app's answers in.
  const previewAnswers = new Set<(state: ShopPreviewState) => void>()
  const previewLink: ShopPreviewLink = {
    post: (event) => frame?.contentWindow?.postMessage(event, location.origin),
    listen: (listener) => {
      previewAnswers.add(listener)
      return () => previewAnswers.delete(listener)
    }
  }
  const shellShop: () => Promise<ShellShop> = loadOnce(() =>
    Promise.all([import('./shop/purchase'), import('./shop/overlay'), shopWallet(), shellCredits()]).then(([purchase, overlay, wallet]) => {
      loadedShop = purchase.createShellShop({
        login: currentLogin,
        wallet,
        ui: overlay.createShopOverlay(() => frame?.focus(), previewLink),
        post: (event) => frame?.contentWindow?.postMessage(event, location.origin),
        analytics: commerceAnalytics,
        openExternal: (url) => void window.open(url, '_blank', 'noopener'),
        buyCredits: (source) => loadedCredits?.open(undefined, source ?? 'checkout') === true,
        signIn: () => leave(() => location.assign(authLoginUrl(authReturnUrl(entryUrl)))),
        otherDialogOpen: () => loadedDonate?.dialogOpen() === true || loadedGift?.dialogOpen() === true || loadedCredits?.dialogOpen() === true
      })
      return loadedShop
    })
  )
  // Donate (shell/donate), loaded on the app's first donate.* request, with the same wallet as the Shop's.
  const shellDonate: () => Promise<ShellDonate> = loadOnce(() =>
    Promise.all([import('./donate/donation'), import('./donate/overlay'), shopWallet()]).then(([donation, overlay, wallet]) => {
      loadedDonate = donation.createShellDonate({
        login: currentLogin,
        wallet,
        ui: overlay.createDonateOverlay(() => frame?.focus()),
        post: (event) => frame?.contentWindow?.postMessage(event, location.origin),
        analytics: commerceAnalytics,
        openExternal: (url) => void window.open(url, '_blank', 'noopener'),
        otherDialogOpen: () => loadedShop?.dialogOpen() === true || loadedGift?.dialogOpen() === true || loadedCredits?.dialogOpen() === true
      })
      return loadedDonate
    })
  )
  // Gift (shell/gift), loaded on the app's first gift.* request, with the same wallet as the Shop's.
  const shellGift: () => Promise<ShellGift> = loadOnce(() =>
    Promise.all([import('./gift/gifting'), import('./gift/overlay'), shopWallet()]).then(([gifting, overlay, wallet]) => {
      loadedGift = gifting.createShellGift({
        login: currentLogin,
        wallet,
        ui: overlay.createGiftOverlay(() => frame?.focus()),
        post: (event) => frame?.contentWindow?.postMessage(event, location.origin),
        openExternal: (url) => void window.open(url, '_blank', 'noopener'),
        otherDialogOpen: () => loadedShop?.dialogOpen() === true || loadedDonate?.dialogOpen() === true || loadedCredits?.dialogOpen() === true
      })
      return loadedGift
    })
  )

  // Shown instead of the app when the app would share this page's process.
  function refuse(): void {
    console.error('[shell] this page is cross-origin isolated, so the app would share its process')
    const p = document.createElement('p')
    p.textContent = "Decentraland couldn't start. Reload the page to try again."
    document.body.appendChild(p)
  }

  // Mounts the app, unless this page is cross-origin isolated (the host's COOP/COEP without the
  // service worker's rewrite, or an earlier version's worker): then the app shares its process.
  function start(): void {
    if (crossOriginIsolated) refuse()
    else mount()
  }

  // Messages from the app, for things only this page can do.
  addEventListener('message', async (e: MessageEvent) => {
    const f = frame
    if (!f || e.source !== f.contentWindow || e.origin !== location.origin) return
    const m = e.data as { type?: unknown; [key: string]: unknown } | null
    if (!m || typeof m !== 'object') return
    switch (m.type) {
      case 'bevy-shell:request': {
        const method = typeof m.method === 'string' ? m.method : ''
        const response = await shellResponse(m.id, async () =>
          // The Shop's header asks for the MANA (shopProtocol's ShopBalanceParams), which only the Shop's code reads; any other
          // ask before that code loads gets the Credits alone.
          method === 'shop.balance' && loadedShop == null && (m.params as { mana?: unknown } | null | undefined)?.mana !== true
            ? balanceBeforeShop()
            : method.startsWith('shop.')
            ? (await shellShop()).request(method, m.params)
            : method.startsWith('donate.')
              ? (await shellDonate()).request(method, m.params)
              : method.startsWith('gift.')
                ? (await shellGift()).request(method, m.params)
                : method.startsWith('credits.')
                  ? (await shellCredits()).request(method, m.params)
                  : request(m.method, m.params)
        )
        f.contentWindow?.postMessage(response, location.origin)
        break
      }
      // the purchase dialog's avatar is drawn, or can't be
      case SHOP_PREVIEW_STATE: {
        const answer = parsePreviewState(m)
        if (answer) previewAnswers.forEach((listener) => listener(answer))
        break
      }
      // the engine's URL sync (engine/boot.js set_url_params), mirrored into the address bar
      case 'bevy-shell:url':
        if (!signedOut && typeof m.search === 'string' && (m.search === '' || m.search[0] === '?')) {
          history.replaceState(null, '', location.pathname + m.search + location.hash)
        }
        break
      // sign-in: the same-origin auth site, returning here
      case 'bevy-shell:auth-login':
        if (typeof m.session === 'string') sessionStorage.setItem(ANALYTICS_SESSION_KEY, m.session)
        leave(() =>
          location.assign(authLoginUrl(authReturnUrl(entryUrl), undefined, isLoginMethod(m.loginMethod) ? m.loginMethod : undefined))
        )
        break
      // a sign-in is under way or landed, or the app is back on its start screen
      case 'bevy-shell:session':
        live = m.live === true
        break
      // the keys the app binds, a bound Ctrl or Cmd held or let go, and the engine's Cancel with the
      // cursor free in fullscreen (keyGuard.ts)
      case 'bevy-shell:bindings':
        keys.bindings(m.codes)
        break
      case 'bevy-shell:modifier':
        keys.modifier(m.held)
        break
      case 'bevy-shell:exit-fullscreen':
        keys.exitFullscreen()
        break
      // the session's first move in world: the Google Ads conversion (googleTag.ts), and GA4's ids
      // back to the app for Segment
      case 'bevy-shell:in-world':
        if (f.contentWindow) onInWorld(m, f.contentWindow)
        break
      // the untrusted-link gate's exit (library/ui/apps/hud/features/gate/UntrustedLaunchGate.tsx), to the
      // host's fixed address
      case 'bevy-shell:exit':
        leave(() => {
          window.close()
          location.replace(exitUrl())
        })
        break
      // the Me panel's Sign Out in world (library/ui/apps/hud/features/gate/signOutOfWorld.ts): the stored
      // sign-in and the place in the address bar go, and the page loads again on the start screen,
      // which ends the engine session
      case 'bevy-shell:sign-out':
        signedOut = true
        try {
          await request('logout', undefined)
        } catch (error) {
          // the stored sign-in is still there, so a reload would sign the same account in again
          signedOut = false
          console.error('sign-out: the stored sign-in could not be removed', error)
          f.contentWindow?.postMessage({ type: 'bevy-shell:sign-out-failed' }, location.origin)
          break
        }
        dropDestination()
        leave(reloadPage)
        break
      // Connection Error's Continue (library/ui/apps/hud/features/gate/returnToLobby.ts): the place in
      // the address bar goes and the page loads again with the stored sign-in, on the lobby
      case 'bevy-shell:lobby':
        signedOut = true
        dropDestination()
        leave(reloadPage)
        break
    }
  })

  // The service worker gives app.html its isolation header and strips the host's COEP from this
  // page (deploy/web/service_worker.js). A first visit or a hard reload bypasses it, and an earlier
  // version's worker isolates this page, so reload ONCE when the current one is active; the flag
  // stops a broken worker from reload-looping. Until then the app is not mounted.
  const FLAG = 'coi_sw_reloaded'
  if (outOfScope) {
    // leaving for the in-scope url
  } else if ((window as { credentialless?: boolean }).credentialless) {
    // no sign-in key to keep from the app here (see inShell in src/lib/shell.ts)
    location.replace('app.html' + location.search + location.hash)
  } else if (!('serviceWorker' in navigator)) {
    start()
  } else {
    // whether THIS load went through the current worker: one that claims the page mid-load
    // (clients.claim on a first visit) didn't rewrite its headers, so it still needs the reload
    const ready = navigator.serviceWorker.controller != null && !crossOriginIsolated
    if (ready) {
      sessionStorage.removeItem(FLAG)
      mount()
    }
    navigator.serviceWorker
      .register(new URL('service_worker.js', PAGE_DIR))
      .then(async (reg) => {
        if (ready) return
        // registering again doesn't check for a newer worker than an earlier version's
        await reg.update().catch(() => {})
        const reloadOnce = (): void => {
          if (sessionStorage.getItem(FLAG)) {
            sessionStorage.removeItem(FLAG)
            console.error('[shell] service worker failed to take control after reload')
            start()
          } else {
            sessionStorage.setItem(FLAG, 'true')
            location.reload()
          }
        }
        // a new worker (a first visit, or an update to an earlier version's) takes over once active
        const pending = reg.installing ?? reg.waiting
        if (pending) {
          pending.addEventListener('statechange', () => {
            if (pending.state === 'activated') reloadOnce()
            else if (pending.state === 'redundant') start()
          })
        } else if (reg.active) {
          reloadOnce()
        } else {
          start()
        }
      })
      .catch((e: unknown) => {
        console.log('[shell] service worker registration failed:', e)
        start()
      })
  }
}
