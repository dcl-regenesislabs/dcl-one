import { createRoot } from 'react-dom/client'
import { useState } from 'react'
import { ShopFiltersSheet } from '@dcl/one-ui'
import { ShopCatalogueFilters } from '../../apps/shop/ShopCatalogueFilters'
import '@dcl/one-ui/foundations.css'

// The Shop's catalogue filters in the phone sheet, as /shop/items opens them: Shop All, Price and Status open.
function Sheet() {
  const [category, setCategory] = useState('all')
  const [subCategory, setSubCategory] = useState<string | null>(null)
  const [priceMin, setPriceMin] = useState('')
  const [priceMax, setPriceMax] = useState('')
  const [rarities, setRarities] = useState<string[]>([])
  const [status, setStatus] = useState<'all' | 'on_sale' | 'not_for_sale'>('all')
  const [smart, setSmart] = useState(false)
  return (
    <ShopFiltersSheet open title="Filters" actionLabel="Show items" onClose={() => undefined}>
      <ShopCatalogueFilters
        category={category}
        subCategory={subCategory}
        onCategory={setCategory}
        onSub={setSubCategory}
        priceMin={priceMin}
        priceMax={priceMax}
        onPriceMin={setPriceMin}
        onPriceMax={setPriceMax}
        rarities={rarities}
        onToggleRarity={(r) =>
          setRarities((all) => (all.includes(r) ? all.filter((x) => x !== r) : [...all, r]))
        }
        status={status}
        onStatus={setStatus}
        smart={smart}
        onSmart={setSmart}
      />
    </ShopFiltersSheet>
  )
}

createRoot(document.getElementById('root')!).render(<Sheet />)
