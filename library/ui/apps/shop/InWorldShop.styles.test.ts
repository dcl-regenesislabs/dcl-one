import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
const css = readFileSync(join(process.cwd(), 'apps/shop/InWorldShop.module.css'), 'utf8')
const panelCss = readFileSync(join(process.cwd(), 'apps/shop/ui/ShopItemPanel.module.css'), 'utf8')
/** The declarations of the rule whose selector list is exactly `selector`, which starts a line. */
const blockOf = (source: string, selector: string): string => {
  const match = new RegExp(`\\n${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{`).exec(source)
  if (!match) throw new Error(`no rule ${selector}`)
  const start = match.index + 1
  return source.slice(start, source.indexOf('}', start))
}
const images = (block: string): string[] => block.match(/url\([^)]*\)/g) ?? []

describe("the in-world Shop's holiday stage", () => {
  it("gives every one of the backdrop's layers the night stage, so a canvas taller than the design's keeps it to the bottom", () => {
    const own = images(blockOf(css, '.backdrop'))
    const night = images(blockOf(css, ".page[data-theme='holidays'] .backdrop"))
    expect(own.length).toBeGreaterThan(1)
    expect(night).toEqual(own.map(() => "url('./assets/stage-holidays.jpg')"))
  })
})

describe("the in-world Shop's avatar stage", () => {
  it("keeps the stage's floor on the canvas's foot, whatever its height, with the avatar's window standing on it", () => {
    // the image the engine draws behind the avatar, on the backdrop's foot at the design's size
    for (const [rule, image] of [['.backdrop', 'stage.jpg'], ['.landBackdrop', 'land-stage.jpg']]) {
      expect(blockOf(css, rule)).toContain(`url('./assets/${image}') 0 100% / 1920px 1080px no-repeat,`)
    }
    // the window's hole and the avatar in it: 573×942, on the foot too
    expect(blockOf(css, '.cutout')).toContain('linear-gradient(var(--black), var(--black)) 0 100% / 573px 942px no-repeat')
    const preview = blockOf(css, '.preview')
    expect(preview).toContain('bottom: 0;')
    expect(preview).not.toMatch(/\btop:/)
    expect(preview).toContain('height: 942px;')
  })

  it("stretches an item's panel over the whole row, 20px short of its foot, with no height of its own", () => {
    const panel = blockOf(panelCss, '.panel')
    expect(panel).toContain('align-self: stretch;')
    expect(panel).toContain('margin-bottom: 20px;')
    expect(panel).not.toMatch(/(?:^|\s)(?:max-)?height:/)
    expect(blockOf(css, '.withPanel > aside')).not.toMatch(/margin-top|max-height/)
  })
})
