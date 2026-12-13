// The QA Automation Suite's EMOTES cases beyond explorer-automation's EmoteWheelTests and
// BackpackEmotesTests (emote-wheel.test.ts, backpack-emotes.test.ts): the wheel showing what the
// Backpack assigned, and an emote played from B and a digit. The Backpack lists its slots as
// `<slot> <emote or None>` (backpack.ts emoteSlots); the wheel names them `Emote slot <n>` with
// `: <emote>` when one is set (emote-wheel.test.ts), and its hint names the keys of the first and
// last slot: "Press [Num 1 .. Num 0] to play a slot's emote" on the default bindings.
//
// | Suite case   | Here                                                                                | Class   |
// | Wheel        | B opens the wheel; each of its ten slots names the emote the Backpack's slot holds   | Port    |
// | Play         | B, then a slot's digit, plays that slot's emote and closes the wheel                 | Port    |
//
// Play: either digit key of the slot, each its own scenario. The explorer binds each quick emote
// (`QuickEmote0` to `QuickEmote9`, inputs.rs) to its numpad key and its top-row digit (the digits
// 1 to 4 are scene actions too, which the open wheel mutes), and the HUD plays QuickEmoteN only
// while the wheel is open (useEngineSession.ts). The emote closes the wheel: B, then
// `/press_key Digit<n>` or `/press_key Numpad<n>` with the wheel still open. Each scenario plays
// a slot whose emote the avatar is not already playing, so only its own key can satisfy it.
//
// Animations (a slot's emote playing on the Backpack's preview avatar) are backpack-emotes.test.ts's;
// the wheel's own click is emote-wheel.test.ts.
import assert from 'node:assert/strict'
import { spec, until } from '../driver/index.ts'
import { emoteSlots, openBackpack } from './backpack.ts'
import { closePage } from './pages.ts'

const scenario = spec(import.meta.url)

const WHEEL = { name: 'Close emotes', role: 'button' } as const
const WHEEL_SLOT = /^Emote slot (\d)(?:: (.+))?$/
const CONTROL_TIMEOUT_MS = 20_000

const normalized = (name: string | undefined): string => (name ?? '').replace(/\s+/g, ' ').trim().toLowerCase()

/** Two urns name the same emote: the same text, or a base emote's name against its full urn. */
function sameEmote(a: string, b: string): boolean {
  const first = a.toLowerCase()
  const second = b.toLowerCase()
  if (first === second) return true
  const [name, urn] = first.includes(':') ? [second, first] : [first, second]
  return !name.includes(':') && urn.endsWith(`:${name}`)
}

scenario(
  "the emote wheel's slots name the emotes the Backpack assigned to them",
  async ({ explorer }) => {
    await openBackpack(explorer, 'emotes')
    const assigned = new Map((await emoteSlots(explorer)).map((slot) => [slot.slot, slot.emote === 'None' ? '' : normalized(slot.emote)]))
    assert.equal(assigned.size, 10, 'the Backpack should list ten emote slots')
    await closePage(explorer, 'backpack')

    await explorer.key('KeyB')
    await explorer.hud.wait(WHEEL, { timeoutMs: CONTROL_TIMEOUT_MS })
    const wheel = new Map<number, string>()
    for (const { name } of await explorer.hud.list('button')) {
      const match = WHEEL_SLOT.exec(name)
      if (match) wheel.set(Number(match[1]), normalized(match[2]))
    }
    const differing = [...assigned].filter(([slot, emote]) => wheel.get(slot) !== emote).map(([slot, emote]) => `${slot}: Backpack "${emote}", wheel "${wheel.get(slot) ?? 'missing'}"`)
    assert.deepEqual(differing, [], `every wheel slot should name the Backpack's emote: ${differing.join('; ')}`)
    await explorer.key('KeyB')
    await explorer.hud.waitHidden(WHEEL, CONTROL_TIMEOUT_MS)
  },
  { timeoutMs: 180_000 }
)

// The quick emote's two default keys: the slot's top-row digit and its numpad key.
for (const { keys, code } of [
  { keys: 'top-row digit', code: 'Digit' },
  { keys: 'numpad key', code: 'Numpad' }
] as const) {
  scenario(
    `B, then a slot's ${keys}, plays that slot's emote and closes the wheel`,
    async ({ explorer, restore, t }) => {
      restore(async () => {
        if (await explorer.hud.isVisible(WHEEL)) {
          await explorer.key('KeyB')
          await explorer.hud.waitHidden(WHEEL, CONTROL_TIMEOUT_MS)
        }
      })
      await explorer.key('KeyB')
      await explorer.hud.wait(WHEEL, { timeoutMs: CONTROL_TIMEOUT_MS })
      const occupied: number[] = []
      for (const { name } of await explorer.hud.list('button')) {
        const match = WHEEL_SLOT.exec(name)
        if (match?.[2]) occupied.push(Number(match[1]))
      }
      assert.ok(occupied.length > 0, 'no emote wheel slot has an emote: nothing to play')
      // Not the emote the avatar is already playing (the scenario before this one's, still running
      // or looping): the wait below would pass on it before the key did anything.
      const avatar = await explorer.myAvatar()
      const playing = avatar.emote !== null && !avatar.emote.finished ? avatar.emote.urn : undefined
      const slot = occupied.find((candidate) => {
        const urn = avatar.selected.emotes[candidate]
        return urn !== undefined && urn !== '' && (playing === undefined || !sameEmote(playing, urn))
      })
      assert.ok(slot !== undefined, `every emote the wheel holds is the one the avatar is playing (${playing}): no slot can show its key played it`)
      const expected = avatar.selected.emotes[slot]
      assert.ok(expected, `the player's emote ${slot} should name the emote the wheel shows`)
      t.diagnostic(`slot ${slot}: ${expected}`)

      // the wheel stays open: a digit plays an emote only while it is
      await explorer.key(`${code}${slot}`)
      await until(
        async () => (await explorer.myAvatar()).emote,
        (emote) => emote !== null && emote.source === 'triggeredEmote' && !emote.finished && sameEmote(emote.urn, expected),
        { timeoutMs: CONTROL_TIMEOUT_MS, intervalMs: 100, what: `the avatar to play ${expected} after B and ${code}${slot}` }
      )
      await explorer.hud.waitHidden(WHEEL, CONTROL_TIMEOUT_MS)
    },
    { timeoutMs: 120_000 }
  )
}
