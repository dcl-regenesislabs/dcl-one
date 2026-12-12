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
      coords: '0,0',
      description: query.has('long') ? 'Welcome '.repeat(260) : 'Welcome'
    }}
    livePlayers={7}
    mobile={mobile}
    jumpHref="/play?position=0,0"
  />
)
