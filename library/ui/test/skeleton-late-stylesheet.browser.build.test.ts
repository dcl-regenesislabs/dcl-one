// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'

const browser = productionBrowser('test/consumer/skeleton-late-stylesheet.tsx')

type Box = { width: number; height: number; radius: string }

const measure = () =>
  browser.evaluate<Box>(`(() => {
    const el = document.querySelector('[data-testid=browse-count-skeleton]')
    const r = el.getBoundingClientRect()
    return { width: r.width, height: r.height, radius: getComputedStyle(el).borderTopLeftRadius }
  })()`)

describe('when a Skeleton is sized by its caller', () => {
  it('should keep the caller’s size when the Skeleton stylesheet loads after the caller’s', async () => {
    await browser.session.navigate(browser.origin)
    await waitForFixture(
      'results bar skeleton',
      () =>
        browser.evaluate("Boolean(document.querySelector('[data-testid=browse-count-skeleton]'))"),
      Boolean,
      () => browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
      () => browser.session.runtimeErrors
    )
    const sized: Box = { width: 72, height: 14, radius: '6px' }
    expect(await measure()).toEqual(sized)
    // A route's chunk can bring the Skeleton's stylesheet after the caller's: the same layer, the same specificity, so
    // until now the later one won and the count grew to the Skeleton's own 200 × 112. Append its rules again, last.
    const copied = await browser.evaluate<{ rules: number; defaults: boolean }>(`(() => {
      const el = document.querySelector('[data-testid=browse-count-skeleton]')
      // Skeleton puts its own classes first and the caller's className last, whatever the tone: copy only Skeleton's.
      const own = [...el.classList].slice(0, -1)
      const texts = []
      const mine = (rule) =>
        rule.selectorText
          ? own.some((c) => rule.selectorText.includes('.' + c))
          : Boolean(rule.cssRules) && [...rule.cssRules].some(mine)
      // Into the layers; any other block (the reduced-motion @media) is copied whole, its condition kept.
      const walk = (rules) => { for (const rule of rules) {
        if (rule instanceof CSSLayerBlockRule) walk(rule.cssRules)
        else if (mine(rule)) texts.push(rule.cssText)
      } }
      for (const sheet of document.styleSheets) walk(sheet.cssRules)
      const style = document.createElement('style')
      style.textContent = '@layer dcl.components {' + texts.join('\\n') + '}'
      document.head.appendChild(style)
      return { rules: texts.length, defaults: texts.some((text) => text.includes(':where(')) }
    })()`)
    // The copy holds Skeleton's zero-specificity defaults (its own size and radius), the rules that used to win.
    expect(copied.rules).toBeGreaterThan(0)
    expect(copied.defaults).toBe(true)
    expect(await measure()).toEqual(sized)
  })
})
