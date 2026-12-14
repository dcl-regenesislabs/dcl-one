import { useRef } from 'react'
import { createRoot } from 'react-dom/client'
import { Modal, ScrollThumb, type ScrollThumbProps } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

function Scroller({
  id,
  tone,
  rows
}: { id: string; rows: number } & Pick<ScrollThumbProps, 'tone'>) {
  const scroller = useRef<HTMLDivElement>(null)
  return (
    <div id={id} style={{ position: 'relative', width: 200, height: 200 }}>
      <div
        ref={scroller}
        className="scroller"
        tabIndex={0}
        aria-label={id}
        style={{ height: '100%', overflowY: 'auto', scrollbarWidth: 'none' }}
      >
        {Array.from({ length: rows }, (_, index) => (
          <p key={index} style={{ margin: 0, height: 40 }}>
            Row {index + 1}
          </p>
        ))}
      </div>
      <ScrollThumb target={scroller} tone={tone} />
    </div>
  )
}

const modal = new URLSearchParams(location.search).has('modal')

createRoot(document.getElementById('root')!).render(
  <main style={{ display: 'flex', gap: 24, padding: 24, background: '#161518' }}>
    <Scroller id="web" tone="web" rows={20} />
    <Scroller id="dark" tone="dark" rows={20} />
    <Scroller id="fits" tone="web" rows={3} />
    {modal && (
      <Modal title="A long dialog" onClose={() => {}}>
        <div id="modal-content" style={{ height: 3000 }}>
          Long content
        </div>
      </Modal>
    )}
  </main>
)
