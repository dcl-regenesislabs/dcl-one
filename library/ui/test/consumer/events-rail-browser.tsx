import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { LiveNow } from '../../apps/sites/events/LiveNow'
import '../../foundations/foundations.css'

// Eight live cards: two desktop pages, each card covered by its JUMP IN link.
const cards = Array.from({ length: 8 }, (_, index) => ({
  id: `live-${index}`,
  title: `Live event ${index + 1}`,
  image: null,
  href: `/events?id=live-${index}`,
  creator: { name: 'Creator', href: '/profile/creator' },
  jumpIn: { href: '/play' }
}))

function LoadingRail({ fallback }: { fallback: boolean }) {
  const [loading, setLoading] = useState(true)
  const cover =
    'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="160" height="90"/>'
  return (
    <>
      <button onClick={() => setLoading(false)}>Finish loading</button>
      <LiveNow
        loading={loading}
        cards={loading || fallback ? [] : cards.map((card) => ({ ...card, image: cover }))}
        fallback={
          fallback
            ? {
                id: 'genesis-plaza',
                title: 'Genesis Plaza',
                href: '/places',
                image: cover,
                jumpIn: { href: '/play' }
              }
            : undefined
        }
      />
      <h2 id="upcoming">Upcoming</h2>
    </>
  )
}

const query = new URLSearchParams(location.search)
createRoot(document.getElementById('root')!).render(
  <main style={{ padding: '0 32px' }}>
    {query.has('loading') ? (
      <LoadingRail fallback={query.has('fallback')} />
    ) : (
      <LiveNow cards={cards} />
    )}
  </main>
)
