// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const b = productionBrowser('test/consumer/alert-control-browser.tsx')

type Box = { left: number; right: number; top: number; bottom: number }
type Case = { root: Box; icon: Box; text: Box; button: Box; paddingRight: number }

async function at(width: number) {
  const errorStart = b.session.runtimeErrors.length
  await b.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
  await b.session.navigate(b.origin)
  await waitForFixture(
    'Alert control fixture',
    () =>
      b.evaluate<boolean>(
        `Boolean(document.querySelector('[data-case="wrapped"] button') && document.fonts.status === 'loaded')`
      ),
    Boolean,
    () => b.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
    () => b.session.runtimeErrors.slice(errorStart)
  )
}

function measure(name: string) {
  return b.evaluate<Case>(`(() => {
    const box = (e) => { const r = e.getBoundingClientRect(); return { left: r.left, right: r.right, top: r.top, bottom: r.bottom } }
    const root = document.querySelector('[data-case="${name}"] [data-tone]')
    const text = root.querySelector('p:last-of-type')
    return {
      root: box(root),
      icon: box(root.firstElementChild),
      text: box(text),
      button: box(root.querySelector('button')),
      paddingRight: parseFloat(getComputedStyle(root).paddingRight)
    }
  })()`)
}

const middle = (box: Box) => (box.top + box.bottom) / 2

let caseErrorStart = 0
beforeEach(() => {
  caseErrorStart = b.session.runtimeErrors.length
})
afterEach(async () => {
  expect(b.session.runtimeErrors.slice(caseErrorStart)).toEqual([])
  await b.session.send('Emulation.clearDeviceMetricsOverride')
})

describe('when an Alert has a button at its end', () => {
  it.each([1440, 390])(
    'should keep the button at its end and centre the icon and the message against it at %ipx',
    async (width) => {
      await at(width)
      for (const name of ['one-line', 'wrapped']) {
        const { root, icon, text, button, paddingRight } = await measure(name)
        // At the end: the alert's padding is all that follows the button, and the message stops before it.
        expect(root.right - button.right, name).toBeCloseTo(paddingRight, 0)
        expect(text.right, name).toBeLessThanOrEqual(button.left)
        // Centred: the icon, the message and the button share one middle line.
        expect(Math.abs(middle(icon) - middle(button)), name).toBeLessThanOrEqual(1)
        expect(Math.abs(middle(text) - middle(button)), name).toBeLessThanOrEqual(1)
      }
    }
  )
})
