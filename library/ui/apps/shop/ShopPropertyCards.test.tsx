import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { ShopLandCard } from './ShopPropertyCards'

const base = {
  name: 'Genesis Plaza corner',
  href: '/shop/token/0xland/1',
  linkLabel: 'Genesis Plaza corner, 10,20',
  network: 'ethereum' as const
}

describe('ShopLandCard', () => {
  describe('when the LAND is a parcel for sale', () => {
    it("should draw the design's land card: the pin flap, the network, the coordinates with a pin, the LAND chip and the MANA price", () => {
      render(<ShopLandCard {...base} location="10,20" kind="parcel" sale="500" />)
      const card = screen.getByTestId('land-card')
      expect(within(card).getByText('Ethereum')).toBeTruthy()
      const coords = within(card).getByText('10,20')
      expect(coords.querySelector('svg')).not.toBeNull()
      expect(within(card).getByTitle('LAND')).toBeTruthy()
      expect(card.querySelector('[class*="flap"] svg')).not.toBeNull()
      expect(within(card).getByText('500')).toBeTruthy()
      expect(card).toHaveTextContent('MANA')
    })
  })

  describe('when the LAND is an estate', () => {
    it('should give its size without the coordinates pin', () => {
      render(<ShopLandCard {...base} location="12 LAND" kind="estate" />)
      const size = within(screen.getByTestId('land-card')).getByText('12 LAND')
      expect(size.querySelector('svg')).toBeNull()
    })
  })

  describe('when the LAND is listed for rent, for sale or not', () => {
    it('should keep the rental label over the map, clear of the pin flap in the top left corner', () => {
      render(<ShopLandCard {...base} location="10,20" kind="parcel" sale="500" rent="5" />)
      expect(within(screen.getByTestId('land-card')).getByText('Listed for rent')).toBeTruthy()
      const css = readFileSync(join(__dirname, 'ShopPropertyCards.module.css'), 'utf8')
      const rental = /\.rental \{([^}]*)\}/.exec(css)?.[1] ?? ''
      expect(rental).toContain('bottom:')
      expect(rental).not.toMatch(/\btop:/)
    })
  })
})
