import { createRoot } from 'react-dom/client'
import { PlaceDetail } from '../../apps/sites/places/PlaceDetail'
import '../../foundations/foundations.css'

createRoot(document.getElementById('root')!).render(
  <PlaceDetail
    place={{ id: 'plaza', title: 'Genesis Plaza', coords: '0,0', description: 'Welcome' }}
    livePlayers={7}
    jumpHref="/play?position=0,0"
  />
)
