import { createRoot } from 'react-dom/client'
import { PagedRail } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// PagedRails of 100px cards 10px apart, three to a 320px page: `#three` has eight cards (three pages) and `#two` five
// (two pages). A test resizes `#three` by its width. The fields around them hold a focus that is not the rails'.
const cards = (count: number) =>
  Array.from({ length: count }, (_, index) => (
    <div key={index} style={{ width: 100, height: 60, background: '#555' }}>
      Card {index + 1}
    </div>
  ))

createRoot(document.getElementById('root')!).render(
  <div style={{ display: 'grid', justifyItems: 'start', gap: 40, padding: 60 }}>
    <input aria-label="Before" />
    <div id="three" style={{ width: 320 }}>
      <PagedRail perPage={3} gap={10}>
        {cards(8)}
      </PagedRail>
    </div>
    <div id="two" style={{ width: 320 }}>
      <PagedRail perPage={3} gap={10}>
        {cards(5)}
      </PagedRail>
    </div>
    <input aria-label="After" />
  </div>
)
