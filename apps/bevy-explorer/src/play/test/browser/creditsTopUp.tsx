// A page for test/browser/creditsTopUp.browser.test.ts: the shell's Buy Credits panel in its dialog, choosing among
// `count` packs, laid out in a real browser.
import { createRoot, type Root } from 'react-dom/client'
import { CreditsTopUpPanel } from '@hud/features/credits/CreditsTopUpPanel'
import type { CreditsTopUpView, TopUpPack } from '@hud/features/credits/topUpTypes'
import { ShellDialog } from '../../shell/dialogOverlay'

document.documentElement.style.setProperty('--ui-scale', '1')
// Measured where the page settles.
document.head.append(Object.assign(document.createElement('style'), { textContent: '*,*::before,*::after{animation:none!important;transition:none!important}' }))

let root: Root | undefined
// The test renders the panel it measures, `window.renderCredits(count)`, and counts the closes in `window.closes`.
Object.assign(window, {
  closes: 0,
  renderCredits(count: number) {
    root?.unmount()
    root = createRoot(document.getElementById('root')!)
    const packs: TopUpPack[] = Array.from({ length: count }, (_, i) => ({ id: `p${i}`, usd: 5 + i, credits: 40 * (i + 1), bestValue: i === 2 }))
    const view: CreditsTopUpView = { step: 'packs', packs, balance: 200 }
    const handlers = { onClose: () => void ((window as unknown as { closes: number }).closes += 1), onBuy: () => {} }
    root.render(
      <ShellDialog title="Buy Credits" step={view.step} view={view} quiet onEscape={() => {}}>
        <CreditsTopUpPanel view={view} handlers={handlers} />
      </ShellDialog>
    )
  }
})
