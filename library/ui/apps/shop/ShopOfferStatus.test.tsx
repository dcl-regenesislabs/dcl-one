import { act, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { ShopOfferStock, ShopSaleTimer } from './ShopOfferStatus'

describe('ShopOfferStock', () => {
  it.each([[3, 3], [13, 10], [-2, 0]])('shows the available share for %s claims', (claimed, taken) => {
    render(<ShopOfferStock claimed={claimed} total={10} />)
    const bar = screen.getByRole('progressbar', { name: 'Limited offer stock' })
    expect(bar).toHaveAttribute('aria-valuetext', `${taken} of 10 claimed`)
    expect(bar).toHaveAttribute('aria-valuenow', String(taken))
    expect(bar).toHaveAttribute('aria-valuemax', '10')
  })

  it('draws the claimed share under the bar, rounded down', () => {
    render(<ShopOfferStock claimed={12} total={24} testId="stock" />)
    expect(screen.getByTestId('stock').textContent).toBe('Limited offer stock12 of 24 claimed50% claimed')
    render(<ShopOfferStock claimed={2} total={3} testId="third" />)
    expect(screen.getByTestId('third').textContent).toContain('66% claimed')
  })

  it.each([[0, 0], [3, Infinity], [NaN, 10]])('hides an unmeasurable offer (%s, %s)', (claimed, total) => {
    render(<ShopOfferStock claimed={claimed} total={total} />)
    expect(screen.queryByRole('progressbar')).toBeNull()
  })
})

describe('ShopSaleTimer', () => {
  it('updates a minute label at its boundary even when the timer mounts mid-minute', () => {
    vi.useFakeTimers()
    try {
      render(<ShopSaleTimer until={Date.now() + 3_661_000} />)
      expect(screen.getByText('1h 1m')).toBeVisible()
      act(() => vi.advanceTimersByTime(1_001))
      expect(screen.getByText('1h 0m')).toBeVisible()
    } finally {
      vi.useRealTimers()
    }
  })

  it('updates the countdown and removes it when the offer expires', () => {
    vi.useFakeTimers()
    try {
      const { rerender } = render(<ShopSaleTimer />)
      expect(screen.queryByText('Ends in')).toBeNull()
      rerender(<ShopSaleTimer until={Date.now() + 2000} />)
      expect(screen.getByText('Ends in')).toBeVisible()
      expect(screen.getByText('2s')).toBeVisible()
      act(() => vi.advanceTimersByTime(1000))
      expect(screen.getByText('1s')).toBeVisible()
      act(() => vi.advanceTimersByTime(1000))
      expect(screen.queryByText('Ends in')).toBeNull()
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('draws the item page\'s tag: the generic tag with the clock and the whole text in one weight', () => {
    render(<ShopSaleTimer until={Date.now() + 3_661_000} appearance="tag" testId="timer" />)
    const tag = screen.getByTestId('timer')
    expect(tag).toHaveAttribute('data-variant', 'label')
    expect(tag.textContent).toBe('Ends in 1h 1m')
    expect(tag.querySelector('strong')).toBeNull()
    expect(tag.querySelector('[aria-hidden="true"] svg')).not.toBeNull()
  })

  it('draws no tag once the offer has ended', () => {
    render(<ShopSaleTimer until={Date.now() - 1000} appearance="tag" testId="timer" />)
    expect(screen.queryByTestId('timer')).toBeNull()
  })
})
