// The page captures/capture.ts serves: one view at a time over a backdrop, drawn by `window.captureMount(id)`. Each
// view is a flow of one step (captures/flow.ts).
import { Component, useLayoutEffect, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import '../foundations/foundations.css'
import './flow'
import type { CaptureView } from './views'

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

  window.captureFlows = () =>
    views.map(({ id, title, shows }) => ({
      id,
      title,
      view: true,
      steps: [{ id: 'view', title, shows }]
    }))
  window.captureMount = (id) => {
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
              // Under the view, whatever the view is: a dialog draws in the top layer, but a page or a card would draw
              // under an image positioned after it.
              style={{
                position: 'fixed',
                inset: 0,
                zIndex: -1,
                width: '100vw',
                height: '100vh',
                objectFit: 'cover'
              }}
            />
          )}
          {/* Its own boundary per draw: one that failed keeps failing every later draw on the same page. */}
          <Fails key={id} onError={reject}>
            <Drawn view={view} onDrawn={() => resolve()} />
          </Fails>
        </div>
      )
    )
  }
}
