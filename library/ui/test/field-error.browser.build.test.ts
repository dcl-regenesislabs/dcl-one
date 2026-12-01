// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const b = productionBrowser('test/consumer/field-error-browser.tsx')

type Box = { x: number; y: number; width: number; height: number }
type ErrorLine = {
  row: Box
  icon: Box
  text: Box
  type: Record<'family' | 'size' | 'lineHeight' | 'weight' | 'letterSpacing' | 'color', string>
}

// The icon's size and the height of one message line on each surface.
const surfaces = { web: { icon: 16, line: 21 }, explorer: { icon: 15, line: 17 } }

async function at(width: number) {
  const errorStart = b.session.runtimeErrors.length
  await b.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 1000,
    deviceScaleFactor: 1,
    mobile: false
  })
  await b.session.navigate(b.origin)
  await waitForFixture(
    'FieldError fixture',
    () =>
      b.evaluate<boolean>(
        `Boolean(document.querySelector('[data-case="standalone-web"] svg') && document.fonts.status === 'loaded')`
      ),
    Boolean,
    () => b.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
    () => b.session.runtimeErrors.slice(errorStart)
  )
}

function errorLine(name: string) {
  return b.evaluate<ErrorLine>(`(() => {
    const box = (e) => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } }
    const icon = document.querySelector('[data-case="${name}"] svg')
    const text = icon.parentElement.lastElementChild
    const s = getComputedStyle(text)
    return {
      row: box(icon.parentElement),
      icon: box(icon),
      text: box(text),
      type: { family: s.fontFamily, size: s.fontSize, lineHeight: s.lineHeight, weight: s.fontWeight, letterSpacing: s.letterSpacing, color: s.color }
    }
  })()`)
}

let caseErrorStart = 0
beforeEach(() => {
  caseErrorStart = b.session.runtimeErrors.length
})
afterEach(async () => {
  expect(b.session.runtimeErrors.slice(caseErrorStart)).toEqual([])
  await b.session.send('Emulation.clearDeviceMetricsOverride')
})

describe('when a shared field error wraps onto a second line at 390px', () => {
  it.each([
    ['web-wrap', 'web'],
    ['explorer-wrap', 'explorer'],
    ['standalone-web', 'web'],
    ['standalone-explorer', 'explorer']
  ] as const)(
    'should keep the %s icon whole and in the middle of the first line',
    async (name, surface) => {
      const { icon, line } = surfaces[surface]
      await at(390)
      const error = await errorLine(name)
      expect(error.text.height).toBeGreaterThanOrEqual(2 * line - 1)
      expect(error.icon.width).toBe(icon)
      expect(error.icon.height).toBe(icon)
      expect(error.icon.y - error.text.y).toBe((line - icon) / 2)
      expect(error.text.x - (error.icon.x + icon)).toBe(4)
    }
  )
})

describe('when a shared field error fits on one line', () => {
  it.each([
    ['web-one', 'web'],
    ['explorer-one', 'explorer']
  ] as const)(
    'should keep the %s line one line high with the icon centred in it',
    async (name, surface) => {
      const { icon, line } = surfaces[surface]
      for (const width of [390, 1440]) {
        await at(width)
        const error = await errorLine(name)
        expect(error.row.height).toBe(line)
        expect(error.text.y).toBe(error.row.y)
        expect(error.icon.width).toBe(icon)
        expect(error.icon.y - error.row.y).toBe((line - icon) / 2)
        expect(error.text.x - (error.icon.x + icon)).toBe(4)
      }
    }
  )
})

describe('when a FieldError stands alone on a page with its own type', () => {
  it.each([
    ['standalone-web', 'web-wrap'],
    ['standalone-explorer', 'explorer-wrap']
  ])('should draw %s with the icon, type and colour of %s', async (alone, field) => {
    await at(390)
    const standalone = await errorLine(alone)
    const shared = await errorLine(field)
    expect(standalone.type).toEqual(shared.type)
    expect(standalone.icon.width).toBe(shared.icon.width)
    expect(standalone.icon.height).toBe(shared.icon.height)
    expect(standalone.icon.y - standalone.text.y).toBe(shared.icon.y - shared.text.y)
    expect(standalone.text.x - standalone.icon.x).toBe(shared.text.x - shared.icon.x)
  })

  it('should render nothing for a missing, empty or blank message', async () => {
    await at(390)
    expect(
      await b.evaluate<number>(
        `document.querySelector('[data-case="standalone-empty"]').childElementCount`
      )
    ).toBe(0)
  })
})
