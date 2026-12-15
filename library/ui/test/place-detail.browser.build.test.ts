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

  it('should keep the cover and equal actions above the inset scroll area', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1920,
      height: 1080,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.navigate(browser.origin + '?long')
    await browser.session.send('Page.bringToFront')
    await expect
      .poll(() =>
        browser.evaluate(
          "Boolean(document.querySelector('dialog[open] [data-web] [data-scrolls]'))"
        )
      )
      .toBe(true)
    expect(
      await browser.evaluate(`(() => {
      const panel = document.querySelector('dialog [data-web]')
      const details = panel.querySelector('[role=region]')
      const cover = panel.querySelector('img')
      const buttons = [...panel.querySelectorAll('button[aria-pressed],button[aria-haspopup=menu]')]
      return [cover.offsetWidth, cover.offsetHeight, details.offsetLeft, details.offsetTop,
        details.offsetWidth, details.offsetHeight, getComputedStyle(details).backgroundColor,
        buttons.map(button => button.offsetWidth),panel.querySelector('[aria-label="Like rate"]').textContent]
    })()`)
    ).toEqual([458, 320, 40, 406, 1100, 400, 'rgba(0, 0, 0, 0.4)', [100, 100, 100, 100], '-%'])
  })

  it('should drag through the full details region to the last facts without moving Jump In', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.navigate(browser.origin + '?long')
    await browser.session.send('Page.bringToFront')
    await expect
      .poll(() => browser.evaluate("Boolean(document.querySelector('[data-web] [data-scrolls]'))"))
      .toBe(true)
    const start = await browser.evaluate<{
      x: number
      y: number
      bottom: number
      jump: number
      fullHeight: boolean
    }>(`(() => {
      const panel = document.querySelector('[data-web]')
      const track = panel.querySelector('[data-scrolls]').getBoundingClientRect()
      const body = panel.querySelector('[role=region]').getBoundingClientRect()
      return { x: track.left + track.width / 2, y: track.top + 4, bottom: track.bottom - 1,
        jump: panel.querySelector('a[href*="/play"]').getBoundingClientRect().top,
        fullHeight: track.top === body.top && track.bottom === body.bottom }
    })()`)
    expect(start.fullHeight).toBe(true)
    for (const type of ['mousePressed', 'mouseMoved', 'mouseReleased']) {
      await browser.session.send('Input.dispatchMouseEvent', {
        type,
        x: start.x,
        y: type === 'mousePressed' ? start.y : start.bottom,
        button: 'left',
        buttons: type === 'mouseReleased' ? 0 : 1,
        clickCount: 1
      })
    }
    await expect
      .poll(() =>
        browser.evaluate(`(() => {
      const panel = document.querySelector('[data-web]')
      const body = panel.querySelector('[role=region]')
      const bounds = body.getBoundingClientRect()
      const facts = [...body.querySelectorAll('h3')].filter(h => ['FAVORITES','UPDATED'].includes(h.textContent))
      return [body.scrollTop > 0 && body.scrollHeight - body.clientHeight - body.scrollTop < 2,
        facts.length === 2 && facts.every(h => h.parentElement.getBoundingClientRect().bottom <= bounds.bottom),
        panel.querySelector('a[href*="/play"]').getBoundingClientRect().top]
    })()`)
      )
      .toEqual([true, true, start.jump])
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
