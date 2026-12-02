// The QA Automation Suite's MAP cases beyond explorer-automation's NavmapTests and MinimapTests
// (navmap.test.ts clicks every category chip; minimap.test.ts opens the Map from the minimap; M is
// the shortcuts spec's): a category's side list, the search with no match, and what the Bevy Map lacks. A chip
// other than All opens a side list headed by the category with MOST ACTIVE, BEST RATED and NEWEST
// and its places as cards; the search bar's Clear search closes it, sliding the panel out of view,
// where it stays in the page, inert (map/panel/RightPanel.tsx). The search field is `Search`; Enter
// runs the search (map/panel/SearchBar.tsx), whose results are cards like the category's, or a
// "No results founds" status; it spends its first Escape clearing itself. The place card and its
// JUMP IN are teleport.test.ts's.
//
// | Suite case | Here                                                                                 | Class   |
// | Filters    | a category chip opens its side list with the three sorts and place cards; Close closes it | Partial |
// | Search     | a search no place or world matches lists no result                                   | Partial |
// | Layers     | the Layers modal with its pins, details and map types                                | Gap     |
// | Search     | the place card's like, dislike, favourite, share, Start Navigation, photos and events  | Gap     |
//
// Partial, Filters: the suite reads the scenes each filter pins on the map; the map's pins are not
// addressable, so the side list that comes with them is read, for one chip that lists something.
// Nothing asserts zone's listings as literals. Partial, Search: the found place's card is
// teleport.test.ts's; here the empty search, whose result list is absent.
// Gaps: the Bevy Map has no Layers control and a satellite map only (Notion U6); its place card has
// JUMP IN, the location, the parcel count and the description (MapPage.tsx PlacePanel), none of the
// other controls.
import assert from 'node:assert/strict'
import { spec, until, type Explorer } from '../driver/index.ts'
import { PAGES, closePage, openWithKey } from './pages.ts'

const scenario = spec(import.meta.url)

const SEARCH = PAGES.map.marker
const SORTS = ['MOST ACTIVE', 'BEST RATED', 'NEWEST'] as const
const CHIPS = ['Art', 'Social', 'Game', 'Music', 'Fashion'] as const
/** A side-list card: LIVE when live, the title, then "created by <owner>" and the player count when
 *  it has them (map/panel/SearchResults.tsx). Only a card with an owner is told from the other buttons. */
const CARD = /^(?:LIVE\s+)?(.+?)\s+created by /u
/** What the results show when nothing matches: a status with no name, read by its text. */
const NO_RESULTS = 'No results'
const CONTROL_TIMEOUT_MS = 20_000
/** The search bar's ×, which also closes a category's list. */
const CLEAR_SEARCH = { name: 'Clear search', role: 'button' } as const
/** The search waits out its debounce and the places and worlds queries before it shows results. */
const SEARCH_SETTLE_TIMEOUT_MS = 10_000
/** The most status regions the page may hold at once (the results', the loading screen's...). */
const MAX_STATUSES = 4

/** The text of every status region the page shows: they have no name to be told apart by. */
function statusTexts(explorer: Explorer): () => Promise<string[]> {
  return async () => {
    const texts: string[] = []
    for (let index = 0; index < MAX_STATUSES; index++) {
      // find() refuses an index past the matches; read() reports it as not found
      const status = await explorer.hud.read({ role: 'status', index })
      if (!status.found) break
      texts.push(status.text)
    }
    return texts
  }
}

async function placeCards(explorer: Explorer): Promise<string[]> {
  return (await explorer.hud.list('button')).map((entry) => entry.name).filter((name) => CARD.test(name))
}

scenario("a category chip opens its side list with the three sorts and the category's places", async ({ explorer, t }) => {
  await openWithKey(explorer, 'map')
  for (const chip of CHIPS) {
    await explorer.hud.click({ name: chip, role: 'button', index: 0 })
    for (const sort of SORTS) await explorer.hud.wait({ name: sort, role: 'button' }, { timeoutMs: CONTROL_TIMEOUT_MS })
    const cards = await until(() => placeCards(explorer), (found) => found.length > 0, { timeoutMs: CONTROL_TIMEOUT_MS, what: `places in the ${chip} list` }).catch(() => [])
    if (cards.length === 0) continue
    t.diagnostic(`${chip} lists ${cards.length} places`)
    // The category's list is the search bar's: its Clear search closes it (map/panel/SearchBar.tsx).
    assert.ok(await explorer.hud.isVisible(CLEAR_SEARCH), 'the side list should offer Clear search')
    await explorer.hud.click(CLEAR_SEARCH)
    // the panel slides out and stays in the page, inert: the sorts stop taking clicks
    await until(
      async () => (await explorer.hud.find({ name: SORTS[0], role: 'button' }))?.actionable === true,
      (actionable) => !actionable,
      { timeoutMs: CONTROL_TIMEOUT_MS, what: 'the side list to close' }
    )
    await closePage(explorer, 'map')
    return
  }
  throw new Error(`none of the ${CHIPS.join(', ')} lists showed a place`)
})

scenario('a search nothing matches lists no result', async ({ explorer }) => {
  await openWithKey(explorer, 'map')
  const query = `zzqx${Date.now().toString(36)}`
  assert.equal((await explorer.hud.fill(SEARCH, query)).value, query, 'the search field should hold the query')
  await explorer.key('Enter')
  await until(statusTexts(explorer), (texts) => texts.some((text) => text.includes(NO_RESULTS)), {
    timeoutMs: SEARCH_SETTLE_TIMEOUT_MS,
    what: `the results to say nothing matches "${query}"`
  })
  assert.deepEqual(await placeCards(explorer), [], `no place or world should match "${query}"`)
  await closePage(explorer, 'map')
})

scenario('the Layers button opens the pins, details and map types', async () => {}, {
  todo: 'the Bevy Map has no Layers control, and only the satellite map (Notion U6)'
})

scenario("a place card offers like, dislike, favourite, share and Start Navigation, with the place's photos and events", async () => {}, {
  todo: 'the Map place card has JUMP IN, the location, the parcel count and the description only (MapPage.tsx PlacePanel; Notion U6)'
})
