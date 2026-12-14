// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/segmented-switch-browser.tsx')

async function open(width: number) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: width < 768
  })
  await browser.session.navigate(browser.origin)
}

// [switch width, switch height, each option's width, the icon's left inset in the first option]
const measure = (id: string) =>
  browser.evaluate<number[]>(`(async()=>{
    for (let n = 0; n < 100 && !document.querySelector('#${id} [role="radiogroup"]'); n++) await new Promise((r) => setTimeout(r, 20))
    await document.fonts.ready
    const group = document.querySelector('#${id} [role="radiogroup"]').getBoundingClientRect()
    const options = Array.from(document.querySelectorAll('#${id} [role="radio"]')).map((o) => o.getBoundingClientRect())
    const icon = document.querySelector('#${id} [role="radio"] svg').getBoundingClientRect()
    return [group.width, group.height, ...options.map((o) => o.width), icon.x - options[0].x]
  })()`)

describe('when an icon-only SegmentedSwitchIcon renders on desktop', () => {
  it.each([
    ['icon-lg', [108, 48, 48, 48, 12]],
    ['icon-md', [108, 40, 48, 48, 14]],
    ['icon-sm', [108, 32, 48, 48, 16]],
    ['icon-xs', [88, 24, 41, 41, 14.5]],
    ['icon-xxs', [72, 20, 33, 33, 11.5]]
  ])(
    'should draw %s at Figma width with two options filling it and the icon centred',
    async (id, expected) => {
      await open(1440)
      expect(await measure(id)).toEqual(expected)
    }
  )
})

describe('when an icon-only SegmentedSwitchIcon renders below 768px', () => {
  it.each([
    ['icon-lg', [108, 52, 48, 48, 12]],
    ['icon-md', [108, 48, 48, 48, 14]],
    ['icon-sm', [108, 44, 48, 48, 16]]
  ])('should keep %s at 108px wide on its taller mobile height', async (id, expected) => {
    await open(390)
    expect(await measure(id)).toEqual(expected)
  })
})

describe('when a SegmentedSwitchIcon shows its labels', () => {
  it('should hug its labels, wider than the icon-only switch', async () => {
    await open(1440)
    const [width] = await measure('both-md')
    expect(width).toBeGreaterThan(108)
  })
})
