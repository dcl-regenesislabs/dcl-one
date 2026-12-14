import { fireEvent, render, screen } from '@testing-library/react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { GeneralFavoritesBlocked } from '../../foundations/icon-additions'
import { MarkAsFavorite } from './MarkAsFavorite'

describe('MarkAsFavorite', () => {
  describe('when the item is not a favorite', () => {
    it('should expose an unpressed toggle with the caller label', () => {
      render(<MarkAsFavorite selected={false} aria-label="Add Hat to favorites, 12 saves" />)
      const button = screen.getByRole('button', { name: 'Add Hat to favorites, 12 saves' })
      expect(button).toHaveAttribute('aria-pressed', 'false')
      expect(button).toHaveAttribute('type', 'button')
      expect(button).toHaveAttribute('data-state', 'default')
      expect(button).toBeEnabled()
    })

    it('should call onClick once when activated', () => {
      const onClick = vi.fn()
      render(<MarkAsFavorite selected={false} aria-label="Favorite" onClick={onClick} />)
      fireEvent.click(screen.getByRole('button', { name: 'Favorite' }))
      expect(onClick).toHaveBeenCalledTimes(1)
    })
  })

  describe('when the item is a favorite', () => {
    it('should expose a pressed toggle drawn as the selected heart', () => {
      render(<MarkAsFavorite selected aria-label="Remove from favorites" />)
      const button = screen.getByRole('button', { name: 'Remove from favorites' })
      expect(button).toHaveAttribute('aria-pressed', 'true')
      expect(button).toHaveAttribute('data-state', 'selected')
    })
  })

  describe('when a request is running', () => {
    it('should be busy, aria-disabled, ignore presses and keep the state it holds', () => {
      const onClick = vi.fn()
      render(<MarkAsFavorite selected busy aria-label="Remove from favorites" onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Remove from favorites' })
      expect(button).not.toHaveAttribute('disabled')
      expect(button).toHaveAttribute('aria-disabled', 'true')
      expect(button).toHaveAttribute('aria-busy', 'true')
      expect(button).toHaveAttribute('aria-pressed', 'true')
      expect(button).toHaveAttribute('data-state', 'selected')
      fireEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })

    it('should take presses again and report the new state once the request ends', () => {
      const onClick = vi.fn()
      const { rerender } = render(<MarkAsFavorite selected={false} aria-label="Favorite" onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Favorite' })
      button.focus()
      rerender(<MarkAsFavorite selected={false} busy aria-label="Favorite" onClick={onClick} />)
      expect(button).toHaveFocus()
      rerender(<MarkAsFavorite selected aria-label="Favorite" onClick={onClick} />)
      expect(button).toHaveFocus()
      expect(button).toHaveAttribute('aria-pressed', 'true')
      expect(button).not.toHaveAttribute('aria-disabled')
      fireEvent.click(button)
      expect(onClick).toHaveBeenCalledTimes(1)
    })

    it('should not mark itself busy when idle', () => {
      render(<MarkAsFavorite selected={false} aria-label="Favorite" />)
      expect(screen.getByRole('button')).not.toHaveAttribute('aria-busy')
    })
  })

  describe('when the item cannot be favorited', () => {
    it('should stay focusable and aria-disabled, draw the crossed heart and ignore clicks', () => {
      const onClick = vi.fn()
      render(<MarkAsFavorite selected={false} blocked aria-label="Favorites unavailable" onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Favorites unavailable' })
      expect(button).not.toHaveAttribute('disabled')
      expect(button).toHaveAttribute('aria-disabled', 'true')
      expect(button).toHaveAttribute('data-state', 'blocked')
      expect(button.querySelector('svg')?.outerHTML).toBe(
        renderToStaticMarkup(<GeneralFavoritesBlocked size={26} focusable="false" />)
      )
      fireEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })

    it('should show the blocked state and report no pressed state even when the item was selected', () => {
      render(<MarkAsFavorite selected blocked aria-label="Favorites unavailable" />)
      const button = screen.getByRole('button')
      expect(button).toHaveAttribute('data-state', 'blocked')
      expect(button).not.toHaveAttribute('aria-pressed')
    })
  })

  describe('when given a viewport, a class and other button props', () => {
    it.each(['mobile', 'responsive'] as const)('should mark the %s viewport', (viewport) => {
      render(<MarkAsFavorite selected={false} viewport={viewport} aria-label="Favorite" />)
      expect(screen.getByRole('button')).toHaveAttribute('data-viewport', viewport)
    })

    it('should merge the class and forward the rest', () => {
      render(<MarkAsFavorite selected={false} aria-label="Favorite" className="extra" id="fav" data-testid="heart" />)
      const button = screen.getByTestId('heart')
      expect(button.className.split(' ')).toEqual(expect.arrayContaining(['root', 'extra']))
      expect(button).toHaveAttribute('id', 'fav')
    })
  })

  describe('when sized', () => {
    it.each([
      ['xl', 32],
      ['lg', 26],
      ['md', 20],
      ['sm', 16]
    ] as const)('should draw the %s heart at %ipx', (size, px) => {
      render(<MarkAsFavorite selected={false} size={size} aria-label="Favorite" />)
      const svg = screen.getByRole('button').querySelector('svg')
      expect(svg).toHaveAttribute('width', String(px))
      expect(screen.getByRole('button')).toHaveAttribute('data-size', size)
    })

    it('should default to lg on desktop', () => {
      render(<MarkAsFavorite selected={false} aria-label="Favorite" />)
      const button = screen.getByRole('button')
      expect(button).toHaveAttribute('data-size', 'lg')
      expect(button).toHaveAttribute('data-viewport', 'desktop')
    })
  })

  it('should hide the glyphs from assistive technology', () => {
    render(<MarkAsFavorite selected blocked aria-label="Favorite" />)
    const glyph = screen.getByRole('button').firstElementChild
    expect(glyph).toHaveAttribute('aria-hidden', 'true')
  })
})
