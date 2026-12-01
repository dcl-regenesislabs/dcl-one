// The Backpack's Saved Outfits grid for the real-browser test (library/ui/test/saved-outfits.browser.build.test.ts):
// the page's card, grid and rows around the real slot cards, with the styles a HUD host's page loads, inside a 1080-reference canvas scaled by
// `?scale=` as MainMenuShell scales it. `?rows=single` saves outfits in the first row only.
import { createRoot } from 'react-dom/client'
import type { Outfit } from '@explorer-core/engine/protocol'
import '../../../../foundations/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { OutfitSlotCard } from '../../features/backpack/OutfitSlotCard'
import styles from '../../features/backpack/BackpackPage.module.css'

declare global {
  interface Window {
    outfitEvents: string[]
  }
}

const OUTFIT: Outfit = {
  bodyShape: 'urn:decentraland:off-chain:base-avatars:BaseMale',
  eyes: { color: { r: 0.37, g: 0.22, b: 0.19, a: 1 } },
  hair: { color: { r: 0.6, g: 0.36, b: 0.2, a: 1 } },
  skin: { color: { r: 0.8, g: 0.6, b: 0.47, a: 1 } },
  wearables: [],
  forceRender: []
}

const params = new URLSearchParams(location.search)
const scale = Number(params.get('scale') ?? '1')
const savedRows = params.get('rows') === 'single' ? 1 : 2
window.outfitEvents = []
const record = (event: string) => () => {
  window.outfitEvents.push(event)
}

createRoot(document.getElementById('root')!).render(
  <div
    id="canvas"
    style={{
      position: 'fixed',
      top: 0,
      left: 0,
      width: `calc(100% / ${scale})`,
      height: `calc(100% / ${scale})`,
      transform: `scale(${scale})`,
      transformOrigin: 'top left',
      overflow: 'hidden'
    }}
  >
    <section className={styles.card}>
      <div className={styles.outfits}>
        {[0, 1].map((row) => (
          <div key={row} className={styles.outfitRow}>
            {Array.from({ length: 5 }, (_, column) => {
              const index = row * 5 + column
              const saved = row < savedRows
              return (
                <OutfitSlotCard
                  key={index}
                  index={index}
                  outfit={saved ? OUTFIT : null}
                  firstEmpty={!saved && column === 0}
                  equipped={false}
                  loading={false}
                  busy={null}
                  equipping={false}
                  inert={false}
                  onSave={record(`save ${index + 1}`)}
                  onPreview={record(`preview ${index + 1}`)}
                  onEquip={record(`equip ${index + 1}`)}
                  onDelete={record(`delete ${index + 1}`)}
                />
              )
            })}
          </div>
        ))}
      </div>
    </section>
  </div>
)
