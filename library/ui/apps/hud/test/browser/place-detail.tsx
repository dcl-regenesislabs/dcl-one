// The real place detail for the real-browser test (library/ui/test/hud-place-detail.browser.build.test.ts): a place
// with a description taller than the detail's body, opened through the popup host under the scale the Play hosts
// install and a session that holds only what the detail reads.
import { createRoot } from 'react-dom/client'
import { installHudScale } from '@explorer-core/lib/hudScale'
import '../../../../foundations/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { PopupHost } from '../../design'
import { openPlaceDetail, type DetailPlace } from '../../features/places/PlaceDetail'
import { emptyEventsStore } from '../../features/events/eventsStore'
import { SessionProvider } from '../../features/session/SessionContext'
import type { EngineSession } from '../../features/session/useEngineSession'

const image =
  'data:image/svg+xml,' +
  encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="16" height="9"><rect width="16" height="9" fill="#888"/></svg>')
const place: DetailPlace = {
  id: 'plaza',
  title: 'Genesis Plaza',
  description: Array.from({ length: 60 }, (_, i) => `Line ${i + 1} of a long description.`).join('\n'),
  image,
  positions: ['0,0'],
  base_position: '0,0',
  owner: '0x1234567890abcdef1234567890abcdef12345678',
  categories: [],
  favorites: 0,
  user_count: 0,
  live: false,
  like_rate: null,
  user_visits: 0,
  updated_at: '2026-03-07T10:00:00Z'
} as DetailPlace
const none = (): void => undefined
const session = {
  events: { data: { store: emptyEventsStore() } },
  friends: { list: [] },
  places: { readSigned: () => Promise.resolve(null), worldAccess: () => Promise.resolve('open') },
  profile: { data: null },
  homeScene: () => null,
  map: { canPinHome: false, clearHome: none, setHome: none },
  login: { busy: false }
} as unknown as EngineSession

installHudScale()
createRoot(document.getElementById('root')!).render(
  <SessionProvider value={session}>
    <PopupHost />
  </SessionProvider>
)
openPlaceDetail({ place, onJumpIn: () => true })
