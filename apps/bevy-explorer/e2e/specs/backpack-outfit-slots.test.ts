// The QA Automation Suite's OUTFITS cases beyond explorer-automation's BackpackOutfitsTests
// (backpack-outfits.test.ts: the tab, save, equip, delete): a saved outfit outliving the Backpack,
// the SHOP button and the delete's confirmation. A slot is `Save outfit in slot <n>` when empty and
// `Outfit <n>` when saved, with `Delete Outfit <n>` beside it (BackpackPage.tsx OutfitSlotCard).
// A delete asks "Are you sure you want to delete this Outfit?" with CANCEL and YES (#2492).
//
// | Suite case           | Here                                                                         | Class   |
// | Check outfits        | an outfit saved, the Backpack closed and opened again: the slot still reads saved | Partial |
// | Outfits shop         | the Wearables tab shows SHOP, actionable                                      | Partial |
// | Delete outfit (cancel) | cancelling the "Are you sure?" prompt keeps the outfit                     | Port    |
//
// Partial, Check outfits: the suite goes in world between the close and the reopen, which this is,
// on the same client. Whether the outfit outlives the session (another device or client) is not
// observable from one client: the catalyst does not store Bevy's outfits (Notion A2). The outfit is
// saved into the first empty slot of 1 to 5 and deleted again, whatever the outcome; with all five
// full the scenario is skipped, as no slot can be saved without losing an outfit.
// Partial, Outfits shop: SHOP opens the Marketplace in a new browser tab (window.open), which the
// console cannot follow and which would take the window from the engine; it is checked to be there
// and actionable, not pressed.
// The confirmed delete (YES) is backpack-outfits'; here the prompt is cancelled.
import assert from 'node:assert/strict'
import { spec, until, type Explorer, type Selector } from '../driver/index.ts'
import { openBackpack, outfitSlots, waitForOutfitSlots } from './backpack.ts'
import { PAGES, closePage } from './pages.ts'

const scenario = spec(import.meta.url)

const SLOTS = [1, 2, 3, 4, 5]
const SAVE_TIMEOUT_MS = 40_000

const savedOutfit = (slot: number): Selector => ({ name: `Outfit ${slot}`, role: 'button' })
const emptySlot = (slot: number): Selector => ({ name: `Save outfit in slot ${slot}`, role: 'button' })
const deleteButton = (slot: number): Selector => ({ name: `Delete Outfit ${slot}`, role: 'button' })
const CONFIRM_DELETE: Selector = { name: 'YES', role: 'button' }
const CANCEL_DELETE: Selector = { name: 'CANCEL', role: 'button' }
const PROMPT_TIMEOUT_MS = 10_000

async function firstEmptySlot(explorer: Explorer): Promise<number | undefined> {
  const full = (await outfitSlots(explorer)).filter(([, saved]) => saved).map(([slot]) => slot)
  return SLOTS.find((slot) => !full.includes(slot))
}

/** Open the delete prompt of a saved slot and answer it with `answer` (YES or CANCEL). */
async function answerDelete(explorer: Explorer, slot: number, answer: Selector): Promise<void> {
  await explorer.hud.click(deleteButton(slot))
  await explorer.hud.wait(answer, { timeoutMs: PROMPT_TIMEOUT_MS })
  await explorer.hud.click(answer)
  await until(() => explorer.hud.isVisible(answer), (shown) => !shown, { timeoutMs: PROMPT_TIMEOUT_MS, what: 'the delete prompt to close' })
}

async function deleteIn(explorer: Explorer, slot: number): Promise<void> {
  await answerDelete(explorer, slot, CONFIRM_DELETE)
  await explorer.hud.wait(emptySlot(slot), { timeoutMs: SAVE_TIMEOUT_MS })
}

/** Save the current look into the first empty slot; the restore deletes it again. */
async function saveThrowaway(explorer: Explorer, restore: (fn: () => Promise<void>) => void): Promise<number | undefined> {
  const slot = await firstEmptySlot(explorer)
  if (slot === undefined) return undefined
  restore(async () => {
    if (!(await explorer.hud.isVisible(PAGES.backpack.marker))) await openBackpack(explorer, 'outfits')
    await waitForOutfitSlots(explorer)
    if (await explorer.hud.isVisible(savedOutfit(slot))) await deleteIn(explorer, slot)
    await closePage(explorer, 'backpack')
  })
  await explorer.hud.click(emptySlot(slot))
  await explorer.hud.wait(savedOutfit(slot), { timeoutMs: SAVE_TIMEOUT_MS })
  return slot
}

scenario(
  'an outfit saved into a slot still reads saved after the Backpack is closed and opened again',
  async ({ explorer, restore, t }) => {
    await openBackpack(explorer, 'outfits')
    const slot = await firstEmptySlot(explorer)
    if (slot === undefined) {
      t.skip('outfit slots 1 to 5 are all saved, so none can take a new outfit without losing one')
      await closePage(explorer, 'backpack')
      return
    }
    // Set while the scenario's outfit is saved: the restore deletes it only then.
    let pending = false
    restore(async () => {
      if (!pending) return
      if (!(await explorer.hud.isVisible(PAGES.backpack.marker))) await openBackpack(explorer, 'outfits')
      await waitForOutfitSlots(explorer)
      if (await explorer.hud.isVisible(savedOutfit(slot))) await deleteIn(explorer, slot)
      await closePage(explorer, 'backpack')
    })

    pending = true
    await explorer.hud.click(emptySlot(slot))
    await explorer.hud.wait(savedOutfit(slot), { timeoutMs: SAVE_TIMEOUT_MS })
    await closePage(explorer, 'backpack')

    await openBackpack(explorer, 'outfits')
    assert.ok(await explorer.hud.isVisible(savedOutfit(slot)), `outfit slot ${slot} should still read saved after the Backpack reopened`)
    await deleteIn(explorer, slot)
    pending = false
    await closePage(explorer, 'backpack')
  },
  { timeoutMs: 240_000 }
)

scenario('the Wearables tab offers the SHOP button', async ({ explorer }) => {
  await openBackpack(explorer, 'outfits')
  // The top bar's Shop tab matches the name too (names match case-insensitively): it comes first,
  // so the Wearables section's own SHOP is a second match. It is never clicked (it calls window.open).
  const shops = (await explorer.hud.list('button')).filter((entry) => entry.name.toLowerCase() === 'shop')
  assert.ok(shops.length >= 2, `the Wearables tab should show its own SHOP button beside the top bar's Shop: ${shops.length} match(es)`)
  await explorer.hud.wait({ name: 'SHOP', role: 'button', index: shops.length - 1 }, { state: 'actionable', timeoutMs: 10_000 })
  await closePage(explorer, 'backpack')
})

scenario(
  'cancelling the delete prompt keeps the outfit in its slot',
  async ({ explorer, restore, t }) => {
    await openBackpack(explorer, 'outfits')
    const slot = await saveThrowaway(explorer, restore)
    if (slot === undefined) {
      t.skip('outfit slots 1 to 5 are all saved, so none can take a throwaway outfit to cancel the delete of')
      await closePage(explorer, 'backpack')
      return
    }
    await answerDelete(explorer, slot, CANCEL_DELETE)
    assert.ok(await explorer.hud.isVisible(savedOutfit(slot)), `outfit slot ${slot} should still read saved after CANCEL`)
    assert.equal(await explorer.hud.isVisible(emptySlot(slot)), false, `slot ${slot} should not offer Save outfit after CANCEL`)
  },
  { timeoutMs: 180_000 }
)
