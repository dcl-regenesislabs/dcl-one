import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fireEvent, render, screen } from '@testing-library/react'
import type { ReactElement } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import {
  EventCard,
  EventCardAction,
  EventCardActionLink,
  EventCardHost,
  type EventCardDetailProps,
  type EventCardLinkProps,
  type EventCardProps
} from './EventCard'

const event = {
  title: 'Poker Night',
  href: '/events?id=poker',
  image: 'https://example.org/poker.png',
  time: { label: 'Tomorrow at noon', dateTime: '2026-11-13T12:00:00Z' }
} satisfies EventCardProps
/** The card's props, each optional, for a small card (with its cover position) or a day card. */
type SetupProps = Partial<Omit<EventCardDetailProps, 'variant' | 'coverPosition' | 'appearance'>> &
  ({ variant?: 'small'; coverPosition?: 'start' | 'end' } | { variant: 'day' })
const setup = (props: SetupProps = {}) =>
  render(<EventCard {...event} {...props} />)

describe('EventCard', () => {
  afterEach(() => {
    vi.resetAllMocks()
  })

  describe('when rendered with an event', () => {
    beforeEach(() => {
      setup()
    })

    it('should name the card by a level-3 heading that links to the event', () => {
      const heading = screen.getByRole('heading', { level: 3, name: 'Poker Night' })
      expect(heading.querySelector('a')).toHaveAttribute('href', '/events?id=poker')
    })

    it('should show the start time with its machine-readable instant', () => {
      expect(screen.getByText('Tomorrow at noon').closest('time')).toHaveAttribute(
        'dateTime',
        '2026-11-13T12:00:00Z'
      )
    })

    it('should have no status region without an announcement', () => {
      expect(screen.queryByRole('status')).toBeNull()
    })
  })

  describe('when a heading level is given', () => {
    it('should use the heading level it is given', () => {
      setup({ headingLevel: 4 })
      expect(screen.getByRole('heading', { level: 4, name: 'Poker Night' })).toBeInTheDocument()
    })
  })

  describe('when the caller handles the open', () => {
    let onOpen: Mock

    beforeEach(() => {
      onOpen = vi.fn((click: { preventDefault: () => void }) => click.preventDefault())
      setup({ onOpen })
    })

    it('should report the open with the click, so the caller can open the event in place', () => {
      const link = screen.getByRole('link', { name: 'Poker Night' })
      expect(fireEvent.click(link)).toBe(false)
      expect(onOpen).toHaveBeenCalledOnce()
    })
  })

  describe('when a router link component is given', () => {
    let RouterLink: Mock<(props: EventCardLinkProps) => ReactElement>

    beforeEach(() => {
      RouterLink = vi.fn((props: EventCardLinkProps) => <a data-router="" {...props} />)
      setup({ linkComponent: RouterLink })
    })

    it('should render the title through the router link', () => {
      expect(screen.getByRole('link', { name: 'Poker Night' })).toHaveAttribute('data-router')
      expect(RouterLink).toHaveBeenCalled()
    })
  })

  describe('when it has a host', () => {
    describe('and the host has a profile in a day card', () => {
      beforeEach(() => {
        setup({ variant: 'day', creator: { name: 'Alice', profileHref: '/profile/alice' } })
      })

      it('should link the host to their profile', () => {
        expect(screen.getByRole('link', { name: 'Alice' })).toHaveAttribute(
          'href',
          '/profile/alice'
        )
      })

      it('should credit the host beside the card link', () => {
        expect(screen.getByText(/^by/)).toHaveTextContent('by Alice')
      })
    })

    describe('and the host has a face in a day card', () => {
      it('should credit the host as text, without a face or an initial', () => {
        const { container } = setup({
          variant: 'day',
          creator: { name: 'Alice', avatar: 'https://example.org/a.png' }
        })
        expect(container.querySelector('img[src="https://example.org/a.png"]')).toBeNull()
        expect(screen.getByText(/^by Alice$/)).toBeInTheDocument()
      })
    })

    describe('and the host has no profile in a day card', () => {
      beforeEach(() => {
        setup({ variant: 'day', creator: { name: 'alice' } })
      })

      it('should not link the host', () => {
        expect(screen.queryByRole('link', { name: 'alice' })).toBeNull()
      })
    })

    describe('and the host has a profile in a day card', () => {
      it('should link the name to it', () => {
        setup({ variant: 'day', creator: { name: 'Alice', profileHref: '/profile/alice' } })
        expect(screen.getByRole('link', { name: 'Alice' })).toHaveAttribute(
          'href',
          '/profile/alice'
        )
      })
    })

    describe('and a by-label is given', () => {
      it('should use the word it is given before the name', () => {
        setup({ creator: { name: 'Alice' }, byLabel: 'By' })
        expect(screen.getByText(/^By/)).toHaveTextContent('By Alice')
      })
    })
  })

  describe('when it has actions', () => {
    beforeEach(() => {
      setup({ actions: <EventCardAction aria-label="Remind me: Poker Night" icon={<svg />} /> })
    })

    it('should render them as focusable controls after the title link', () => {
      const action = screen.getByRole('button', { name: 'Remind me: Poker Night' })
      action.focus()
      expect(action).toHaveFocus()
      const link = screen.getByRole('link', { name: 'Poker Night' })
      expect(link.compareDocumentPosition(action) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    })

    it('should mark the card as having actions', () => {
      expect(screen.getByRole('article')).toHaveClass('hasActions')
    })
  })

  describe('when it has no actions', () => {
    beforeEach(() => {
      setup({ actions: null })
    })

    it('should not mark the card as having actions', () => {
      expect(screen.getByRole('article')).not.toHaveClass('hasActions')
    })

    it('should render no button', () => {
      expect(screen.queryByRole('button')).toBeNull()
    })
  })

  describe('when an action outcome is announced', () => {
    beforeEach(() => {
      setup({
        actions: <EventCardAction aria-label="Copy link" icon={<svg />} />,
        announcement: 'Link copied.'
      })
    })

    it('should announce it in a visually hidden status region', () => {
      const status = screen.getByRole('status')
      expect(status).toHaveTextContent('Link copied.')
      expect(status).toHaveClass('visuallyHidden')
    })
  })

  describe('when the image is missing or unsafe', () => {
    describe('and the image is missing', () => {
      it('should keep the small cover box without an image', () => {
        const { container } = setup({ image: null })
        expect(container.querySelector('img')).toBeNull()
        expect(container.querySelector('.media')).not.toBeNull()
      })
    })

    describe('and the image is not https', () => {
      it('should drop the image', () => {
        const { container } = setup({ image: 'http://example.org/poker.png' })
        expect(container.querySelector('img')).toBeNull()
      })
    })

    describe('and a day card has no image and is not live', () => {
      it('should leave the day card without a cover', () => {
        const { container } = setup({ variant: 'day', image: null })
        expect(container.querySelector('.media')).toBeNull()
      })
    })
  })

  describe('when the event is live', () => {
    describe('and the count of people is known', () => {
      beforeEach(() => {
        setup({
          variant: 'day',
          live: true,
          players: 12,
          playersLabel: '12 online',
          time: undefined
        })
      })

      it('should show LIVE', () => {
        expect(screen.getByText('LIVE')).toBeInTheDocument()
      })

      it('should name the count for assistive technology and hide the bare number', () => {
        expect(screen.getByText('12 online')).toBeInTheDocument()
        expect(screen.getByText('12')).toHaveAttribute('aria-hidden', 'true')
      })

      it('should mark the card as live', () => {
        expect(screen.getByRole('article')).toHaveClass('isLive')
      })
    })

    describe('and the known count is zero', () => {
      it('should show a known zero as 0', () => {
        setup({ variant: 'day', live: true, players: 0, playersLabel: '0 online' })
        expect(screen.getByText('0 online')).toBeInTheDocument()
      })
    })

    describe('and the count is unknown', () => {
      it('should show LIVE without a count', () => {
        const { container } = setup({ variant: 'day', live: true })
        expect(screen.getByText('LIVE')).toBeInTheDocument()
        expect(container.querySelector('.players')).toBeNull()
      })
    })

    describe('and it has no image', () => {
      it('should keep the cover for its badges', () => {
        const { container } = setup({ variant: 'day', live: true, image: null })
        expect(container.querySelector('.media')).not.toBeNull()
        expect(container.querySelector('img')).toBeNull()
      })
    })
  })
})

describe('EventCard small', () => {
  describe('when rendered with the default variant', () => {
    it('should be the small card, with the text before the cover', () => {
      const { container } = setup()
      expect(screen.getByRole('article')).toHaveClass('small')
      expect(container.querySelector('.body')?.nextElementSibling).toHaveClass('media')
      expect(screen.getByRole('heading', { level: 3 })).toHaveClass('smallTitle')
    })
  })

  describe('when the cover goes first', () => {
    it('should mark the card cover-first and keep the text before the cover in reading order', () => {
      const { container } = setup({ coverPosition: 'start' })
      expect(screen.getByRole('article')).toHaveClass('small', 'coverStart')
      expect(container.querySelector('.body')?.nextElementSibling).toHaveClass('media')
    })
  })

  describe('when the cover position is left to the default', () => {
    it('should keep the cover after the text, unmarked', () => {
      setup()
      expect(screen.getByRole('article')).not.toHaveClass('coverStart')
    })
  })

  describe('when the host has a face and a profile', () => {
    it('should credit the host as muted plain text with no face', () => {
      const { container } = setup({
        creator: {
          name: 'Alice',
          avatar: 'https://example.org/a.png',
          profileHref: '/profile/alice'
        }
      })
      expect(container.querySelector('.smallBy')).toHaveTextContent('by Alice')
      expect(screen.queryByRole('link', { name: 'Alice' })).toBeNull()
      expect(container.querySelector('img[src="https://example.org/a.png"]')).toBeNull()
    })
  })

  describe('when it has no host', () => {
    it('should leave the host row out', () => {
      const { container } = setup({ creator: undefined })
      expect(container.querySelector('.smallBy')).toBeNull()
    })
  })

  describe('when an upcoming event has actions', () => {
    it('should show the time in a chip that a hover never folds away', () => {
      const { container } = setup({
        actions: <EventCardAction aria-label="Remind me" icon={<svg />} />
      })
      const chip = screen.getByText('Tomorrow at noon').closest('p')
      expect(chip).toHaveClass('smallTime')
      expect(chip?.closest('.reveal')).not.toHaveClass('hideOnHover')
      expect(container.querySelector('.smallBy')).toBeNull()
    })

    it('should open a row of actions under the time on hover', () => {
      setup({ actions: <EventCardAction aria-label="Remind me" icon={<svg />} /> })
      const row = screen.getByRole('button', { name: 'Remind me' }).closest('.reveal')
      expect(row).toHaveClass('showOnHover')
      expect(screen.getByRole('article')).toHaveClass('hasActions')
    })
  })

  describe('when it has no actions', () => {
    it('should have no action row', () => {
      const { container } = setup({ actions: undefined })
      expect(container.querySelector('.showOnHover')).toBeNull()
      expect(screen.getByRole('article')).not.toHaveClass('hasActions')
    })
  })

  describe('when the event is live', () => {
    describe('and the count of people is known', () => {
      it('should mark the card live, fold its time away on hover and name LIVE behind its glyph', () => {
        const { container } = setup({ live: true, players: 16, playersLabel: '16 online' })
        expect(screen.getByRole('article')).toHaveClass('isLive')
        expect(screen.getByText('LIVE')).toHaveClass('liveLabel')
        expect(screen.getByText('16 online')).toBeInTheDocument()
        expect(screen.getByText('Tomorrow at noon').closest('.reveal')).toHaveClass('hideOnHover')
        expect(container.querySelector('.live svg')).toHaveClass('liveIcon')
      })
    })

    describe('and the count is unknown', () => {
      it('should show LIVE without a count', () => {
        const { container } = setup({ live: true })
        expect(screen.getByText('LIVE')).toBeInTheDocument()
        expect(container.querySelector('.players')).toBeNull()
      })
    })

    describe('and it has no image', () => {
      it('should keep the live badges over an empty cover', () => {
        const { container } = setup({ live: true, image: null })
        expect(container.querySelector('img')).toBeNull()
        expect(container.querySelector('.media .badges')).not.toBeNull()
      })
    })
  })

  describe('when it has no time', () => {
    it('should render the card without a time element', () => {
      const { container } = setup({ time: undefined })
      expect(container.querySelector('time')).toBeNull()
      expect(screen.getByRole('heading', { name: 'Poker Night' })).toBeInTheDocument()
    })
  })
})

describe('EventCardAction', () => {
  let onClick: Mock

  beforeEach(() => {
    onClick = vi.fn()
  })

  afterEach(() => {
    vi.resetAllMocks()
  })

  describe('when a toggle action is pressed', () => {
    beforeEach(() => {
      render(
        <EventCardAction aria-label="Remind me" aria-pressed icon={<svg />} onClick={onClick} />
      )
    })

    it('should be a named button that keeps its toggle state', () => {
      const button = screen.getByRole('button', { name: 'Remind me' })
      expect(button).toHaveAttribute('type', 'button')
      expect(button).toHaveAttribute('aria-pressed', 'true')
    })

    it('should report the press once', () => {
      fireEvent.click(screen.getByRole('button', { name: 'Remind me' }))
      expect(onClick).toHaveBeenCalledOnce()
    })
  })

  describe('when it is disabled', () => {
    beforeEach(() => {
      render(<EventCardAction aria-label="Remind me" disabled icon={<svg />} onClick={onClick} />)
    })

    it('should report no press', () => {
      fireEvent.click(screen.getByRole('button', { name: 'Remind me' }))
      expect(onClick).not.toHaveBeenCalled()
    })
  })
})

describe('EventCardAction with a label', () => {
  describe('when a label is given', () => {
    beforeEach(() => {
      render(
        <EventCardAction aria-label="Remind me: Poker Night" label="Remind me" icon={<svg />} />
      )
    })

    it('should show the label after the glyph and keep the accessible name', () => {
      expect(screen.getByRole('button', { name: 'Remind me: Poker Night' })).toHaveTextContent(
        'Remind me'
      )
    })

    it('should mark the action as labelled', () => {
      expect(screen.getByRole('button', { name: 'Remind me: Poker Night' })).toHaveClass('labelled')
    })
  })

  describe('when no label is given', () => {
    it('should be icon-only', () => {
      render(<EventCardAction aria-label="Copy link" icon={<svg />} />)
      expect(screen.getByRole('button', { name: 'Copy link' })).not.toHaveClass('labelled')
    })
  })
})

describe('EventCardHost', () => {
  describe('when rendered outside a card', () => {
    beforeEach(() => {
      render(
        <EventCardHost creator={{ name: 'Alice', profileHref: '/profile/alice' }} byLabel="By" />
      )
    })

    it('should render the host byline', () => {
      expect(screen.getByText(/^By/)).toHaveTextContent('By Alice')
    })

    it('should link the host to their profile', () => {
      expect(screen.getByRole('link', { name: 'Alice' })).toHaveAttribute('href', '/profile/alice')
    })
  })
})

describe('EventCardActionLink', () => {
  describe('when rendered with a target and a relation', () => {
    beforeEach(() => {
      render(
        <EventCardActionLink
          aria-label="Add to calendar"
          href="https://calendar.example/add"
          target="_blank"
          rel="noopener noreferrer"
          icon={<svg />}
        />
      )
    })

    it('should be a named link that keeps its destination', () => {
      expect(screen.getByRole('link', { name: 'Add to calendar' })).toHaveAttribute(
        'href',
        'https://calendar.example/add'
      )
    })

    it('should keep its relation', () => {
      expect(screen.getByRole('link', { name: 'Add to calendar' })).toHaveAttribute(
        'rel',
        'noopener noreferrer'
      )
    })
  })
})

/** The module's text, and the declarations of the rule whose selector list is exactly `selector`. */
// Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
const css = readFileSync(join(process.cwd(), 'components/EventCard/EventCard.module.css'), 'utf8')
const blockOf = (source: string, selector: string): string => {
  // The rule starts a line, so `.actions` does not find `.small .actions`.
  const match = new RegExp(`\\n *${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{`).exec(
    source
  )
  if (!match) throw new Error(`no rule ${selector}`)
  const start = match.index + 1
  return source.slice(start, source.indexOf('}', start))
}
const mediaOf = (query: string): string => {
  const start = css.indexOf(`@media ${query} {`)
  if (start < 0) throw new Error(`no @media ${query}`)
  // The block ends at the first line that closes it at its own indentation.
  return css.slice(start, css.indexOf('\n  }\n', start))
}

describe('EventCard dimmed', () => {
  describe.each(['small', 'day'] as const)('when a %s card is dimmed', (variant) => {
    beforeEach(() => {
      setup({ variant, dimmed: true })
    })

    it('should fade its cover alone, keeping the title, host and time at full contrast', () => {
      const media = screen.getByRole('article').querySelector('[data-dimmed]')
      expect(media?.querySelector('img')).toBeTruthy()
      expect(media?.contains(screen.getByRole('link', { name: 'Poker Night' }))).toBe(false)
      expect(blockOf(css, '.media[data-dimmed]')).toContain('opacity: 0.5')
      expect(css).not.toMatch(/\.card[^{]*\{[^}]*opacity: 0\.5/)
    })
  })

  describe('when a card is not dimmed', () => {
    beforeEach(() => {
      setup({ variant: 'day' })
    })

    it('should not fade its cover', () => {
      expect(screen.getByRole('article').querySelector('[data-dimmed]')).toBeNull()
    })
  })
})

describe('EventCard motion', () => {
  const hover = mediaOf('(hover: hover) and (min-width: 768px)')
  const revealSelector =
    ".hasActions:is(:hover, :focus-within, :has(:where(.actions [aria-haspopup='menu'])[aria-expanded='true']))"
  const revealedRules = () => {
    const start = hover.indexOf(`\n    ${revealSelector} {\n`)
    if (start < 0) throw new Error('no shared reveal rule for hover, focus and open action menus')
    // Stop at the outer rule's closing brace, beyond its nested child rules.
    return hover.slice(start, hover.indexOf('\n    }', start))
  }

  describe('when a device hovers from tablet width', () => {
    it('should keep the small card in place, with no lift or glow, on hover and keyboard focus', () => {
      expect(blockOf(css, '.card')).not.toMatch(/(^|\s)(transform|box-shadow|transition)\s*:/)
      // No rule of the hover block addresses the small card itself, only its rows.
      expect(hover).not.toMatch(/\n *\.small:(hover|focus-within)[,\s]/)
    })

    it("should run every hover change on the design's 250ms ease-out", () => {
      expect(blockOf(css, '.card')).toContain('--event-card-motion-duration: 250ms')
      expect(blockOf(css, '.card')).toContain(
        '--event-card-motion: var(--event-card-motion-duration) cubic-bezier(0.25, 0.46, 0.45, 0.94)'
      )
      expect(blockOf(css, '.action')).toMatch(
        /transition:\s*background-color var\(--event-card-motion\),\s*color var\(--event-card-motion\)/
      )
    })

    it("should yield a large card's lower 64px of cover to the actions row, keeping its height", () => {
      const revealed = revealedRules()
      expect(blockOf(css, '.day .body')).toContain('min-height: var(--dcl-space-96)')
      expect(blockOf(revealed, '&.day .media')).toContain(
        'margin-bottom: calc(-1 * var(--dcl-space-64))'
      )
      expect(blockOf(revealed, '&.day .cover')).toContain(
        'height: calc(100% - var(--dcl-space-64))'
      )
      expect(blockOf(revealed, '&.day .body')).toContain('min-height: 160px')
      // The start time stays: the actions open under it.
      expect(hover).not.toMatch(/\.day[^{]*\.time[^{]*\{[^}]*opacity/)
      for (const selector of ['.day.hasActions .media', '.day.hasActions .body']) {
        expect(blockOf(hover, selector)).toContain('var(--event-card-motion)')
      }
    })

    it('should hide the waiting actions without removing them, so they stay in the accessibility tree', () => {
      expect(blockOf(hover, '.showOnHover')).not.toMatch(/visibility:\s*hidden|display:\s*none/)
      // A folded row leaves the pointer to the card link; only the actions take it back.
      expect(blockOf(css, '.day .reveal')).toContain('pointer-events: none')
      expect(blockOf(css, '.day .actions > *')).toContain('pointer-events: auto')
    })

    it("should fold a small card's host and open its 32px actions row together", () => {
      expect(blockOf(hover, '.small .action')).toMatch(/width: 32px;\s*height: 32px/)
      // A row never grows past the text column, so a long time ends in an ellipsis beside the cover.
      expect(blockOf(hover, '.reveal')).toContain('grid-template-columns: minmax(0, 1fr)')
      expect(blockOf(hover, '.reveal')).toMatch(
        /transition:\s*grid-template-rows var\(--event-card-motion\),\s*opacity var\(--event-card-motion\),\s*transform var\(--event-card-motion\)/
      )
      const waiting = blockOf(hover, '.showOnHover')
      expect(waiting).toContain('grid-template-rows: 0fr')
      expect(waiting).toContain('opacity: 0')
      expect(waiting).toContain('transform: translateY(8px)')
      const revealed = revealedRules()
      const shown = blockOf(revealed, '.showOnHover')
      expect(shown).toContain('grid-template-rows: 1fr')
      expect(shown).toContain('opacity: 1')
      const folded = blockOf(revealed, '.hideOnHover')
      expect(folded).toContain('grid-template-rows: 0fr')
      expect(folded).toContain('opacity: 0')
    })
  })

  describe('when a small card rests and opens on a device that hovers', () => {
    it('should set the text 16px over the lower edge at rest and centre it once the actions open', () => {
      // 12px over the title, in a centred column: 28px over the title and 16px under the time at rest.
      const spacer = blockOf(hover, '.small .body:has(> .reveal)::before')
      expect(spacer).toContain('height: var(--dcl-space-12)')
      expect(spacer).toContain('transition: height var(--event-card-motion)')
      expect(blockOf(revealedRules(), '&.small .body::before')).toContain('height: 0')
      expect(blockOf(css, '.small .body')).toContain('justify-content: center')
    })

    it('should keep a card with the title alone centred', () => {
      // The 12px over the title exists only beside a row that folds: none, no offset.
      expect(hover).not.toMatch(/\n *\.small \.body::before \{/)
    })

    it('should leave a folded row no room, so the open rows sit where the design draws them', () => {
      // The gap over a row is a margin inside it: a padding on the folding box would stay after it folds.
      expect(blockOf(css, '.smallTime')).toContain('margin: var(--dcl-space-8) 0 0')
      expect(blockOf(css, '.small .actions')).toContain('margin-top: var(--dcl-space-8)')
      expect(blockOf(css, '.small.isLive .actions')).toContain(
        'margin-top: calc(var(--dcl-space-12) + var(--dcl-space-8))'
      )
    })
  })

  describe('when the cover goes first', () => {
    it('should mirror the row and move the live bar to the trailing edge', () => {
      expect(blockOf(css, '.small.coverStart')).toContain('flex-direction: row-reverse')
      // Logical, like the row direction, so the bar stays on the edge away from the cover.
      expect(blockOf(css, '.small.coverStart.isLive::before')).toContain('inset-inline: auto 0')
    })

    it('should add no motion of its own, so reduced motion covers it unchanged', () => {
      // The mirrored card is a fixed layout chosen by the host, not a state: it never switches in place.
      expect(css).not.toMatch(/\.coverStart[^{]*\{[^}]*(transition|animation)/)
    })
  })

  describe('when reduced motion is requested', () => {
    const reduced = mediaOf('(prefers-reduced-motion: reduce)')

    it('should show every state at once, in place', () => {
      const rules = reduced
        .match(/([^{}]+)\{\s*transition: none;/)?.[1]
        ?.split(',')
        .map((selector) => selector.trim())
      expect(rules).toEqual(
        expect.arrayContaining([
          '.action',
          '.day.hasActions .media',
          '.day.hasActions .cover',
          '.day.hasActions .cover img',
          '.day.hasActions .body',
          '.day.hasActions .decor',
          '.small .body:has(> .reveal)::before',
          '.web::before',
          '.reveal'
        ])
      )
      expect(blockOf(reduced, '.showOnHover')).toContain('transform: none')
    })
  })

  describe('when the screen is touch-only or narrow', () => {
    it('should keep the actions shown, unmoved and under the time', () => {
      // The hidden state exists only for a device that hovers from tablet width; at rest the actions show.
      expect(blockOf(css, '.actions')).not.toMatch(/opacity|transform|position/)
      expect(blockOf(css, '.action')).toMatch(/width: 44px;\s*height: 44px/)
      expect(blockOf(css, '.day .action')).toMatch(/width: 48px;\s*height: 48px/)
      expect(blockOf(css, '.small .action')).not.toMatch(/width|height/)
      // At most the design's 135px, and a square however far it gives way.
      expect(blockOf(css, '.small .media')).toContain('flex: 0 1 135px')
      expect(blockOf(css, '.small .media')).toContain('aspect-ratio: 1')
      // The folding rows and the yielding cover exist only for a device that hovers.
      expect(blockOf(css, '.small .body')).not.toMatch(/grid-template-rows/)
      const outsideHover = css
        .replace(mediaOf('(hover: hover) and (min-width: 768px)'), '')
        .replace(mediaOf('(prefers-reduced-motion: reduce)'), '')
      expect(outsideHover).not.toMatch(/\n\s*\.(showOnHover|reveal) \{/)
      expect(outsideHover).not.toMatch(
        /margin-bottom: (?:-64px|calc\(-1 \* var\(--dcl-space-64\))|clip-path: inset\(0 0 64px/
      )
    })
  })

  describe('when a day card is drawn', () => {
    it('should draw no border, outline or inset line around it, at rest or on hover', () => {
      const outsideForced = css.replace(/@media \(forced-colors: active\) \{[\s\S]*?\n {2}\}\n/, '')
      const dayRules = [...outsideForced.matchAll(/\n *([^\n{}@]*\.day\b[^\n{}]*) \{([^}]*)\}/g)]
      expect(dayRules.length).toBeGreaterThan(0)
      for (const [, selector, body] of dayRules) {
        if (/\.day\s+\./.test(selector ?? '')) continue
        expect(body, selector).not.toMatch(/(^|\s)(border|outline|box-shadow)\s*:/)
      }
    })

    it('should give it a system-colour boundary only when forced colours drop its background', () => {
      expect(blockOf(mediaOf('(forced-colors: active)'), '.day')).toMatch(
        /outline: 1px solid CanvasText;\s*outline-offset: -1px/
      )
    })
  })

  describe('when a non-live card has its reminder on', () => {
    const surface =
      ".day:not(.isLive):has(.action[aria-pressed='true']),\n  .reminderSurface:not(.isLive):has(.action[aria-pressed='true'])"

    it('should take the Remind Me surface on a day card or a small card with reminderSurface', () => {
      expect(blockOf(css, surface)).toContain('#b02eeb')
      expect(blockOf(css, ".day .action[aria-pressed='true'],\n  .reminderSurface .action[aria-pressed='true']")).toContain(
        'var(--dcl-neutrals-snow)'
      )
    })

    it('should keep a plain small card on its own surface with a ruby glyph', () => {
      expect(css).not.toMatch(/\.(card|small)(:not\(\.isLive\))?:has\(\.action\[aria-pressed/)
      expect(blockOf(css, ".small .action[aria-pressed='true']")).toContain('var(--dcl-brand-ruby)')
    })

    it('should mark only a small card given reminderSurface', () => {
      const { container, rerender } = setup()
      expect(container.querySelector('article')?.classList.contains('reminderSurface')).toBe(false)
      rerender(<EventCard {...event} reminderSurface />)
      expect(container.querySelector('article')?.classList.contains('reminderSurface')).toBe(true)
    })
  })

  describe('when a large card is live or its reminder is on', () => {
    it('should take the Event Live surface and bar when live', () => {
      expect(blockOf(css, '.day.isLive')).toContain('#680d4a')
      expect(blockOf(css, '.day.isLive::before')).toContain('background: var(--event-card-live)')
    })

    it('should show its glyph faintly only in those two states and hide it with revealed actions', () => {
      expect(blockOf(css, '.decor')).toContain('display: none')
      expect(blockOf(css, '.decor')).toContain('opacity: 0.1')
      expect(
        blockOf(css, ".day.isLive .decor,\n  .day:has(.action[aria-pressed='true']) .decor")
      ).toContain('display: block')
      expect(blockOf(revealedRules(), '&.day .decor')).toContain('opacity: 0')
    })
  })

  describe('when a small card is live', () => {
    it('should mark it with its surface and a 5px live bar', () => {
      expect(blockOf(css, '.small.isLive')).toContain('#680d4a')
      // The design's feedback/live red, named once for the bars and the LIVE tags.
      expect(blockOf(css, '.isLive')).toContain('--event-card-live: #f00')
      const bar = blockOf(css, '.small.isLive::before')
      expect(bar).toContain('width: 5px')
      expect(bar).toContain('background: var(--event-card-live)')
    })

    it("should draw its LIVE glyph and its count as the design's 26px tags", () => {
      expect(blockOf(css, '.small .live')).toMatch(/width: 26px;\s*height: 26px/)
      expect(blockOf(css, '.small .live')).toContain('background: var(--event-card-live)')
      const count = blockOf(css, '.small .players')
      expect(count).toContain('height: 26px')
      expect(count).toContain('padding: 0 6px')
      expect(count).toContain('font-size: var(--dcl-font-size-body-sm-strong)')
      expect(blockOf(css, '.small .players svg')).toMatch(/width: 16px;\s*height: 16px/)
    })
  })

  describe('when a small card is drawn', () => {
    it('should keep its title to one line that ends in an ellipsis', () => {
      const title = blockOf(css, '.smallTitle')
      expect(title).toContain('white-space: nowrap')
      expect(title).toContain('text-overflow: ellipsis')
      expect(title).toContain('overflow: hidden')
      expect(title).not.toContain('line-clamp')
    })

    it("should give its host the design's 20px line", () => {
      expect(blockOf(css, '.smallBy')).toContain('line-height: 20px')
    })

    it("should draw its time as the design's tag, 24px tall and 26px from tablet width", () => {
      const time = blockOf(css, '.smallTime')
      expect(time).toContain('height: var(--dcl-space-24)')
      expect(time).toContain('padding: 0 var(--dcl-space-8)')
      expect(time).toContain('border-radius: var(--dcl-radius-sm)')
      expect(blockOf(mediaOf('(min-width: 768px)'), '.smallTime')).toContain('height: 26px')
    })
  })
})

describe('EventCard Live Now appearance', () => {
  describe('when the day card renders a place with the live appearance', () => {
    beforeEach(() => {
      render(<EventCard title="Genesis Plaza" href="/places/0,0" variant="day" appearance="live" />)
    })

    it('should draw the live surface without identifying the place as a live event', () => {
      expect(screen.getByRole('article')).toHaveClass('isLive')
      expect(screen.queryByText('LIVE', { exact: true })).toBeNull()
    })
  })
})

describe('EventCard attendees', () => {
  const people = ['ada', 'bob', 'cy', 'di', 'ed'].map((id) => ({
    id,
    name: id,
    avatarUrl: `/faces/${id}.png`
  }))

  describe('when a live day card has five attendees and a label for them', () => {
    beforeEach(() => {
      setup({ variant: 'day', live: true, attendees: { label: 'Event attendees', people } })
    })

    it('should show the first three faces and count the rest', () => {
      const group = screen.getByRole('group', { name: 'Event attendees' })
      expect(
        [...group.querySelectorAll('img')].map((img) => img.getAttribute('src'))
      ).toEqual(['/faces/ada.png', '/faces/bob.png', '/faces/cy.png'])
      expect(group).toHaveTextContent('+2')
    })
  })

  describe('when the card has three attendees or fewer', () => {
    beforeEach(() => {
      setup({ variant: 'day', attendees: { label: 'Event attendees', people: people.slice(0, 3) } })
    })

    it('should show every face with no remainder', () => {
      const group = screen.getByRole('group', { name: 'Event attendees' })
      expect(group.querySelectorAll('img')).toHaveLength(3)
      expect(group).not.toHaveTextContent('+')
    })
  })

  describe('when the attendee list is empty', () => {
    beforeEach(() => {
      setup({ variant: 'day', attendees: { label: 'Event attendees', people: [] } })
    })

    it('should not show an empty group', () => {
      expect(screen.queryByRole('group')).toBeNull()
    })
  })
})

describe('EventCard web', () => {
  const onOpen = vi.fn()

  beforeEach(() => {
    render(
      <EventCard
        variant="web"
        title="Takeover Tuesdays"
        href="/events?id=t"
        image="https://example.org/t.webp"
        onOpen={onOpen}
      />
    )
  })

  afterEach(() => {
    vi.resetAllMocks()
  })

  it('should be one link named by the artwork, with no heading or text of its own', () => {
    const link = screen.getByRole('link', { name: 'Takeover Tuesdays' })
    expect(link).toHaveAttribute('href', '/events?id=t')
    expect(screen.getByRole('img', { name: 'Takeover Tuesdays' })).toHaveAttribute(
      'src',
      'https://example.org/t.webp'
    )
    expect(screen.queryByRole('heading')).toBeNull()
  })

  it('should call onOpen when the card is followed', () => {
    fireEvent.click(screen.getByRole('link'))
    expect(onOpen).toHaveBeenCalledTimes(1)
  })

  it('should frame a 16:9 artwork and fade the Cerise ring in on hover and keyboard focus', () => {
    expect(blockOf(css, '.webImage')).toContain('aspect-ratio: 16 / 9')
    expect(blockOf(css, '.web::before')).toContain('background: var(--dcl-gradient-cerise)')
    expect(blockOf(css, '.web::before')).toContain('opacity: 0')
    expect(blockOf(css, '.web::before')).toContain('transition: opacity var(--event-card-motion)')
    expect(css).toMatch(/\.web:hover::before,\s*\.web:has\(\.link:focus-visible\)::before\s*\{\s*opacity: 1;/)
  })

  it('should draw its keyboard focus inside the card, where a clipping carousel keeps it visible', () => {
    expect(blockOf(css, '.web:has(.link:focus-visible)')).toContain('outline-offset: -2px')
  })
})
