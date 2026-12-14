// explorer-automation `BackpackEmotesTests` (4): fill the emote slots from the grid, search, unequip
// with a slot's own button, paginate. Unity's slot index i is the wheel slot number i: the HUD
// lists the slots 1 to 9 then 0, each as `<slot> <emote or None>`, and `selected.emotes[i]` in
// `/avatar_state` is the same slot.
//
// | Unity test                         | Here                                                                | Class   |
// | TestUnequipAndEquipAllEmoteSlots   | clear the ten slots, fill them from the first ten cards, check them | Partial |
// | TestSearchAndEquipFistPump         | search for Fist, equip the Fist Pump card into slot 0               | Partial |
// | TestUnequipEmoteWithSlotButton     | equip into slot 4, remove it with the slot's Unequip button         | Partial |
// | TestEmotesPagination               | the pager's arrows change the first card and bring page 1 back      | Partial |
//
// Partial, all four: Unity reads each tile's `EquippedSlot` badge and the slot's `EmoteName` and
// `EmptyEmoteName` labels. The Bevy card has no addressable badge, so "equipped" is two reads: the
// card offers UNEQUIP (not EQUIP) when the pointer is on it, and the slot control is named
// `<slot> <emote name>` instead of `<slot> None`. An equip only edits the Backpack's draft look, so
// the engine is read after the Backpack closes: `selected.emotes` in `/avatar_state`. The profile
// version is not waited on here: when the net look is the one already deployed (a rerun refills the
// same slots) the Backpack deploys nothing and the version stays. The three scenarios that change
// the slots put them back as they found them afterwards, whatever the outcome (backpack.ts).
//
// Partial, TestSearchAndEquipFistPump: the HUD names the base emote `Fistpump` (it title-cases the
// urn's last word: bridge-scene emotes.ts), so the search is for `Fist` and the card is the first
// whose name matches /fist ?pump/i.
//
// Partial, TestUnequipEmoteWithSlotButton: the emote equipped into slot 4 is the first card that
// offers EQUIP; a base-only account wears all ten of its emotes, so then slot 4 is freed first with
// its own Unequip and its emote is the card equipped back from the grid.
//
// Partial, TestEmotesPagination: the pager shows only past 16 emotes (Unity's account has more).
// The HUD lists the owned emotes, then the ten base ones, so a base-only account has no second page;
// the scenario is then skipped with that reason, which the report counts apart from a pass.
//
// Beyond explorer-automation: selecting a slot that holds an emote plays it on the Backpack's own
// avatar (`kind: "preview"` in `/avatar_state all`), and leaving the Emotes tab stops it. A wheel
// the profile never filled shows the base emotes, so the emote expected is then the one the slot names.
import assert from 'node:assert/strict'
import { spec, until, type AvatarReport, type Explorer } from '../driver/index.ts'
import {
  COMMIT_TIMEOUT_MS,
  EQUIP_TIMEOUT_MS,
  type Card,
  emoteCards,
  emoteSlot,
  emoteSlots,
  equipEmoteIntoSlot,
  firstCard,
  flipPage,
  hoverCard,
  normalize,
  openBackpack,
  pagerVisible,
  recordEmoteSlots,
  restoreEmoteSlots,
  sameUrn,
  sameCards,
  searchFor,
  selectEmoteSlot,
  unequipAllEmotes,
  unequipEmoteSlot,
  waitForAction,
  waitForCards,
  waitForPlayer
} from './backpack.ts'
import { closePage } from './pages.ts'

const scenario = spec(import.meta.url)

const SLOTS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]

scenario(
  'all ten emote slots can be filled from the grid and stay equipped',
  async ({ explorer, restore }) => {
    await openBackpack(explorer, 'emotes')
    const cards = await waitForCards(explorer, emoteCards)
    assert.ok(cards.length >= SLOTS.length, `the account should list at least ${SLOTS.length} emotes on page 1, not ${cards.length}`)
    const original = await recordEmoteSlots(explorer)
    restore(() => restoreEmoteSlots(explorer, original))
    await unequipAllEmotes(explorer)
    for (const slot of SLOTS) await equipEmoteIntoSlot(explorer, slot, cards[slot]!)
    for (const slot of SLOTS) {
      const card = cards[slot]!
      const { action } = await hoverCard(explorer, card)
      assert.equal(action?.label, 'UNEQUIP', `Emote ${slot} ("${card.name}") should still be equipped after all ten slots are filled`)
      assert.equal(normalize((await emoteSlot(explorer, slot)).emote), normalize(card.name), `slot ${slot} should still hold "${card.name}"`)
    }
    await closePage(explorer, 'backpack')
    const after = await waitForPlayer(
      explorer,
      (avatar) => SLOTS.every((slot) => (avatar.selected.emotes[slot] ?? '') !== ''),
      COMMIT_TIMEOUT_MS,
      'the engine to select an emote in every slot'
    )
    for (const slot of SLOTS) assert.notEqual(after.selected.emotes[slot] ?? '', '', `the engine should select an emote in slot ${slot}`)
  },
  { timeoutMs: 400_000 }
)

scenario(
  'searching for Fist and equipping the Fist Pump emote names it in slot 0',
  async ({ explorer, restore }) => {
    const term = 'Fist'
    const fistPump = /fist ?pump/i
    await openBackpack(explorer, 'emotes')
    const original = await recordEmoteSlots(explorer)
    restore(() => restoreEmoteSlots(explorer, original))
    const unfiltered = await emoteCards(explorer)
    await searchFor(explorer, term)
    await until(() => emoteCards(explorer), (cards) => cards.length > 0 && !sameCards(cards, unfiltered), {
      timeoutMs: 40_000,
      intervalMs: 500,
      what: `the emote grid to refilter to "${term}"`
    })
    const card = (await waitForCards(explorer, emoteCards)).find((candidate) => fistPump.test(candidate.name))
    assert.ok(card, "Emote grid should refilter to the 'Fist Pump' search results")
    await unequipAllEmotes(explorer)
    await equipEmoteIntoSlot(explorer, 0, card)
    const slot = await emoteSlot(explorer, 0)
    assert.notEqual(slot.emote, 'None', 'Slot 0 should hold an emote after the equip, but it is still empty')
    assert.match(slot.emote, fistPump, `Slot 0 label '${slot.label}' should name Fist Pump`)
    await closePage(explorer, 'backpack')
    const after = await waitForPlayer(explorer, (avatar) => (avatar.selected.emotes[0] ?? '') !== '', COMMIT_TIMEOUT_MS, 'the engine to select an emote in slot 0')
    assert.notEqual(after.selected.emotes[0] ?? '', '', 'the engine should select an emote in slot 0')
  },
  { timeoutMs: 300_000 }
)

scenario(
  'an emote equipped into slot 4 is removed with the slot own Unequip button',
  async ({ explorer, restore }) => {
    const slot = 4
    await openBackpack(explorer, 'emotes')
    const cards = await waitForCards(explorer, emoteCards)
    const original = await recordEmoteSlots(explorer)
    restore(() => restoreEmoteSlots(explorer, original))
    let found: Card | undefined
    for (const card of cards.slice(0, 12)) {
      if ((await hoverCard(explorer, card)).action?.label === 'EQUIP') {
        found = card
        break
      }
    }
    if (!found) {
      // Every emote listed sits in a slot (a base-only account wears its ten): free slot 4, and
      // its emote is the card to equip back into it.
      const held = await emoteSlot(explorer, slot)
      assert.notEqual(held.emote, 'None', `slot ${slot} is empty while every listed emote is equipped`)
      await unequipEmoteSlot(explorer, slot)
      found = cards.find((candidate) => normalize(candidate.name) === normalize(held.emote))
    }
    assert.ok(found, 'an emote of the first page should be free to equip into slot 4')
    const card = found
    const over = await equipEmoteIntoSlot(explorer, slot, card)
    await waitForAction(explorer, over, 'UNEQUIP', EQUIP_TIMEOUT_MS)
    assert.equal(normalize((await emoteSlot(explorer, slot)).emote), normalize(card.name), `Precondition: "${card.name}" should be equipped before the unequip is exercised`)

    const target = await selectEmoteSlot(explorer, slot)
    assert.ok(target.unequip, `slot ${slot} should offer its own Unequip button`)
    await explorer.hud.click(target.unequip)
    await until(async () => (await hoverCard(explorer, card)).action?.label, (label) => label === 'EQUIP', {
      timeoutMs: 40_000,
      intervalMs: 1_000,
      what: `"${card.name}" to offer EQUIP again`
    })
    await until(async () => (await emoteSlot(explorer, slot)).emote, (emote) => emote === 'None', {
      timeoutMs: 40_000,
      intervalMs: 1_000,
      what: `emote slot ${slot} to read empty`
    })
    await closePage(explorer, 'backpack')
    await waitForPlayer(explorer, (avatar) => (avatar.selected.emotes[slot] ?? '') === '', COMMIT_TIMEOUT_MS, `the engine to select no emote in slot ${slot}`)
  },
  { timeoutMs: 300_000 }
)

scenario(
  'paging the emotes grid forward and back changes the first card and returns to page 1',
  async ({ explorer, t }) => {
    await openBackpack(explorer, 'emotes')
    if (!(await pagerVisible(explorer))) {
      const cards = await emoteCards(explorer)
      await closePage(explorer, 'backpack')
      t.skip(`the account has one page of emotes (${cards.length}), so there is no pager to exercise`)
      return
    }
    const first = await firstCard(explorer, emoteCards)
    const second = await flipPage(explorer, 'Next page', emoteCards)
    assert.notEqual(second, first, 'First emote on page 2 should differ from first emote on page 1')
    const back = await flipPage(explorer, 'Previous page', emoteCards)
    assert.equal(back, first, "Navigating back should show page 1's first emote again")
    await closePage(explorer, 'backpack')
  },
  { timeoutMs: 300_000 }
)

type EmoteState = NonNullable<AvatarReport['emote']>

/** The emote a preview avatar plays now, if any does: not its idle pose, nor one that has ended. */
async function previewEmote(explorer: Explorer): Promise<EmoteState | null> {
  const previews = (await explorer.avatarState('all')).filter((avatar) => avatar.kind === 'preview')
  return previews.map((avatar) => avatar.emote).find((emote) => emote != null && !emote.finished && emote.idle !== true) ?? null
}

scenario(
  'selecting an emote slot plays its emote on the Backpack avatar, and leaving the Emotes tab stops it',
  async ({ explorer }) => {
    const selected = (await explorer.myAvatar()).selected.emotes
    await openBackpack(explorer, 'emotes')
    const held = (await emoteSlots(explorer)).find((candidate) => candidate.emote !== 'None')
    assert.ok(held, 'a slot of the Emotes tab should hold an emote to play')
    const urn = selected[held.slot] ?? ''
    // a base emote is named in full or by its last word alone, which is also the HUD's name for it
    const word = (emote: string): string => emote.split(':').at(-1)!.toLowerCase().replace(/[^a-z0-9]/g, '')
    const base = (emote: string): boolean => !emote.includes(':') || emote.includes(':base-emotes:')
    const isHeld = (emote: EmoteState): boolean =>
      urn === '' ? word(emote.urn) === word(held.emote) : sameUrn(emote.urn, urn) || (base(emote.urn) && base(urn) && word(emote.urn) === word(urn))
    assert.equal(await previewEmote(explorer), null, 'the Backpack avatar should play no emote before one is selected')

    await explorer.hud.click(held.selector)
    await until(() => previewEmote(explorer), (emote) => emote !== null && isHeld(emote), {
      timeoutMs: 40_000,
      intervalMs: 100,
      what: `the Backpack avatar to play "${held.emote}" (slot ${held.slot}${urn !== '' ? `, ${urn}` : ''})`
    })

    await explorer.hud.click({ name: 'Wearables', role: 'tab' })
    await until(() => previewEmote(explorer), (emote) => emote === null, {
      timeoutMs: 20_000,
      intervalMs: 100,
      what: 'the Backpack avatar to stop its emote outside the Emotes tab'
    })
    await closePage(explorer, 'backpack')
  },
  { timeoutMs: 300_000 }
)
