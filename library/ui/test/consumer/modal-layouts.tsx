import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Modal } from '../../components/Modal/Modal'
import '../../foundations/foundations.css'

// `?layout=message|detail|scene|page&tall=1`: one dialog over a page taller than the screen.
const query = new URLSearchParams(location.search)
const kind = query.get('layout') ?? 'message'
const tall = query.has('tall')
const layout = kind === 'page' ? 'scene' : (kind as 'message' | 'detail' | 'scene')
const cover = <div data-cover style={{ aspectRatio: '880 / 449', background: '#333' }} />

if (query.has('sites')) document.body.setAttribute('data-mobile-dialog-motion', '')
document.body.style.margin = '0'
window.__focusTrace = []
window.__focusAtShow = []
document.addEventListener(
  'focusin',
  (event) => {
    const target = event.target
    window.__focusTrace.push(
      target instanceof HTMLElement
        ? target.getAttribute('aria-label') || target.tagName.toLowerCase()
        : 'unknown'
    )
  },
  true
)
const nativeShowModal = HTMLDialogElement.prototype.showModal
HTMLDialogElement.prototype.showModal = function () {
  nativeShowModal.call(this)
  const target = document.activeElement
  window.__focusAtShow.push(
    target instanceof HTMLElement
      ? target.getAttribute('aria-label') || target.tagName.toLowerCase()
      : 'unknown'
  )
}

declare global {
  interface Window {
    __focusTrace: string[]
    __focusAtShow: string[]
  }
}

function ModalFixture() {
  const [open, setOpen] = useState(!query.has('trigger'))
  return (
    <main style={{ minHeight: '200vh' }}>
      {query.has('trigger') ? (
        <button type="button" onClick={() => setOpen(true)}>
          Open detail
        </button>
      ) : (
        <p>Page</p>
      )}
      {open ? (
        <Modal
          layout={layout}
          mobileBackLabel={query.has('back') ? 'Back' : undefined}
          pageContent={kind === 'page' || query.has('route')}
          title="Genesis Plaza"
          description={layout === 'message' ? 'You will return to Genesis Plaza.' : undefined}
          image={layout === 'message' ? undefined : cover}
          desktopDetailClose={query.has('cover-close') ? 'cover' : undefined}
          onClose={() => {
            document.body.dataset.closes = String(Number(document.body.dataset.closes ?? 0) + 1)
            if (query.has('route')) root.render(<nav>Places</nav>)
            else if (!query.has('sites')) setOpen(false)
          }}
        >
          <div data-body style={{ height: tall ? 1200 : 120 }} />
        </Modal>
      ) : null}
    </main>
  )
}

const root = createRoot(document.getElementById('root')!)
root.render(<ModalFixture />)
