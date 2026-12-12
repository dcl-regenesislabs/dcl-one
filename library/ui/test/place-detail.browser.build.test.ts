// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/place-detail-browser.tsx')

describe('when a populated place opens on desktop', () => {
  it('should show one cover and no viewer when only players are present', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.navigate(browser.origin)
    await browser.session.send('Page.bringToFront')
    await expect
      .poll(() => browser.evaluate("Boolean(document.querySelector('dialog[open] [data-web]'))"))
      .toBe(true)
    expect(
      await browser.evaluate(
        `[document.querySelectorAll('dialog [data-web]').length,document.querySelectorAll('[style*="--cover"]').length,document.body.innerText.includes('In-World Chat')]`
      )
    ).toEqual([1, 0, false])
  })

  it('should keep the live event viewer beside chat on its own page', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.navigate(browser.origin + '?live')
    await browser.session.send('Page.bringToFront')
    await expect
      .poll(() => browser.evaluate("Boolean(document.querySelector('section[aria-label] button'))"))
      .toBe(true)
    expect(await browser.evaluate("Boolean(document.querySelector('dialog'))")).toBe(false)
    const layout = await browser.evaluate<{
      height: number
      beside: boolean
      reachable: boolean
    }>(`(async () => {
      const viewer = document.querySelector('section[aria-label="Genesis Plaza"]')
      const button = viewer.querySelector('button')
      button.scrollIntoView({ block: 'center' })
      await new Promise(resolve => requestAnimationFrame(resolve))
      const scene = viewer.getBoundingClientRect()
      const chat = [...document.querySelectorAll('h2')].find(h => h.textContent === 'In-World Chat').getBoundingClientRect()
      const box = button.getBoundingClientRect()
      return {
        height: scene.height,
        beside: scene.right <= chat.left && chat.top < scene.bottom,
        reachable: button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
      }
    })()`)
    expect(layout.height).toBeGreaterThan(0)
    expect(layout.beside).toBe(true)
    expect(layout.reachable).toBe(true)
  })
})

describe('when a place opens on a phone', () => {
  it.each([
    [320, 568, 'long'],
    [390, 844, 'long'],
    [485, 857, 'short']
  ] as const)(
    'should keep Jump in reachable at %ipx with a %ipx viewport and %s text',
    async (width, height, content) => {
      await browser.session.send('Emulation.setDeviceMetricsOverride', {
        width,
        height,
        deviceScaleFactor: 1,
        mobile: true
      })
      await browser.session.navigate(browser.origin + '?mobile&' + content)
      await browser.session.send('Page.bringToFront')
      await expect
        .poll(() =>
          browser.evaluate('Boolean(document.querySelector(\'dialog[open] a[href^="/play"]\'))')
        )
        .toBe(true)
      const measure = (fraction: number) =>
        browser.evaluate<{
          bottom: number
          reachable: boolean
          scroll: number
          clear: boolean
        }>(`(async()=>{
      const dialog = document.querySelector('dialog[open]')
      const link = dialog.querySelector('a[href^="/play"]')
      const scroller = dialog.querySelector('[data-web]').parentElement
      scroller.scrollTop = (scroller.scrollHeight - scroller.clientHeight) * ${fraction}
      await new Promise(resolve => requestAnimationFrame(resolve))
      const box = link.getBoundingClientRect()
      const last = [...dialog.querySelectorAll('p')].find(p => p.textContent === '0,0')
      return {
        bottom: innerHeight-box.bottom,
        reachable: link.contains(document.elementFromPoint(box.x + box.width/2, box.y + box.height/2)),
        scroll: scroller.scrollTop,
        clear: !!last && last.getBoundingClientRect().bottom <= box.top
      }
    })()`)
      for (const fraction of [0, 0.5, 1]) {
        const result = await measure(fraction)
        expect(result.bottom).toBeCloseTo(16, 0)
        expect(result.reachable).toBe(true)
        if (fraction === 1) {
          expect(result.clear).toBe(true)
          if (content === 'long') expect(result.scroll).toBeGreaterThan(0)
        }
      }
    }
  )
})
