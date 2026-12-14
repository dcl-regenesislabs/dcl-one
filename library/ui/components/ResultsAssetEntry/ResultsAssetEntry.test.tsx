import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { ResultsAssetEntry } from './ResultsAssetEntry'

const strongTexts = (container: HTMLElement) =>
  [...container.querySelectorAll('strong')].map((node) => node.textContent)

describe('ResultsAssetEntry', () => {
  describe('when the host marks where the query matched', () => {
    it('should draw only the matched runs in the strong style', () => {
      const { container } = render(
        <ResultsAssetEntry
          name="Shark Backpack"
          match={[
            { text: 'Sha', match: true },
            { text: 'rk Backpack', match: false }
          ]}
        />
      )
      expect([strongTexts(container), container.textContent]).toEqual([['Sha'], 'Shark Backpack'])
    })

    it('should keep the whole name readable as one text', () => {
      render(<ResultsAssetEntry name="Shark Backpack" match={[{ text: 'Shark Backpack', match: true }]} />)
      expect(screen.getByTitle('Shark Backpack')).toHaveTextContent('Shark Backpack')
    })
  })

  describe('when there is no match', () => {
    it.each([undefined, []])('should emphasise nothing for %j', (match) => {
      const { container } = render(<ResultsAssetEntry name="Shark Backpack" match={match} />)
      expect(strongTexts(container)).toEqual([])
    })
  })

  describe('when the runs do not spell the name', () => {
    it('should draw the name plain instead of the stale runs', () => {
      const { container } = render(
        <ResultsAssetEntry name="Shark Suit" match={[{ text: 'Shark Backpack', match: true }]} />
      )
      expect([strongTexts(container), container.textContent]).toEqual([[], 'Shark Suit'])
    })
  })

  describe('when the runs are composed and the name decomposed', () => {
    it('should still draw the matched runs', () => {
      const name = 'Cafe\u0301 Shark'
      const { container } = render(
        <ResultsAssetEntry
          name={name}
          match={[
            { text: 'Caf\u00e9', match: true },
            { text: ' Shark', match: false }
          ]}
        />
      )
      expect(strongTexts(container)).toEqual(['Caf\u00e9'])
    })
  })

  describe('when the name carries markup', () => {
    it('should render it as text, never as HTML', () => {
      const name = '<img src=x onerror=alert(1)>'
      const { container } = render(<ResultsAssetEntry name={name} match={[{ text: name, match: true }]} />)
      expect(container.querySelector('img[src="x"]')).toBeNull()
      expect(container).toHaveTextContent(name)
    })
  })

  describe('when a creator is given', () => {
    it('should show the creator line', () => {
      render(<ResultsAssetEntry name="Shark Suit" creator="By Eyethentic" />)
      expect(screen.getByText('By Eyethentic')).toBeInTheDocument()
    })
  })

  describe('when the creator is missing or blank', () => {
    it.each([undefined, '', '  '])('should leave the line out for %j', (creator) => {
      const { container } = render(<ResultsAssetEntry name="Shark Suit" creator={creator} />)
      expect(container.querySelectorAll('[class*="creator"]')).toHaveLength(0)
    })
  })

  describe('when a rarity is given', () => {
    it('should mark the thumbnail with it, so the stylesheet draws that rarity\'s glow and shine', () => {
      const { container } = render(<ResultsAssetEntry name="Shark" rarity="epic" image="https://example.com/a.png" />)
      expect(container.querySelector('[data-rarity="epic"]')).not.toBeNull()
    })
  })

  describe('when no rarity is given', () => {
    it('should leave the thumbnail unmarked, on the gray glow', () => {
      const { container } = render(<ResultsAssetEntry name="Shark" />)
      expect(container.querySelector('[data-rarity]')).toBeNull()
    })
  })

  describe('when the image is missing', () => {
    it('should show the image icon instead of a broken image', () => {
      const { container } = render(<ResultsAssetEntry name="Shark" image={null} />)
      expect(container.querySelector('img')).toBeNull()
      expect(container.querySelector('svg')).not.toBeNull()
    })
  })

  describe('when the image is given', () => {
    it('should draw it as decoration, so the name is the accessible text', () => {
      const { container } = render(<ResultsAssetEntry name="Shark" image="https://example.com/a.png" />)
      expect(container.querySelector('img')).toHaveAttribute('alt', '')
    })
  })

  describe('when the image is drawn', () => {
    it('should show the whole item, not a crop', () => {
      const { container } = render(<ResultsAssetEntry name="Shark" image="https://example.com/a.png" />)
      expect(container.querySelector('[data-fit]')).toHaveAttribute('data-fit', 'contain')
    })
  })

  describe('when the product is not given', () => {
    it('should default to white', () => {
      const { container } = render(<ResultsAssetEntry name="Shark" />)
      expect(container.firstElementChild).toHaveAttribute('data-product', 'white')
    })
  })

  describe('when its stylesheet names a foundation token', () => {
    const css = readFileSync(join(process.cwd(), 'components/ResultsAssetEntry/ResultsAssetEntry.module.css'), 'utf8')
    const defined = new Set(
      readdirSync(join(process.cwd(), 'foundations'), { withFileTypes: true, recursive: true })
        .filter((entry) => entry.isFile() && entry.name.endsWith('.css'))
        .flatMap((entry) => [
          ...readFileSync(join(entry.parentPath, entry.name), 'utf8').matchAll(/(--dcl-[\w-]+)\s*:/g)
        ])
        .map((match) => match[1])
    )

    // Figma results-asset-entry state=hover: neutrals/pearl on the Explorer's light panel, bg/hover on the web's. The
    // option's state needs data-active present and not "false" (React writes data-active={false} as that string);
    // the pointer's needs a device that hovers, so a tap leaves no highlight behind.
    it.each([
      ['white', 'neutrals-pearl'],
      ['semiTransparent', 'bg-hover']
    ])('should draw the %s hover, %s, for an active option and a hovering pointer', (product, token) => {
      const media = css.indexOf('@media (hover: hover) {')
      expect(media).toBeGreaterThan(0)
      expect(css).toMatch(
        new RegExp(
          String.raw`:is\(\[data-active\]:not\(\[data-active='false'\]\), \[aria-selected='true'\]\) > \.root\[data-product='${product}'\]\s*\{\s*background: var\(--dcl-${token}\);`
        )
      )
      expect(css.slice(media)).toMatch(
        new RegExp(String.raw`\.root\[data-product='${product}'\]:hover\s*\{\s*background: var\(--dcl-${token}\);`)
      )
      expect(css.slice(0, media)).not.toMatch(/:hover/)
    })

    // Figma results-asset-entry text: the rest of the name, the matched runs and the creator, per product.
    it.each([
      ['white', '', 'neutrals-graffito'],
      ['white', ' .match', 'neutrals-shadow'],
      ['white', ' .creator', 'neutrals-cloudy-sky'],
      ['semiTransparent', '', 'text-secondary'],
      ['semiTransparent', ' .match', 'text-primary']
    ])("should colour the %s row's text%s in %s", (product, part, token) => {
      const rule = new RegExp(
        String.raw`\.root\[data-product='${product}'\]${part.replace('.', '\\.')}\s*\{\s*color: var\(--dcl-${token}\);`
      )
      expect(css).toMatch(rule)
    })

    it('should name only tokens the foundations define', () => {
      const used = [...css.matchAll(/var\((--dcl-[\w-]+)/g)].map((match) => match[1])
      expect(used.length).toBeGreaterThan(0)
      expect(used.filter((name) => !defined.has(name))).toEqual([])
    })
  })
})
