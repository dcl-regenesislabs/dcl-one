import { createRoot } from 'react-dom/client'
import { PlaceDetail } from '../../apps/sites/places/PlaceDetail'
import '../../foundations/foundations.css'

const query = new URLSearchParams(location.search)
const mobile = query.has('mobile')

createRoot(document.getElementById('root')!).render(
  <PlaceDetail
    place={{
      id: 'plaza',
      live: query.has('live'),
      title: 'Genesis Plaza',
      approval: null,
      visits: 0,
      ...(query.has('long') && {
        favorites: 12,
        updatedAt: '2026-12-03T12:00:00Z',
        categories: ['music'],
        parcels: 3
      }),
      coords: '0,0',
      description: query.has('long') ? 'Welcome '.repeat(260) : 'Welcome'
    }}
    onLike={async () => {}}
    onFavorite={async () => {}}
    livePlayers={7}
    mobile={mobile}
    jumpHref="/play?position=0,0"
  />
)
