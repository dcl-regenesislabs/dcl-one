// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'
import type { BadgeOffset } from './consumer/credits-card-browser'

const browser = productionBrowser('test/consumer/credits-card-browser.tsx')

let errorStart = 0
const errors = () => browser.session.runtimeErrors.slice(errorStart)
const nextFrame = () =>
  browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))')
const offset = (id: string) =>
  browser.evaluate<BadgeOffset>(`window.creditsCardProbe.badgeOffset(${JSON.stringify(id)})`)
const place = ({ top, left, right }: BadgeOffset) => ({ top, left, right })

beforeEach(async () => {
  errorStart = browser.session.runtimeErrors.length
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 })
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'CreditsCard fixture',
    () =>
      browser.evaluate<boolean>(
        `Boolean(document.getElementById('mobile-selected')&&document.fonts.status==='loaded')`
      ),
    Boolean,
    nextFrame,
    errors
  )
})
afterEach(() => {
  expect(errors()).toEqual([])
})

describe('CreditsCard recommended tag', () => {
  it('stays in the same place on a desktop card whether default, hovered or selected', async () => {
    const rest = await offset('desktop-default')
    const selected = await offset('desktop-selected')
    expect([rest.border, selected.border]).toEqual(['1px', '4px'])
    expect(place(selected)).toEqual(place(rest))
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x: rest.cardX,
      y: rest.cardY - 60
    })
    await nextFrame()
    const hovered = await offset('desktop-default')
    expect(hovered.hovered).toBe(true)
    expect(place(hovered)).toEqual(place(rest))
  })

  it('stays in the same place on a mobile card whether default or selected', async () => {
    expect(place(await offset('mobile-selected'))).toEqual(place(await offset('mobile-default')))
  })

  it('stays in the same place on a responsive card below the breakpoint', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    })
    await nextFrame()
    try {
      expect(place(await offset('responsive-selected'))).toEqual(
        place(await offset('responsive-default'))
      )
    } finally {
      await browser.session.send('Emulation.clearDeviceMetricsOverride')
    }
  })
})
