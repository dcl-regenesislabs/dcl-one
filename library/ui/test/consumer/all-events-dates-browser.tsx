import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { AllEvents, type AllEventsDay } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// All Events paged the way the Events page pages it: five days a page over three pages, so Previous is disabled on
// the first page and Next on the last. The fields around it hold a focus that is not the date bar's.
const PAGE = 5
const LAST = 2 * PAGE

function Host() {
  const [offset, setOffset] = useState(0)
  const days: AllEventsDay[] = Array.from({ length: PAGE }, (_, index) => ({
    key: `day-${offset + index}`,
    label: `Day ${offset + index}`,
    fullLabel: `Day ${offset + index}`,
    isToday: offset + index === 0,
    cards: []
  }))
  return (
    <AllEvents
      days={days}
      layout="columns"
      canGoBack={offset > 0}
      canGoForward={offset < LAST}
      onPrevious={() => setOffset(Math.max(0, offset - PAGE))}
      onNext={() => setOffset(Math.min(LAST, offset + PAGE))}
    />
  )
}

createRoot(document.getElementById('root')!).render(
  <div style={{ display: 'grid', gap: 40, padding: 60, width: 900 }}>
    <input aria-label="Before" />
    <Host />
    <input aria-label="After" />
  </div>
)
