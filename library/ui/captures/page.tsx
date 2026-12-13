// The page captures/capture.ts serves: one view at a time over a backdrop, drawn by `window.captureDraw(id)`.
import { Component, useLayoutEffect, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import '../foundations/foundations.css'
import type { CaptureView } from './views'

declare global {
  interface Window {
    /** Every view's id, title and the texts it shows, in order. */
    captureViews(): { id: string; title: string; shows: readonly string[] }[]
    /** Draws the view `id`; resolves once it is committed. Rejects for an unknown id. */
    captureDraw(id: string): Promise<void>
  }
}

function Drawn({ view, onDrawn }: { view: CaptureView; onDrawn: () => void }) {
  useLayoutEffect(onDrawn, [view, onDrawn])
  return view.render()
}

/** Rejects the draw with the error a view threw, which would otherwise unmount the page and leave the draw waiting. */
class Fails extends Component<
  { onError: (error: unknown) => void; children: ReactNode },
  { failed: boolean }
> {
  state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  componentDidCatch(error: unknown) {
    this.props.onError(error)
  }
  render() {
    return this.state.failed ? null : this.props.children
  }
}

/** Mounts the capture page for `views` in #root. */
export function mountCapturePage(views: readonly CaptureView[]): void {
  // With `?backdrop`, the image the script serves at /backdrop fills the window behind the view, as the page a dialog
  // opens over; without it the page's own background does.
  const backdrop = new URLSearchParams(location.search).has('backdrop')
  document.body.style.margin = '0'
  document.body.style.background = 'var(--dcl-bg-page)'
  const root = createRoot(document.getElementById('root')!)

  window.captureViews = () => views.map(({ id, title, shows }) => ({ id, title, shows }))
  window.captureDraw = (id) => {
    const view = views.find((candidate) => candidate.id === id)
    if (!view) return Promise.reject(new Error(`No capture view ${id}`))
    return new Promise((resolve, reject) =>
      root.render(
        <div
          data-capture={id}
          style={{
            minHeight: '100vh',
            fontFamily: 'Inter, sans-serif',
            color: 'var(--dcl-text-primary)'
          }}
        >
          {backdrop && (
            <img
              src="/backdrop"
              alt=""
              style={{
                position: 'fixed',
                inset: 0,
                width: '100vw',
                height: '100vh',
                objectFit: 'cover'
              }}
            />
          )}
          <Fails onError={reject}>
            <Drawn view={view} onDrawn={() => resolve()} />
          </Fails>
        </div>
      )
    )
  }
}
