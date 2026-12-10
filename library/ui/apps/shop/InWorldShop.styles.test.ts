import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
const css = readFileSync(join(process.cwd(), 'apps/shop/InWorldShop.module.css'), 'utf8')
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
