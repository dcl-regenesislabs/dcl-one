import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CardActionButton, CardActionLink } from './CardActionButton'

describe('CardActionButton', () => {
  describe('when rendered with an accessible name', () => {
    it('renders a button named by aria-label with the default glyph hidden', () => {
      const { container } = render(<CardActionButton aria-label="Like" />)
      expect(screen.getByRole('button', { name: 'Like' })).toHaveAttribute('type', 'button')
      expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    })

    it('renders a given icon instead of the default glyph', () => {
      render(<CardActionButton aria-label="Share" icon={<span data-testid="share" />} />)
      expect(screen.getByTestId('share')).toBeInTheDocument()
    })

    it('reports a pressed state and calls onClick', () => {
      const onClick = vi.fn()
      render(<CardActionButton aria-label="Like" aria-pressed="true" onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Like', pressed: true })
      fireEvent.click(button)
      expect(onClick).toHaveBeenCalledTimes(1)
    })
  })

  describe('when the size is sm', () => {
    it('adds the small class and keeps the consumer class and the pressed state', () => {
      render(<CardActionButton aria-label="Interested" size="sm" aria-pressed={false} className="extra" />)
      const button = screen.getByRole('button', { name: 'Interested', pressed: false })
      expect(button.className).toMatch(/sm/)
      expect(button.className).toMatch(/extra/)
    })

    it('does not add the small class by default', () => {
      render(<CardActionButton aria-label="Like" />)
      expect(screen.getByRole('button', { name: 'Like' }).className).not.toMatch(/sm/)
    })
  })

  describe('when disabled', () => {
    it('does not call onClick', () => {
      const onClick = vi.fn()
      render(<CardActionButton aria-label="Like" disabled onClick={onClick} />)
      fireEvent.click(screen.getByRole('button'))
      expect(onClick).not.toHaveBeenCalled()
    })
  })

  describe('when the appearance is not given', () => {
    it('should not mark the button as a toggle', () => {
      render(<CardActionButton aria-label="Like" />)
      const button = screen.getByRole('button', { name: 'Like' })
      for (const name of ['data-appearance', 'data-size', 'data-viewport', 'data-container']) {
        expect(button).not.toHaveAttribute(name)
      }
    })
  })

  describe('when the appearance is toggle', () => {
    it('should default to the large desktop size with its container', () => {
      render(<CardActionButton appearance="toggle" aria-label="Like" />)
      const button = screen.getByRole('button', { name: 'Like' })
      expect(button).toHaveAttribute('data-appearance', 'toggle')
      expect(button).toHaveAttribute('data-size', 'lg')
      expect(button).toHaveAttribute('data-viewport', 'desktop')
      expect(button).toHaveAttribute('data-container', 'true')
    })

    it('should pass the size, viewport and container through without the legacy small class', () => {
      render(<CardActionButton appearance="toggle" size="sm" viewport="responsive" container={false} aria-label="Share" />)
      const button = screen.getByRole('button', { name: 'Share' })
      expect(button).toHaveAttribute('data-size', 'sm')
      expect(button).toHaveAttribute('data-viewport', 'responsive')
      expect(button).toHaveAttribute('data-container', 'false')
      expect(button.className).not.toMatch(/sm/)
    })

    it('should show the pressed icon while pressed', () => {
      render(
        <CardActionButton
          appearance="toggle"
          aria-label="Favorite"
          aria-pressed
          icon={<span data-testid="off" />}
          pressedIcon={<span data-testid="on" />}
        />
      )
      expect(screen.getByRole('button', { name: 'Favorite', pressed: true })).toContainElement(screen.getByTestId('on'))
      expect(screen.queryByTestId('off')).not.toBeInTheDocument()
    })

    it('should show the idle icon while not pressed', () => {
      render(
        <CardActionButton
          appearance="toggle"
          aria-label="Favorite"
          aria-pressed={false}
          icon={<span data-testid="off" />}
          pressedIcon={<span data-testid="on" />}
        />
      )
      expect(screen.getByTestId('off')).toBeInTheDocument()
      expect(screen.queryByTestId('on')).not.toBeInTheDocument()
    })

    it('should keep the pressed icon and ignore clicks while pressed and disabled', () => {
      const onClick = vi.fn()
      render(
        <CardActionButton
          appearance="toggle"
          aria-label="Favorite"
          aria-pressed="true"
          disabled
          onClick={onClick}
          icon={<span data-testid="off" />}
          pressedIcon={<span data-testid="on" />}
        />
      )
      fireEvent.click(screen.getByRole('button', { name: 'Favorite', pressed: true }))
      expect(onClick).not.toHaveBeenCalled()
      expect(screen.getByTestId('on')).toBeInTheDocument()
      expect(screen.queryByTestId('off')).not.toBeInTheDocument()
    })

    it('should keep the idle icon while pressed when no pressed icon is given', () => {
      render(<CardActionButton appearance="toggle" aria-label="Share" aria-pressed icon={<span data-testid="share" />} />)
      expect(screen.getByTestId('share')).toBeInTheDocument()
    })
  })
})

describe('CardActionLink', () => {
  describe('when it opens a calendar URL in a new tab', () => {
    it('should render a native link that keeps href, target and rel', () => {
      render(
        <CardActionLink
          appearance="toggle"
          size="md"
          viewport="responsive"
          href="https://calendar.example.com/add"
          target="_blank"
          rel="noopener noreferrer"
          aria-label="Add to calendar"
          icon={<span data-testid="calendar" />}
        />
      )
      const link = screen.getByRole('link', { name: 'Add to calendar' })
      expect(link.tagName).toBe('A')
      expect(link).toHaveAttribute('href', 'https://calendar.example.com/add')
      expect(link).toHaveAttribute('target', '_blank')
      expect(link).toHaveAttribute('rel', 'noopener noreferrer')
      expect(link).not.toHaveAttribute('type')
      expect(link).not.toHaveAttribute('role')
      expect(link).toHaveAttribute('data-appearance', 'toggle')
      expect(link).toHaveAttribute('data-size', 'md')
      expect(link).toHaveAttribute('data-viewport', 'responsive')
      expect(link).toContainElement(screen.getByTestId('calendar'))
    })
  })

  describe('when the appearance is not given', () => {
    it('should render the link without the toggle attributes', () => {
      render(<CardActionLink href="/calendar" aria-label="Add to calendar" icon={<span />} className="extra" />)
      const link = screen.getByRole('link', { name: 'Add to calendar' })
      expect(link.className).toMatch(/extra/)
      for (const name of ['data-appearance', 'data-size', 'data-viewport']) {
        expect(link).not.toHaveAttribute(name)
      }
    })
  })
})
