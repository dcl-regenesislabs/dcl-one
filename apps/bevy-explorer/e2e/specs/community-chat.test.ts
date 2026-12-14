// Community text chat, beyond explorer-automation:
// a community the player is a member of opens its chat from the community card, the chat shows
// the community's tab and title bar, and a message typed there goes to the engine as a community
// message (`/community_state` counts it; the router's fan-out to other members is not observable
// from one client). The scenario uses a community the automation account is a member of, found
// under My Communities (VIEW ALL) wherever the browse order puts it. An account in none joins a
// public one from the browse grid (one named as a test's when there is one), and leaves it again
// once the scenario is done, so the account ends as it started.
import assert from 'node:assert/strict'
import { closeToRest, spec, until, type CommunityState, type Explorer } from '../driver/index.ts'
import { closePage, openWithKey } from './pages.ts'

const scenario = spec(import.meta.url)

const CONTROL_TIMEOUT_MS = 20_000
const TEXT_TIMEOUT_MS = 10_000
/** The most a sent message is given to reach the engine's community counters: a ceiling, the wait
 *  ends when it is counted. */
const SEND_TIMEOUT_MS = 10_000

const DETAIL = { name: 'Community sections', role: 'tablist' } as const
const OPEN_CHAT = { name: 'Open chat', role: 'button' } as const
const CONVERSATIONS = { name: 'Conversations', role: 'navigation' } as const
const OPTIONS = { name: 'Conversation options', role: 'button' } as const
const INPUT_FOCUSED = { name: 'Write a message', role: 'textbox' } as const
const INPUT_IDLE = { name: 'Press Enter to chat', role: 'textbox' } as const
/** The left column's toggle between the browse grid and My Communities, shown once the user is a
 *  member of one: My Communities lists only the user's own, wherever the browse order puts them. */
const VIEW_ALL = { name: 'VIEW ALL ›', role: 'button' } as const
const BACK_TO_BROWSE = { name: '‹ BACK', role: 'button' } as const
const CARD_PREFIX = 'Open community: '
const JOIN_PREFIX = 'Join community: '
const MORE = { name: 'More', role: 'button' } as const
const LEAVE = { name: 'Leave community', role: 'button' } as const

/** The card names in the My Communities grid. */
async function memberCards(explorer: Explorer): Promise<string[]> {
  const buttons = await explorer.hud.list('button')
  return buttons.map((button) => button.name).filter((name) => name.startsWith(CARD_PREFIX)).map((name) => name.slice(CARD_PREFIX.length))
}

/** The community cards once the grid's first page has arrived. */
async function waitForCards(explorer: Explorer): Promise<void> {
  await until(() => explorer.hud.list('button'), (buttons) => buttons.some((b) => b.name.startsWith(CARD_PREFIX)), { timeoutMs: CONTROL_TIMEOUT_MS, what: 'the community cards to load' })
}

/** The member cards, from My Communities; none when the account is a member of no community. */
async function myCommunities(explorer: Explorer): Promise<string[]> {
  if (!(await explorer.hud.isVisible(VIEW_ALL))) return []
  await explorer.hud.click(VIEW_ALL)
  await explorer.hud.wait(BACK_TO_BROWSE, { timeoutMs: TEXT_TIMEOUT_MS })
  return memberCards(explorer)
}

/** A public community of the browse grid to join, preferring one named as a test's. */
async function joinable(explorer: Explorer): Promise<string | undefined> {
  const joins = (await explorer.hud.list('button')).map((button) => button.name).filter((name) => name.startsWith(JOIN_PREFIX))
  return (joins.find((name) => /\btest\b/i.test(name)) ?? joins[0])?.slice(JOIN_PREFIX.length)
}

/** Open a community from the Communities page. */
async function openCard(explorer: Explorer, card: string): Promise<void> {
  await explorer.hud.click({ name: CARD_PREFIX + card, role: 'button' })
  await explorer.hud.wait(DETAIL, { timeoutMs: TEXT_TIMEOUT_MS })
}

/** Leave a community the scenario joined, through its detail's More menu, and wait for its card
 *  to stop being a member's (it offers Join again, or leaves My Communities). */
async function leave(explorer: Explorer, card: string): Promise<void> {
  await closeToRest(explorer)
  await openWithKey(explorer, 'communities')
  await waitForCards(explorer)
  await openCard(explorer, card)
  await explorer.hud.click(MORE)
  await explorer.hud.click(LEAVE)
  await until(() => explorer.hud.isVisible({ name: JOIN_PREFIX + card, role: 'button' }), Boolean, {
    timeoutMs: CONTROL_TIMEOUT_MS,
    what: `the card of "${card}" to be no member's`
  })
  await closePage(explorer, 'communities')
}

scenario("a member's community card opens its chat, whose tab and title bar name the community, and a message sent there is a community message", async ({ explorer, restore }) => {
  await openWithKey(explorer, 'communities')
  await waitForCards(explorer)
  let cards = await myCommunities(explorer)
  if (cards.length === 0) {
    const join = await joinable(explorer)
    if (join === undefined) {
      await closePage(explorer, 'communities')
      assert.fail('the automation account is a member of no community and the browse grid offers none to join, so community chat cannot be exercised')
    }
    restore(() => leave(explorer, join))
    await explorer.hud.click({ name: JOIN_PREFIX + join, role: 'button' })
    // the HUD reads the list again once the join is written: My Communities appears with it
    await explorer.hud.wait(VIEW_ALL, { timeoutMs: CONTROL_TIMEOUT_MS })
    cards = (await myCommunities(explorer)).filter((name) => name === join)
    assert.ok(cards.length > 0, `the joined community "${join}" should be under My Communities`)
  }
  const card = cards[0]!
  await openCard(explorer, card)
  await explorer.hud.click(OPEN_CHAT)

  // the modal and the page close, the chat opens on the community's tab
  await explorer.hud.wait(CONVERSATIONS, { timeoutMs: CONTROL_TIMEOUT_MS })
  const tabs = (await explorer.hud.list('button')).map((b) => b.name).filter((n) => /^Chat in /.test(n))
  let pressed: string | undefined
  for (const tab of tabs) {
    if ((await explorer.hud.get({ name: tab, role: 'button' })).checked === true) pressed = tab
  }
  assert.ok(pressed, `no pressed community tab among ${JSON.stringify(tabs)}`)
  const name = pressed.replace(/^Chat in /, '')
  assert.ok(card.includes(name), `the tab "${name}" should name the opened community "${card}"`)
  assert.ok(await explorer.hud.isVisible(OPTIONS), 'the community title bar should offer the conversation options')
  // the router is a server participant of the private chat room, joining on its own schedule:
  // without it nothing sent can reach anyone. A failure names who is in the room.
  let state: CommunityState
  try {
    state = await until(() => explorer.communityState(), (read) => read.channelCount > 0 && read.routerInRoom, {
      timeoutMs: CONTROL_TIMEOUT_MS,
      what: 'the engine to listen to the opened community and the message router to be in the private chat room'
    })
  } catch (error) {
    const room = await explorer.run('/dm_room').catch((failed: unknown) => `/dm_room failed: ${String(failed)}`)
    assert.fail(`${error instanceof Error ? error.message : String(error)}\n${room}`)
  }

  // a message typed in the community's chat is counted as a community message sent
  const text = `community hello ${Date.now()}`
  const typed = await explorer.hud.fill((await explorer.hud.isVisible(INPUT_FOCUSED)) ? INPUT_FOCUSED : INPUT_IDLE, text)
  assert.equal(typed.value, text, 'the chat input should hold the typed message')
  const before = state.sent ?? 0
  // the fill returned once the input had the keyboard, so the Enter is the input's: it empties as
  // the HUD hands the message to the engine
  await explorer.key('Enter')
  const value = async (): Promise<string | undefined> => ((await explorer.hud.find(INPUT_FOCUSED)) ?? (await explorer.hud.find(INPUT_IDLE)))?.value
  await until(value, (held) => held === '', { timeoutMs: TEXT_TIMEOUT_MS, what: 'the chat input to empty as it sends the community message' })
  await until(() => explorer.communityState(), (read) => (read.sent ?? 0) > before, { timeoutMs: SEND_TIMEOUT_MS, what: 'the community message to be sent' })
  // and the engine stored it under the community's channel
  const channel = state.channels.map((id) => `community:${id}`)
  const stored = await Promise.all(channel.map((c) => explorer.dmHistory(c, 5)))
  assert.ok(stored.some((lines) => lines.some((line) => line.endsWith(text))), 'the sent message should be in the community\'s stored history')
})
