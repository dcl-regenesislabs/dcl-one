import { createRoot } from 'react-dom/client'
import { WeeklyRituals } from '../../apps/sites/home/WeeklyRituals'
import '../../foundations/foundations.css'

const cards = ['monday', 'tuesday', 'wednesday'].map((day) => ({
  id: day,
  title: `Ritual on ${day}`,
  href: `/events?id=${day}`,
  image: '/weekly-ritual.svg'
}))

const labels = {
  previous: 'Previous ritual',
  next: 'Next ritual',
  goTo: (slide: number) => `Go to ritual ${slide}`,
  position: (slide: number, total: number) => `${slide} of ${total}`
}

createRoot(document.getElementById('root')!).render(
  <div style={{ margin: -8 }}>
    <WeeklyRituals title="Your Weekly Rituals" cards={cards} labels={labels} />
  </div>
)
