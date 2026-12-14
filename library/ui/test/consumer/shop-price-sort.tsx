import { createRoot } from 'react-dom/client'
import { ShopFilterBar, ShopInventorySearch } from '@dcl/one-ui'
import '../../foundations/foundations.css'

const sorts = [
  { key: 'price-asc', label: 'filterBar.sortCheapest' },
  { key: 'price-desc', label: 'filterBar.sortMostExpensive' }
]

createRoot(document.getElementById('root')!).render(
  <main>
    {sorts.map(({ key }) => (
      <ShopFilterBar
        key={key}
        sort={key}
        sortOptions={sorts}
        onSort={() => {}}
        onOpenFilters={() => {}}
        total={1580}
        loading={false}
        search={
          key === 'price-desc' ? <ShopInventorySearch value="" onChange={() => {}} /> : undefined
        }
      />
    ))}
  </main>
)
