import { createRoot } from 'react-dom/client'
import { Alert, Button } from '@dcl/one-ui'
import '../../foundations/foundations.css'

const message = 'You need more ETH for the new fee.'
const long =
  'You need more ETH for the new fee. Buy some and come back: the purchase waits for you here.'

function Fixture() {
  return (
    <main
      style={{
        display: 'grid',
        gap: 24,
        padding: 24,
        background: 'var(--dcl-brand-purple, #4c147c)'
      }}
    >
      {/* The purchase dialogs' content column, 512px on the web and narrower on a phone. */}
      <div style={{ width: 'min(512px, 100%)', display: 'grid', gap: 24 }}>
        <div data-case="one-line">
          <Alert
            tone="warning"
            control={
              <Button size="sm" variant="secondary">
                Buy ETH
              </Button>
            }
          >
            {message}
          </Alert>
        </div>
        <div data-case="wrapped">
          <Alert
            tone="warning"
            control={
              <Button size="sm" variant="secondary">
                Buy ETH
              </Button>
            }
          >
            {long}
          </Alert>
        </div>
      </div>
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
