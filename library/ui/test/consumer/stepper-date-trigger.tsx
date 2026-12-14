import { createRoot } from 'react-dom/client'
import { DateRangeDropdown, Stepper } from '@dcl/one-ui'
import '../../foundations/foundations.css'

function Fixture() {
  return (
    <main style={{ display: 'grid', justifyItems: 'start', padding: 16 }}>
      <Stepper
        steps={['Details', 'Media', 'Budget', 'Review']}
        current={2}
        label="Step 2 of 4"
        summary="Step 2 of 4 · Media"
      />
      {/* The creators PendingModal's box: 464px wide, border-box, three steps. */}
      <div style={{ inlineSize: 464, boxSizing: 'border-box' }}>
        <Stepper
          steps={['Prepare', 'Pay', 'Submit']}
          current={2}
          label="Step 2 of 3"
          summary="Step 2 of 3 · Pay"
          testId="stepper-464"
        />
      </div>
      <div style={{ inlineSize: 398, boxSizing: 'border-box' }}>
        <Stepper
          steps={['Prepare', 'Pay', 'Submit']}
          current={2}
          label="Step 2 of 3 narrow"
          summary="Step 2 of 3 · Pay"
          testId="stepper-398"
        />
      </div>
      <DateRangeDropdown
        triggerLabel="Last 30 days"
        value={{ start: '2026-09-27', end: '2026-10-26' }}
        onApply={() => undefined}
        onCancel={() => undefined}
      />
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
