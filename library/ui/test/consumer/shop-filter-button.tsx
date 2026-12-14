import { createRoot } from 'react-dom/client'
import { ShopOpenFilters } from '@dcl/one-ui'
import '../../foundations/foundations.css'

createRoot(document.getElementById('root')!).render(
  <ShopOpenFilters inline onOpenFilters={() => document.body.setAttribute('data-opened', 'true')} />
)
