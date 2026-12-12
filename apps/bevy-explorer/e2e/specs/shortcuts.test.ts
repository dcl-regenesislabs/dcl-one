// explorer-automation `ShortcutsTests` (7): a key opens its page, Escape closes it; and N hides the
// nametags.
//
// | Unity test                          | Here                                   | Class   |
// | TestOpenEventsWithShortcut (X)      | X opens Events                         | Port    |
// | TestOpenPlacesWithShortcut (Z)      | Z opens Places                         | Port    |
// | TestOpenCommunitiesWithShortcut (O) | O opens Communities                    | Port    |
// | TestOpenMapWithShortcut (M)         | M opens the Map                        | Port    |
// | TestOpenBackpackWithShortcut (I)    | I opens the Backpack                   | Port    |
// | TestOpenGalleryWithShortcut (K)     | K opens the Gallery                    | Port    |
// | TestOpenSettingsWithShortcut (P)    | P opens Settings                       | Port    |
// | (none)                              | N hides the nametags, N shows them     | New     |
import assert from 'node:assert/strict'
import { spec, until } from '../driver/index.ts'
import { PAGES, closePage, openWithKey, type PageName } from './pages.ts'

const scenario = spec(import.meta.url)

const WITH_KEY: { page: PageName; unity: string }[] = [
  { page: 'events', unity: 'X' },
  { page: 'places', unity: 'Z' },
  { page: 'communities', unity: 'O' },
  { page: 'map', unity: 'M' },
  { page: 'backpack', unity: 'I' },
  { page: 'gallery', unity: 'K' },
  { page: 'settings', unity: 'P' }
]

for (const { page, unity } of WITH_KEY) {
  const key = PAGES[page].key!
  scenario(`${key} opens ${page} and Escape closes it (Unity: ${unity})`, async ({ explorer }) => {
    await openWithKey(explorer, page)
    assert.ok(await explorer.hud.isVisible(PAGES[page].marker), `${page} should be open after ${key}`)
    await closePage(explorer, page)
    assert.equal(await explorer.hud.isVisible(PAGES[page].marker), false, `${page} should be closed after Escape`)
  })
}

/** The most a press of the nametags key is given to show in `/nametag_state`. */
const NAMETAGS_TIMEOUT_MS = 10_000

scenario('N hides the nametags and N shows them again', async ({ explorer, restore }) => {
  const visibleBecomes = (wanted: boolean) =>
    until(() => explorer.nametags(), (state) => state.visible === wanted, {
      timeoutMs: NAMETAGS_TIMEOUT_MS,
      intervalMs: 100,
      what: `the nametags to ${wanted ? 'show' : 'hide'} after N`
    })
  // the visibility is the session's, which the scenarios after this one share
  restore(async () => {
    await explorer.run('/nametags true')
  })
  await explorer.run('/nametags true')
  await explorer.key('KeyN')
  await visibleBecomes(false)
  await explorer.key('KeyN')
  await visibleBecomes(true)
})
