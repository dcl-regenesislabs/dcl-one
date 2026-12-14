// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/events-upcoming-browser.tsx')

const tab = async (shift = false) => {
  for (const type of ['keyDown', 'keyUp'] as const)
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9,
      modifiers: shift ? 8 : 0
    })
}

const enter = async () => {
  for (const type of ['keyDown', 'keyUp'] as const)
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: 'Enter',
      code: 'Enter',
      windowsVirtualKeyCode: 13,
      text: type === 'keyDown' ? '\r' : undefined
    })
}

/** Waits until `ready` holds in the page, a smooth scroll included. */
const until = (ready: string) =>
  browser.evaluate(`(async () => {
    for (let n = 0; n < 250 && !(${ready}); n++) await new Promise((resolve) => setTimeout(resolve, 20))
    if (!(${ready})) throw new Error('the page never reached ' + ${JSON.stringify(ready)})
  })()`)

const onPage = (page: string) =>
  until(
    `document.querySelector('[aria-current="true"]')?.getAttribute('aria-label') === ${JSON.stringify(page)}`
  )

type Focus = { name: string | null; tag: string; whole: boolean; page: string | null }

/** The focused element's name, whether it shows whole inside the grid's clip, and the page marked current. */
const focus = () =>
  browser.evaluate<Focus>(`new Promise((resolve) => {
    // Measures once the rows stop scrolling: the rail scrolls a frame after the browser's focus scroll.
    const frame = () => new Promise((done) => requestAnimationFrame(done))
    const scrolls = () => [...document.querySelectorAll('ul, section div')].map((el) => el.scrollLeft).join()
    ;(async () => {
      let last = null
      for (let n = 0; n < 60; n++) {
        await frame()
        const now = scrolls()
        if (n >= 2 && now === last) break
        last = now
      }
    })().then(() => {
    const active = document.activeElement
    const box = active.getBoundingClientRect(), edge = document.querySelector('ul').getBoundingClientRect()
    resolve({
      name: active.getAttribute('aria-label') ?? active.textContent,
      tag: active.tagName,
      whole: box.left >= edge.left - 1 && box.right <= edge.right + 1,
      page: document.querySelector('[aria-current="true"]')?.getAttribute('aria-label') ?? null
    })
  })
  })`)

beforeEach(async () => {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 390,
    height: 844,
    deviceScaleFactor: 1,
    mobile: true
  })
  // Reduced motion makes the page's scroll jump, so the focus is measured where the scroll ends.
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
  await browser.session.navigate(browser.origin)
  await onPage('Page 1 of 3')
  await browser.evaluate(
    'document.fonts.ready.then(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))'
  )
}, 30_000)

describe('when the keyboard tabs through Upcoming on a phone, two cards a page', () => {
  it('should show each card whole, mark its page, and reach the dots after the last card', async () => {
    const seen: Focus[] = []
    for (let n = 0; n < 20; n++) {
      await tab()
      const at = await focus()
      seen.push(at)
      expect(
        at.whole,
        `step ${n}: ${at.tag} ${at.name} is cut by the grid, after ${seen
          .slice(0, -1)
          .map((step) => step.name)
          .join(' > ')}`
      ).toBe(true)
      if (at.name === 'Page 3 of 3') break
    }
    const page = (name: string) => seen.find((at) => at.name === name)?.page
    expect(page('Upcoming event 1')).toBe('Page 1 of 3')
    expect(page('Upcoming event 3')).toBe('Page 2 of 3')
    expect(page('Upcoming event 6')).toBe('Page 3 of 3')
    expect(seen.slice(-3).map((at) => at.name)).toEqual([
      'Page 1 of 3',
      'Page 2 of 3',
      'Page 3 of 3'
    ])
  }, 30_000)

  it('should bring the last page back whole when Shift+Tab leaves the dots for the last card', async () => {
    for (let n = 0; n < 20 && (await focus()).name !== 'Page 1 of 3'; n++) await tab()
    expect(await focus()).toMatchObject({ name: 'Page 1 of 3', page: 'Page 3 of 3' })
    await enter()
    await onPage('Page 1 of 3')
    expect(await focus()).toMatchObject({ name: 'Page 1 of 3', page: 'Page 1 of 3' })
    await tab(true)
    await onPage('Page 3 of 3')
    expect(await focus()).toMatchObject({
      name: 'Share: Upcoming event 6',
      whole: true,
      page: 'Page 3 of 3'
    })
    expect(browser.session.runtimeErrors).toEqual([])
  }, 30_000)
})
