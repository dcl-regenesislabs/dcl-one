// A page for test/browser/purchaseAvatar.browser.test.ts: the shop's purchase dialog with its avatar window open over an
// interactive page, laid out in a real browser. The app's answer is faked: the avatar is "drawn" as soon as it is asked.
// The foundations' tokens the shell's document loads (the Sites root) and the HUD's are drawn from: colours, radii, layout.
import '@dcl/one-ui/foundations/colors/colors.css'
import '@dcl/one-ui/foundations/spacing/spacing.css'
import '@dcl/one-ui/foundations/layout/layout.css'
import { SHOP_PREVIEW_INPUT, type ShopPreviewEvent, type ShopPreviewHand, type ShopPreviewInput, type ShopPreviewState } from '@dcl/one-ui/apps/shop/purchasePreview'
import type { ShopPurchaseStep } from '@dcl/one-ui/apps/shop/ui'
import { createShopOverlay } from '../../shell/shop/overlay'
import type { ShopPreviewLink } from '../../shell/shop/purchaseAvatar'

document.documentElement.style.setProperty('--ui-scale', '1')
document.head.append(Object.assign(document.createElement('style'), { textContent: '*,*::before,*::after{animation:none!important;transition:none!important}' }))

type Probe = {
  appPresses: number
  pressedOn: string | null
  playing: boolean | null
  /** The window the app was last asked to draw the avatar in. */
  opened: { x: number; y: number; width: number; height: number } | null
  hands: ShopPreviewHand[]
  wheelKept: boolean | null
  closes: number
}
const probe = window as unknown as Probe & {
  renderPurchase: (kind: 'hat' | 'emote') => void
  showMethod: (name?: string) => void
  /** Any other step, in the same dialog. */
  showStep: (view: ShopPurchaseStep) => void
  /** The app's answer for the avatar last asked for: a passport taking the stage is `failed`, its avatar back `ready`. */
  answer: (state: 'ready' | 'failed') => void
}
probe.appPresses = 0
probe.pressedOn = null
probe.playing = null
probe.opened = null
probe.hands = []
probe.wheelKept = null
probe.closes = 0

// Where each press lands, before anything handles it.
addEventListener(
  'pointerdown',
  (e) => {
    const t = e.target as HTMLElement
    probe.pressedOn = t.hasAttribute('data-shell-dialog') ? 'overlay' : t.id === 'app' ? 'app' : t.tagName.toLowerCase()
  },
  { capture: true }
)
// Whether the last wheel was kept from the page (no scroll, no browser zoom), once the dialog has handled it.
addEventListener('wheel', (e) => void (probe.wheelKept = e.defaultPrevented), { passive: true })

const listeners = new Set<(state: ShopPreviewState) => void>()
let asked = 0
probe.answer = (state) => listeners.forEach((listener) => listener({ type: 'bevy-app:shop-preview', v: 1, id: asked, state }))
const link: ShopPreviewLink = {
  post(event: ShopPreviewEvent | ShopPreviewInput) {
    if (event.type === SHOP_PREVIEW_INPUT) {
      probe.hands.push(event.hand)
      return
    }
    if (event.open == null) return
    probe.playing = event.open.playing
    probe.opened = event.open.rect
    const id = event.open.id
    asked = id
    setTimeout(() => listeners.forEach((listener) => listener({ type: 'bevy-app:shop-preview', v: 1, id, state: 'ready' })))
  },
  listen(listener) {
    listeners.add(listener)
    return () => listeners.delete(listener)
  }
}

const URN = 'urn:decentraland:matic:collections-v2:0xabc:1'
probe.renderPurchase = (kind) => {
  const ui = createShopOverlay(() => {}, link)
  const item = { name: kind === 'emote' ? 'Backflip' : "Santa's Hat", creator: 'Aurora', rarity: 'mythic', credits: 13, urn: URN, category: kind === 'emote' ? 'emote' : 'hat' }
  ui.show({ step: 'confirm', items: [item], balance: 700 }, { onClose: () => void (probe.closes += 1), onConfirm: () => {} })
  // The same item's Buy Item with both payment options, in the same dialog (under another name, where one is given).
  probe.showMethod = (name) =>
    ui.show(
      { step: 'method', items: [{ ...item, name: name ?? item.name }], credits: { price: 13, balance: 82, pays: true }, mana: { price: 25n * 10n ** 18n, balance: 318n * 10n ** 18n, pays: true } },
      { onClose: () => {}, onPay: () => {} }
    )
  probe.showStep = (view) => ui.show(view, { onClose: () => {} })
  // The page under the dialog, added after it opened so it is not made inert: only the dialog keeps a press off it.
  const app = Object.assign(document.createElement('button'), { id: 'app', textContent: 'app' })
  app.style.cssText = 'position:fixed;inset:0;z-index:0'
  app.addEventListener('click', () => void (probe.appPresses += 1))
  document.body.prepend(app)
}
