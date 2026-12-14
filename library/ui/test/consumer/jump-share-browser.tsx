import { createRoot } from 'react-dom/client'
import { JumpCard } from '../../apps/sites/jump/JumpCard'
import { JumpEventActions } from '../../apps/sites/jump/JumpEventActions'
import '../../foundations/foundations.css'

/** An upcoming event's jump card, as the jump page draws it: the card clips its own overflow. */
function Fixture() {
  return (
    <main
      style={{
        display: 'flex',
        justifyContent: 'flex-end',
        padding: 16,
        background: 'var(--dcl-neutrals-shadow)'
      }}
    >
      <div style={{ width: 560 }} data-fixture="jump-share">
        <JumpCard
          kind="event"
          title="Watch Party"
          creator={{ name: 'Host' }}
          location={{ parcel: '0,0' }}
          when={{ label: 'Tomorrow 8:00 PM', ended: false }}
          actions={
            <JumpEventActions
              state="upcoming"
              remind={{ active: false, pending: false, onToggle: () => {} }}
              share={{ xHref: 'https://x.com/intent/post', onCopyLink: () => {} }}
            />
          }
        />
      </div>
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
