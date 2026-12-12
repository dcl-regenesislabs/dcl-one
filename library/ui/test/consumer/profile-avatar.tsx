import { createRoot } from 'react-dom/client'
import { AvatarBody } from '@dcl/one-ui'
import '../../foundations/foundations.css'

createRoot(document.getElementById('root')!).render(
  <main style={{ minHeight: '160vh' }}>
    <AvatarBody
      name="Resident"
      preview={{
        ready: true,
        // The avatar renderers apply this style to their canvases.
        content: <canvas style={{ width: '100%', height: '100%', touchAction: 'none' }} />
      }}
    />
  </main>
)
