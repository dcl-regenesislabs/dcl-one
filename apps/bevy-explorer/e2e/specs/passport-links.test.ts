// The QA Automation Suite's PROFILE cases beyond explorer-automation's PassportTests
// (passport.test.ts: open, overview, rename, bio, equipped items): the passport's links, and the
// name colour. The links are edited in the Overview card, behind `Edit links`: each link is a chip
// with a `Remove link <title>` button, and `Add link` (while fewer than five are set) opens the
// `Add Link` dialog with its `Link title` and `Link URL` fields and its own SAVE
// (ProfileEditForm.tsx, AddLinkModal.tsx); the section's SAVE deploys the profile. The saved links
// show on the passport under a `Links` heading, each a `link` named by its title
// (ProfilePassport.tsx).
//
// | Suite case       | Here                                                                            | Class   |
// | Edit about me    | a link added and saved shows on the passport as a link, and is removed again     | Partial |
// | Edit name color  | a preset picked in the palette next to a claimed name is saved, then put back    | Partial |
//
// Partial, Edit about me: the bio half of the case is passport.test.ts's; this is its Links half. The
// title is run-unique (the dialog takes 15 characters) and is how the link is found again, the link
// is removed and saved again whatever the outcome, and an account with five links already is
// skipped, as none can be added.
// Partial, Edit name color: beside the `Edit name` pencil, a claimed name has a `Name color` swatch
// (ProfilePassport.tsx) that opens a `Name color` dialog of preset `radio`s named by their hex.
// The colour is deployed as the passport closes (Passport.tsx), so the scenario picks a preset other
// than the current one, closes, reopens and finds it checked, then picks the original preset back
// and closes again. It runs only when the name shows a preset, the one colour it can put back: it
// is skipped for an unclaimed name (`CLAIM NAME` there instead, and no palette) and for a claimed
// name that shows no preset (the colour derived from the name, or a custom one), which no preset
// or control of the palette can restore.
import assert from 'node:assert/strict'
import { spec, until, type Explorer, type Selector } from '../driver/index.ts'
import { pressRailRow } from './pages.ts'

const scenario = spec(import.meta.url)

const PASSPORT: Selector = { name: 'Passport sections', role: 'tablist' }
// The pencil of the Links section: it stands down while the links editor is open, and comes back when it closes.
const EDIT_LINKS: Selector = { name: 'Edit links', role: 'button' }
const SAVE: Selector = { name: 'SAVE', role: 'button' }
const CANCEL: Selector = { name: 'CANCEL', role: 'button' }
const ADD_LINK: Selector = { name: 'Add link', role: 'button' }
const ADD_LINK_DIALOG: Selector = { name: 'Add Link', role: 'dialog' }
const LINK_TITLE: Selector = { name: 'Link title', role: 'textbox' }
const LINK_URL: Selector = { name: 'Link URL', role: 'textbox' }
// The dialog opens over the links editor, whose SAVE comes first in the document: the dialog's is the second.
const DIALOG_SAVE: Selector = { name: 'SAVE', role: 'button', index: 1 }
const LINKS_HEADING: Selector = { name: 'Links', role: 'heading' }
const EQUIPPED_WEARABLES: Selector = { name: 'Equipped Items', role: 'heading' }
const NAME_COLOR: Selector = { name: 'Name color', role: 'button' }
const NAME_COLOR_DIALOG: Selector = { name: 'Name color', role: 'dialog' }
const CLAIM_NAME: Selector = { name: 'CLAIM NAME', role: 'button' }
const READY_TIMEOUT_MS = 40_000
const SAVE_TIMEOUT_MS = 15_000

const removeButton = (title: string): Selector => ({ name: `Remove link ${title}`, role: 'button' })

async function openOwnPassport(explorer: Explorer): Promise<void> {
  // the rail's Me panel holds the Profile row (#929), as passport.test.ts opens it
  await pressRailRow(explorer, { button: 'Me', row: 'Profile' })
  await explorer.hud.wait(PASSPORT, { timeoutMs: READY_TIMEOUT_MS })
  // The links arrive with the rest of the profile, after the identity the passport opens with.
  await explorer.hud.wait({ name: 'Edit name', role: 'button' }, { timeoutMs: READY_TIMEOUT_MS })
  await explorer.hud.wait(EQUIPPED_WEARABLES, { timeoutMs: READY_TIMEOUT_MS })
}

async function closePassport(explorer: Explorer): Promise<void> {
  await explorer.hud.click({ name: 'Close', role: 'button' })
  await explorer.hud.waitHidden(PASSPORT, 20_000)
}

async function editLinks(explorer: Explorer): Promise<void> {
  await explorer.hud.click(EDIT_LINKS)
  await explorer.hud.waitHidden(EDIT_LINKS, READY_TIMEOUT_MS)
  await explorer.hud.wait(CANCEL, { state: 'actionable', timeoutMs: READY_TIMEOUT_MS })
}

/** Leave the links editor with nothing changed, so CANCEL asks nothing. */
async function leaveLinks(explorer: Explorer): Promise<void> {
  await explorer.hud.click(CANCEL)
  await explorer.hud.wait(EDIT_LINKS, { timeoutMs: 10_000 })
}

/** Press the links editor's SAVE and wait for it to close and the profile version to grow. */
async function save(explorer: Explorer): Promise<void> {
  const before = await explorer.profileVersion()
  await explorer.hud.wait(SAVE, { state: 'enabled', timeoutMs: 5_000 })
  // a save is a profile deployment, and the one before it may be seconds old
  await explorer.profileDeployWindow()
  await explorer.hud.click(SAVE)
  await explorer.hud.wait(EDIT_LINKS, { timeoutMs: READY_TIMEOUT_MS })
  await until(() => explorer.profileVersion(), (version) => version > before, { timeoutMs: SAVE_TIMEOUT_MS, what: 'the profile version to grow after the save' })
}

/** Remove the link titled `title` and save; nothing when the profile no longer has it. */
async function removeLink(explorer: Explorer, title: string): Promise<void> {
  await editLinks(explorer)
  if (!(await explorer.hud.isVisible(removeButton(title)))) {
    await leaveLinks(explorer)
    return
  }
  await explorer.hud.click(removeButton(title))
  await explorer.hud.waitHidden(removeButton(title), 5_000)
  await save(explorer)
}

scenario(
  'a link added in the passport editor shows on the passport once saved, and can be removed',
  async ({ explorer, restore, t }) => {
    const stamp = Date.now().toString(36).slice(-6)
    const title = `e2e ${stamp}`
    const url = `https://decentraland.org/?e2e=${stamp}`
    await openOwnPassport(explorer)
    await editLinks(explorer)
    if (!(await explorer.hud.isVisible(ADD_LINK))) {
      t.skip('the profile already has five links, the most the editor takes')
      await leaveLinks(explorer)
      await closePassport(explorer)
      return
    }
    // Set while the scenario's link may be saved: the restore removes it only then.
    let pending = false
    restore(async () => {
      if (!pending) return
      await explorer.escape()
      await openOwnPassport(explorer)
      await removeLink(explorer, title)
      await closePassport(explorer)
    })

    await explorer.hud.click(ADD_LINK)
    await explorer.hud.wait(LINK_URL, { state: 'actionable', timeoutMs: 5_000 })
    assert.equal((await explorer.hud.fill(LINK_TITLE, title)).value, title, 'the link title field should hold the typed title')
    assert.equal((await explorer.hud.fill(LINK_URL, url)).value, url, 'the link URL field should hold the typed URL')
    // The dialog hands the link to the editor; only the editor's SAVE stores it.
    await explorer.hud.wait(DIALOG_SAVE, { state: 'enabled', timeoutMs: 5_000 })
    await explorer.hud.click(DIALOG_SAVE)
    await explorer.hud.waitHidden(ADD_LINK_DIALOG, 10_000)
    await explorer.hud.wait(removeButton(title), { timeoutMs: 5_000 })
    pending = true
    await save(explorer)

    await explorer.hud.wait(LINKS_HEADING, { timeoutMs: READY_TIMEOUT_MS })
    await explorer.hud.wait({ name: title, role: 'link', exact: false }, { timeoutMs: READY_TIMEOUT_MS })

    await removeLink(explorer, title)
    pending = false
    assert.equal(await explorer.hud.isVisible({ name: title, role: 'link', exact: false }), false, 'the removed link should no longer show on the passport')
    await closePassport(explorer)
  },
  { timeoutMs: 300_000 }
)

/** The palette's presets, by hex, and the one checked: the colour the name shows, when a preset. */
async function openPalette(explorer: Explorer): Promise<{ presets: string[]; checked: string | undefined }> {
  if (!(await explorer.hud.isVisible(NAME_COLOR_DIALOG))) await explorer.hud.click(NAME_COLOR)
  await explorer.hud.wait(NAME_COLOR_DIALOG, { timeoutMs: SAVE_TIMEOUT_MS })
  const presets = (await explorer.hud.list('radio')).map((radio) => radio.name).filter((name) => /^#[0-9a-f]{6}$/i.test(name))
  assert.ok(presets.length > 1, 'the name colour palette should offer presets')
  let checked: string | undefined
  for (const name of presets) if ((await explorer.hud.get({ name, role: 'radio' })).checked) checked = name
  return { presets, checked }
}

/** Pick a preset and close the passport, which deploys the colour: the profile version grows. */
async function pickAndSave(explorer: Explorer, preset: string): Promise<void> {
  await openPalette(explorer)
  await explorer.hud.click({ name: preset, role: 'radio' })
  await until(async () => (await explorer.hud.get({ name: preset, role: 'radio' })).checked, (checked) => checked === true, {
    timeoutMs: SAVE_TIMEOUT_MS,
    what: `the ${preset} preset to read checked`
  })
  const before = await explorer.profileVersion()
  // the colour is a profile deployment, and the one before it may be seconds old
  await explorer.profileDeployWindow()
  await closePassport(explorer)
  await until(() => explorer.profileVersion(), (version) => version > before, { timeoutMs: SAVE_TIMEOUT_MS, what: `the profile version to grow after picking ${preset}` })
}

scenario(
  'a preset picked in the palette next to a claimed name is saved as its colour',
  async ({ explorer, restore, t }) => {
    await openOwnPassport(explorer)
    if (await explorer.hud.isVisible(CLAIM_NAME)) {
      t.skip("the account's name is not claimed: the name colour palette shows only beside a claimed NAME")
      await closePassport(explorer)
      return
    }
    const { presets, checked } = await openPalette(explorer)
    if (checked === undefined) {
      // A name derived or custom colour matches no preset, and saving one could not be undone.
      t.skip('the name shows no preset colour (its derived colour or a custom one), which the scenario could not put back')
      await explorer.escape()
      await explorer.hud.waitHidden(NAME_COLOR_DIALOG, SAVE_TIMEOUT_MS)
      await closePassport(explorer)
      return
    }
    const picked = presets.find((preset) => preset !== checked)!
    // The colour to put back: the preset the name shows.
    const original = checked
    t.diagnostic(`the name shows ${checked}; picking ${picked}`)
    let changed = false
    restore(async () => {
      if (!changed) {
        if (await explorer.hud.isVisible(PASSPORT)) await closePassport(explorer)
        return
      }
      if (!(await explorer.hud.isVisible(PASSPORT))) await openOwnPassport(explorer)
      await pickAndSave(explorer, original)
    })

    changed = true
    await pickAndSave(explorer, picked)
    await openOwnPassport(explorer)
    const reopened = await openPalette(explorer)
    assert.equal(reopened.checked, picked, `the saved name colour should be ${picked}`)
    await pickAndSave(explorer, original)
    changed = false
  },
  { timeoutMs: 300_000 }
)
