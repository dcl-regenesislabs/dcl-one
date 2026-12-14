import { readFileSync } from 'node:fs'
import type { ReactElement } from 'react'
import { join } from 'node:path'
import { fireEvent, render, screen, within, type RenderResult } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import {
  ShopCard,
  ShopCardFavorite,
  ShopCardPrice,
  ShopCardSkeleton,
  ShopDiscountBadge,
  type ShopCardLinkProps
} from './ShopCard'

const item = { name: 'Golden Armor', image: 'https://example.org/armor.png', rarity: 'epic' }
const setup = (props: Partial<Parameters<typeof ShopCard>[0]> = {}) =>
  render(<ShopCard {...item} {...props} />)

describe('ShopCard', () => {
  let container: HTMLElement

  afterEach(() => {
    vi.restoreAllMocks()
    vi.resetAllMocks()
  })

  describe('when rendered with an item', () => {
    beforeEach(() => {
      ;({ container } = setup())
    })

    it('should show its name', () => {
      expect(screen.getByText('Golden Armor')).toBeInTheDocument()
    })

    it('should show its rarity label', () => {
      expect(screen.getByText('epic')).toBeInTheDocument()
    })

    it('should show its image', () => {
      expect(container.querySelector('img')).toHaveAttribute('src', 'https://example.org/armor.png')
    })

    it('should tint the card by its rarity', () => {
      expect(screen.getByRole('article')).toHaveAttribute('data-rarity', 'epic')
    })
  })

  it('tints mixed-case feed values and uses the supplied rarity label', () => {
    setup({ rarity: 'Epic', rarityLabel: 'Épico' })
    expect(screen.getByRole('article')).toHaveAttribute('data-rarity', 'epic')
    expect(screen.getByText('Épico')).toBeVisible()
  })

  it('exposes the catalogue title, slots and host attributes without duplicating artwork or creators', () => {
    setup({
      variant: 'catalogue',
      'data-testid': 'asset',
      'data-mode': 'view',
      creator: { name: 'Unused' },
      subtitle: 'Edition 2',
      artwork: <img src="/optimized.webp" alt="" />,
      mediaBadges: 'Three listings',
      favorite: <button type="button">Save item</button>,
      compactAction: <button type="button">Add one</button>,
      footer: 'Only two remain'
    })
    expect(screen.getByRole('article')).toHaveAttribute('data-mode', 'view')
    expect(screen.getByTestId('asset-name')).toHaveTextContent('Golden Armor')
    expect(screen.getByTestId('asset-media').querySelectorAll('img')).toHaveLength(1)
    expect(screen.getByTestId('asset-media')).toHaveTextContent('Three listings')
    expect(screen.queryByText('Unused')).not.toBeInTheDocument()
    expect(screen.getByText('Edition 2')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Save item' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Add one' })).toBeInTheDocument()
    expect(screen.getByText('Only two remain')).toBeInTheDocument()
  })

  describe('when rendered with a creator', () => {
    beforeEach(() => {
      setup({
        creator: { name: 'Alice', picture: 'https://example.org/alice.png', color: '#ff8362' }
      })
    })

    it("should show the creator's colour", () => {
      expect(screen.getByText('Alice').style.getPropertyValue('--creator-color')).toBe('#ff8362')
    })

    it("should show the creator's face", () => {
      expect(screen.getByText('Alice').previousElementSibling).toHaveAttribute(
        'src',
        'https://example.org/alice.png'
      )
    })
  })

  describe('when rendered with a price, badges, a category glyph and a discount', () => {
    beforeEach(() => {
      setup({
        price: <ShopCardPrice kind="credits" amount="120" />,
        badges: <span role="img" aria-label="Unisex" />,
        categoryIcon: <svg data-testid="glyph" />,
        discount: '-20%'
      })
    })

    it('should show the price', () => {
      expect(screen.getByText(/Price:/).parentElement).toHaveTextContent('Price: 120 credits')
    })

    it('should show the badges', () => {
      expect(screen.getByRole('img', { name: 'Unisex' })).toBeInTheDocument()
    })

    it('should show the category glyph', () => {
      expect(screen.getByTestId('glyph')).toBeInTheDocument()
    })

    it('should show the discount', () => {
      expect(screen.getByText('-20%').parentElement).toHaveTextContent('🔥-20%')
    })

    it('should keep the flame out of the accessible text', () => {
      expect(screen.getByText('🔥')).toHaveAttribute('aria-hidden', 'true')
    })

  })

  describe('when the price is set at the start of its row', () => {
    it('should mark the row so the price leads it, as the NAMEs card draws it', () => {
      setup({ price: <ShopCardPrice kind="mana" network="ethereum" amount="250" />, priceAlign: 'start' })
      expect(screen.getByText(/Price:/).closest('[data-price-align]')).toHaveAttribute('data-price-align', 'start')
    })

    it('should leave the row unmarked by default', () => {
      setup({ price: <ShopCardPrice kind="mana" network="ethereum" amount="250" /> })
      expect(screen.getByText(/Price:/).closest('[data-price-align]')).toBeNull()
    })
  })

  describe('when the rarity is missing', () => {
    beforeEach(() => {
      setup({ rarity: undefined })
    })

    it('should draw the card as base', () => {
      expect(screen.getByRole('article')).toHaveAttribute('data-rarity', 'base')
    })

    it('should show no rarity label', () => {
      expect(screen.queryByText('epic')).toBeNull()
    })
  })

  describe('when the rarity is unknown', () => {
    beforeEach(() => {
      setup({ rarity: 'legacy' })
    })

    it('should draw the card as base', () => {
      expect(screen.getByRole('article')).toHaveAttribute('data-rarity', 'base')
    })

    it('should still name the rarity', () => {
      expect(screen.getByText('legacy')).toBeInTheDocument()
    })
  })

  describe('when the image is missing or fails', () => {
    describe('and there is no image', () => {
      beforeEach(() => {
        ;({ container } = setup({
          image: undefined,
          placeholder: <svg data-testid="name-glyph" />
        }))
      })

      it('should render no image', () => {
        expect(container.querySelector('img')).toBeNull()
      })

      it('should show the placeholder', () => {
        expect(screen.getByTestId('name-glyph')).toBeInTheDocument()
      })
    })

    describe('and the image fails with a placeholder', () => {
      beforeEach(() => {
        ;({ container } = setup({ placeholder: <svg data-testid="name-glyph" /> }))
        fireEvent.error(container.querySelector('img') as HTMLImageElement)
      })

      it('should drop the failed image', () => {
        expect(container.querySelector('img')).toBeNull()
      })

      it('should show the placeholder', () => {
        expect(screen.getByTestId('name-glyph')).toBeInTheDocument()
      })
    })

    describe('and the image fails without a placeholder', () => {
      let rerender: RenderResult['rerender']

      beforeEach(() => {
        ;({ container, rerender } = setup())
        fireEvent.error(container.querySelector('img') as HTMLImageElement)
      })

      it('should leave the thumbnail empty', () => {
        expect(container.querySelector('img')).toBeNull()
      })

      describe('and a new image is given', () => {
        beforeEach(() => {
          rerender(<ShopCard {...item} image="https://example.org/armor-2.png" />)
        })

        it('should try the new image', () => {
          expect(container.querySelector('img')).toHaveAttribute(
            'src',
            'https://example.org/armor-2.png'
          )
        })
      })
    })

    describe('and the image failed before the page hydrated', () => {
      beforeEach(() => {
        vi.spyOn(HTMLImageElement.prototype, 'complete', 'get').mockReturnValue(true)
        vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(0)
        ;({ container } = setup({ placeholder: <svg data-testid="name-glyph" /> }))
      })

      it('should drop the image', () => {
        expect(container.querySelector('img')).toBeNull()
      })

      it('should show the placeholder', () => {
        expect(screen.getByTestId('name-glyph')).toBeInTheDocument()
      })
    })

    describe('and the creator has no picture', () => {
      beforeEach(() => {
        ;({ container } = setup({ creator: { name: 'Alice' } }))
      })

      it('should show the blank face', () => {
        expect(container.querySelectorAll('img')).toHaveLength(1)
      })
    })

    describe('and the creator picture fails', () => {
      beforeEach(() => {
        ;({ container } = setup({
          creator: { name: 'Alice', picture: 'https://example.org/alice.png' }
        }))
        fireEvent.error(screen.getByText('Alice').previousElementSibling as HTMLImageElement)
      })

      it('should drop the creator picture', () => {
        expect(container.querySelectorAll('img')).toHaveLength(1)
      })

      it('should show the blank face', () => {
        expect(screen.getByText('Alice').previousElementSibling?.tagName).toBe('SPAN')
      })
    })
  })

  describe('when an image URL is not safe to load', () => {
    describe.each([
      'http://example.org/armor.png',
      'javascript:alert(1)',
      '//example.org/armor.png',
      'https://u:p@example.org/a.png'
    ])('and the thumbnail is %s', (image) => {
      beforeEach(() => {
        ;({ container } = setup({ image, placeholder: <svg data-testid="name-glyph" /> }))
      })

      it('should drop the thumbnail for the placeholder', () => {
        expect(container.querySelector('img')).toBeNull()
        expect(screen.getByTestId('name-glyph')).toBeInTheDocument()
      })
    })

    describe('and the thumbnail is root-relative', () => {
      beforeEach(() => {
        ;({ container } = setup({ image: '/images/armor.png' }))
      })

      it('should keep the thumbnail', () => {
        expect(container.querySelector('img')).toHaveAttribute('src', '/images/armor.png')
      })
    })

    describe('and the creator picture is unsafe', () => {
      beforeEach(() => {
        ;({ container } = setup({
          creator: { name: 'Alice', picture: 'http://example.org/alice.png' }
        }))
      })

      it('should draw the blank face', () => {
        expect(container.querySelectorAll('img')).toHaveLength(1)
      })
    })
  })

  describe('when it has an href', () => {
    describe('and no heading level', () => {
      beforeEach(() => {
        setup({ href: '/shop/item/0xabc/1' })
      })

      it('should link the whole card, named by the item', () => {
        expect(screen.getByRole('link', { name: 'Golden Armor' })).toHaveAttribute(
          'href',
          '/shop/item/0xabc/1'
        )
      })

      it('should render no button', () => {
        expect(screen.queryByRole('button')).toBeNull()
      })
    })

    describe('and a heading level', () => {
      beforeEach(() => {
        ;({ container } = setup({ href: '/shop/item/0xabc/1', headingLevel: 3 }))
      })

      it('should make the name the link, inside the heading', () => {
        const heading = screen.getByRole('heading', { level: 3, name: 'Golden Armor' })
        expect(within(heading).getByRole('link', { name: 'Golden Armor' })).toBeInTheDocument()
      })

      it('should keep one link in the tab order', () => {
        expect(screen.getAllByRole('link')).toHaveLength(1)
      })

      it('should add the same link as a hidden, empty full-card pointer target', () => {
        // The full-card pointer target: the same link, out of the tab order and the accessibility tree.
        const anchors = container.querySelectorAll('a')
        expect(anchors).toHaveLength(2)
        const target = [...anchors].find((a) => a.getAttribute('aria-hidden') === 'true')
        expect(target).toHaveAttribute('tabindex', '-1')
        expect(target).toHaveAttribute('href', '/shop/item/0xabc/1')
        expect(target).toBeEmptyDOMElement()
      })
    })

    describe('and a heading level and actions', () => {
      beforeEach(() => {
        setup({
          href: '/shop/item/0xabc/1',
          headingLevel: 3,
          actions: <button type="button">Buy</button>
        })
      })

      it('should put the heading before the link it holds, so a heading jump lands on the card link', () => {
        const link = screen.getByRole('link', { name: 'Golden Armor' })
        const buy = screen.getByRole('button', { name: 'Buy' })
        expect(link.compareDocumentPosition(buy) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
      })
    })

    describe('and a router link component', () => {
      let RouterLink: Mock<(props: ShopCardLinkProps) => ReactElement>

      beforeEach(() => {
        RouterLink = vi.fn(({ href, ...rest }: ShopCardLinkProps) => (
          <a data-router="" href={href} {...rest} />
        ))
        setup({ href: '/shop/item/0xabc/1', linkComponent: RouterLink })
      })

      it('should render the link through the router link', () => {
        expect(screen.getByRole('link', { name: 'Golden Armor' })).toHaveAttribute('data-router')
        expect(RouterLink).toHaveBeenCalled()
      })
    })
  })

  describe('when it is selectable', () => {
    let onSelect: Mock<() => void>

    beforeEach(() => {
      onSelect = vi.fn()
    })

    describe('and it is selected', () => {
      let hit: HTMLElement

      beforeEach(() => {
        setup({ onSelect, selected: true })
        hit = screen.getByRole('button', { name: 'Golden Armor' })
      })

      it('should be a pressed toggle button', () => {
        expect(hit).toHaveAttribute('aria-pressed', 'true')
      })

      it('should report a press', () => {
        fireEvent.click(hit)
        expect(onSelect).toHaveBeenCalledOnce()
      })
    })

    describe('and the card is pressed anywhere', () => {
      let target: HTMLButtonElement

      beforeEach(() => {
        ;({ container } = setup({ onSelect }))
        target = container.querySelector('button[aria-hidden="true"]') as HTMLButtonElement
      })

      it('should expose a single button', () => {
        expect(screen.getAllByRole('button')).toHaveLength(1)
      })

      it('should keep the pointer target out of the tab order', () => {
        expect(target).toHaveAttribute('tabindex', '-1')
      })

      it('should toggle through the hidden pointer target', () => {
        fireEvent.click(target)
        expect(onSelect).toHaveBeenCalledOnce()
      })
    })

    describe('and picking it does something of its own', () => {
      beforeEach(() => {
        setup({ onSelect, selectLabel: 'Play Golden Armor' })
      })

      it('should name its control by that, without a pressed state, and report a press', () => {
        const control = screen.getByRole('button', { name: 'Play Golden Armor' })
        expect(control).not.toHaveAttribute('aria-pressed')
        fireEvent.click(control)
        expect(onSelect).toHaveBeenCalledOnce()
      })
    })

    describe('and it also has an href', () => {
      beforeEach(() => {
        setup({ href: '/shop/item/0xabc/1', onSelect, selected: true })
      })

      it('should link rather than toggle', () => {
        expect(screen.getByRole('link', { name: 'Golden Armor' })).not.toHaveAttribute(
          'aria-pressed'
        )
        expect(screen.queryByRole('button')).toBeNull()
      })
    })
  })

  describe('when it has neither onSelect nor href', () => {
    describe('and it is selected', () => {
      beforeEach(() => {
        setup({ selected: true })
      })

      it('should have no control', () => {
        expect(screen.queryByRole('button')).toBeNull()
      })
    })

    describe('and it is not selected', () => {
      beforeEach(() => {
        setup()
      })

      it('should have no button', () => {
        expect(screen.queryByRole('button')).toBeNull()
      })

      it('should have no link', () => {
        expect(screen.queryByRole('link')).toBeNull()
      })
    })
  })

  describe('when it has a heading level', () => {
    beforeEach(() => {
      setup({ headingLevel: 3 })
    })

    it('should name the card by a heading of that level', () => {
      expect(screen.getByRole('heading', { level: 3, name: 'Golden Armor' })).toBeInTheDocument()
    })
  })

  describe('when it has no heading level', () => {
    beforeEach(() => {
      setup()
    })

    it('should have no heading', () => {
      expect(screen.queryByRole('heading')).toBeNull()
    })
  })

  describe('when it has actions', () => {
    beforeEach(() => {
      setup({ actions: <button type="button">Buy</button> })
    })

    it('should render them in the card, reachable by keyboard', () => {
      expect(screen.getByRole('button', { name: 'Buy' })).toBeInTheDocument()
    })
  })
})

describe('ShopCard flap size and status price', () => {
  it('draws the regular flap and an amount price by default', () => {
    const { container } = setup({ categoryIcon: <svg />, price: '25' })
    expect(screen.getByRole('article')).not.toHaveAttribute('data-flap')
    expect(container.querySelector('[data-price-status]')).toBeNull()
  })

  it('marks the large flap and a status price for its styles', () => {
    const { container } = setup({ categoryIcon: <svg />, flapSize: 'large', price: 'Not for sale', priceStatus: true })
    expect(screen.getByRole('article')).toHaveAttribute('data-flap', 'large')
    expect(container.querySelector('[data-price-status]')).toHaveTextContent('Not for sale')
  })

  it("sizes the large flap as the design's size=large CategoryFlap, at any width", () => {
    const flap = blockOf(css, ".card[data-flap='large'] .flap")
    expect(flap).toContain('width: 74.47px')
    expect(flap).toContain('height: 74.2px')
    expect(blockOf(css, ".card[data-flap='large'] .flapIcon")).toContain('width: 26px')
    // not behind the viewport query the catalogue's large flap waits on
    expect(mediaOf('min-width: 721px')).not.toContain("data-flap='large'")
  })

  it('lets a status price take the room the tags leave, never under its longest word, the tags keeping their width', () => {
    expect(blockOf(css, '.meta[data-price-status] > .tags')).toContain('flex: none')
    const price = blockOf(css, '.meta[data-price-status] > .price')
    expect(price).toContain('flex: 1 1 0')
    expect(price).toContain('min-width: min-content')
  })
})

describe('ShopCardPrice', () => {
  describe('when the price is in MANA on Ethereum', () => {
    beforeEach(() => {
      render(<ShopCardPrice kind="mana" amount="69,069" network="ethereum" />)
    })

    it('should name the MANA price', () => {
      expect(screen.getByText(/Price:/).parentElement).toHaveTextContent('Price: 69,069 MANA')
    })
  })

  describe('when a Credits price asks for the coin', () => {
    it('should draw the coloured coin in place of the outline mark, and name the price the same', () => {
      const outline = render(<ShopCardPrice kind="credits" amount="13" />)
      const outlineMark = outline.container.querySelector('svg')?.getAttribute('viewBox')
      outline.unmount()
      const { container } = render(<ShopCardPrice kind="credits" coin amount="13" />)
      expect(container.querySelector('svg')?.getAttribute('viewBox')).not.toBe(outlineMark)
      expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
      expect(screen.getByText(/Price:/).parentElement).toHaveTextContent('Price: 13 credits')
    })
  })

  describe('when there is no price', () => {
    beforeEach(() => {
      render(<ShopCardPrice kind="none" label="Not for sale" />)
    })

    it('should show the reason', () => {
      expect(screen.getByText('Not for sale')).toBeInTheDocument()
    })

    it('should show no amount', () => {
      expect(screen.queryByText(/Price:/)).toBeNull()
    })
  })
})

describe('ShopCardSkeleton', () => {
  let container: HTMLElement

  it('opts into catalogue sizing and forwards the host test id', () => {
    render(<ShopCardSkeleton variant="catalogue" data-testid="loading-card" />)
    const card = screen.getByTestId('loading-card')
    expect(card).toHaveClass('skeleton', 'skeletonCatalogue')
    expect(card).toHaveAttribute('aria-hidden', 'true')
  })

  it("marks a skeleton for cards with a note, whose stylesheet keeps the note's room, and only that one", () => {
    render(
      <>
        <ShopCardSkeleton variant="catalogue" note data-testid="with-note" />
        <ShopCardSkeleton variant="catalogue" data-testid="without-note" />
      </>
    )
    expect(screen.getByTestId('with-note')).toHaveAttribute('data-note', 'true')
    expect(screen.getByTestId('without-note')).not.toHaveAttribute('data-note')
  })

  describe('when rendered', () => {
    beforeEach(() => {
      ;({ container } = render(<ShopCardSkeleton />))
    })

    it('does not select catalogue sizing by default', () => {
      expect(container.firstElementChild).not.toHaveClass('skeletonCatalogue')
    })

    it('should be hidden from assistive technology', () => {
      expect(container.firstElementChild).toHaveAttribute('aria-hidden', 'true')
    })
  })
})

/** The module's text, and the declarations of the rule whose selector list is exactly `selector`. */
// Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
const css = readFileSync(join(process.cwd(), 'components/ShopCard/ShopCard.module.css'), 'utf8')
const blockOf = (source: string, selector: string): string => {
  const start = source.indexOf(`${selector} {`)
  if (start < 0) throw new Error(`no rule ${selector}`)
  return source.slice(start, source.indexOf('}', start))
}
const mediaOf = (query: string): string => {
  const start = css.indexOf(`@media (${query}) {`)
  if (start < 0) throw new Error(`no @media (${query})`)
  // The block ends at the first line that closes it at its own indentation.
  return css.slice(start, css.indexOf('\n  }\n', start))
}
const zIndex = (block: string) => Number(/z-index: (\d+)/.exec(block)?.[1])

describe('ShopCard motion', () => {
  describe('when the card is a catalogue card with actions', () => {
    beforeEach(() => {
      render(
        <ShopCard {...item} variant="catalogue" actions={<button type="button">Buy</button>} />
      )
    })

    it('should key the catalogue motion on its class, and the swap on having actions', () => {
      expect(screen.getByRole('article')).toHaveClass('catalogue', 'hasActions')
    })
  })

  describe('when the card is an in-world Shop card', () => {
    beforeEach(() => {
      render(<ShopCard {...item} actions={<button type="button">Buy</button>} />)
    })

    it('should give it no catalogue motion', () => {
      expect(screen.getByRole('article')).not.toHaveClass('catalogue')
    })

    it('should only fade its ring, as the in-world card did', () => {
      // The shop variant only fades its ring (140ms), as the in-world card did.
      expect(blockOf(css, '.card::after')).toContain('transition: opacity 140ms')
      expect(css).not.toMatch(/\.card:hover\s*\{[^}]*transform/)
    })
  })

  describe('when a catalogue card is hovered or keyboard-focused', () => {
    it('should slide the actions up from the bottom and back', () => {
      const rest = blockOf(css, '.catalogue .actions')
      expect(rest).toContain('transform: translateY(100%)')
      expect(rest).toMatch(/opacity 150ms ease-out,\s*transform 150ms ease-out/)
      const shown = blockOf(
        css,
        '.catalogue.hasActions:hover .actions,\n  .catalogue.hasActions:has(:focus-visible) .actions'
      )
      expect(shown).toContain('transform: translateY(0)')
      expect(
        blockOf(css, '.hasActions:hover .actions,\n  .hasActions:has(:focus-visible) .actions')
      ).toContain('opacity: 1')
    })

    it('should draw the design\'s 4px stroke on the card\'s edge at once, and keep the card in place', () => {
      const ring = blockOf(css, '.catalogue::after')
      expect(ring).toContain('inset: -4px')
      expect(ring).toContain('border-radius: calc(var(--dcl-radius-lg) + 4px)')
      expect(ring).toContain('transition: none')
      expect(css).not.toMatch(/\.catalogue:hover[^{]*\{[^}]*transform: translateY\(-/)
      // A mouse click's focus (e.g. Cmd-click to a new tab) leaves the ring off.
      expect(css).not.toContain(':focus-within')
    })
  })

  describe('when the user prefers reduced motion', () => {
    let reduced: string

    beforeEach(() => {
      reduced = mediaOf('prefers-reduced-motion: reduce')
    })

    it('should show every state at once, in place', () => {
      expect(
        blockOf(
          reduced,
          '.card::after,\n    .tile,\n    .catalogue .actions,\n    .catalogue .creator,\n    .catalogue .meta'
        )
      ).toContain('transition: none')
      expect(blockOf(reduced, '.catalogue .actions')).toContain('transform: none')
      expect(reduced).toContain('animation: none')
    })
  })

  describe('when the card is on a touch screen', () => {
    let touch: string

    beforeEach(() => {
      touch = mediaOf('hover: none')
    })

    it('should not ring a tapped card unless it is focused or selected', () => {
      const ring = blockOf(touch, '.catalogue:hover:not(.selected, :has(:focus-visible))::after')
      expect(ring).toContain('opacity: 0')
    })

    it('should keep the actions shown and unmoved', () => {
      const actions = blockOf(touch, '.catalogue .actions')
      expect(actions).toContain('opacity: 1')
      expect(actions).toContain('pointer-events: auto')
      expect(actions).toContain('transform: none')
    })

    it('should keep the actions above the full-card link, so a tap reaches them', () => {
      const actions = blockOf(touch, '.catalogue .actions')
      expect(actions).toContain('position: relative')
      expect(actions).not.toContain('position: static')
      // In the flow, the hover layout's right, bottom and left offsets would shift the row and overlap the price.
      expect(actions).toContain('inset: auto')
      expect(zIndex(actions)).toBeGreaterThan(zIndex(blockOf(css, '.hit')))
    })
  })

  describe('when forced colours drop the ring', () => {
    it('should outline keyboard focus', () => {
      expect(blockOf(mediaOf('forced-colors: active'), '.control:focus-visible')).toContain(
        'outline: 2px solid CanvasText'
      )
    })
  })

  describe('when the name and badges sit over the full-card target', () => {
    it('should raise them above the target, so their tooltips show', () => {
      const hit = zIndex(blockOf(css, '.hit'))
      expect(zIndex(blockOf(css, '.name'))).toBeGreaterThan(hit)
      expect(zIndex(blockOf(css, '.badges'))).toBeGreaterThan(hit)
      expect(blockOf(css, '.name')).toContain('pointer-events: none')
      expect(blockOf(css, '.control')).toContain('pointer-events: auto')
    })
  })
})

describe('ShopCardFavorite', () => {
  it('shows the saved state and count on the favorite counter and hands the press to the supplied action', () => {
    const onClick = vi.fn()
    render(
      <ShopCardFavorite saved label="Remove from favorites, 1234 saved" count={1234} onClick={onClick} testId="card-fav" />
    )

    const heart = screen.getByRole('button', { name: 'Remove from favorites, 1234 saved', pressed: true })
    // FavoriteCounter light/sm: the count beside the heart, named by the heart's label and hidden from the tree.
    const pill = heart.parentElement!
    expect(pill).toHaveAttribute('data-theme', 'light')
    expect(pill).toHaveAttribute('data-size', 'sm')
    expect(within(pill).getByTestId('card-fav-count')).toHaveTextContent('1,234')
    expect(within(pill).getByTestId('card-fav-count')).toHaveAttribute('aria-hidden', 'true')
    expect(screen.getByTestId('card-fav')).toContainElement(pill)
    // Saved, it stays shown without the card's hover.
    expect(screen.getByTestId('card-fav')).toHaveAttribute('data-on')
    fireEvent.click(heart)
    expect(onClick).toHaveBeenCalledTimes(1)
    expect(onClick.mock.calls[0]![0]).toHaveProperty('type', 'click')
  })

  it('draws the heart alone, unsaved and marked so, before a count is known', () => {
    render(<ShopCardFavorite saved={false} label="Add to favorites" onClick={() => {}} testId="card-fav" />)
    const heart = screen.getByRole('button', { name: 'Add to favorites', pressed: false })
    expect(heart.parentElement).toHaveAttribute('data-alone')
    expect(screen.getByTestId('card-fav')).not.toHaveAttribute('data-on')
  })
})

describe('ShopDiscountBadge', () => {
  describe('when rendered at its large size in a place of its own', () => {
    beforeEach(() => {
      render(<ShopDiscountBadge label="-25%" size="lg" className="beside-rarity" />)
    })

    it('should show the flame and the cut, the flame out of the accessible text', () => {
      const badge = screen.getByText('-25%').parentElement
      expect(badge).toHaveTextContent('🔥-25%')
      expect(screen.getByText('🔥')).toHaveAttribute('aria-hidden', 'true')
    })

    it('should take the size and the caller\'s class', () => {
      const badge = screen.getByText('-25%').parentElement
      expect(badge).toHaveAttribute('data-size', 'lg')
      expect(badge).toHaveClass('beside-rarity')
    })
  })

  describe('when given a test id', () => {
    beforeEach(() => {
      render(<ShopDiscountBadge label="-10%" testId="sale" />)
    })

    it('should put it on the badge, which defaults to the small size', () => {
      expect(screen.getByTestId('sale')).toHaveTextContent('🔥-10%')
      expect(screen.getByTestId('sale')).toHaveAttribute('data-size', 'sm')
    })
  })
})

describe('ShopCard note', () => {
  it("draws a suggestion's note under the creator, marking the card for its hover room", () => {
    setup({ note: 'Because you own one' })
    expect(screen.getByTestId('card-note')).toHaveTextContent('Because you own one')
    expect(screen.getByRole('article')).toHaveAttribute('data-note')
  })

  it('draws no note, and no mark, when there is none', () => {
    setup()
    expect(screen.queryByTestId('card-note')).toBeNull()
    expect(screen.getByRole('article')).not.toHaveAttribute('data-note')
  })
})

describe('ShopCard ribbon', () => {
  it('lays its words over the thumbnail, in the card\'s own text', () => {
    render(<ShopCard {...item} ribbon="On sale" data-testid="card" />)
    const ribbon = screen.getByText('On sale')
    expect(screen.getByTestId('card-media')).toContainElement(ribbon)
    expect(ribbon.parentElement).toHaveClass('ribbon')
    expect(screen.getByRole('article')).toHaveTextContent('On sale')
  })

  it('draws none without one', () => {
    const { container } = render(<ShopCard {...item} />)
    expect(container.querySelector('.ribbon')).toBeNull()
  })

  it('turns the flap to the bottom right, on a fill white reads on', () => {
    const ribbon = blockOf(css, '.ribbon')
    expect(ribbon).toContain('right: 0')
    expect(ribbon).toContain('bottom: 0')
    expect(blockOf(css, '.ribbon > .flapShape')).toContain('transform: rotate(180deg)')
    // Primary Dark 2 (#d80029): white is 5.3:1 on it; on the ruby it would be 3.6:1.
    expect(blockOf(css, '.ribbon .flapSolid')).toContain('fill: var(--dcl-primary-primary-dark-2)')
    expect(blockOf(css, '.ribbon')).toContain('color: var(--dcl-neutrals-white)')
  })
})

describe('ShopCard tile variant', () => {
  const lifted = '.tile.lifts:is(:hover, :has(:focus-visible))'

  describe('when it has a price and actions', () => {
    beforeEach(() => {
      render(
        <ShopCard
          {...item}
          variant="tile"
          price={<ShopCardPrice kind="credits" amount="13" />}
          actions={<button type="button">Buy</button>}
        />
      )
    })

    it('should mark the card as one that lifts, with both rooms', () => {
      expect(screen.getByRole('article')).toHaveClass('tile', 'lifts', 'priced', 'hasActions')
    })

    it('should hold the price and the actions in the panel, out of the label\'s row', () => {
      const panel = screen.getByRole('button', { name: 'Buy' }).closest('.panel')
      expect(panel).toHaveTextContent('Price: 13 credits')
      expect(screen.getByText('epic').closest('.meta')).not.toHaveTextContent('13')
    })

    it('should keep the actions reachable by keyboard while the panel is hidden', () => {
      expect(screen.getByRole('button', { name: 'Buy' })).not.toHaveAttribute('tabindex')
      expect(blockOf(css, '.panel')).not.toMatch(/display: none|visibility: hidden/)
    })
  })

  describe('when it has neither a price nor actions', () => {
    it('should not lift, and should draw no panel', () => {
      const { container } = render(<ShopCard {...item} variant="tile" />)
      expect(screen.getByRole('article')).toHaveClass('tile')
      expect(screen.getByRole('article')).not.toHaveClass('lifts')
      expect(container.querySelector('.panel')).toBeNull()
    })

    it('should not ring under the pointer, only on keyboard focus or selection', () => {
      expect(
        blockOf(css, '.tile:not(.lifts):hover:not(.selected, :has(:focus-visible))::after')
      ).toContain('opacity: 0')
    })
  })

  it('should grow by a tenth from its top edge in 100ms, over the cards around it', () => {
    const rest = blockOf(css, '.tile')
    expect(rest).toContain('transform-origin: 50% 0')
    expect(rest).toContain('transition: transform 100ms linear')
    const up = blockOf(css, lifted)
    expect(up).toContain('transform: scale(1.1)')
    expect(zIndex(up)).toBeGreaterThan(0)
  })

  it('should show the panel and its backdrop only while lifted, taking the pointer only then', () => {
    expect(blockOf(css, '.panel')).toContain('opacity: 0')
    expect(blockOf(css, '.panel')).toContain('pointer-events: none')
    expect(blockOf(css, '.tile::before')).toContain('opacity: 0')
    expect(blockOf(css, '.tile::before')).toContain('pointer-events: none')
    const shown = blockOf(css, `${lifted}::before,\n  ${lifted} .panel`)
    expect(shown).toContain('opacity: 1')
    expect(shown).toContain('pointer-events: auto')
  })

  it('should hang the panel under the card and stretch the frame over its rooms, so the grid keeps its rows', () => {
    expect(blockOf(css, '.panel')).toContain('position: absolute')
    expect(blockOf(css, '.panel')).toContain('top: 100%')
    expect(blockOf(css, '.tile.priced')).toContain('--shop-card-price-room: 32px')
    expect(blockOf(css, '.tile.hasActions')).toContain('--shop-card-actions-room: 48px')
    expect(blockOf(css, '.tile::before')).toContain('inset: -6px -6px calc(-6px - var(--shop-card-panel))')
    expect(blockOf(css, `${lifted}::after`)).toContain('inset: -6px -6px calc(-6px - var(--shop-card-panel))')
  })

  it('should ring only the card while it is not lifted, so a selected tile is not ringed around a hidden panel', () => {
    expect(blockOf(css, '.tile::after')).toContain('inset: -6px;')
  })

  it('should size the ribbon and the price from the type tokens', () => {
    expect(blockOf(css, '.ribbonText')).toContain('font-size: var(--dcl-font-size-caption)')
    expect(blockOf(css, '.tile .price')).toContain('font-size: var(--dcl-font-size-heading-4)')
  })

  it('should keep the rarity label while the actions show', () => {
    expect(blockOf(css, '.tile.hasActions:is(:hover, :has(:focus-visible)) .meta')).toContain(
      'opacity: 1'
    )
  })

  it('should give the first action the spare width and leave the rest their own', () => {
    expect(blockOf(css, '.tile .actions > *')).toContain('flex: none')
    expect(blockOf(css, '.tile .actions > :first-child')).toContain('flex: 1')
  })
})
