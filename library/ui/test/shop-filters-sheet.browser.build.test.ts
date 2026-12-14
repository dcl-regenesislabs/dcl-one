// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/shop-filters-sheet-browser.tsx')

type Box = { x: number; y: number; width: number; height: number }
type Sheet = {
  background: string
  radius: string
  sheet: Box
  title: Box
  titleFont: string
  content: Box
  scroll: { height: number; client: number; top: number }
  action: Box
}

// A phone (390 by 844) without motion, so a turned chevron is measured at rest.
async function open() {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 390,
    height: 844,
    deviceScaleFactor: 1,
    mobile: true
  })
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
  await browser.session.navigate(browser.origin)
  await browser.evaluate(`(async()=>{
    for (let n = 0; n < 100 && !document.querySelector('dialog[open]'); n++) await new Promise((r) => setTimeout(r, 20))
    await document.fonts.ready
  })()`)
}

const sheet = () =>
  browser.evaluate<Sheet>(`(()=>{
    const d = document.querySelector('dialog[open]')
    const box = (e) => { const r = e.getBoundingClientRect(); return { x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width), height: Math.round(r.height) } }
    const title = [...d.querySelectorAll('*')].find((e) => e.childElementCount === 0 && e.textContent.trim() === 'Filters')
    const content = [...d.querySelectorAll('div')].find((e) => getComputedStyle(e).overflowY === 'auto')
    const action = [...d.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Show items')
    const cs = getComputedStyle(d)
    const tcs = getComputedStyle(title)
    return { background: cs.backgroundColor, radius: cs.borderTopLeftRadius + ' ' + cs.borderTopRightRadius, sheet: box(d), title: box(title),
      titleFont: tcs.fontSize + ' ' + tcs.fontWeight, content: box(content), scroll: { height: content.scrollHeight, client: content.clientHeight, top: content.scrollTop }, action: box(action) }
  })()`)

const chevron = (name: string) =>
  browser.evaluate<string>(`(()=>{
    const head = [...document.querySelectorAll('button[aria-expanded]')].find((b) => b.textContent.trim() === ${JSON.stringify(name)})
    const marks = head.querySelectorAll('svg, [class*="chev"]')
    return head.getAttribute('aria-expanded') + ' ' + getComputedStyle(marks[marks.length - 1]).transform
  })()`)

const up = 'matrix(-1, 0, 0, -1, 0, 0)'

describe('when the Shop filters open in the phone sheet', () => {
  it('should draw the brand surface with radius/lg on top', async () => {
    await open()
    const s = await sheet()
    expect([s.background, s.radius]).toEqual(['rgb(76, 20, 124)', '16px 16px'])
  })

  it('should put a heading/3 title on a 48px row and the filters 72px under the top, edge to edge', async () => {
    await open()
    const s = await sheet()
    expect([s.title.y - s.sheet.y, s.title.height, s.titleFont]).toEqual([16, 48, '22px 600'])
    expect([s.content.y - s.sheet.y, s.content.x, s.content.width]).toEqual([72, 0, 390])
  })

  it("should close with Figma's close: a 48px button 16px from the top and the edge, with the 36px thick cross", async () => {
    await open()
    const close = await browser.evaluate<{
      variant: string | null
      size: string | null
      button: number[]
      cross: number[]
    }>(`(()=>{
      const d = document.querySelector('dialog[open]')
      const button = [...d.querySelectorAll('button')].find((b) => b.getAttribute('aria-label') === 'Close')
      const s = d.getBoundingClientRect(), b = button.getBoundingClientRect(), r = button.querySelector('svg').getBoundingClientRect()
      return { variant: button.getAttribute('data-variant'), size: button.getAttribute('data-size'),
        button: [b.width, b.height, b.x - s.x, b.y - s.y], cross: [r.width, r.height, r.x + r.width / 2 - s.x, r.y + r.height / 2 - s.y] }
    })()`)
    // Figma's close instance: 48 by 48 at (326, 16) in the 390px sheet, general/close-thick 36 by 36 inside it.
    expect(close).toEqual({
      variant: 'thick',
      size: 'lg',
      button: [48, 48, 326, 16],
      cross: [36, 36, 350, 40]
    })
  })

  it('should keep a 52px action 16px over the bottom, with space/16 over it', async () => {
    await open()
    const s = await sheet()
    expect([s.action.height, s.sheet.y + s.sheet.height - (s.action.y + s.action.height)]).toEqual([
      52, 16
    ])
    expect(s.action.y - (s.content.y + s.content.height)).toBe(16)
  })

  it('should scroll the filters alone, leaving the title and the action in place', async () => {
    await open()
    const before = await sheet()
    expect(before.scroll.height).toBeGreaterThan(before.scroll.client)
    await browser.evaluate(
      `(()=>{ const c = [...document.querySelector('dialog[open]').querySelectorAll('div')].find((e) => getComputedStyle(e).overflowY === 'auto'); c.scrollTop = c.scrollHeight })()`
    )
    const after = await sheet()
    expect(after.scroll.top).toBeGreaterThan(0)
    expect([after.sheet, after.title, after.action]).toEqual([
      before.sheet,
      before.title,
      before.action
    ])
  })
})

describe('when a filter section is open', () => {
  it('should turn its chevron up, and keep a closed one down', async () => {
    await open()
    expect(await chevron('Price')).toBe(`true ${up}`)
    expect(await chevron('Rarity')).toBe('false none')
  })

  it('should turn a category group chevron up once the group opens', async () => {
    await open()
    expect(await chevron('Wearables')).toBe('false none')
    await browser.evaluate(
      `[...document.querySelectorAll('button[aria-expanded]')].find((b) => b.textContent.trim() === 'Wearables').click()`
    )
    expect(await chevron('Wearables')).toBe(`true ${up}`)
  })
})

describe('when the filter sections draw their titles', () => {
  it("should start every title, icon, field, slider handle, chip, ring and switch row on one line space/12 in, the labels after an icon on one line too, the slider's handles and ends on the fields' edges, and the chevron space/12 from the right", async () => {
    await open()
    // Rarity picks Epic and closes, so a closed section's summary shows too.
    await browser.evaluate(`(async()=>{
      const head = (name) => [...document.querySelectorAll('button[aria-expanded]')].find((b) => b.textContent.trim() === name)
      head('Rarity').click()
      await new Promise((r) => setTimeout(r, 50))
      ;[...document.querySelectorAll('label, button')].find((e) => e.textContent.trim() === 'Epic').click()
      await new Promise((r) => setTimeout(r, 50))
      head('Rarity').click()
      await new Promise((r) => setTimeout(r, 50))
    })()`)
    const edges = await browser.evaluate<{
      titles: Record<string, number>
      chevrons: number[]
      summary: { text: string; left: number }
      min: number
      field: number
      handles: number[]
      ends: number[]
      leading: Record<string, number>
      labels: Record<string, number>
    }>(`(()=>{
      const heads = [document.querySelector('[data-testid="shop-all"]'), ...document.querySelectorAll('section > button[aria-expanded]')]
      const left = (e) => Math.round(e.getBoundingClientRect().left)
      // Where an element's text starts, its padding past: the summary's box starts at the edge either way.
      const textLeft = (e) => { const w = document.createTreeWalker(e, NodeFilter.SHOW_TEXT, { acceptNode: (n) => (n.textContent.trim() ? 1 : 2) }); const r = document.createRange(); r.selectNodeContents(w.nextNode()); return Math.round(r.getBoundingClientRect().left) }
      const edge = left(heads[0].closest('section'))
      const chevron = (h) => { const s = h.querySelectorAll('svg'); return Math.round(h.getBoundingClientRect().right - s[s.length - 1].getBoundingClientRect().right) }
      const rarity = heads.find((h) => h.textContent.trim() === 'Rarity')
      const summary = rarity.parentElement.querySelector('p')
      const input = document.querySelector('input[aria-label="Minimum price in Credits"]')
      const label = input.labels[0]
      const field = [...input.closest('[data-surface]').children].find((c) => c !== label && c.contains(input))
      const right = (e) => Math.round(e.getBoundingClientRect().right)
      const edgeRight = right(heads[0].closest('section'))
      // The range inputs span the slider; each thumb is a 24px hit area round a visible 16px handle, 4px in.
      const slider = document.querySelector('input[type="range"]')
      const ends = slider.parentElement.nextElementSibling.children
      const row = (name) => [...document.querySelectorAll('[data-testid="category-filter"] button')].find((b) => b.textContent.trim() === name)
      const smart = document.querySelector('[data-testid="smart-toggle"]').closest('div')
      return {
        titles: Object.fromEntries(heads.map((h) => [h.textContent.trim(), left(h.querySelector('span')) - edge])),
        chevrons: [...new Set(heads.filter((h) => h.hasAttribute('aria-expanded')).map(chevron))],
        summary: { text: summary.textContent, left: textLeft(summary) - edge },
        min: left(label.firstElementChild ?? label) - edge,
        field: left(field) - edge,
        handles: [left(slider) + 4 - edge, edgeRight - (right(slider) - 4)],
        ends: [left(ends[0]) - edge, edgeRight - right(ends[1])],
        leading: {
          Wearables: left(row('Wearables').firstElementChild.firstElementChild) - edge,
          NAMEs: left(row('NAMEs').firstElementChild) - edge,
          Common: left(document.querySelector('[data-rarity="common"]')) - edge,
          All: left(document.querySelector('[role="radiogroup"] [class*="ring"]')) - edge,
          SMART: left(smart.firstElementChild) - edge
        },
        labels: Object.fromEntries(['Wearables', 'NAMEs', 'Head', 'Upper Body', 'Hair'].map((name) => [name, textLeft(row(name)) - edge]))
      }
    })()`)
    expect(edges).toEqual({
      titles: { 'Shop All': 12, Price: 12, Rarity: 12, Status: 12 },
      chevrons: [12],
      summary: { text: 'Epic', left: 12 },
      min: 12,
      field: 12,
      handles: [12, 12],
      ends: [12, 12],
      leading: { Wearables: 12, NAMEs: 12, Common: 12, All: 12, SMART: 12 },
      labels: { Wearables: 40, NAMEs: 40, Head: 56, 'Upper Body': 56, Hair: 72 }
    })
  })
})

describe("when a section's title is longer than the 291px filters column", () => {
  it('should keep its chevron 16 by 16', async () => {
    await open()
    const size = await browser.evaluate<string>(`(()=>{
      const head = [...document.querySelectorAll('button[aria-expanded]')].find((b) => b.textContent.trim() === 'Rarity')
      head.closest('section').style.width = '291px'
      head.querySelector('span').textContent = 'Seltenheitsstufenauswahlmöglichkeiten der Sammlerstücke und ihrer Varianten'
      const marks = head.querySelectorAll('svg')
      const r = marks[marks.length - 1].getBoundingClientRect()
      return r.width + 'x' + r.height
    })()`)
    expect(size).toBe('16x16')
  })
})

describe("when the host's own font differs", () => {
  it("should draw the titles, the switch rows and a closed section's summary in their text styles, not the host's, the summary in the sheet's on-brand secondary (text/secondary outside a sheet), and the rest in the library's Inter", async () => {
    await open()
    const fonts = await browser.evaluate<string[]>(`(async()=>{
      document.documentElement.style.setProperty('--shop-sans', 'monospace')
      const head = (name) => [...document.querySelectorAll('button[aria-expanded]')].find((b) => b.textContent.trim().startsWith(name))
      const input = document.querySelector('input[aria-label="Minimum price in Credits"]')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, '5')
      input.dispatchEvent(new Event('input', { bubbles: true }))
      head('Price').click()
      for (let n = 0; n < 50 && !head('Price').parentElement.querySelector('p'); n++) await new Promise((r) => setTimeout(r, 20))
      const font = (e) => { const cs = getComputedStyle(e); return [cs.fontFamily, cs.fontWeight, cs.fontSize, cs.lineHeight, cs.textTransform].join(' / ') }
      const row = document.querySelector('[role="switch"]').parentElement
      const panel = head('Rarity').closest('section').parentElement
      // The same section outside the sheet, as the desktop panel draws it on the page.
      const outside = document.body.appendChild(document.createElement('div'))
      outside.appendChild(head('Price').closest('section').cloneNode(true))
      const desktop = getComputedStyle(outside.querySelector('p')).color
      outside.remove()

      return [font(head('Rarity').querySelector('span')), font(row), font(head('Price').parentElement.querySelector('p')), getComputedStyle(head('Price').parentElement.querySelector('p')).color, 'desktop: ' + desktop, 'panel: ' + getComputedStyle(panel).fontFamily]
    })()`)
    expect(fonts).toEqual([
      'Inter, sans-serif / 600 / 14px / 21px / none',
      'Inter, sans-serif / 600 / 14px / 21px / none',
      'Inter, sans-serif / 400 / 12px / normal / capitalize',
      'rgb(207, 205, 212)',
      'desktop: rgb(160, 155, 168)',
      'panel: Inter, sans-serif'
    ])
  })
})

describe('when the price range shows its fields', () => {
  it("should label them with input-semi-transparent's title, body/sm in text/secondary 2px over the field", async () => {
    await open()
    const label = await browser.evaluate<{ font: string; color: string; gap: number }>(`(()=>{
      const input = document.querySelector('input[aria-label="Minimum price in Credits"]')
      const label = input.labels[0]
      const text = label.firstElementChild ?? label
      const cs = getComputedStyle(text)
      const frame = input.closest('[data-surface]').lastElementChild ?? input
      const field = [...input.closest('[data-surface]').children].find((c) => c !== label && c.contains(input))
      return { font: cs.fontSize + ' ' + cs.fontWeight, color: cs.color, gap: Math.round(field.getBoundingClientRect().top - label.getBoundingClientRect().bottom) }
    })()`)
    expect(label).toEqual({ font: '14px 400', color: 'rgb(160, 155, 168)', gap: 2 })
  })
})
