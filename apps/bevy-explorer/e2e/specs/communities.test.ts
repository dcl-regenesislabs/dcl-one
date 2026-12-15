// explorer-automation `CommunitiesTests` (4): the Communities section's content, invites view,
// search and community detail. The Bevy page is read-only here: no scenario creates, joins or
// leaves a community. Its titles ("My Communities", "Browse Communities (N)", "Results for '…'")
// and its empty messages are text without a role, so the HUD commands cannot read them. Invites &
// Requests is a button named "Invites & Requests", followed by ", <n> pending" when something waits
// on the user; it opens the user's invites and requests in place of the grid, with Back. The card's cover or name opens its detail using the card's own button.
// A private community the account is not in shows a notice in place of its `Community sections`
// tabs; its card's action, the next button in the document, is Request to Join or Cancel join request.
// The grid holds 20 cards a page and reads the next as its end scrolls into view.
// Search runs on the server a second after typing stops.
//
// | Unity test                    | Here                                                                 | Class   |
// | TestCommunitiesPanelContent   | CREATE A COMMUNITY, Invites & Requests, the search field and a card; not the two titles or the count | Partial |
// | TestOpenInvitesAndRequests    | the view replaces the grid and Back returns to it; its titles are read only when the account has invites or requests | Partial |
// | TestSearchCommunities         | the query is a word of the first card read, not "Decentraland"; a query nothing matches empties the grid; Back returns to every community; no readable results title or count | Partial |
// | TestOpenCommunityDetail       | the detail's name is part of the card's name, not equal to it; the ANNOUNCEMENTS tab stands for the sections; a private community the account is not in is not tried, its detail showing a notice in their place | Partial |
import assert from 'node:assert/strict'
import { spec, until, type Explorer } from '../driver/index.ts'
import { PAGES, closePage, openWithKey } from './pages.ts'

const scenario = spec(import.meta.url)

const CONTROL_TIMEOUT_MS = 20_000
const TEXT_TIMEOUT_MS = 10_000

const SEARCH = { name: 'Search', role: 'textbox' } as const
const CREATE = { name: '+ CREATE A COMMUNITY', role: 'button' } as const
const DETAIL = { name: 'Community sections', role: 'tablist' } as const
const ANNOUNCEMENTS = { name: 'ANNOUNCEMENTS', role: 'tab' } as const
const CARD_PREFIX = 'Open community: '
const OUTSIDER_ACTIONS = new Set(['Request to Join', 'Cancel join request'])
const BACK = { name: 'Back to Browse Communities', role: 'button' } as const
const INVITES = { name: 'Invites & Requests', role: 'button', exact: false } as const
/** Unity tries up to five cards until one opens. */
const CARDS_TRIED = 5

/** The names of the community cards on the page. */
async function communityCards(explorer: Explorer): Promise<string[]> {
  const buttons = await explorer.hud.list('button')
  return buttons.map((button) => button.name).filter((name) => name.startsWith(CARD_PREFIX)).map((name) => name.slice(CARD_PREFIX.length))
}

/** The cards once the grid's first page has arrived. */
function waitForCards(explorer: Explorer): Promise<string[]> {
  return until(() => communityCards(explorer), (cards) => cards.length > 0, { timeoutMs: CONTROL_TIMEOUT_MS, what: 'the community cards to load' })
}

/** The first word of the community's name, read from a card's name. */
function searchWordOf(cardName: string): string {
  return cardName.split(' ')[0]!
}

/** The cards whose detail shows its sections. */
async function readableCards(explorer: Explorer): Promise<string[]> {
  const names = (await explorer.hud.list('button')).map((button) => button.name)
  return names.filter((name, i) => name.startsWith(CARD_PREFIX) && !OUTSIDER_ACTIONS.has(names[i + 1] ?? '')).map((name) => name.slice(CARD_PREFIX.length))
}

/** The page's Close button, and the detail's while it is open. */
async function closeButtons(explorer: Explorer): Promise<number> {
  return (await explorer.hud.list('button')).filter((button) => button.name === 'Close').length
}

/** Click a card's cover and say whether the detail opened with its sections; one that opened
 *  without them is closed, since it covers the grid. */
async function openCard(explorer: Explorer, card: string): Promise<string | undefined> {
  const before = await closeButtons(explorer)
  try {
    await explorer.hud.click({ name: CARD_PREFIX + card, role: 'button' })
    await explorer.hud.wait(DETAIL, { timeoutMs: TEXT_TIMEOUT_MS })
    return undefined
  } catch (error) {
    const failure = error instanceof Error ? error.message : String(error)
    const open = await closeButtons(explorer)
    if (open > before) {
      await explorer.hud.click({ name: 'Close', role: 'button', index: open - 1 })
      await until(() => closeButtons(explorer), (count) => count < open, { timeoutMs: CONTROL_TIMEOUT_MS, what: `the detail of "${card}" to close` })
    }
    return failure
  }
}

scenario('the Communities page shows its create button, search and community cards', async ({ explorer }) => {
  await openWithKey(explorer, 'communities')
  assert.ok(await explorer.hud.isVisible(CREATE), 'Left column should offer the CREATE A COMMUNITY button')
  assert.ok(await explorer.hud.isVisible(SEARCH), 'The page should offer the community search')
  assert.ok(await explorer.hud.isVisible(INVITES), 'Left column should offer Invites & Requests')
  const cards = await waitForCards(explorer)
  assert.ok(cards[0]!.trim().length > 0, 'The browse grid should contain community cards with a name')
  await closePage(explorer, 'communities')
})

scenario('the Invites & Requests view opens and Back returns to the grid', async ({ explorer }) => {
  await openWithKey(explorer, 'communities')
  const first = (await waitForCards(explorer))[0]!
  await explorer.hud.click(INVITES)
  await explorer.hud.wait(BACK, { timeoutMs: CONTROL_TIMEOUT_MS })
  // its titles show only when something is pending; with nothing, it shows one line of text
  const headings = (await explorer.hud.list('heading')).map((h) => h.name)
  const titled = headings.some((name) => /^Invites \(\d+\)$/.test(name))
  if (titled) assert.ok(headings.some((name) => /^Requests Sent \(\d+\)$/.test(name)), `the view should title Requests Sent: ${headings.join(', ')}`)
  await explorer.hud.click(BACK)
  await until(() => communityCards(explorer), (cards) => cards.includes(first), { timeoutMs: TEXT_TIMEOUT_MS, what: 'the browse grid to return after Back' })
  assert.equal(await explorer.hud.isVisible(BACK), false, 'Browsing every community should offer no Back')
  await closePage(explorer, 'communities')
})

scenario('searching communities filters the cards and emptying the search restores them', async ({ explorer }) => {
  await openWithKey(explorer, 'communities')
  const all = await waitForCards(explorer)
  const query = searchWordOf(all[0]!)
  assert.ok(query.length > 0, `no search word in the first card "${all[0]}"`)

  const typed = await explorer.hud.fill(SEARCH, query)
  assert.equal(typed.value, query, 'the search field should hold the typed query')
  const lowered = query.toLowerCase()
  await until(() => communityCards(explorer), (cards) => cards.length > 0 && cards.every((name) => name.toLowerCase().includes(lowered)), {
    timeoutMs: TEXT_TIMEOUT_MS,
    what: `only community cards matching "${query}"`
  })
  assert.ok(await explorer.hud.isVisible(BACK), 'Search results should offer Back to every community')

  await explorer.hud.fill(SEARCH, `no-community-called-${Date.now()}`)
  await until(() => communityCards(explorer), (cards) => cards.length === 0, { timeoutMs: TEXT_TIMEOUT_MS, what: 'no community cards for a name nothing matches' })

  // the grid reads further pages as they scroll into view, so its first card stands for the rest
  await explorer.hud.fill(SEARCH, '')
  const first = all[0]!
  await until(() => communityCards(explorer), (cards) => cards.includes(first), { timeoutMs: TEXT_TIMEOUT_MS, what: 'every community to return when the search is emptied' })
  assert.equal(await explorer.hud.value(SEARCH), '', 'the search field should be empty')
  assert.equal(await explorer.hud.isVisible(BACK), false, 'Browsing every community should offer no Back')
  await closePage(explorer, 'communities')
})

scenario('a community card opens its detail with the same name', async ({ explorer }) => {
  await openWithKey(explorer, 'communities')
  await waitForCards(explorer)
  const cards = await readableCards(explorer)
  assert.ok(cards.length > 0, 'The browse grid should hold a community whose detail the account can read')

  let opened: string | undefined
  const failures: string[] = []
  for (const card of cards.slice(0, CARDS_TRIED)) {
    const failure = await openCard(explorer, card)
    if (failure === undefined) {
      opened = card
      break
    }
    failures.push(failure)
  }
  assert.ok(opened !== undefined, `Clicking a community card should open the community detail popup: ${failures.join('; ')}`)

  // The page's own heading comes first; the detail's is the name of the community.
  const headings = await until(() => explorer.hud.list('heading'), (list) => list.length > 1, { timeoutMs: TEXT_TIMEOUT_MS, what: "the community detail's name" })
  const name = headings.at(-1)!.name
  assert.ok(opened.includes(name), `Community detail should show the clicked community's name: card "${opened}", detail "${name}"`)
  assert.ok(await explorer.hud.isVisible(ANNOUNCEMENTS), 'Community detail should show its section tabs')

  // The page's Close button comes first in the document and the detail's last.
  const buttons = await explorer.hud.list('button')
  const closes = buttons.filter((button) => button.name === 'Close').length
  await explorer.hud.click({ name: 'Close', role: 'button', index: closes - 1 })
  await explorer.hud.waitHidden(DETAIL, CONTROL_TIMEOUT_MS)
  assert.ok(await explorer.hud.isVisible(PAGES.communities.marker), 'Closing the detail should leave the Communities page open')
  await closePage(explorer, 'communities')
})
