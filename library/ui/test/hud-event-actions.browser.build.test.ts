// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/event-actions.tsx')

type Button = { label: string; height: number; width: number; glyph: number }
type Row = { row: number; buttons: Button[] }
type Rows = Record<'card' | 'detail' | 'live' | 'small' | 'lobby', Row>

async function rows() {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 1440,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
  const errorStart = browser.session.runtimeErrors.length
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'HUD event actions fixture',
    () =>
      browser.evaluate<boolean>(
        `Boolean(document.querySelector('[data-row="small"] button')?.offsetHeight)`
      ),
    Boolean,
    () => browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
    () => browser.session.runtimeErrors.slice(errorStart)
  )
  return browser.evaluate<Rows>(
    `(() => {
      const button = b => ({ label: b.getAttribute('aria-label') ?? b.textContent.trim(), height: b.offsetHeight, width: b.offsetWidth, glyph: b.firstElementChild?.getBoundingClientRect().width ?? 0 })
      const rows = Object.fromEntries(Array.from(document.querySelectorAll('[data-row]'), el => {
        const row = el.firstElementChild
        return [el.dataset.row, { row: row.offsetHeight, buttons: Array.from(row.querySelectorAll(':scope > button'), button) }]
      }))
      const lobby = Array.from(document.querySelectorAll('[data-lobby] button[aria-pressed], [data-lobby] button[aria-label="Add to calendar"], [data-lobby] button[aria-label="Share"]'))
      rows.lobby = { row: 0, buttons: lobby.map(button) }
      return rows
    })()`
  )
}

describe('when the Explorer HUD draws an event action row', () => {
  it('should give a large row the toggle buttons lg height, with the labelled buttons stretched to it', async () => {
    const measured = await rows()
    for (const name of ['card', 'detail', 'live'] as const) {
      const { row, buttons } = measured[name]
      expect(row, name).toBe(48)
      expect(buttons.length, name).toBeGreaterThanOrEqual(2)
      expect(
        buttons.map((button) => button.height),
        name
      ).toEqual(buttons.map(() => 48))
    }
    expect(
      measured.card.buttons
        .filter((button) => /Add to calendar|Share/.test(button.label))
        .map((b) => b.width)
    ).toEqual([48, 48])
  })

  it("should keep a small row of icon toggles at their sm square, with the event card's 24px glyph", async () => {
    const { buttons } = (await rows()).small
    expect(
      buttons.map((button) => [button.label, button.width, button.height, button.glyph])
    ).toEqual([
      ['Remind me', 32, 32, 24],
      ['Add to calendar', 32, 32, 24],
      ['Share', 32, 32, 24]
    ])
  })

  it("should draw the Lobby's upcoming event actions as 32px squares with a 24px glyph", async () => {
    const { buttons } = (await rows()).lobby
    expect(
      buttons.map((button) => [button.label, button.width, button.height, button.glyph])
    ).toEqual([
      ['Interested', 32, 32, 24],
      ['Add to calendar', 32, 32, 24],
      ['Share', 32, 32, 24]
    ])
  })
})
