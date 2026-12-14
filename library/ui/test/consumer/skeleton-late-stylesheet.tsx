import { createRoot } from 'react-dom/client'
import { ShopFilterBar } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// The Shop's results bar while it loads: its count is a Skeleton the bar sizes through its own class.
createRoot(document.getElementById('root')!).render(
  <ShopFilterBar
    sort="newest"
    onSort={() => undefined}
    sortOptions={[{ key: 'newest', label: 'Newest' }]}
    total={null}
    loading
  />
)
