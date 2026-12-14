// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/number-steppers-browser.tsx')

// Chrome draws a number field's arrows for `appearance: auto` and none for `textfield`. It reports the field's own
// style for the ::-webkit-*-spin-button pseudo-elements, so the field's computed appearance is what tells them apart.
const appearance = (label: string) =>
  browser.evaluate<string>(`(async()=>{
    const selector = 'input[aria-label=' + ${JSON.stringify(JSON.stringify(label))} + ']'
    for (let n = 0; n < 100 && !document.querySelector(selector); n++) await new Promise((r) => setTimeout(r, 20))
    return getComputedStyle(document.querySelector(selector)).appearance
  })()`)

describe.each([
  ['InputWebCreatorTools', 'web'],
  ['InputExplorerNames', 'explorer']
] as const)('%s with a number', (_, surface) => {
  it('should keep the browser arrows when steppers is left out', async () => {
    await browser.session.navigate(browser.origin)
    expect(await appearance(`${surface} arrows`)).toBe('auto')
  })

  it('should draw the field without arrows when steppers is false', async () => {
    await browser.session.navigate(browser.origin)
    expect(await appearance(`${surface} no arrows`)).toBe('textfield')
  })
})
