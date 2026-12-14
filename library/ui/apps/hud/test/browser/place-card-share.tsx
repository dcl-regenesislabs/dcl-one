// The Places browser's card for the real-browser test (library/ui/test/hud-place-card-share.browser.build.test.ts): the
// real HUD PlaceCard with its actions, in the right-most column of the window, under the scale the Play hosts install and
// a session that holds only what the card reads. The popup host draws what opens over the page.
import { createRoot } from 'react-dom/client'
import { installHudScale } from '@explorer-core/lib/hudScale'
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
const place: DiscoverPlace = {
  id: 'shroom',
  title: 'Shroom Zoom',
  description: '',
  image,
  positions: ['10,10'],
  base_position: '10,10',
  owner: null,
  contact_name: 'Creator',
  like_rate: 0.95
}
const none = (): void => undefined
const session = {
  places: { readSigned: () => Promise.resolve(null), worldAccess: () => Promise.resolve('allowed') },
  profile: { data: null },
  homeScene: () => null,
  map: { canPinHome: false, clearHome: none, setHome: none },
  login: { busy: false }
} as unknown as EngineSession

installHudScale()
createRoot(document.getElementById('root')!).render(
  <SessionProvider value={session}>
    <div style={{ display: 'flex', justifyContent: 'flex-end', padding: 8 }}>
      <div id="card" style={{ width: 285.5, flex: 'none' }}>
        <PlaceCard place={place} onClick={none} onTravel={() => true} />
      </div>
    </div>
    <PopupHost />
  </SessionProvider>
)
