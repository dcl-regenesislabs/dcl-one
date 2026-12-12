// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'

const browser = productionBrowser('test/consumer/avatar-stage-hidden.tsx')

describe('when an avatar stage is hidden until its preview has drawn', () => {
  it('should draw the preview transparent, still laid out, while a stage without it shows its preview', async () => {
    // The previews never load here: what's measured is the stage's own frame.
    await browser.session.send('Network.enable', {})
    await browser.session.send('Network.setBlockedURLs', { urls: ['*wearable-preview*'] })
    await browser.session.navigate(browser.origin)
    await waitForFixture(
      'two preview frames',
      () => browser.evaluate<number>('document.querySelectorAll("iframe").length'),
      (n) => n === 2,
      () => browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
      () => browser.session.runtimeErrors
    )
    const frames = await browser.evaluate<
      Record<string, { opacity: string; display: string; width: number }>
    >(`(() => {
      const read = (id) => {
        const f = document.querySelector('#' + id + ' iframe'), s = getComputedStyle(f)
        return { opacity: s.opacity, display: s.display, width: f.getBoundingClientRect().width }
      }
      return { hidden: read('hidden'), covered: read('covered') }
    })()`)
    expect(frames.hidden).toEqual({ opacity: '0', display: 'block', width: 200 })
    expect(frames.covered).toEqual({ opacity: '1', display: 'block', width: 200 })
  })
})
