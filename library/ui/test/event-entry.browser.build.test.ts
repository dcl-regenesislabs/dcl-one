// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/event-entry-browser.tsx')

type Box = { x: number; y: number; width: number; height: number }
type Metrics = {
  root: Box & { radius: string; shadow: string; background: string }
  row: Box & { background: string }
  thumbnail: Box & { radius: string }
  unread: (Box & { radius: string }) | null
}

async function ready(width = 1440) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: width < 768
  })
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 })
  await browser.session.navigate(browser.origin)
  await browser.evaluate(`(async () => {
    for (let n = 0; n < 100 && !document.querySelector('#floating button'); n++)
      await new Promise((r) => setTimeout(r, 20))
    await document.fonts.ready
  })()`)
}

const metrics = (id: string) =>
  browser.evaluate<Metrics>(`(() => {
    const host = document.getElementById(${JSON.stringify(id)})
    const box = (el) => { const r = el.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } }
    const root = host.firstElementChild
    const row = root.querySelector('.row') ?? root.firstElementChild
    const thumbnail = root.querySelector('[aria-hidden="true"] > span')
    const unread = root.querySelector('[role="img"][aria-label="Unread"]')
    const style = getComputedStyle(root)
    return {
      root: { ...box(root), radius: style.borderRadius, shadow: style.boxShadow, background: style.backgroundColor },
      row: { ...box(row), background: getComputedStyle(row).backgroundColor },
      thumbnail: { ...box(thumbnail), radius: getComputedStyle(thumbnail).borderRadius },
      unread: unread ? { ...box(unread), radius: getComputedStyle(unread).borderRadius } : null
    }
  })()`)

const center = (b: Box) => ({ x: b.x + b.width / 2, y: b.y + b.height / 2 })

async function click(at: { x: number; y: number }) {
  for (const type of ['mousePressed', 'mouseReleased'] as const)
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      ...at,
      button: 'left',
      clickCount: 1
    })
}

async function key(key: string, code: string, text?: string) {
  await browser.session.send('Input.dispatchKeyEvent', {
    type: 'keyDown',
    key,
    code,
    ...(text ? { text } : {})
  })
  await browser.session.send('Input.dispatchKeyEvent', { type: 'keyUp', key, code })
}

const calls = () =>
  browser.evaluate<{ open: number; dismiss: number; link: number }>('({...window.eventEntryCalls})')

describe('when an event entry renders', () => {
  beforeEach(() => ready())

  it.each(['web-unread', 'explorer-read', 'floating'])(
    'should draw the %s row 94px tall with a 50px thumbnail of 12px corners',
    async (id) => {
      const m = await metrics(id)
      expect(m.row.height).toBe(94)
      expect([m.thumbnail.width, m.thumbnail.height, m.thumbnail.radius]).toEqual([50, 50, '12px'])
    }
  )

  it('should keep a row without a description 94px tall', async () => {
    expect((await metrics('explorer-short')).row.height).toBe(94)
  })

  it('should mark an unread row with an 8px dot and a read row with none', async () => {
    const unread = (await metrics('web-unread')).unread
    expect([unread?.width, unread?.height, unread?.radius]).toEqual([8, 8, '9999px'])
    expect((await metrics('explorer-read')).unread).toBeNull()
  })

  it('should float the toast 380px wide with 16px corners and its shadow', async () => {
    const m = await metrics('floating')
    expect([m.root.width, m.root.radius]).toEqual([380, '16px'])
    expect(m.root.shadow).toMatch(
      /^(rgba\(0, 0, 0, 0\.5\)|color\(srgb 0 0 0 \/ 0\.5\)) 0px 4px 16px 0px$/
    )
  })

  it('should keep the toast 16px from each edge of a 320px viewport', async () => {
    await ready(320)
    expect((await metrics('floating')).root.width).toBe(288)
  })

  it('should tint a row under the pointer', async () => {
    const before = await metrics('explorer-read')
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      ...center(before.row)
    })
    const after = await metrics('explorer-read')
    expect(after.row.background).not.toBe(before.row.background)
  })

  it('should open the toast from its title, thumbnail and time, and dismiss only from the close button', async () => {
    const points = await browser.evaluate<{ x: number; y: number }[]>(`(() => {
      const root = document.querySelector('#floating > div')
      return ['strong', '[aria-hidden="true"]', 'small'].map((s) => {
        const r = root.querySelector(s).getBoundingClientRect()
        return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
      })
    })()`)
    for (const at of points) await click(at)
    expect(await calls()).toMatchObject({ open: 3, dismiss: 0 })
    const close = await browser.evaluate<Box>(
      `(() => { const r = document.querySelector('#floating [aria-label="Dismiss notification"]').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } })()`
    )
    await click(center(close))
    expect(await calls()).toMatchObject({ open: 3, dismiss: 1 })
  })

  it('should follow the web row link from anywhere on the row', async () => {
    await click(center((await metrics('web-unread')).row))
    expect((await calls()).link).toBe(1)
  })

  it('should dismiss the toast from the keyboard', async () => {
    await browser.evaluate(
      `document.querySelector('#floating button').focus({ focusVisible: true })`
    )
    await key('Tab', 'Tab')
    expect(
      await browser.evaluate<string>('document.activeElement.getAttribute("aria-label")')
    ).toBe('Dismiss notification')
    await key('Enter', 'Enter', '\r')
    expect(await calls()).toMatchObject({ open: 0, dismiss: 1 })
  })
})
