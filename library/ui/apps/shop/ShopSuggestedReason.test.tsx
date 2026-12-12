import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { ShopSuggestedReason, type ShopSuggestedReasonCategory } from './ShopSuggestedReason'

const CATEGORIES: ShopSuggestedReasonCategory[] = ['owned', 'favorites', 'creator', 'activity']

describe('ShopSuggestedReason', () => {
  it.each(CATEGORIES)("should say why a %s suggestion was made in English copy, never its message key", (category) => {
    render(<ShopSuggestedReason category={category} />)
    const text = screen.getByTestId('suggested-reason').textContent ?? ''
    expect(text.length).toBeGreaterThan(0)
    expect(text).not.toContain('overview.suggested')
  })

  it('should give every category its own copy', () => {
    const copy = CATEGORIES.map((category) => {
      const view = render(<ShopSuggestedReason category={category} />)
      const text = screen.getByTestId('suggested-reason').textContent
      view.unmount()
      return text
    })
    expect(new Set(copy).size).toBe(CATEGORIES.length)
  })
})
