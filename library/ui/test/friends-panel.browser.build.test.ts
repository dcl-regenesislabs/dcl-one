// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/friends-panel.tsx')
const TIMEOUT = 30_000

type Row = {
  /** Each revealed control's distance from the row's left edge and its width, in order. */
  controls: { label: string; left: number; width: number }[]
  /** The request date's distance from the row's right edge, or null when it is not shown. */
  dateInset: number | null
  rowWidth: number
}

async function open(tab: 'Friends' | 'Requests' | 'Blocked', pointer: 'mouse' | 'touch' = 'mouse') {
  // Touch emulation makes the page a touch screen, where (hover: none) matches.
  await browser.session.send('Emulation.setTouchEmulationEnabled', {
    enabled: pointer === 'touch',
    maxTouchPoints: 5
  })
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 1920,
    height: 1080,
    deviceScaleFactor: 1,
    mobile: false
  })
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1915, y: 5 })
  await browser.session.navigate(browser.origin, 10_000)
  await browser.evaluate(`(async () => {
    for (let i = 0; i < 120 && !document.querySelector('[role=tab]'); i++)
      await new Promise(resolve => requestAnimationFrame(resolve))
    await document.fonts.ready
    const tab = [...document.querySelectorAll('[role=tab]')]
      .find(node => node.textContent.toLowerCase().includes(${JSON.stringify(tab.toLowerCase())}))
    if (!tab) throw new Error('no ${tab} tab')
    tab.click()
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  })()`)
}

const ROW = `[...document.querySelectorAll('button[aria-label="Open menu"]')][INDEX].parentElement`

/** The row's controls by accessible name; a control the row does not show is left out. */
function measure(index: number, labels: readonly string[]) {
  return browser.evaluate<Row>(`(() => {
    const row = ${ROW.replace('INDEX', String(index))}
    const box = row.getBoundingClientRect()
    const shown = node => node.getBoundingClientRect().width > 0
    const name = node => node.getAttribute('aria-label') || node.textContent.trim()
    const controls = ${JSON.stringify(labels)}
      .map(label => [...row.querySelectorAll('button')].find(node => name(node) === label))
      .filter(node => node && shown(node))
      .map(node => {
        const r = node.getBoundingClientRect()
        return { label: name(node), left: r.left - box.left, width: r.width }
      })
      .sort((a, b) => a.left - b.left)
    const date = [...row.querySelectorAll('span')].find(node => /^[A-Z]{3} \\d{2}$/.test(node.textContent.trim()))
    const dateBox = date && shown(date) ? date.getBoundingClientRect() : null
    return { controls, dateInset: dateBox ? box.right - dateBox.right : null, rowWidth: box.width }
  })()`)
}

async function hover(index: number, labels: readonly string[]) {
  const [x, y] = await browser.evaluate<[number, number]>(`(() => {
    const r = ${ROW.replace('INDEX', String(index))}.getBoundingClientRect()
    return [r.left + r.width * 0.45, r.top + r.height / 2]
  })()`)
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
  await browser.evaluate('new Promise(r => setTimeout(() => requestAnimationFrame(r), 200))')
  return measure(index, labels)
}

const gaps = (row: Row) =>
  row.controls
    .slice(1)
    .map((control, i) => control.left - (row.controls[i]!.left + row.controls[i]!.width))
const endInset = (row: Row) => {
  const last = row.controls.at(-1)!
  return row.rowWidth - (last.left + last.width)
}

const FRIEND = ['Chat with PlayerName', "Jump to PlayerName's location", 'More options'] as const
const RECEIVED = ['Delete', 'Accept', 'More options'] as const
const BLOCKED = ['Unblock', 'More options'] as const

describe('when the HUD Friends panel reveals a row’s controls', () => {
  it(
    'should end a friend’s Chat, Jump and More options 13px from the row’s edge, 16px apart',
    async () => {
      await open('Friends')
      const row = await hover(0, FRIEND)
      expect(row.controls.map((control) => control.label)).toEqual(FRIEND)
      expect(gaps(row)).toEqual([16, 16])
      expect(endInset(row)).toBe(13)
    },
    TIMEOUT
  )

  it(
    'should end a received request’s Delete, Accept and More options 16px from the edge, 6px apart',
    async () => {
      await open('Requests')
      const row = await hover(0, RECEIVED)
      expect(row.controls.map((control) => control.label)).toEqual(RECEIVED)
      expect(gaps(row)).toEqual([6, 6])
      expect(endInset(row)).toBe(16)
    },
    TIMEOUT
  )

  it(
    'should end a blocked account’s Unblock and More options 16px from the edge, 8px apart',
    async () => {
      await open('Blocked')
      const row = await hover(0, BLOCKED)
      expect(row.controls.map((control) => control.label)).toEqual(BLOCKED)
      expect(gaps(row)).toEqual([8])
      expect(endInset(row)).toBe(16)
    },
    TIMEOUT
  )

  it(
    'should give a click on the row’s name, its padding or the gap before its controls to the row and a click on Chat to Chat',
    async () => {
      await open('Friends')
      await hover(0, FRIEND)
      const hits = await browser.evaluate<{
        body: string | null
        padding: string | null
        gap: string | null
        chat: string | null
      }>(`(() => {
        const row = ${ROW.replace('INDEX', '0')}
        const box = row.getBoundingClientRect()
        const chat = row.querySelector('button[aria-label="Chat with PlayerName"]').getBoundingClientRect()
        const jump = row.querySelector('button[aria-label="Jump to PlayerName\\'s location"]').getBoundingClientRect()
        const target = (x, y) => {
          const button = document.elementFromPoint(x, y)?.closest('button')
          return button ? button.getAttribute('aria-label') || button.textContent.trim() : null
        }
        return {
          body: target(box.left + box.width * 0.3, box.top + box.height / 2),
          // The row's inline padding, outside every button's own box.
          padding: target(box.left + 4, box.top + box.height / 2),
          // Between Chat and Jump, inside the controls' wrapper but outside every control.
          gap: target((chat.right + jump.left) / 2, chat.top + chat.height / 2),
          chat: target(chat.left + chat.width / 2, chat.top + chat.height / 2)
        }
      })()`)
      expect(hits.body).toMatch(/^PlayerName/)
      expect(hits.padding).toMatch(/^PlayerName/)
      expect(hits.gap).toMatch(/^PlayerName/)
      expect(hits.chat).toBe('Chat with PlayerName')
    },
    TIMEOUT
  )
})

describe('when the HUD Friends panel shows a request at rest', () => {
  it(
    'should end its date 4.5px from the row’s edge and hide it once the controls show',
    async () => {
      await open('Requests')
      expect((await measure(0, RECEIVED)).dateInset).toBe(4.5)
      expect((await hover(0, RECEIVED)).dateInset).toBeNull()
    },
    TIMEOUT
  )
})

describe('when the HUD Friends panel shows a request on a touch screen', () => {
  it(
    'should show its date and its Delete, Accept and More options together',
    async () => {
      await open('Requests', 'touch')
      const row = await measure(0, RECEIVED)
      expect(row.dateInset).not.toBeNull()
      expect(row.controls.map((control) => control.label)).toEqual(RECEIVED)
    },
    TIMEOUT
  )
})
