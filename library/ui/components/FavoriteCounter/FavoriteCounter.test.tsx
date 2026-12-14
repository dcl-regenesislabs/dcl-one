import { createRef } from 'react'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { FavoriteCounter } from './FavoriteCounter'

describe('FavoriteCounter', () => {
  describe('when rendered with a plain count', () => {
    it('should name the heart, show its state and the count as text beside it', () => {
      render(<FavoriteCounter aria-label="Favorite Nacho Hat" selected={false} onToggle={() => {}} count={{ text: '12' }} />)
      const heart = screen.getByRole('button', { name: 'Favorite Nacho Hat' })
      expect(heart).toHaveAttribute('aria-pressed', 'false')
      expect(screen.getAllByRole('button')).toHaveLength(1)
      expect(screen.getByText('12').tagName).toBe('SPAN')
    })

    it("should hide the plain count from assistive technology, for the heart's label to name it", () => {
      render(<FavoriteCounter aria-label="Save Nacho Hat. Saved by 0 people" selected={false} onToggle={() => {}} count={{ text: '0' }} />)
      expect(screen.getByText('0')).toHaveAttribute('aria-hidden', 'true')
      expect(screen.getByRole('button', { name: 'Save Nacho Hat. Saved by 0 people' })).toBeInTheDocument()
    })

    it('should mark the heart pressed when the item is a favorite', () => {
      render(<FavoriteCounter aria-label="Unfavorite Nacho Hat" selected onToggle={() => {}} count={{ text: '12' }} />)
      expect(screen.getByRole('button', { name: 'Unfavorite Nacho Hat' })).toHaveAttribute('aria-pressed', 'true')
    })
  })

  describe('when the heart is pressed', () => {
    it('should toggle once, with the click, so a caller inside a link can stop it', async () => {
      const onToggle = vi.fn()
      render(<FavoriteCounter aria-label="Favorite Nacho Hat" selected={false} onToggle={onToggle} count={{ text: '0' }} />)
      await userEvent.click(screen.getByRole('button', { name: 'Favorite Nacho Hat' }))
      expect(onToggle).toHaveBeenCalledTimes(1)
      expect(onToggle.mock.calls[0]![0]).toHaveProperty('type', 'click')
    })
  })

  describe('when a request is running', () => {
    it('should keep the heart focusable and ignore a press', async () => {
      const onToggle = vi.fn()
      render(<FavoriteCounter aria-label="Favorite Nacho Hat" selected={false} onToggle={onToggle} busy />)
      const heart = screen.getByRole('button', { name: 'Favorite Nacho Hat' })
      await userEvent.click(heart)
      expect(onToggle).not.toHaveBeenCalled()
      expect(heart).toHaveAttribute('aria-busy', 'true')
      expect(heart).not.toBeDisabled()
    })
  })

  describe('when the count has its own action', () => {
    it('should make the count a named button that runs it, apart from the heart', async () => {
      const onToggle = vi.fn()
      const onCount = vi.fn()
      const ref = createRef<HTMLButtonElement>()
      render(
        <FavoriteCounter
          aria-label="Favorite Nacho Hat"
          selected={false}
          onToggle={onToggle}
          count={{ text: '12', 'aria-label': 'Saved 12 times. See who saved it', 'aria-haspopup': 'dialog', onClick: onCount, ref, 'data-testid': 'fav-count' }}
        />
      )
      const count = screen.getByRole('button', { name: 'Saved 12 times. See who saved it' })
      expect(count).toHaveAttribute('aria-haspopup', 'dialog')
      expect(count).toBe(ref.current)
      expect(screen.getByTestId('fav-count')).toBe(count)
      await userEvent.click(count)
      expect(onCount).toHaveBeenCalledTimes(1)
      expect(onToggle).not.toHaveBeenCalled()
    })
  })

  describe('when the count is unknown', () => {
    it('should draw the heart alone, marked so the small pill can be a circle', () => {
      const { container } = render(<FavoriteCounter aria-label="Favorite Nacho Hat" selected={false} onToggle={() => {}} />)
      expect(container.firstElementChild?.children).toHaveLength(1)
      expect(container.firstElementChild).toHaveAttribute('data-alone')
    })
  })

  describe('when given a theme and a size', () => {
    it('should default to the light md pill and pass the size to the heart', () => {
      const { container, rerender } = render(<FavoriteCounter aria-label="Favorite" selected={false} onToggle={() => {}} />)
      const root = container.firstElementChild as HTMLElement
      expect([root.dataset.theme, root.dataset.size]).toEqual(['light', 'md'])
      expect(screen.getByRole('button').dataset.size).toBe('md')
      rerender(<FavoriteCounter aria-label="Favorite" selected={false} onToggle={() => {}} theme="dark" size="sm" />)
      expect([root.dataset.theme, root.dataset.size]).toEqual(['dark', 'sm'])
      expect(screen.getByRole('button').dataset.size).toBe('sm')
    })
  })
})
