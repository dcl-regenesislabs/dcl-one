// The real event detail for the real-browser test (library/ui/test/hud-event-detail.browser.build.test.ts): one
// event with a cover and a description taller than the panel, opened through the popup host as the Events page
// opens it, under a session that holds only what the detail reads.
import { createRoot } from 'react-dom/client'
import type { EventData } from '@explorer-core/engine/protocol'
import '../../../../foundations/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { PopupHost } from '../../design'
import { openEventDetail } from '../../features/events/EventDetail'
import { emptyEventsStore } from '../../features/events/eventsStore'
import { SessionProvider } from '../../features/session/SessionContext'
import type { EngineSession } from '../../features/session/useEngineSession'
import { eventAt } from '../hosted/eventFixtures'

const cover =
  'data:image/svg+xml,' +
  encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="16" height="9"><rect width="16" height="9" fill="#888"/></svg>')
const event: EventData = eventAt('e1', new Date(2026, 8, 8, 12), {
  image: cover,
  description: Array.from({ length: 60 }, (_, i) => `Line ${i + 1} of a long description.`).join('\n')
})
const none = (): void => undefined
const session = {
  events: { data: { store: { ...emptyEventsStore(), byId: { e1: event } }, setAttending: none }, close: none },
  map: { changeRealm: () => 'refused', teleportToPlace: () => 'refused' },
  profile: { data: null }
} as unknown as EngineSession

createRoot(document.getElementById('root')!).render(
  <SessionProvider value={session}>
    <PopupHost />
  </SessionProvider>
)
openEventDetail('e1')
