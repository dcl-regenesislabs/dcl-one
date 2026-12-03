import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { ShopBrowseLayout } from './ShopBrowseLayout'
import { ShopCategoryFilter as CategoryFilter } from './ShopCategoryFilter'

function filter(category: string) {
  return (
    <CategoryFilter
      category={category}
      subCategory={null}
      onCategory={() => undefined}
      onSub={() => undefined}
    />
  )
}

describe('CategoryFilter', () => {
  it('opens the group of a category with sub-categories, and closes it when the page moves to one without', () => {
    const view = render(filter('wearable'))
    expect(screen.getByRole('button', { name: 'Wearables' })).toHaveAttribute(
      'aria-expanded',
      'true'
    )
    // Items going to All, or Creator switching to its collections: the open group closes.
    for (const category of ['all', '__collections']) {
      view.rerender(filter('wearable'))
      expect(screen.getByRole('button', { name: 'Wearables' })).toHaveAttribute(
        'aria-expanded',
        'true'
      )
      view.rerender(filter(category))
      expect(screen.getByRole('button', { name: 'Wearables' })).toHaveAttribute(
        'aria-expanded',
        'false'
      )
    }
    view.rerender(filter('emote'))
    expect(screen.getByRole('button', { name: 'Emotes' })).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByRole('button', { name: 'Wearables' })).toHaveAttribute(
      'aria-expanded',
      'false'
    )
  })
})

describe('ShopBrowseLayout on a phone', () => {
  it('retains expanded filters while closing and reopening its sheet', () => {
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches: query === '(max-width: 900px)',
      addEventListener() {},
      removeEventListener() {}
    }))
    try {
      const layout = (open: boolean) => (
        <ShopBrowseLayout open={open} onClose={() => {}} sidebar={filter('all')}>
          Results
        </ShopBrowseLayout>
      )
      const { rerender } = render(layout(false))
      expect(screen.queryByRole('dialog')).toBeNull()
      rerender(layout(true))
      const wearables = screen.getByRole('button', { name: 'Wearables' })
      fireEvent.click(wearables)
      expect(wearables).toHaveAttribute('aria-expanded', 'true')
      rerender(layout(false))
      expect(screen.queryByRole('dialog')).toBeNull()
      rerender(layout(true))
      expect(screen.getByRole('button', { name: 'Wearables' })).toBe(wearables)
      expect(wearables).toHaveAttribute('aria-expanded', 'true')
    } finally {
      vi.unstubAllGlobals()
    }
  })
})
