import { createRoot } from 'react-dom/client'
import { EventEntry, eventEntryBadge } from '@dcl/one-ui'
import '../../foundations/foundations.css'

declare global {
  interface Window {
    eventEntryCalls: { open: number; dismiss: number; link: number }
  }
}

window.eventEntryCalls = { open: 0, dismiss: 0, link: 0 }
const image =
  'data:image/svg+xml,%3Csvg xmlns="http://www.w3.org/2000/svg" width="16" height="9"/%3E'
const copy = {
  title: 'The Art Bazaar is live!',
  description: 'The community event has started.',
  time: 'Now',
  badge: eventEntryBadge('events_started'),
  image
}

createRoot(document.getElementById('root')!).render(
  <main style={{ display: 'grid', gap: 24, padding: 16, width: 'min(420px, 100%)' }}>
    <div id="web-unread">
      <EventEntry
        variant="web"
        {...copy}
        unread
        renderLink={({ className, children }) => (
          <a
            className={className}
            href="#event"
            onClick={(event) => {
              event.preventDefault()
              window.eventEntryCalls.link++
            }}
          >
            {children}
          </a>
        )}
      />
    </div>
    <div id="explorer-read">
      <EventEntry variant="explorer" {...copy} unread={false} />
    </div>
    <div id="explorer-short">
      <EventEntry {...copy} description={undefined} unread={false} />
    </div>
    <div id="floating">
      <EventEntry
        variant="floating"
        {...copy}
        openLabel="The Art Bazaar is live!. The community event has started."
        onOpen={() => window.eventEntryCalls.open++}
        onDismiss={() => window.eventEntryCalls.dismiss++}
      />
    </div>
  </main>
)
