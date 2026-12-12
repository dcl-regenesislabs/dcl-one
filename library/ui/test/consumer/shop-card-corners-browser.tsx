import { createRoot } from 'react-dom/client'
import { ShopCard, ShopCardFavorite, ShopCardPrice, ShopSaleTag } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

// A 1x1 white picture, so the card is measured without the network.
const picture =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='

export type Corners = {
  /** The favorite's gap to the thumbnail's top and right edges. */
  favorite: { top: number; right: number }
  /** The discount's gap to the thumbnail's bottom and left edges. */
  discount: { bottom: number; left: number }
  pill: { height: number; radius: string; padding: string; gap: string; background: string }
  count: { fontSize: string; fontWeight: string; color: string }
  badge: { height: number; radius: string }
  /** The heart's colour, which its outline draws in. */
  heart: string
  /** Whether a press lands on the heart 8px left of the pill, 8px below it, and 14px left of it. */
  reach: { left: boolean; below: boolean; beyond: boolean }
  /** The favorite's middle, to hover it. */
  favoriteX: number
  favoriteY: number
}

function hits(card: Element, x: number, y: number) {
  return document.elementFromPoint(x, y) === card.querySelector('button[aria-pressed]')
}

function corners(id: string): Corners {
  const card = document.getElementById(id)!
  const thumb = card.querySelector('[data-testid$="-media"]')!.getBoundingClientRect()
  // The pill is FavoriteCounter's: the heart button inside it, then the count.
  const pill = card.querySelector('button[aria-pressed]')!.parentElement as HTMLElement
  const badge = [...card.querySelectorAll<HTMLElement>('[data-size]')].find((e) =>
    e.textContent?.includes('%')
  )!
  const count = pill.querySelector(':scope > span') as HTMLElement | null
  const p = pill.getBoundingClientRect()
  const b = badge.getBoundingClientRect()
  const ps = getComputedStyle(pill)
  const cs = count ? getComputedStyle(count) : null
  return {
    favorite: { top: p.top - thumb.top, right: thumb.right - p.right },
    discount: { bottom: thumb.bottom - b.bottom, left: b.left - thumb.left },
    pill: {
      height: p.height,
      radius: ps.borderTopLeftRadius,
      padding: ps.padding,
      gap: ps.columnGap,
      background: ps.backgroundColor
    },
    count: {
      fontSize: cs?.fontSize ?? '',
      fontWeight: cs?.fontWeight ?? '',
      color: cs?.color ?? ''
    },
    badge: { height: b.height, radius: getComputedStyle(badge).borderTopLeftRadius },
    heart: getComputedStyle(card.querySelector('button[aria-pressed]')!).color,
    reach: {
      left: hits(card, p.left - 8, p.top + p.height / 2),
      below: hits(card, p.left + p.width / 2, p.bottom + 8),
      beyond: hits(card, p.left - 14, p.top + p.height / 2)
    },
    favoriteX: p.x + p.width / 2,
    favoriteY: p.y + p.height / 2
  }
}

declare global {
  interface Window {
    shopCardProbe: { corners: typeof corners }
  }
}
window.shopCardProbe = { corners }

const favorite = (saved: boolean, count?: number) => (
  <ShopCardFavorite saved={saved} count={count} label="Favorite" onClick={() => {}} />
)

createRoot(document.getElementById('root')!).render(
  <main
    style={{
      display: 'grid',
      gridTemplateColumns: 'repeat(3, 240px)',
      alignItems: 'start',
      gap: 32,
      padding: 32,
      background: '#161518'
    }}
  >
    {/* ShopCard's own discount, as the catalogue grids draw it. */}
    <div id="with-discount" style={{ display: 'contents' }}>
      <ShopCard
        data-testid="with-discount"
        variant="catalogue"
        name="On sale"
        image={picture}
        rarity="epic"
        discount="-20%"
        favorite={favorite(false, 12)}
        price={<ShopCardPrice kind="credits" amount="120" />}
        href="#item"
      />
    </div>
    {/* The sale tag as a media badge, as the Shop's overview rails draw it. */}
    <div id="with-sale-tag" style={{ display: 'contents' }}>
      <ShopCard
        data-testid="with-sale-tag"
        variant="catalogue"
        name="On sale in a rail"
        image={picture}
        rarity="rare"
        mediaBadges={<ShopSaleTag pct={70} />}
        favorite={favorite(true, 3)}
        price={<ShopCardPrice kind="credits" amount="36" />}
        href="#item"
      />
    </div>
    {/* No count yet: the heart alone. */}
    <div id="no-count" style={{ display: 'contents' }}>
      <ShopCard
        data-testid="no-count"
        variant="catalogue"
        name="Nobody saved it"
        image={picture}
        rarity="common"
        mediaBadges={<ShopSaleTag pct={10} />}
        favorite={favorite(false)}
        price={<ShopCardPrice kind="credits" amount="9" />}
        href="#item"
      />
    </div>
  </main>
)
