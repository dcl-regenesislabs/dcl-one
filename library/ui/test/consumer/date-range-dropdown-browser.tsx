import { createRoot } from 'react-dom/client'
import { DateRangeDropdown } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// A DateRangeDropdown with presets in a page as wide as the viewport; `?align=start|center|end` puts its inline trigger
// at that edge of the row.
const align = new URLSearchParams(location.search).get('align') ?? 'start'

createRoot(document.getElementById('root')!).render(
  <main style={{ padding: 16, textAlign: align as 'start' | 'center' | 'end' }}>
    <DateRangeDropdown
      triggerLabel="Last 7 days"
      locale="en-US"
      value={{ start: '2026-10-20', end: '2026-10-26' }}
      max="2026-10-26"
      presets={[
        { id: 'week', label: 'Last 7 days', range: { start: '2026-10-20', end: '2026-10-26' } },
        { id: 'month', label: 'Last 30 days', range: { start: '2026-09-27', end: '2026-10-26' } }
      ]}
      onApply={() => undefined}
      onCancel={() => undefined}
    />
  </main>
)
