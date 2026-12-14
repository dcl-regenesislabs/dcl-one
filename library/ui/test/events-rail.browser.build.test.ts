// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/events-rail-browser.tsx')

type Arrow = 'Show previous live events' | 'Show next live events'

/** Whether the pointer at the centre of the arrow hits the arrow itself, and where that centre is. */
const arrow = (name: Arrow) =>
  browser.evaluate<{ x: number; y: number; hitsArrow: boolean }>(`(async()=>{
    let button
    for (let n = 0; n < 100 && !(button = document.querySelector('button[aria-label="${name}"]')); n++)
      await new Promise((r) => setTimeout(r, 20))
    const r = button.getBoundingClientRect()
    const x = r.x + r.width / 2, y = r.y + r.height / 2
    return { x, y, hitsArrow: button.contains(document.elementFromPoint(x, y)) }
  })()`)

const currentPage = () =>
  browser.evaluate<
    string | null
  >(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() =>
    resolve(document.querySelector('[aria-current="true"]')?.getAttribute('aria-label') ?? null))))`)

const click = async ({ x, y }: { x: number; y: number }) => {
  for (const type of ['mousePressed', 'mouseReleased'] as const)
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'left',
      clickCount: 1
    })
}

beforeEach(async () => {
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
  await browser.session.navigate(browser.origin)
})

describe('when the Live Now rail overlays its arrows on the cards', () => {
  it('should let the pointer press the next and then the previous arrow above the cards', async () => {
    await expect.poll(currentPage, { timeout: 5_000 }).toBe('Page 1 of 2')
    const next = await arrow('Show next live events')
    expect(next.hitsArrow).toBe(true)
    await click(next)
    await expect.poll(currentPage, { timeout: 5_000 }).toBe('Page 2 of 2')
    const previous = await arrow('Show previous live events')
    expect(previous.hitsArrow).toBe(true)
    await click(previous)
    await expect.poll(currentPage, { timeout: 5_000 }).toBe('Page 1 of 2')
  }, 30_000)
})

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

type Focus = {
  name: string | null
  whole: boolean
  page: string | null
  previous: boolean
  next: boolean
  bothDrawn: boolean
}

/** The focused element's name, whether it shows whole inside the rail's clip, and the page and arrows shown. */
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
    const clip = [...document.querySelectorAll('section div')].find((el) => getComputedStyle(el).overflowX === 'auto')
    const box = active.getBoundingClientRect(), edge = clip.getBoundingClientRect()
    const usable = (name) => { const b = document.querySelector('button[aria-label="' + name + '"]'); return b != null && !b.hidden && !b.disabled }
    const drawn = (name) => { const b = document.querySelector('button[aria-label="' + name + '"]'); return b != null && !b.hidden && b.getBoundingClientRect().width > 0 }
    resolve({
      name: active.getAttribute('aria-label') ?? active.textContent,
      whole: box.left >= edge.left - 1 && box.right <= edge.right + 1,
      page: document.querySelector('[aria-current="true"]')?.getAttribute('aria-label') ?? null,
      previous: usable('Show previous live events'),
      next: usable('Show next live events'),
      bothDrawn: drawn('Show previous live events') && drawn('Show next live events')
    })
  })
  })`)

describe('when the keyboard tabs through the Live Now rail', () => {
  beforeEach(() => expect.poll(currentPage, { timeout: 5_000 }).toBe('Page 1 of 2'))

  it('should reach every card whole, turn the page with the focus, and then reach the arrow and the dots', async () => {
    const seen: string[] = []
    for (let n = 0; n < 40; n++) {
      await tab()
      const at = await focus()
      seen.push(at.name ?? '')
      expect(at.whole, `${at.name} is cut by the rail`).toBe(true)
      // A card of the second page brings in that whole page: the previous arrow shows, as cards are behind it.
      if (at.name === 'Live event 5')
        expect(at).toMatchObject({
          page: 'Page 2 of 2',
          previous: true,
          next: false,
          bothDrawn: true
        })
      if (at.name === 'Page 2 of 2') break
    }
    for (let card = 1; card <= 8; card++) expect(seen).toContain(`Live event ${card}`)
    expect(seen.slice(-3)).toEqual(['Show previous live events', 'Page 1 of 2', 'Page 2 of 2'])
  }, 30_000)

  it('should keep the focus on a whole card when Shift+Tab goes back from the previous arrow to the first page', async () => {
    for (let n = 0; n < 40 && (await focus()).name !== 'Show previous live events'; n++) await tab()
    expect((await focus()).name).toBe('Show previous live events')
    await browser.evaluate(`document.activeElement.click()`)
    await expect.poll(currentPage, { timeout: 5_000 }).toBe('Page 1 of 2')
    // The focus moved to the next arrow; the previous one stays in view, disabled at the start.
    expect(await focus()).toMatchObject({
      name: 'Show next live events',
      previous: false,
      bothDrawn: true
    })
    await tab(true)
    const back = await focus()
    expect(back.whole).toBe(true)
    expect(back.name).toBe('Share: Live event 8')
    expect(back.page).toBe('Page 2 of 2')
    expect(browser.session.runtimeErrors).toEqual([])
  }, 30_000)
})

describe.each([390, 1440])('when Live Now initially loads at %i pixels', (width) => {
  it.each([false, true])('keeps Upcoming in place when fallback is %s', async (fallback) => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width,
      height: 900,
      deviceScaleFactor: 1,
      mobile: width < 768
    })
    await browser.session.navigate(
      new URL(fallback ? '?loading&fallback' : '?loading', browser.origin).href
    )
    await expect
      .poll(() =>
        browser.evaluate<boolean>(`!!document.querySelector('section[aria-busy="true"]')`)
      )
      .toBe(true)
    const initial = await browser.evaluate<number>(`(async () => {
      await document.fonts.ready
      return document.getElementById('upcoming').getBoundingClientRect().top
    })()`)
    const result = await browser.evaluate<{ y: number; count: number }>(`(async () => {
      document.querySelector('main > button').click()
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      return { y: document.getElementById('upcoming').getBoundingClientRect().top, count: document.querySelectorAll('article').length }
    })()`)
    expect(result.count).toBe(fallback ? 1 : 8)
    expect(Math.abs(result.y - initial)).toBeLessThan(1)
  })
})

describe('when the keyboard tabs into the second page with normal motion', () => {
  it('should finish the smooth scroll with the focused card whole', async () => {
    await browser.session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
    })
    await browser.session.navigate(browser.origin)
    await expect.poll(currentPage, { timeout: 5_000 }).toBe('Page 1 of 2')
    for (let n = 0; n < 40 && (await focus()).name !== 'Live event 5'; n++) await tab()
    // Waits until the row stops moving, so a smooth scroll the browser cut short shows as a cut card.
    const settled = await browser.evaluate<boolean>(`(async () => {
      const clip = [...document.querySelectorAll('section div')].find((el) => getComputedStyle(el).overflowX === 'auto')
      let last = -1
      for (let n = 0; n < 100; n++) {
        await new Promise((resolve) => setTimeout(resolve, 50))
        if (clip.scrollLeft === last) return true
        last = clip.scrollLeft
      }
      return false
    })()`)
    expect(settled).toBe(true)
    expect(await focus()).toMatchObject({ name: 'Live event 5', whole: true, page: 'Page 2 of 2' })
  }, 30_000)
})
