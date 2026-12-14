import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { ShopLandFilters, type ShopLandFilterValues } from './ShopLandFilters'

const filters: ShopLandFilterValues = {
  status: 'all',
  category: 'land',
  minPrice: '',
  maxPrice: '',
  minEstateSize: '',
  maxEstateSize: '',
  adjacentToRoad: false,
  minDistanceToPlaza: '1',
  maxDistanceToPlaza: '10',
  rentalDays: []
}

describe('ShopLandFilters', () => {
  describe('when the price, the estate size and the plaza distance are shown', () => {
    // The components project does not process CSS: a module answers any key with its own name. This pins which
    // classes the parts carry; the check below pins that their stylesheets define them.
    it('should draw them with the shared price range and estate size classes', () => {
      render(<ShopLandFilters filters={filters} onChange={() => undefined} rentalPeriods={[]} />)
      for (const name of ['Min price in MANA', 'Max price in MANA']) {
        const field = screen.getByRole('textbox', { name })
        expect(field.closest('.field')).not.toBeNull()
        expect(field.closest('.inputs')).not.toBeNull()
      }
      for (const name of ['Min estate size in parcels', 'Max estate size in parcels']) {
        expect(screen.getByRole('textbox', { name }).closest('.size')).not.toBeNull()
      }
      expect(screen.getByRole('slider', { name: 'Minimum price' }).closest('.slider')).not.toHaveAttribute('data-alone')
      expect(screen.getByRole('slider', { name: 'Minimum distance from a plaza' }).closest('.slider')).toHaveAttribute(
        'data-alone'
      )
    })
  })
})

describe('the stylesheets of the LAND filters and the price range', () => {
  // A key a module does not define is still a string in tests, so a class removed from a stylesheet (as the price
  // field's five were once) only shows as an element with no style. Every key these components read must be defined.
  const used = (source: string, binding: string) =>
    new Set([...source.matchAll(new RegExp(`\\b${binding}\\.([A-Za-z_][\\w]*)`, 'g'))].map((m) => m[1]!))
  const defined = (css: string, name: string) => new RegExp(`\\.${name}(?![\\w-])`).test(css)
  const read = (file: string) => readFileSync(join(__dirname, file), 'utf8')

  it.each([
    ['ShopLandFilters.tsx', 'styles', 'ShopCatalogueFilters.module.css'],
    ['ShopLandFilters.tsx', 'landStyles', 'ShopLandFilters.module.css'],
    ['../../components/PriceRange/PriceRange.tsx', 'styles', '../../components/PriceRange/PriceRange.module.css']
  ])('should define every class %s reads through %s in %s', (component, binding, stylesheet) => {
    const css = read(stylesheet)
    const keys = [...used(read(component), binding)]
    expect(keys.length).toBeGreaterThan(0)
    expect(keys.filter((key) => !defined(css, key))).toEqual([])
  })
})
