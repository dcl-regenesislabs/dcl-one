import { createRoot } from 'react-dom/client'
import { installHudScale } from '@explorer-core/lib/hudScale'
import { Rail } from '@hud/design/Rail'
import { PagedRail } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { ShopHome } from '../../../shop/ui/ShopHome'

const mode = new URLSearchParams(location.search).get('mode')
const items = Array.from({ length: mode === 'single' ? 1 : 9 }, (_, i) => ({
  id: String(i),
  name: `Outfit ${i + 1}`
}))
const row = { items, pending: false }
const cards = items.map(({ id }) => (
  <div key={id} style={{ width: 194, height: 120 }}>
    Card {id}
  </div>
))
const noop = () => {}
installHudScale()
createRoot(document.getElementById('root')!).render(
  <main
    style={{
      margin: '32px 48px',
      width: mode === 'narrow' ? 760 : 1260,
      transform: 'scale(var(--ui-scale))',
      transformOrigin: 'top left'
    }}
  >
    {mode === 'gallery' ? (
      <>
        <div id="default" style={{ width: 600 }}>
          <PagedRail perPage={3} gap={8}>
            {cards}
          </PagedRail>
        </div>
        <div id="showcase" style={{ width: 600 }}>
          <Rail perPage={3} gap={8}>
            {cards}
          </Rail>
        </div>
        <div id="no-dots" style={{ width: 600 }}>
          <PagedRail perPage={3} gap={8} dots={false}>
            {cards}
          </PagedRail>
        </div>
      </>
    ) : (
      <div id="shop">
        <ShopHome
          outfits={items}
          trending={row}
          newest={row}
          renderCard={({ id }) => (
            <div key={id} style={{ width: 225, height: 220 }}>
              Item {id}
            </div>
          )}
          onOutfit={noop}
          onViewAll={noop}
          onRetry={noop}
        />
      </div>
    )}
  </main>
)
