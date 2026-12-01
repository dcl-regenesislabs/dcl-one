import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { ShopOutfitItemPicker } from './ShopOutfitItemPicker'

describe('ShopOutfitItemPicker', () => {
  it('leaves a selected item removable when another item would exceed the selection limit', () => {
    const remove = vi.fn()
    const add = vi.fn()
    render(
      <ShopOutfitItemPicker
        category="wearable"
        query=""
        onQuery={() => {}}
        onCategory={() => {}}
        choices={[
          {
            key: '1',
            name: 'Jacket',
            price: '10 credits',
            selected: true,
            disabled: false,
            onSelect: remove
          },
          {
            key: '2',
            name: 'Boots',
            price: '15 credits',
            selected: false,
            disabled: true,
            onSelect: add
          }
        ]}
        loading={false}
        loadingMore={false}
        hasMore={false}
        onMore={() => {}}
      />
    )
    const jacket = screen.getByRole('button', { name: 'Jacket' })
    expect(screen.getAllByTestId('outfit-picker-item')[0]).toBe(jacket)
    expect(jacket).toHaveAccessibleDescription('10 credits')
    expect(jacket).toHaveAttribute('aria-pressed', 'true')
    fireEvent.click(jacket)
    expect(remove).toHaveBeenCalledOnce()
    const boots = screen.getByRole('button', { name: 'Boots' })
    expect(boots).toBeDisabled()
    fireEvent.click(boots)
    expect(add).not.toHaveBeenCalled()
  })
})
