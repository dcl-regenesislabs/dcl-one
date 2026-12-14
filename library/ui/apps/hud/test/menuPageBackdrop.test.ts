// The menu pages that paint edge to edge sit in a see-through menu body and hold their own backdrop.
// The element that holds it is all that covers the world while the page is open, so it must be
// opaque from its first frame: a page that fades in as a whole shows the world on every tab switch.

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

const PAGES = ['communities/CommunitiesPage', 'events/EventsPage', 'gallery/GalleryPage', 'places/PlacesPage']

const read = (file: string): string => readFileSync(join(__dirname, '../features', file), 'utf8')

/** The declarations of every rule whose selector list names `.page` alone. */
function pageRules(css: string): string[] {
  return [...css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, selectors]) => selectors.split(',').some((selector) => selector.trim() === '.page'))
    .map(([, , declarations]) => declarations)
}

describe('the menu pages that hold their own backdrop', () => {
  it.each(PAGES)('%s mounts the backdrop in its page element, under a see-through menu body', (page) => {
    const source = read(`${page}.tsx`)
    expect(source).toContain('transparentBody')
    expect(source).toMatch(/<div className=\{[^>]*styles\.page[^>]*>\s*<MenuBackdrop \/>/)
  })

  it.each(PAGES)('%s never fades or animates that element', (page) => {
    const rules = pageRules(read(`${page}.module.css`))
    expect(rules.length).toBeGreaterThan(0)
    for (const declarations of rules) {
      expect(declarations).not.toMatch(/\banimation(?:-name)?\s*:(?!\s*none)/)
      expect(declarations).not.toMatch(/\bopacity\s*:/)
      expect(declarations).not.toMatch(/\btransition\s*:/)
    }
  })
})
