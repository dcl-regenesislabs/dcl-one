// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/toggle-icon-text-button.tsx')

const outline = (pressed: boolean) =>
  browser.evaluate<{ focused: boolean; focusRing: boolean; selectionBorder: boolean }>(`(() => {
    const button = document.querySelector('button[aria-pressed="${pressed}"]')
    const style = getComputedStyle(button)
    const marker = getComputedStyle(button, '::after')
    return {
      selectionBorder: marker.content !== 'none' && marker.borderTopWidth === '2px' &&
        marker.top === '1px' && Number.parseFloat(marker.width) > 0 && Number.parseFloat(marker.height) > 0,
      focused: button.matches(':focus-visible'),
      focusRing: style.outlineStyle === 'solid' && style.outlineOffset === '2px' && style.outlineWidth === '2px'
    }
  })()`)

async function tab() {
  for (const type of ['keyDown', 'keyUp'] as const) {
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9
    })
  }
}

describe('when forced colors are active', () => {
  it('should show keyboard focus outside the selected and unselected buttons', async () => {
    const errorStart = browser.session.runtimeErrors.length
    await browser.session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'forced-colors', value: 'active' }]
    })
    try {
      await browser.session.send('Emulation.setFocusEmulationEnabled', { enabled: true })
      await browser.session.navigate(browser.origin)
      await browser.session.send('Page.bringToFront')
      await expect
        .poll(() => browser.evaluate('document.querySelectorAll("button[aria-pressed]").length'))
        .toBe(2)
      expect(await outline(true)).toEqual({
        focused: false,
        focusRing: false,
        selectionBorder: true
      })
      await tab()
      expect(await outline(true)).toEqual({ focused: true, focusRing: true, selectionBorder: true })
      await tab()
      expect(await outline(false)).toEqual({
        focused: true,
        focusRing: true,
        selectionBorder: false
      })
      expect(await outline(true)).toEqual({
        focused: false,
        focusRing: false,
        selectionBorder: true
      })
      expect(browser.session.runtimeErrors.slice(errorStart)).toEqual([])
    } finally {
      await Promise.all([
        browser.session.send('Emulation.setFocusEmulationEnabled', { enabled: false }),
        browser.session.send('Emulation.setEmulatedMedia', { features: [] })
      ])
    }
  })
})
