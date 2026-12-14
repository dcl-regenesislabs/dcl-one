// The Explorer HUD's event action rows for the real-browser test (library/ui/test/hud-event-actions.browser.build.test.ts):
// a large card row with its REMIND ME, a detail row, a live row with JUMP IN, a small row and the Lobby's upcoming event card,
// under the HUD's own stylesheets.
import { createRoot } from 'react-dom/client'
import '../../../../foundations/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { EventActionButtons } from '../../features/events/EventCard'
import { UpcomingEventCard } from '../../features/lobby/LobbyCards'
import type { EventActions } from '../../features/events/useEventActions'
import type { EventData } from '@explorer-core/engine/protocol'

const upcoming = { id: 'upcoming', name: 'Open Mic', live: false, attending: false } as unknown as EventData
const live = { id: 'live', name: 'Trivia Night', live: true, attending: false } as unknown as EventData
const actions = {
  remind: () => undefined,
  reminding: () => false,
  addToCalendar: () => undefined,
  jumpIn: () => true,
  shareOnX: () => undefined,
  copyLink: () => undefined,
  createEvent: () => undefined
} as EventActions

createRoot(document.getElementById('root')!).render(
  <main style={{ display: 'grid', gap: 24, width: 420, padding: 16 }}>
    <div data-row="card">
      <EventActionButtons event={upcoming} actions={actions} size="large" remindLabel />
    </div>
    <div data-row="detail">
      <EventActionButtons event={upcoming} actions={actions} size="large" remindLabel variant="detail" />
    </div>
    <div data-row="live">
      <EventActionButtons event={live} actions={actions} size="large" />
    </div>
    <div data-row="small">
      <EventActionButtons event={upcoming} actions={actions} size="small" />
    </div>
    <div data-lobby>
      <UpcomingEventCard
        title="Open Mic"
        host="Host"
        image={null}
        startsIn="In 2 hours"
        interested={false}
        onOpen={() => undefined}
        onInterested={() => undefined}
        onCalendar={() => undefined}
        onShare={() => undefined}
      />
    </div>
  </main>
)
