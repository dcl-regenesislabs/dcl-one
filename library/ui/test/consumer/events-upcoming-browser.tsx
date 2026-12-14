import { createRoot } from 'react-dom/client'
import { Upcoming } from '../../apps/sites/events/Upcoming'
import '../../foundations/foundations.css'

// Six upcoming cards: three pages of two on a phone.
const cards = Array.from({ length: 6 }, (_, index) => ({
  id: `upcoming-${index}`,
  title: `Upcoming event ${index + 1}`,
  image: null,
  href: `/events?id=upcoming-${index}`,
  creator: { name: 'Creator', href: '/profile/creator' },
  time: { label: 'Tomorrow 8:00 PM', dateTime: '2026-11-21T20:00:00Z' }
}))

createRoot(document.getElementById('root')!).render(
  <main>
    <Upcoming cards={cards} />
  </main>
)
