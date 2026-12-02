// The QA Automation Suite's TELEPORT cases (beyond explorer-automation, which has none): a
// coordinate in a chat message, `/goto x,y`, `/world <name>` and `/goto x,y` inside a world. The
// HUD runs `/goto` and `/world` itself (explorer-core chatCommands.ts) and sends nothing to the
// chat; a coordinate in a message is a `button` named by the coordinate (chatText.tsx) that asks
// "Jump to this location?" first (chatLinkPrompts.tsx). Each case is read through the
// engine: `/world_state`'s `arrivals` grows and the player stands in the parcel asked for
// (floor(x / 16), floor(z / 16)), or the realm is the world's.
//
// | Suite case            | Here                                                                         | Class   |
// | Coordinates on chat   | a message carrying "x,y" renders the coordinate as a button; clicking it teleports there | Port    |
// | Coordinates via command | `/goto x,y` typed in the chat teleports there                              | Port    |
// | Worlds                | `/world <name>` changes the realm to the world                               | Partial |
// | Coordinates in world  | in the world, `/goto x,y` teleports and the player stays in the world        | Partial |
//
// Partial, Worlds: the suite's `olavra` is not a world on decentraland.zone, so the world is
// `DCL_E2E_WORLD` (`33.dcl.eth` by default: a zone world open to anyone, parcels 0,0 to 4,5, spawn
// 0,0); the in-world `/goto` targets `DCL_E2E_WORLD_PARCEL` (2,3), away from the spawn.
// The world's access must let the test accounts in (unrestricted, or them on its allow-list), or the
// HUD answers "Can't travel there". The arrival is read from `realmName`: a world's `realm` and
// content origin stay the catalyst's (`https://peer.decentraland.zone`), as its about names that one. `/goto <world>` is the same parse as `/world` (chatCommands.ts)
// and is not run twice.
// Partial, Coordinates in world: a landing is on the spawn points of the scene the parcel belongs to,
// or anywhere in its base parcel when it has none (restricted_actions teleport.rs), as it is in
// Genesis City. `33.dcl.eth` is one scene over all its parcels, so `/goto 2,3` lands by its base,
// 0,0: the arrival in the world is asserted and the parcel is reported, not compared.
// Not covered, Via Map: the Map's place card's JUMP IN never made the teleport in two CI runs in a
// row (no arrival in 90 s), cause unknown.
//
// Every scenario puts the player back on the realm and the parcel it started on.
import assert from 'node:assert/strict'
import { closeToRest, spec, until, type Explorer, type WorldState } from '../driver/index.ts'
import { NEARBY_CHAT, RAIL_CHAT, closeChat, openChat, submitLine } from './chat.ts'

const scenario = spec(import.meta.url)

const PARCEL_METERS = 16
/** A teleport's arrival: the realm's scenes around the parcel load before `inWorld` returns. */
const ARRIVAL_TIMEOUT_MS = 90_000
/** A realm change: the world's about, its scenes and the comms connection. */
const REALM_TIMEOUT_MS = 120_000
const CONTROL_TIMEOUT_MS = 20_000
const WORLD = (process.env.DCL_E2E_WORLD ?? '33.dcl.eth').toLowerCase()
const WORLD_PARCEL = (process.env.DCL_E2E_WORLD_PARCEL ?? '2,3').split(',').map(Number) as [number, number]
const SCENARIO_TIMEOUT_MS = 300_000

type Parcel = [number, number]

function parcelOf(state: WorldState): Parcel {
  assert.ok(state.position, 'the player should have a position in the world')
  return [Math.floor(state.position[0] / PARCEL_METERS), Math.floor(state.position[2] / PARCEL_METERS)]
}

const showParcel = ([x, y]: Parcel): string => `${x},${y}`

/** The HUD back after an arrival: `/world_state` reads `inWorld` while the HUD's loading screen still
 *  covers the page, rail included, until the scenes around the player are loaded. */
async function hudBack(explorer: Explorer): Promise<void> {
  await explorer.hud.wait(RAIL_CHAT, { state: 'actionable', timeoutMs: ARRIVAL_TIMEOUT_MS })
}

/** Where the scenario started, and the restore that takes the player back there. */
async function startingPoint(explorer: Explorer, restore: (undo: () => Promise<void>) => void): Promise<{ state: WorldState; parcel: Parcel }> {
  const state = await explorer.waitInWorld()
  await hudBack(explorer)
  const parcel = parcelOf(state)
  restore(async () => {
    // A failure can leave the Map or the chat open: the rail, and the chat's button on it, come back at rest.
    await closeToRest(explorer)
    await closeChat(explorer)
    await explorer.waitInWorld(ARRIVAL_TIMEOUT_MS)
    // back to the starting realm before its parcel: a World by its name, Genesis City by its URL
    await explorer.returnToRealm(state, { timeoutMs: REALM_TIMEOUT_MS })
    const back = await explorer.worldState()
    if (showParcel(parcelOf(back)) !== showParcel(parcel)) await explorer.teleport(parcel[0], parcel[1], { timeoutMs: ARRIVAL_TIMEOUT_MS })
    await hudBack(explorer)
  })
  return { state, parcel }
}

/** Wait for an arrival counted after `before`, then for the player to stand in `parcel`. */
async function waitArrivalAt(explorer: Explorer, before: number, parcel: Parcel): Promise<WorldState> {
  await until(() => explorer.worldState(), (state) => state.arrivals > before && state.inWorld, { timeoutMs: ARRIVAL_TIMEOUT_MS, what: `the arrival at ${showParcel(parcel)}` })
  const there = await until(() => explorer.worldState(), (state) => state.position !== null && showParcel(parcelOf(state)) === showParcel(parcel), {
    timeoutMs: CONTROL_TIMEOUT_MS,
    what: `the player to stand in parcel ${showParcel(parcel)}`
  })
  await hudBack(explorer)
  return there
}

/** A parcel a couple away from the start: near enough to load fast, far enough to be another parcel. */
const nearby = ([x, y]: Parcel, dx: number, dy: number): Parcel => [x + dx, y + dy]

scenario(
  'a coordinate in a chat message is a button that teleports to it',
  async ({ explorer, restore }) => {
    const { parcel } = await startingPoint(explorer, restore)
    const target = nearby(parcel, 2, 0)
    const coordinate = showParcel(target)
    await openChat(explorer)
    // An earlier spec can leave a community's conversation shown, whose messages /chat_history does
    // not hold and whose members would get this one: the message goes to Nearby.
    if (!(await explorer.hud.get(NEARBY_CHAT)).checked) await explorer.hud.click(NEARBY_CHAT)
    await until(async () => (await explorer.hud.get(NEARBY_CHAT)).checked, (shown) => shown === true, { timeoutMs: CONTROL_TIMEOUT_MS, what: 'the Nearby conversation to show' })
    await openChat(explorer)
    await submitLine(explorer, `automation teleport ${coordinate}`)

    // Earlier runs left the same coordinate in the history: the newest is the last in the page's order.
    const buttons = await until(
      async () => (await explorer.hud.list('button')).filter((entry) => entry.name === coordinate),
      (found) => found.length > 0,
      { timeoutMs: CONTROL_TIMEOUT_MS, what: `the coordinate ${coordinate} to render as a button in the chat` }
    )
    const before = (await explorer.worldState()).arrivals
    await explorer.hud.click({ name: coordinate, role: 'button', index: buttons.length - 1 })
    // the coordinate asks first, naming the place (chatLinkPrompts.tsx); its Jump in travels
    await explorer.hud.wait(JUMP_PROMPT, { timeoutMs: CONTROL_TIMEOUT_MS })
    await explorer.hud.click({ name: 'Jump in', role: 'button' })
    await waitArrivalAt(explorer, before, target)
    await closeChat(explorer)
  },
  { timeoutMs: SCENARIO_TIMEOUT_MS }
)

scenario(
  '/goto x,y typed in the chat teleports to the parcel',
  async ({ explorer, restore }) => {
    const { parcel } = await startingPoint(explorer, restore)
    const target = nearby(parcel, 0, 2)
    await openChat(explorer)
    const before = (await explorer.worldState()).arrivals
    await submitLine(explorer, `/goto ${showParcel(target)}`)
    await waitArrivalAt(explorer, before, target)
    await closeChat(explorer)
  },
  { timeoutMs: SCENARIO_TIMEOUT_MS }
)

scenario(
  `/world ${WORLD} changes the realm to the world, and /goto there teleports inside it`,
  async ({ explorer, restore, t }) => {
    const { state } = await startingPoint(explorer, restore)
    await openChat(explorer)
    await submitLine(explorer, `/world ${WORLD}`)
    const inWorld = await until(() => explorer.worldState(), (now) => now.arrivals > state.arrivals && now.inWorld && (now.realmName ?? '').toLowerCase() === WORLD, {
      timeoutMs: REALM_TIMEOUT_MS,
      what: `the arrival in ${WORLD}`
    })
    assert.notEqual(inWorld.realmName, state.realmName, 'the realm should have changed to the world')
    await hudBack(explorer)

    await openChat(explorer)
    await submitLine(explorer, `/goto ${showParcel(WORLD_PARCEL)}`)
    const there = await until(() => explorer.worldState(), (now) => now.arrivals > inWorld.arrivals && now.inWorld, {
      timeoutMs: ARRIVAL_TIMEOUT_MS,
      what: `the arrival at ${showParcel(WORLD_PARCEL)} in ${WORLD}`
    })
    await hudBack(explorer)
    t.diagnostic(`/goto ${showParcel(WORLD_PARCEL)} in ${WORLD} landed in parcel ${showParcel(parcelOf(there))}`)
    assert.equal((there.realmName ?? '').toLowerCase(), WORLD, 'a /goto inside a world should keep the player in the world')
    await closeChat(explorer)
  },
  { timeoutMs: SCENARIO_TIMEOUT_MS }
)

/** The question a chat coordinate asks before it travels. */
const JUMP_PROMPT = { name: 'Jump to this location?', role: 'dialog' } as const
