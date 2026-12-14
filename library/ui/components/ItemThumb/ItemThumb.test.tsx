import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { ItemThumb } from './ItemThumb'

describe('ItemThumb', () => {
  describe('when a rarity is given', () => {
    it("should mark the thumbnail with it, so the stylesheet draws that rarity's glow and shine", () => {
      const { container } = render(<ItemThumb rarity="epic" image="https://example.com/a.png" />)
      expect(container.firstElementChild).toHaveAttribute('data-rarity', 'epic')
      expect(container.querySelector('img')).toHaveAttribute('alt', '')
    })
  })

  describe('when no rarity is given', () => {
    it('should leave the thumbnail unmarked, on the gray glow', () => {
      const { container } = render(<ItemThumb image="https://example.com/a.png" />)
      expect(container.firstElementChild).not.toHaveAttribute('data-rarity')
    })
  })

  describe('when a size is given', () => {
    it('should size the thumbnail with it, and leave the 56px default to the stylesheet', () => {
      const { container, rerender } = render(<ItemThumb size={32} />)
      expect((container.firstElementChild as HTMLElement).style.getPropertyValue('--item-thumb-size')).toBe('32px')
      rerender(<ItemThumb />)
      expect((container.firstElementChild as HTMLElement).style.getPropertyValue('--item-thumb-size')).toBe('')
    })
  })

  describe('when it has a category icon', () => {
    it("should draw Figma item-card's flap with the glyph, hidden from assistive technology", () => {
      render(<ItemThumb image="/hat.png" rarity="epic" alt="Hat" categoryIcon={<svg data-testid="glyph" />} />)
      const flap = screen.getByTestId('item-thumb-flap')
      expect(flap).toHaveAttribute('aria-hidden', 'true')
      expect(flap).toContainElement(screen.getByTestId('glyph'))
      expect(screen.getByRole('img', { name: 'Hat' })).toBeInTheDocument()
    })

    it('should draw no flap without one', () => {
      render(<ItemThumb image="/hat.png" rarity="epic" />)
      expect(screen.queryByTestId('item-thumb-flap')).toBeNull()
    })
  })

  describe('when its stylesheet draws a rarity', () => {
    const css = readFileSync(join(process.cwd(), 'components/ItemThumb/ItemThumb.module.css'), 'utf8')

    // Figma item-card size=small: each rarity sets its own colour and Light; exotic glows with its Light twice.
    it.each(['common', 'uncommon', 'rare', 'epic', 'legendary', 'exotic', 'mythic', 'unique'])(
      'should give the %s thumbnail its rarity and Light',
      (rarity) => {
        expect(css).toMatch(
          new RegExp(
            String.raw`\.root\[data-rarity='${rarity}'\]\s*\{\s*--item-thumb-rarity: var\(--dcl-rarities-${rarity}\);\s*--item-thumb-light: var\(--dcl-rarities-${rarity}-light\);`
          )
        )
      }
    )

    it('should glow an exotic thumbnail with its Light from both corners', () => {
      expect(css).toMatch(/\.root\[data-rarity='exotic'\]\s*\{\s*--item-thumb-glow: var\(--item-thumb-light\);\s*\}/)
    })

    it('should be a block in any parent, so its glow paints under the whole image', () => {
      expect(css).toMatch(/\.root \{[^}]*\bdisplay: block;/)
    })

    it('should size the box from --item-thumb-size, 56px by default', () => {
      expect(css).toMatch(/inline-size: var\(--item-thumb-size, 56px\);\s*block-size: var\(--item-thumb-size, 56px\);/)
    })
  })
})
