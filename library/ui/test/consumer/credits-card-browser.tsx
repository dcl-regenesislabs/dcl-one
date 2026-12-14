import { createRoot } from 'react-dom/client'
import { CreditsCard } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

// A 1x1 white picture, so the card is measured without the network.
const picture =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='

export type BadgeOffset = {
  top: number
  left: number
  right: number
  cardX: number
  cardY: number
  hovered: boolean
  border: string
}

function badgeOffset(id: string): BadgeOffset {
  const card = document.getElementById(id)!.querySelector('[data-viewport]') as HTMLElement
  const badge = card.querySelector('label > :first-child') as HTMLElement
  const c = card.getBoundingClientRect()
  const b = badge.getBoundingClientRect()
  return {
    top: b.top - c.top,
    left: b.left - c.left,
    right: c.right - b.right,
    cardX: c.x + c.width / 2,
    cardY: c.y + c.height - 8,
    hovered: card.matches(':hover'),
    border: getComputedStyle(card).borderTopWidth
  }
}

declare global {
  interface Window {
    creditsCardProbe: { badgeOffset: typeof badgeOffset }
  }
}
window.creditsCardProbe = { badgeOffset }

const card = (id: string, viewport: 'desktop' | 'mobile' | 'responsive', selected: boolean) => (
  <div id={id} style={{ display: 'contents' }}>
    <CreditsCard
      name={id}
      value={id}
      selected={selected}
      onSelect={() => {}}
      amount="260"
      creditsLabel="Credits"
      price="$29.99"
      recommendedLabel="Recommended"
      image={{ src: picture }}
      viewport={viewport}
      action={{ kind: 'button', label: 'Buy 260 credits', onClick: () => {} }}
    />
  </div>
)

createRoot(document.getElementById('root')!).render(
  <main
    style={{
      display: 'flex',
      flexWrap: 'wrap',
      alignItems: 'start',
      gap: 32,
      padding: 32,
      background: '#161518'
    }}
  >
    {card('desktop-default', 'desktop', false)}
    {card('desktop-selected', 'desktop', true)}
    {card('mobile-default', 'mobile', false)}
    {card('mobile-selected', 'mobile', true)}
    {card('responsive-default', 'responsive', false)}
    {card('responsive-selected', 'responsive', true)}
  </main>
)
