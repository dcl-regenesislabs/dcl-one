// @vitest-environment node
import { afterEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const b = productionBrowser('test/consumer/stepper-date-trigger.tsx')

async function ready(width: number) {
  await b.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
  const errorStart = b.session.runtimeErrors.length
  await b.session.navigate(b.origin)
  await waitForFixture(
    'Stepper and Date range trigger',
    () =>
      b.evaluate<boolean>(
        'Boolean(document.querySelector("ol") && document.querySelector("button[aria-expanded]"))'
      ),
    Boolean,
    () => b.evaluate('new Promise(resolve => requestAnimationFrame(() => resolve(null)))'),
    () => b.session.runtimeErrors.slice(errorStart)
  )
}

describe('when the shared Stepper and date trigger are rendered in a start-aligned grid', () => {
  afterEach(async () => {
    await b.session.send('Emulation.clearDeviceMetricsOverride')
  })

  it.each([390, 1440])(
    'should keep four indicators separated with visible connectors at %ipx',
    async (width) => {
      await ready(width)
      const steps = await b.evaluate<
        Array<{ left: number; right: number; connector: number | null }>
      >(`
      Array.from(document.querySelectorAll('ol[aria-label="Step 2 of 4"] > li'), step => {
        const dot = step.firstElementChild.getBoundingClientRect()
        const line = step.querySelector(':scope > [aria-hidden="true"]')
        return { left: dot.left, right: dot.right, connector: line?.getBoundingClientRect().width ?? null }
      })
    `)
      expect(steps).toHaveLength(4)
      for (const [index, next] of steps.slice(1).entries()) {
        const step = steps[index]
        expect(step).toBeDefined()
        expect(step?.right).toBeLessThan(next.left)
        expect(step?.connector).toBeGreaterThanOrEqual(12)
      }
    }
  )

  it('should show every label in the 464px box of the creators publishing dialog, and the summary only under 400px', async () => {
    await ready(1440)
    const read = (id: string) =>
      b.evaluate<{ labels: number[]; overlap: boolean; summary: boolean }>(`
      (() => {
        const list = document.querySelector('[data-testid="${id}"]')
        const labels = [...list.querySelectorAll('li > span:not([data-state])')].filter((el) => !el.hasAttribute('aria-hidden'))
        const boxes = [...list.querySelectorAll('li')].map((li) => li.getBoundingClientRect())
        const summary = list.nextElementSibling
        return {
          labels: labels.map((el) => el.getBoundingClientRect().width),
          overlap: boxes.some((box, i) => i > 0 && box.left < boxes[i - 1].right),
          summary: Boolean(summary) && getComputedStyle(summary).display !== 'none'
        }
      })()
    `)
    const wide = await read('stepper-464')
    expect(wide.labels).toHaveLength(3)
    for (const width of wide.labels) expect(width).toBeGreaterThan(20)
    expect(wide.overlap).toBe(false)
    expect(wide.summary).toBe(false)
    const narrow = await read('stepper-398')
    for (const width of narrow.labels) expect(width).toBeLessThanOrEqual(1)
    expect(narrow.summary).toBe(true)
  })

  it.each([390, 1440])(
    'should keep the calendar and chevron at symmetric edges of the date trigger at %ipx',
    async (width) => {
      await ready(width)
      const insets = await b.evaluate<{ left: number; right: number }>(`
      (() => {
        const trigger = document.querySelector('button[aria-expanded]')
        const button = trigger.getBoundingClientRect()
        const [calendar, chevron] = trigger.querySelectorAll('svg')
        return { left: calendar.getBoundingClientRect().left - button.left, right: button.right - chevron.getBoundingClientRect().right }
      })()
    `)
      expect(insets.left).toBe(25)
      expect(insets.right).toBe(insets.left)
    }
  )
})
