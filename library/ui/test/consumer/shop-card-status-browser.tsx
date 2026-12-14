import { createRoot } from 'react-dom/client'
import { ShopCard } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

// A 1x1 white picture, so the card is measured without the network.
const picture =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='

type Box = { left: number; right: number; top: number; bottom: number }

export type StatusLayout = {
  card: Box & { height: number }
  tag: Box
  /** The status text's line boxes, top to bottom. */
  lines: Box[]
}

const box = (r: DOMRect): Box => ({ left: r.left, right: r.right, top: r.top, bottom: r.bottom })

function layout(id: string): StatusLayout {
  const card = document.querySelector(`[data-testid="${id}"]`)!
  const meta = card.querySelector('[data-price-status]')!
  const tag = meta.firstElementChild!.firstElementChild!
  const price = meta.lastElementChild!
  // The text's own line boxes (not its elements' boxes): one rect per line, a line's fragments sharing its top.
  const rects: DOMRect[] = []
  const walker = document.createTreeWalker(price, NodeFilter.SHOW_TEXT)
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const range = document.createRange()
    range.selectNodeContents(node)
    rects.push(...range.getClientRects())
  }
  const lines = rects
    .filter((r) => r.width > 0)
    .reduce<Box[]>((acc, r) => {
      const same = acc.find((l) => Math.abs(l.top - r.top) < 2)
      if (same) {
        same.left = Math.min(same.left, r.left)
        same.right = Math.max(same.right, r.right)
      } else acc.push(box(r))
      return acc
    }, [])
  const c = card.getBoundingClientRect()
  return { card: { ...box(c), height: c.height }, tag: box(tag.getBoundingClientRect()), lines }
}

const height = (id: string): number =>
  document.querySelector(`[data-testid="${id}"]`)!.getBoundingClientRect().height

declare global {
  interface Window {
    shopCardStatusProbe: { layout: typeof layout; height: typeof height }
  }
}
window.shopCardStatusProbe = { layout, height }

export const RARITIES = ['common', 'uncommon', 'legendary', 'mythic'] as const
export const STATUSES = ['Not for sale', 'Sold out', 'Price unavailable'] as const
export const statusId = (rarity: string, status: string) =>
  `${rarity}-${status.replace(/ /g, '-').toLowerCase()}`

// The in-world Shop's grid: 187px columns of the default (shop) card, the large flap, as ShopItems.tsx draws them.
createRoot(document.getElementById('root')!).render(
  <main
    style={{
      display: 'grid',
      gridTemplateColumns: 'repeat(4, 187px)',
      alignItems: 'start',
      gap: 32,
      padding: 32,
      background: '#161518'
    }}
  >
    <ShopCard
      data-testid="amount"
      name="Priced"
      image={picture}
      rarity="legendary"
      flapSize="large"
      price="25"
    />
    {STATUSES.flatMap((status) =>
      RARITIES.map((rarity) => (
        <ShopCard
          key={statusId(rarity, status)}
          data-testid={statusId(rarity, status)}
          name={`${rarity} ${status}`}
          image={picture}
          rarity={rarity}
          flapSize="large"
          price={<span>{status}</span>}
          priceStatus
        />
      ))
    )}
  </main>
)
