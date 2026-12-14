// @vitest-environment node
import { expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/text-arrow-wrap.tsx')

it('wraps long labels and keeps either chevron and the focus outline visible in a narrow flex row', async () => {
  const { session, evaluate } = browser
  await session.navigate(browser.origin)
  await session.send('Page.bringToFront')
  await waitForFixture(
    'TextArrow',
    () => evaluate<boolean>("document.links.length === 3 && document.fonts.status === 'loaded'"),
    Boolean,
    () => evaluate('new Promise(resolve => requestAnimationFrame(() => resolve(null)))'),
    () => session.runtimeErrors
  )
  const links = await evaluate<
    { fits: boolean; wraps: boolean; offset: number }[]
  >(`Array.from(document.links, link => {
    link.focus()
    const row = link.parentElement.getBoundingClientRect()
    const label = link.querySelector('span')
    const icon = link.querySelector('svg').getBoundingClientRect()
    return {
      fits: link.scrollWidth <= link.clientWidth && link.parentElement.scrollWidth <= link.parentElement.clientWidth && icon.left >= row.left && icon.right <= row.right,
      wraps: label.getBoundingClientRect().height > 1.5 * parseFloat(getComputedStyle(label).lineHeight),
      offset: parseFloat(getComputedStyle(link).outlineOffset)
    }
  })`)
  expect(links).toHaveLength(3)
  for (const [index, link] of links.entries()) {
    expect(link.fits).toBe(true)
    expect(link.wraps).toBe(index < 2)
    expect(link.offset).toBeGreaterThanOrEqual(4)
  }
  expect(session.runtimeErrors).toEqual([])
})
