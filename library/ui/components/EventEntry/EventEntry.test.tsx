import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { renderToString } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { EventEntry, eventEntryBadge } from './EventEntry'

const content = {
  title: 'The Art Bazaar is live!',
  description: 'The community event has started.',
  time: 'Now'
}

describe('eventEntryBadge', () => {
  it.each([
    'events_started',
    'events_starts_soon',
    'event_approved',
    'event_created',
    'event_deleted',
    'event_rejected',
    'event_ended'
  ])('should give the %s notification an event badge', (type) => {
    const { container } = render(<>{eventEntryBadge(type)}</>)
    expect(container.querySelector('svg')).not.toBeNull()
  })

  it.each([undefined, 'item_sold', 'events', 'toString', 'constructor', '__proto__'])(
    'should give no badge to the %s type, so the host keeps its own row',
    (type) => {
      expect(eventEntryBadge(type)).toBeUndefined()
    }
  )
})

describe('EventEntry', () => {
  describe('when no variant is given', () => {
    it('should draw the Explorer row', () => {
      const { container } = render(<EventEntry {...content} unread={false} />)
      expect(container.firstElementChild).toHaveAttribute('data-event-entry', 'explorer')
    })
  })

  describe.each(['web', 'explorer'] as const)('when the %s row is unread', (variant) => {
    it('should show the unread mark', () => {
      render(<EventEntry variant={variant} {...content} unread />)
      expect(screen.getByRole('img', { name: 'Unread' })).toBeInTheDocument()
    })

    it('should drop the mark once read', () => {
      render(<EventEntry variant={variant} {...content} unread={false} />)
      expect(screen.queryByRole('img', { name: 'Unread' })).toBeNull()
    })
  })

  it('should show the title, description and time', () => {
    render(<EventEntry variant="web" {...content} unread={false} />)
    for (const text of Object.values(content)) expect(screen.getByText(text)).toBeInTheDocument()
  })

  it('should leave out an empty description', () => {
    const { container } = render(
      <EventEntry variant="web" {...content} description={undefined} unread={false} />
    )
    expect(container.querySelector('.description')).toBeNull()
  })

  describe('when the event has an image', () => {
    it('should load it without a referrer and hide it from assistive technology', () => {
      const { container } = render(
        <EventEntry variant="explorer" {...content} image="https://example.com/e.png" unread />
      )
      const image = container.querySelector('.thumbnail img')!
      expect(image).toHaveAttribute('src', 'https://example.com/e.png')
      expect(image).toHaveAttribute('referrerpolicy', 'no-referrer')
      expect(image).toHaveAttribute('alt', '')
      expect(image.closest('[aria-hidden="true"]')).not.toBeNull()
    })

    describe('and the image fails to load', () => {
      it('should draw the calendar instead', () => {
        const { container } = render(
          <EventEntry variant="explorer" {...content} image="https://example.com/e.png" unread />
        )
        fireEvent.error(container.querySelector('.thumbnail img')!)
        expect(container.querySelector('.thumbnail img')).toBeNull()
        expect(container.querySelector('.thumbnail .thumbnailFallback')).not.toBeNull()
      })

      it('should try the next image the host gives', () => {
        const view = render(
          <EventEntry variant="explorer" {...content} image="https://example.com/a.png" unread />
        )
        fireEvent.error(view.container.querySelector('.thumbnail img')!)
        view.rerender(
          <EventEntry variant="explorer" {...content} image="https://example.com/b.png" unread />
        )
        expect(view.container.querySelector('.thumbnail img')).toHaveAttribute(
          'src',
          'https://example.com/b.png'
        )
      })
    })
  })

  it('should draw the calendar when the event has no image', () => {
    const { container } = render(<EventEntry variant="web" {...content} unread={false} />)
    expect(container.querySelector('.thumbnail img')).toBeNull()
    expect(container.querySelector('.thumbnail .thumbnailFallback')).not.toBeNull()
  })

  describe('when a web row has a destination', () => {
    it('should make the whole row the host link', async () => {
      const onNavigate = vi.fn()
      render(
        <EventEntry
          variant="web"
          {...content}
          unread
          renderLink={({ className, children }) => (
            <a
              className={className}
              href="/events?id=1"
              onClick={(event) => {
                event.preventDefault()
                onNavigate()
              }}
            >
              {children}
            </a>
          )}
        />
      )
      const link = screen.getByRole('link', { name: /The Art Bazaar is live!/ })
      expect(link).toHaveAttribute('href', '/events?id=1')
      expect(link).toHaveClass('row')
      expect(link).toContainElement(screen.getByText('Now'))
      await userEvent.setup().click(screen.getByText('The community event has started.'))
      expect(onNavigate).toHaveBeenCalledOnce()
    })
  })

  describe('when a row has no destination', () => {
    it('should render no link or button', () => {
      render(<EventEntry variant="web" {...content} unread />)
      expect(screen.queryByRole('link')).toBeNull()
      expect(screen.queryByRole('button')).toBeNull()
    })
  })

  describe('when floating', () => {
    const floating = () => {
      const onOpen = vi.fn()
      const onDismiss = vi.fn()
      render(
        <EventEntry
          variant="floating"
          {...content}
          openLabel="The Art Bazaar is live!. The community event has started."
          onOpen={onOpen}
          onDismiss={onDismiss}
        />
      )
      return { onOpen, onDismiss, user: userEvent.setup() }
    }

    it('should open from a click anywhere on the row, and not dismiss', async () => {
      const { onOpen, onDismiss, user } = floating()
      const open = screen.getByRole('button', { name: /^The Art Bazaar is live!\./ })
      expect(open).toContainElement(screen.getByText('Now'))
      await user.click(screen.getByText('Now'))
      expect(onOpen).toHaveBeenCalledOnce()
      expect(onDismiss).not.toHaveBeenCalled()
    })

    it('should dismiss from the close button, and not open', async () => {
      const { onOpen, onDismiss, user } = floating()
      await user.click(screen.getByRole('button', { name: 'Dismiss notification' }))
      expect(onDismiss).toHaveBeenCalledOnce()
      expect(onOpen).not.toHaveBeenCalled()
    })

    it('should reach the close button by keyboard and dismiss with Enter and Space', async () => {
      const { onOpen, onDismiss, user } = floating()
      await user.tab()
      expect(screen.getByRole('button', { name: /^The Art Bazaar/ })).toHaveFocus()
      await user.tab()
      expect(screen.getByRole('button', { name: 'Dismiss notification' })).toHaveFocus()
      await user.keyboard('{Enter}')
      await user.keyboard(' ')
      expect(onDismiss).toHaveBeenCalledTimes(2)
      expect(onOpen).not.toHaveBeenCalled()
    })

    it('should open with Enter from the row', async () => {
      const { onOpen, onDismiss, user } = floating()
      await user.tab()
      await user.keyboard('{Enter}')
      expect(onOpen).toHaveBeenCalledOnce()
      expect(onDismiss).not.toHaveBeenCalled()
    })

    it('should show no unread mark', () => {
      floating()
      expect(screen.queryByRole('img', { name: 'Unread' })).toBeNull()
    })
  })

  it("should add the host's class", () => {
    const { container } = render(
      <EventEntry variant="web" {...content} unread className="mine" />
    )
    expect(container.firstElementChild).toHaveClass('root', 'mine')
  })

  it('should render on the server', () => {
    expect(renderToString(<EventEntry variant="web" {...content} unread />)).toContain(
      'The Art Bazaar is live!'
    )
  })
})
