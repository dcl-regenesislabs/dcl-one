import { createRoot } from 'react-dom/client'
import { TextArrow } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

createRoot(document.getElementById('root')!).render(
  <main style={{ width: 288, padding: 16 }}>
    <div style={{ display: 'flex', flexWrap: 'wrap' }}>
      <TextArrow
        size="sm"
        href="#blog"
        arrow="start"
        label="Back to the blog and all the latest community announcements"
      />
      <TextArrow size="lg" href="#all" label={'Community'.repeat(7)} />
    </div>
    <div style={{ display: 'flex' }}>
      <span style={{ flex: '1 1 260px', minWidth: 0 }}>Collectibles</span>
      <TextArrow size="sm" href="#more" label="See all" />
    </div>
  </main>
)
