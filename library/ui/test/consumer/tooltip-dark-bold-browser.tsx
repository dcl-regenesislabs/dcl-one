import { createRoot } from 'react-dom/client'
import { Tooltip } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

const LABEL = 'A dark tooltip long enough to be shifted inside the viewport'

createRoot(document.getElementById('root')!).render(
  <main style={{ position: 'relative', height: 400 }}>
    <span style={{ position: 'absolute', left: 4, top: 200 }}>
      <Tooltip label={LABEL} side="top" surface="dark-bold" keepInViewport maxWidth={240}>
        <button id="start">Start</button>
      </Tooltip>
    </span>
    <span style={{ position: 'absolute', right: 4, top: 200 }}>
      <Tooltip label={LABEL} side="bottom" surface="dark-bold" keepInViewport maxWidth={240}>
        <button id="end">End</button>
      </Tooltip>
    </span>
    <span style={{ position: 'absolute', left: 160, top: 300 }}>
      <Tooltip label="Copied" side="top" surface="dark-bold" keepInViewport>
        <button id="center">Center</button>
      </Tooltip>
    </span>
    <span style={{ position: 'absolute', left: 120, top: 30 }}>
      <Tooltip label={LABEL} side="right" surface="dark-bold" keepInViewport maxWidth={160}>
        <button id="side">Side</button>
      </Tooltip>
    </span>
    <span style={{ position: 'absolute', left: 300, top: 120 }}>
      <Tooltip label="Rail" side="left" surface="dark-bold" portal>
        <button id="rail">Rail</button>
      </Tooltip>
    </span>
    <div
      id="host"
      style={{
        position: 'absolute',
        left: 0,
        top: 200,
        transform: 'scale(0.5)',
        transformOrigin: '0 0'
      }}
    >
      <span style={{ position: 'absolute', left: 300, top: 60 }}>
        <Tooltip label="Scaled" side="bottom" surface="dark-bold" keepInViewport>
          <button id="scaled">Scaled</button>
        </Tooltip>
      </span>
    </div>
    <span style={{ position: 'absolute', left: 160, top: 40 }}>
      <Tooltip label="" side="top" surface="dark-bold" keepInViewport>
        <button id="empty">Empty</button>
      </Tooltip>
    </span>
  </main>
)
