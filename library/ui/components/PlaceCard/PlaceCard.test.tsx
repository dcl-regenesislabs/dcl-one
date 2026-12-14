import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fireEvent, render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { PlaceCard, type PlaceCardLinkProps } from './PlaceCard'

const place = {
  title: 'Genesis Plaza',
  href: '/places/genesis',
  jumpHref: 'decentraland://?position=0,0',
  image: 'https://example.org/cover "1".png',
  coords: '0,0',
  players: 12
}
const setup = (props: Parameters<typeof PlaceCard>[0] = {}) => render(<PlaceCard {...place} {...props} />)

describe('PlaceCard', () => {
  describe('when rendered with a place', () => {
    it('links the title to the place page', () => {
      setup()
      expect(screen.getByRole('link', { name: 'Genesis Plaza' })).toHaveAttribute(
        'href',
        '/places/genesis'
      )
    })

    it('links JUMP IN to the Explorer deep link', () => {
      setup()
      expect(screen.getByRole('link', { name: 'Jump in' })).toHaveAttribute(
        'href',
        'decentraland://?position=0,0'
      )
    })

    it('shows the presence count and the coordinates', () => {
      setup()
      expect(screen.getByText('12')).toBeInTheDocument()
      expect(screen.getByText('0,0')).toBeInTheDocument()
      expect(screen.getByTestId('PermIdentityRoundedIcon')).toBeInTheDocument()
    })

    it('paints the cover with the image URL escaped', () => {
      const { container } = setup()
      const cover = container.querySelector<HTMLElement>('[style*="--cover"]')
      expect(cover?.style.getPropertyValue('--cover')).toBe(
        'url("https://example.org/cover %221%22.png")'
      )
    })

    it('escapes every character that ends a CSS string', () => {
      const { container } = setup({ image: 'https://example.org/a\nb\rc\fd\\e.png' })
      const cover = container.querySelector<HTMLElement>('[style*="--cover"]')
      expect(cover?.style.getPropertyValue('--cover')).toBe(
        'url("https://example.org/a%0Ab%0Dc%0Cd%5Ce.png")'
      )
    })
  })

  describe('when nobody is in the place', () => {
    it('hides the presence count', () => {
      setup({ players: 0 })
      expect(screen.queryByTestId('PermIdentityRoundedIcon')).not.toBeInTheDocument()
    })
  })

  describe('when the place is live and featured', () => {
    it('shows LIVE with the event name and the Featured badge', () => {
      setup({ live: true, liveEventName: 'Party', featured: true })
      expect(screen.getByText('LIVE')).toHaveAttribute('title', 'Party')
      expect(screen.getByText('Featured')).toBeInTheDocument()
    })
  })

  describe('when the labels are given', () => {
    it('shows them in place of LIVE and By', () => {
      setup({ live: true, liveLabel: 'EN VIVO', byLabel: 'Por', creator: { name: 'Ana' } })
      expect(screen.getByText('EN VIVO')).toBeInTheDocument()
      expect(screen.queryByText('LIVE')).not.toBeInTheDocument()
      expect(screen.getByText(/^Por/)).toBeInTheDocument()
      expect(screen.queryByText(/^By/)).not.toBeInTheDocument()
    })
  })

  describe('when the creator has a profile', () => {
    it('links the creator name to the profile', () => {
      setup({ creator: { name: 'Ana', profileHref: '/profile/0xabc' } })
      expect(screen.getByRole('link', { name: 'Ana' })).toHaveAttribute('href', '/profile/0xabc')
      expect(screen.getByText(/By/)).toBeInTheDocument()
    })
  })

  describe('when the creator has no profile', () => {
    it('shows the name as text', () => {
      setup({ creator: { name: 'Ana' } })
      expect(screen.queryByRole('link', { name: 'Ana' })).not.toBeInTheDocument()
      expect(screen.getByText('Ana')).toBeInTheDocument()
    })
  })

  describe('when the place page and the deep link are not given', () => {
    it.each(['grid', 'live'] as const)('shows the %s title as text and no JUMP IN', (variant) => {
      render(<PlaceCard variant={variant} title="Genesis Plaza" />)
      expect(screen.getByText('Genesis Plaza')).toBeInTheDocument()
      expect(screen.queryByRole('link')).not.toBeInTheDocument()
      expect(screen.queryByText('Jump in')).not.toBeInTheDocument()
    })
  })

  describe('when a router link is passed', () => {
    it('renders the title with it and reports the open', () => {
      const onOpen = vi.fn()
      const Link = ({ to, className, onClick, children }: PlaceCardLinkProps) => (
        <a
          data-router="yes"
          className={className}
          href={to}
          onClick={(event) => {
            event.preventDefault()
            onClick?.(event)
          }}
        >
          {children}
        </a>
      )
      setup({ Link, onOpen })
      const title = screen.getByRole('link', { name: 'Genesis Plaza' })
      expect(title).toHaveAttribute('data-router', 'yes')
      fireEvent.click(title)
      expect(onOpen).toHaveBeenCalledTimes(1)
    })
  })

  describe('when the title link has keyboard focus', () => {
    it('keeps JUMP IN reachable after it in the tab order', () => {
      setup()
      const links = screen.getAllByRole('link').map((link) => link.textContent)
      expect(links).toEqual(['Genesis Plaza', 'Jump in'])
    })
  })

  describe('when rendered as the live rail card', () => {
    it('links the title and JUMP IN and leaves the coordinates out', () => {
      setup({ variant: 'live', creator: { name: 'Ana' } })
      expect(screen.getByRole('link', { name: 'Genesis Plaza' })).toHaveAttribute(
        'href',
        '/places/genesis'
      )
      expect(screen.getByRole('link', { name: 'Jump in' })).toBeInTheDocument()
      expect(screen.queryByText('0,0')).not.toBeInTheDocument()
      expect(screen.getByText('Ana')).toBeInTheDocument()
    })

    it('shows the presence count when asked even with nobody in', () => {
      setup({ variant: 'live', players: 0, showPlayers: true })
      expect(screen.getByTestId('PermIdentityRoundedIcon')).toBeInTheDocument()
    })

    it('paints the cover on the media box', () => {
      const { container } = setup({ variant: 'live' })
      expect(container.querySelectorAll('[style*="--cover"]')).toHaveLength(1)
    })
  })

  describe('when loading', () => {
    it('marks the card busy and renders no link', () => {
      const { container } = render(<PlaceCard loading />)
      expect(container.firstElementChild).toHaveAttribute('aria-busy', 'true')
      expect(screen.queryByRole('link')).not.toBeInTheDocument()
    })

    it('names the loading card for assistive technology', () => {
      const { rerender } = render(<PlaceCard loading />)
      expect(screen.getByRole('progressbar', { name: 'Loading' })).toHaveAttribute('aria-busy', 'true')
      rerender(<PlaceCard loading loadingLabel="Loading place" />)
      expect(screen.getByRole('progressbar', { name: 'Loading place' })).toBeInTheDocument()
    })
  })

  describe('when the caller handles its clicks', () => {
    it.each(['grid', 'live'] as const)(
      'hands the %s title click to onOpen, so it can open the place in place',
      (variant) => {
        const onOpen = vi.fn((click: { preventDefault: () => void }) => click.preventDefault())
        setup({ variant, onOpen })
        expect(fireEvent.click(screen.getByRole('link', { name: 'Genesis Plaza' }))).toBe(false)
        expect(onOpen).toHaveBeenCalledOnce()
      }
    )

    it.each(['grid', 'live'] as const)('hands the %s JUMP IN click to onJumpIn', (variant) => {
      const onJumpIn = vi.fn((click: { preventDefault: () => void }) => click.preventDefault())
      setup({ variant, onJumpIn })
      expect(fireEvent.click(screen.getByRole('link', { name: 'Jump in' }))).toBe(false)
      expect(onJumpIn).toHaveBeenCalledOnce()
    })

    it('follows JUMP IN without onJumpIn', () => {
      setup({ variant: 'live' })
      expect(fireEvent.click(screen.getByRole('link', { name: 'Jump in' }))).toBe(true)
    })
  })

  describe('when the host opens and travels without links', () => {
    let onSelect: ReturnType<typeof vi.fn<() => void>>
    let onTravel: ReturnType<typeof vi.fn<() => void>>
    let onShare: ReturnType<typeof vi.fn<() => void>>

    beforeEach(() => {
      onSelect = vi.fn()
      onTravel = vi.fn()
      onShare = vi.fn()
      setup({
        product: 'explorer',
        href: undefined,
        jumpHref: undefined,
        openAction: onSelect,
        jumpAction: onTravel,
        jumpAccessibleLabel: 'Jump in to Genesis Plaza',
        rating: 0,
        friends: <span>Friends here</span>,
        actions: <button onClick={onShare}>Share place</button>
      })
    })

    it('should run the host actions independently', () => {
      fireEvent.click(screen.getByRole('button', { name: 'Genesis Plaza' }))
      fireEvent.click(screen.getByRole('button', { name: 'Jump in to Genesis Plaza' }))
      fireEvent.click(screen.getByRole('button', { name: 'Share place' }))
      expect(onSelect).toHaveBeenCalledOnce()
      expect(onTravel).toHaveBeenCalledOnce()
      expect(onShare).toHaveBeenCalledOnce()
    })

    it('should show a known zero rating and the supplied friends', () => {
      expect(screen.getByText('0%')).toBeVisible()
      expect(screen.getByText('Friends here')).toBeVisible()
    })
  })

  describe('when travel is blocked', () => {
    let onTravel: ReturnType<typeof vi.fn<() => void>>

    beforeEach(() => {
      onTravel = vi.fn()
      setup({ jumpHref: undefined, jumpAction: onTravel, jumpDisabled: true })
    })

    it('should keep the travel control disabled', () => {
      const button = screen.getByRole('button', { name: 'Jump in' })
      expect(button).toBeDisabled()
      fireEvent.click(button)
      expect(onTravel).not.toHaveBeenCalled()
    })
  })

  describe('when a place is invite-only', () => {
    beforeEach(() => {
      setup({ access: 'no-access', accessLabel: 'Invited only' })
    })

    it('should show the restriction and withhold the travel link', () => {
      expect(screen.getByText('Invited only')).toBeVisible()
      expect(screen.queryByRole('link', { name: 'Jump in' })).not.toBeInTheDocument()
    })
  })

  describe('when the host provides a password action', () => {
    let openPassword: ReturnType<typeof vi.fn<() => void>>

    beforeEach(() => {
      openPassword = vi.fn()
      setup({
        access: 'password',
        accessLabel: 'Password protected',
        accessAction: <button onClick={openPassword}>Enter password</button>
      })
    })

    it('should call the password action without exposing direct travel', () => {
      expect(screen.queryByRole('link', { name: 'Jump in' })).not.toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: 'Enter password' }))
      expect(openPassword).toHaveBeenCalledOnce()
    })
  })

  describe('when it is the page\'s first card', () => {
    it('preloads the cover at high priority', () => {
      setup({ variant: 'live', priority: true })
      const hint = document.head.querySelector('link[rel="preload"][as="image"]')
      expect(hint).toHaveAttribute('fetchpriority', 'high')
    })
  })

  describe('when the presence count has a label', () => {
    it('names the count for assistive technology and hides the bare number', () => {
      setup({ variant: 'live', players: 12, playersLabel: '12 online' })
      expect(screen.getByText('12 online')).toBeInTheDocument()
      expect(screen.getByText('12')).toHaveAttribute('aria-hidden', 'true')
    })

    it('shows the bare number without a label', () => {
      setup({ variant: 'live', players: 12 })
      expect(screen.getByText('12')).not.toHaveAttribute('aria-hidden')
      expect(screen.queryByText('12 online')).toBeNull()
    })

    it('shows no count when it is hidden, even with a label', () => {
      setup({ variant: 'live', players: 0, showPlayers: false, playersLabel: '0 online' })
      expect(screen.queryByText('0 online')).toBeNull()
    })
  })
})

// Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
const css = readFileSync(join(process.cwd(), 'components/PlaceCard/PlaceCard.module.css'), 'utf8')
const mediaOf = (query: string): string => {
  const start = css.indexOf(`@media ${query} {`)
  if (start < 0) throw new Error(`no @media ${query}`)
  return css.slice(start, css.indexOf('\n  }\n', start))
}

describe('PlaceCard live motion', () => {
  it('slides JUMP IN up over the By row on hover and keyboard focus', () => {
    expect(css).toMatch(/\.liveJump \{[^}]*opacity: 0;\s*transform: translateY\(calc\(100% \+ min\(3\.948cqw, 16px\)\)\)/)
    expect(css).toMatch(/\.liveCard:hover \.liveJump,\s*\.liveCard:focus-within \.liveJump \{\s*opacity: 1;\s*transform: translateY\(0\)/)
  })

  it('keeps the By row and JUMP IN shown, unmoved, on a touch screen of any width', () => {
    const touch = mediaOf('(max-width: 990.98px), (hover: none)')
    expect(touch).toMatch(/\.liveJump \{[^}]*opacity: 1;[^}]*transform: none;[^}]*pointer-events: auto/)
    expect(touch).toMatch(/\.liveBy,[^{]*\{[^}]*position: static;[^}]*opacity: 1/)
  })

  it('leaves the By row tappable on a touch screen, where a tap leaves the card hovered', () => {
    const touch = mediaOf('(max-width: 990.98px), (hover: none)')
    expect(touch).toMatch(/\.liveBy,[^{]*\.liveCard:hover \.liveBy[^{]*\{[^}]*pointer-events: auto/)
  })

  it('still hands the By row to JUMP IN on a hovering desktop', () => {
    expect(css).toMatch(/\.liveCard:hover \.liveBy:has\(\+ \.liveJump\),\s*\.liveCard:focus-within \.liveBy:has\(\+ \.liveJump\) \{\s*opacity: 0;\s*pointer-events: none;/)
  })

  it('reveals the live rail controls immediately under reduced motion', () => {
    expect(css).toMatch(/@media \(prefers-reduced-motion: reduce\) \{\s*\.liveBy,\s*\.liveJump \{\s*transition: none;\s*\}\s*\.liveJump \{\s*transform: none;/)
  })
})

describe('PlaceCard keepDetails', () => {
  it('keeps the creator, rating and coordinates in the tree beside the revealed actions', () => {
    const { container } = setup({ product: 'explorer', keepDetails: true, rating: 90, creator: { name: 'Mojito' }, actions: <button type="button">Like</button> })
    expect(container.querySelector('[data-access]')?.className).toMatch(/keepDetails/)
    expect(screen.getByText('90%')).toBeInTheDocument()
    expect(screen.getByText('Mojito')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Like' })).toBeInTheDocument()
  })

  it('opens the actions beneath the details instead of swapping them out, at a fixed card height', () => {
    expect(css).toMatch(/\.keepDetails:has\(\.reveal\) \{\s*block-size: var\(--card-height\);/)
    expect(css).toMatch(/\.keepDetails \.meta:has\(\+ \.reveal\) \{[^}]*opacity: 1;/)
    expect(css).toMatch(/\.keepDetails:is\(:hover, :focus-within\)[^{]*\.swap:has\(\.reveal\)[^{]*\{\s*grid-template-rows: auto 1fr;/)
  })

  it('leaves other cards as they were', () => {
    const { container } = setup({ product: 'explorer' })
    expect(container.querySelector('[data-access]')?.className).not.toMatch(/keepDetails/)
  })
})
