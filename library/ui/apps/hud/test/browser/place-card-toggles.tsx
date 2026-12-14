// The Places browser's card for the real-browser test (library/ui/test/hud-place-card-toggles.browser.build.test.ts): the
// real HUD PlaceCard of a place the viewer likes and keeps as a favourite, under the HUD's own stylesheets. The map's
// transport answers a favourite at once and never answers a vote, so a vote leaves its toggles disabled.
import { createRoot } from 'react-dom/client'
import { installHudScale } from '@explorer-core/lib/hudScale'
import { receiveMapReply, setMapTransport } from '@explorer-core/features/map/mapApi'
import type { DiscoverPlace } from '@explorer-core/features/places/placesApi'
import '../../../../foundations/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { PopupHost } from '../../design'
import { PlaceCard } from '../../features/places/PlaceCard'
import { SessionProvider } from '../../features/session/SessionContext'
import type { EngineSession } from '../../features/session/useEngineSession'

const image =
  'data:image/svg+xml,' +
  encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="16" height="9"><rect width="16" height="9" fill="#888"/></svg>')
const place = {
  id: 'shroom',
  title: 'Shroom Zoom',
  description: '',
  image,
  positions: ['10,10'],
  base_position: '10,10',
  owner: null,
  contact_name: 'Creator',
  like_rate: 0.95,
  user_like: true,
  user_favorite: true
} as DiscoverPlace
const none = (): void => undefined
const session = {
  places: { readSigned: () => Promise.resolve(null), worldAccess: () => Promise.resolve('allowed') },
  profile: { data: null },
  homeScene: () => null,
  map: { canPinHome: false, clearHome: none, setHome: none },
  login: { busy: false }
} as unknown as EngineSession

installHudScale()
setMapTransport((msg) => {
  if (msg.kind === 'setPlaceFavorite')
    setTimeout(() => receiveMapReply({ kind: 'placeFavorite', request: msg.request, favorites: 1, user_favorite: msg.favorite }))
})
createRoot(document.getElementById('root')!).render(
  <SessionProvider value={session}>
    <div style={{ padding: 8 }}>
      <div id="card" style={{ width: 285.5 }}>
        <PlaceCard place={place} onClick={none} onTravel={() => true} />
      </div>
    </div>
    <PopupHost />
  </SessionProvider>
)
