// @vitest-environment node
import { afterEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const b = productionBrowser('test/consumer/date-range-dropdown-browser.tsx')

async function open(width: number, align: string) {
  await resize(width)
  const errorStart = b.session.runtimeErrors.length
  await b.session.navigate(`${b.origin}?align=${align}`)
  await waitForFixture(
    'Date range dropdown',
    () => b.evaluate<boolean>('Boolean(document.querySelector("button[aria-expanded]"))'),
    Boolean,
    () => b.evaluate('new Promise(resolve => requestAnimationFrame(() => resolve(null)))'),
    () => b.session.runtimeErrors.slice(errorStart)
  )
  await b.evaluate('document.querySelector("button[aria-expanded]").focus()')
  await b.evaluate('document.querySelector("button[aria-expanded]").click()')
  return measure()
}

const frames = () =>
  b.evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))')

async function measure() {
  await frames()
  return b.evaluate<{
    left: number
    right: number
    viewport: number
    scroll: number
    focused: string | null
    calendar: boolean
  }>(`
    (() => {
      const trigger = document.querySelector('button[aria-expanded]')
      const dialog = document.getElementById(trigger.getAttribute('aria-controls'))
      if (!dialog) return { left: 0, right: 0, viewport: 0, scroll: 0, focused: null, calendar: false }
      const box = dialog.firstElementChild.getBoundingClientRect()
      return {
        left: box.left,
        right: box.right,
        viewport: document.documentElement.clientWidth,
        scroll: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        focused: dialog.contains(document.activeElement) ? document.activeElement.getAttribute('aria-label') ?? document.activeElement.textContent : null,
        calendar: Boolean(dialog.querySelector('[role="grid"]'))
      }
    })()
  `)
}

async function press(key: string, code: string, keyCode: number) {
  for (const type of ['keyDown', 'keyUp'])
    await b.session.send('Input.dispatchKeyEvent', {
      type,
      key,
      code,
      windowsVirtualKeyCode: keyCode,
      text: type === 'keyDown' && key === 'Enter' ? '\r' : undefined
    })
}

const resize = (width: number) =>
  b.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })

describe('when the date range dropdown opens', () => {
  afterEach(async () => {
    await b.session.send('Emulation.clearDeviceMetricsOverride')
  })

  it.each([
    [390, 'start'],
    [390, 'end'],
    [1440, 'start'],
    [1440, 'center'],
    [1440, 'end']
  ])(
    'should keep the picker 16px inside the viewport at %ipx with the trigger at the %s',
    async (width, align) => {
      const picker = await open(width, align)
      expect(picker.left).toBeGreaterThanOrEqual(16)
      expect(picker.right).toBeLessThanOrEqual(picker.viewport - 16)
      expect(picker.scroll).toBe(0)
    }
  )

  it.each([
    [390, 'Last 7 days'],
    [1440, 'Monday, October 26, 2026']
  ])('should move the focus into the picker at %ipx', async (width, focused) => {
    expect((await open(width, 'end')).focused).toBe(focused)
  })

  it.each([
    [600, 1000],
    [1000, 600]
  ])(
    'should keep the open picker 16px inside the viewport when the viewport goes from %ipx to %ipx',
    async (from, to) => {
      await open(from, 'end')
      await resize(to)
      const picker = await measure()
      expect(picker.viewport).toBe(to)
      // From 768px the calendar always shows; narrowed with the focus on a day, it stays with the focus.
      expect(picker.calendar).toBe(true)
      if (to < from) expect(picker.focused).toBe('Monday, October 26, 2026')
      expect(picker.left).toBeGreaterThanOrEqual(16)
      expect(picker.right).toBeLessThanOrEqual(picker.viewport - 16)
      expect(picker.scroll).toBe(0)
    }
  )

  it('should size the compact calendar actions as the mobile medium Button at 390px', async () => {
    await open(390, 'start')
    await b.evaluate(
      '[...document.querySelectorAll("button")].find(b => /custom/i.test(b.textContent)).click()'
    )
    await frames()
    const actions = await b.evaluate<{ width: number; height: number }[]>(
      '[...document.querySelectorAll("button")].filter(b => /^(Cancel|Apply)$/.test(b.textContent.trim())).map(b => { const r = b.getBoundingClientRect(); return { width: Math.round(r.width), height: Math.round(r.height) } })'
    )
    expect(actions).toEqual([
      { width: 157, height: 48 },
      { width: 157, height: 48 }
    ])
  })

  it('should open from the keyboard, move between days with the arrows and give the focus back on Escape', async () => {
    await open(1440, 'end')
    await press('Escape', 'Escape', 27)
    await frames()
    expect(await b.evaluate('document.activeElement.getAttribute("aria-expanded")')).toBe('false')
    await press('Enter', 'Enter', 13)
    expect((await measure()).focused).toBe('Monday, October 26, 2026')
    await press('ArrowLeft', 'ArrowLeft', 37)
    expect((await measure()).focused).toBe('Sunday, October 25, 2026')
    await press('Escape', 'Escape', 27)
    await frames()
    expect(await b.evaluate('document.activeElement.getAttribute("aria-expanded")')).toBe('false')
  })
})
