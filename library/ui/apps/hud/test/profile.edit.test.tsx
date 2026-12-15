import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, it, expect, vi } from 'vitest'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ProfilePassport, type PassportEditing } from '../features/profile/ProfilePassport'
import { isValidLinkUrl, isValidName } from '@explorer-core/features/profile/profileFields'
import { applyProfileEdit } from '@explorer-core/engine/profileEdit'
import { FIELD_OPTIONS } from '@explorer-core/features/profile/profileFieldOptions'
import type { Profile, ProfileEdit } from '@explorer-core/engine/protocol'
import { resetPopups, PopupHost } from '../design'

const profile: Profile = {
  address: '0xme',
  name: 'Mojito',
  hasClaimedName: true,
  isGuest: false,
  description: 'gm from the plaza',
  links: [{ title: 'x', url: 'https://x.com/mojito' }],
  info: { gender: 'Male', realName: 'mo' }
}

function editing(over: Partial<PassportEditing> = {}): PassportEditing {
  return { saving: false, error: null, save: vi.fn(), dismissError: vi.fn(), editName: vi.fn(), pickNameColor: vi.fn(), ...over }
}

const renderPassport = (edit: PassportEditing, self = true, p: Profile = profile): void => {
  render(
    <>
      <ProfilePassport profile={p} isSelf={self} editing={edit} onClose={vi.fn()} />
      <PopupHost />
    </>
  )
}

const openEditor = async (edit: PassportEditing, p: Profile = profile): Promise<void> => {
  renderPassport(edit, true, p)
  await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
}

const openLinks = async (edit: PassportEditing, p: Profile = profile): Promise<void> => {
  renderPassport(edit, true, p)
  await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
}

const infoEditor = (): HTMLElement => screen.getByRole('region', { name: 'Edit profile' })
const linksEditor = (): HTMLElement => screen.getByRole('region', { name: 'Edit links' })
const save = (editor: HTMLElement): HTMLElement => within(editor).getByRole('button', { name: 'SAVE' })
const cancel = (editor: HTMLElement): HTMLElement => within(editor).getByRole('button', { name: 'CANCEL' })

/** Fill the Add Link dialog and press its SAVE. */
const addLink = async (title: string, url: string): Promise<void> => {
  await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
  const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
  await userEvent.type(within(dialog).getByLabelText('Link title'), title)
  await userEvent.type(within(dialog).getByLabelText('Link URL'), url)
  await userEvent.click(within(dialog).getByRole('button', { name: 'SAVE' }))
}

describe('editing About and the info fields', () => {
  it('is offered on your own passport only', () => {
    const { unmount } = render(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Edit profile' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Edit links' })).toBeInTheDocument()
    unmount()

    // Someone else's passport: same profile, isSelf false.
    render(<ProfilePassport profile={profile} editing={editing()} onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'Edit profile' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Edit links' })).not.toBeInTheDocument()
  })

  it('is reachable on an empty profile — the panel is drawn for you even with nothing in it', () => {
    const bare: Profile = { address: '0xme', name: 'Mojito', hasClaimedName: true, isGuest: false }
    render(<ProfilePassport profile={bare} isSelf editing={editing()} onClose={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Edit profile' })).toBeInTheDocument()

    // Someone else's empty profile says so instead.
    render(<ProfilePassport profile={bare} onClose={vi.fn()} />)
    expect(screen.getByText('This profile has no details to show yet.')).toBeInTheDocument()
  })

  it('is not offered when the session has no edit plumbing (still loading)', () => {
    render(<ProfilePassport profile={profile} isSelf onClose={vi.fn()} />)
    expect(screen.queryByRole('button', { name: 'Edit profile' })).not.toBeInTheDocument()
  })

  it('opens in the card, seeded from the current profile, and leaves the header and the tabs as they were', async () => {
    await openEditor(editing())
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza')
    expect(screen.getByLabelText('Real Name')).toHaveValue('mo')
    expect(screen.getByRole('combobox', { name: 'Gender' })).toHaveTextContent('Male')

    expect(screen.getByRole('button', { name: 'Close' })).toBeInTheDocument()
    expect(screen.getAllByRole('tab').map((t) => t.textContent)).toEqual(['OVERVIEW', 'BADGES', 'PHOTOS', 'CREATIONS'])
    expect(screen.getByRole('heading', { name: 'About' })).toBeInTheDocument()
    // Its own pencil stands down while it is open; the links keep theirs.
    expect(screen.queryByRole('button', { name: 'Edit profile' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Edit links' })).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'x' })).toBeInTheDocument()
  })

  it('lays every field out in the grid, in the read view order, each under its label', async () => {
    await openEditor(editing())
    // The visible labels (each dropdown also carries its own name, hidden).
    const visible = [...infoEditor().querySelectorAll('label')].filter((l) => /caps/.test(l.className))
    const labels = visible.map((l) => l.textContent)
    const grid = visible[0].parentElement!.parentElement!.parentElement!
    expect(labels).toEqual([
      'Gender', 'Country', 'Birth Date', 'Pronouns',
      'Relationship Status', 'Sexual Orientation', 'Language', 'Profession',
      'Employment Status', 'Favorite Hobby', 'Real Name'
    ])
    expect(grid.className).not.toMatch(/infoGrid/)
  })

  it('sends ONLY what changed', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.clear(screen.getByLabelText('About me'))
    await userEvent.type(screen.getByLabelText('About me'), 'gm from the beach')
    await userEvent.click(save(infoEditor()))

    // A partial update: the engine merges it, so untouched sections must not be restated.
    expect(edit.save).toHaveBeenCalledWith({ description: 'gm from the beach' } satisfies ProfileEdit)
  })

  it('SAVE with nothing changed leaves the editor without a save', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.click(save(infoEditor()))
    expect(edit.save).not.toHaveBeenCalled()
    expect(screen.queryByLabelText('About me')).toBeNull()
    expect(screen.getByRole('button', { name: 'Edit profile' })).toBeInTheDocument()
  })

  it('leaves a concurrent change to an untouched form field out of the outgoing patch', async () => {
    const edit = editing()
    const props = { isSelf: true, editing: edit, onClose: vi.fn() }
    const { rerender } = render(<ProfilePassport profile={profile} {...props} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.clear(screen.getByLabelText('Real Name'))
    rerender(<ProfilePassport profile={{ ...profile, info: { gender: 'Female', realName: 'mo' } }} {...props} />)
    await userEvent.click(save(infoEditor()))
    expect(edit.save).toHaveBeenCalledWith({ infoPatch: { realName: '' } })
  })

  it('sends only the field the player cleared', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.clear(screen.getByLabelText('Real Name'))
    await userEvent.click(save(infoEditor()))
    expect(edit.save).toHaveBeenCalledWith({ infoPatch: { realName: '' } })
  })

  it('picks a choice from its list', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.click(screen.getByRole('combobox', { name: 'Pronouns' }))
    await userEvent.click(screen.getByRole('option', { name: 'They / Them' }))
    await userEvent.click(save(infoEditor()))
    expect(edit.save).toHaveBeenCalledWith({ infoPatch: { pronouns: 'They / Them' } })
  })

  it('shows Select for a choice not made, with nothing to clear', async () => {
    await openEditor(editing())
    expect(screen.getByRole('combobox', { name: 'Country' })).toHaveTextContent('Select')
    expect(screen.queryByRole('button', { name: 'Clear Country' })).toBeNull()
    // A typed field has no clear button either: its text is deleted in place.
    expect(screen.queryByRole('button', { name: 'Clear Real Name' })).toBeNull()
  })

  it('clears a choice with the button beside its label', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.click(screen.getByRole('button', { name: 'Clear Gender' }))
    expect(screen.getByRole('combobox', { name: 'Gender' })).toHaveTextContent('Select')
    expect(screen.queryByRole('button', { name: 'Clear Gender' })).toBeNull()
    await userEvent.click(save(infoEditor()))
    expect(edit.save).toHaveBeenCalledWith({ infoPatch: { gender: '' } })
  })

  it('hands the keyboard to the list when its choice is cleared', async () => {
    await openEditor(editing())
    await userEvent.click(screen.getByRole('button', { name: 'Clear Gender' }))
    expect(screen.getByRole('combobox', { name: 'Gender' })).toHaveFocus()
  })

  it("reaches each kind of control from a click on the label above it", async () => {
    await openEditor(editing())
    const label = (text: string): HTMLElement => within(infoEditor()).getByText(text, { selector: 'label span' })
    await userEvent.click(label('Real Name'))
    expect(screen.getByRole('textbox', { name: 'Real Name' })).toHaveFocus()
    await userEvent.click(label('Birth Date'))
    expect(screen.getByRole('textbox', { name: 'Birth Date' })).toHaveFocus()
    await userEvent.click(label('Country'))
    expect(screen.getByRole('combobox', { name: 'Country' })).toHaveFocus()
  })

  it('takes twenty characters in a typed field, and shows a longer stored value whole', async () => {
    const long = 'Maria Fernanda Rodriguez'
    await openEditor(editing(), { ...profile, info: { ...profile.info, realName: long } })
    const name = screen.getByRole('textbox', { name: 'Real Name' })
    expect(name).toHaveAttribute('maxlength', '20')
    expect(name).toHaveValue(long)
  })

  it('turns a choice into a typed field when Other is picked, and back with its clear button', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.click(screen.getByRole('combobox', { name: 'Gender' }))
    await userEvent.click(screen.getByRole('option', { name: 'Other' }))
    const typed = screen.getByRole('textbox', { name: 'Gender' })
    expect(typed).toHaveFocus()
    expect(typed).toHaveAttribute('maxlength', '20')
    await userEvent.type(typed, 'Bigender')
    await userEvent.click(save(infoEditor()))
    expect(edit.save).toHaveBeenCalledWith({ infoPatch: { gender: 'Bigender' } })

    await userEvent.click(screen.getByRole('button', { name: 'Clear Gender' }))
    expect(screen.getByRole('combobox', { name: 'Gender' })).toHaveTextContent('Select')
  })

  it('keeps a value the option list does not carry, as a typed field, rather than dropping it', async () => {
    const odd = { ...profile, info: { gender: 'Bigender' } }
    await openEditor(editing(), odd)
    expect(screen.getByRole('textbox', { name: 'Gender' })).toHaveValue('Bigender')
    expect(screen.getByRole('button', { name: 'Clear Gender' })).toBeInTheDocument()
  })

  it('takes the birth date as typed text and saves it as the profile holds it', async () => {
    const edit = editing()
    await openEditor(edit, { ...profile, info: { birthdate: '1991-11-26' } })
    const date = screen.getByRole('textbox', { name: 'Birth Date' })
    expect(date).toHaveValue('26/11/1991')
    await userEvent.clear(date)
    await userEvent.type(date, '09/11/1995')
    await userEvent.click(save(infoEditor()))
    expect(edit.save).toHaveBeenCalledWith({ infoPatch: { birthdate: '1995-11-09' } })
  })

  it('says what a birth date looks like once one that is not a date is left', async () => {
    await openEditor(editing())
    const date = screen.getByRole('textbox', { name: 'Birth Date' })
    await userEvent.clear(date)
    await userEvent.type(date, '31/02/2003')
    await userEvent.click(screen.getByLabelText('About me'))
    expect(date).toHaveAccessibleDescription('Enter a date as DD/MM/YYYY')
  })

  it('holds SAVE while the birth date is not a date', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.type(screen.getByRole('textbox', { name: 'Birth Date' }), '31/02/2003')
    expect(save(infoEditor())).toHaveAttribute('aria-disabled', 'true')
    await userEvent.click(save(infoEditor()))
    expect(edit.save).not.toHaveBeenCalled()
    expect(screen.getByLabelText('About me')).toBeInTheDocument()
  })

  it('sends you to the name editor rather than editing the name inline', async () => {
    const edit = editing()
    renderPassport(edit)
    // The name is a structural choice (a claimed NAME or a free-text one), so it has its own
    // popup, reached from the passport itself — not a field among the others.
    await userEvent.click(screen.getByRole('button', { name: 'Edit name' }))
    expect(edit.editName).toHaveBeenCalled()

    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    expect(screen.queryByLabelText('Custom display name')).toBeNull()
    expect(screen.queryByLabelText('Display name')).toBeNull()
  })

  it('stays open on a failed save, keeping the edits and showing why', async () => {
    const edit = editing()
    const { rerender } = render(<ProfilePassport profile={profile} isSelf editing={edit} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))

    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ saving: true })} onClose={vi.fn()} />)
    expect(save(infoEditor())).toHaveAttribute('aria-busy', 'true')
    expect(cancel(infoEditor())).toHaveAttribute('aria-disabled', 'true')
    expect(screen.getByLabelText('About me')).toBeDisabled()

    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ error: 'failed to deploy to server.' })} onClose={vi.fn()} />)
    expect(within(infoEditor()).getByRole('alert')).toHaveTextContent('failed to deploy to server.')
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza!')
  })

  it('closes once its save lands', async () => {
    const { rerender } = render(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))
    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ saving: true })} onClose={vi.fn()} />)
    rerender(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    expect(screen.queryByLabelText('About me')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Edit profile' })).toBeInTheDocument()
  })

  it('stays open through a save it did not make (a name change from the name editor)', async () => {
    const { rerender } = render(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ saving: true })} onClose={vi.fn()} />)
    rerender(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza!')
  })

  it('keeps its edits through a name save that follows its own refused save, and shows none of that save', async () => {
    const show = (edit: PassportEditing): React.JSX.Element => <ProfilePassport profile={profile} isSelf editing={edit} onClose={vi.fn()} />
    const { rerender } = render(show(editing()))
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))
    rerender(show(editing({ saving: true })))
    rerender(show(editing({ error: 'failed to deploy to server.' })))
    expect(within(infoEditor()).getByRole('alert')).toBeInTheDocument()

    // the header's name editor saves through the same session state: its save starts, and lands
    rerender(show(editing({ saving: true })))
    rerender(show(editing()))
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza!')
    expect(within(infoEditor()).queryByRole('alert')).toBeNull()

    // and one that is refused is the name editor's to show
    rerender(show(editing({ saving: true })))
    rerender(show(editing({ error: 'name taken' })))
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza!')
    expect(within(infoEditor()).queryByRole('alert')).toBeNull()
  })

  it('keeps its edits through a name save after its error was dismissed, with the keyboard still in it', async () => {
    const edit = editing({ error: 'failed to deploy to server.' })
    const show = (e: PassportEditing): React.JSX.Element => <ProfilePassport profile={profile} isSelf editing={e} onClose={vi.fn()} />
    const { rerender } = render(show(editing()))
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))
    rerender(show(editing({ saving: true })))
    rerender(show(edit))
    await userEvent.click(within(infoEditor()).getByRole('button', { name: 'Dismiss error' }))
    expect(edit.dismissError).toHaveBeenCalledTimes(1)
    expect(within(infoEditor()).queryByRole('alert')).toBeNull()
    expect(infoEditor()).toHaveFocus()

    rerender(show(editing({ saving: true })))
    rerender(show(editing()))
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza!')
  })

  it('opens clean after a refused save was left by another tab', async () => {
    act(() => resetPopups())
    const failed = editing({ error: 'failed to deploy to server.' })
    const show = (e: PassportEditing): React.JSX.Element => (
      <>
        <ProfilePassport profile={profile} isSelf editing={e} onClose={vi.fn()} />
        <PopupHost />
      </>
    )
    const { rerender } = render(show(editing()))
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))
    rerender(show(editing({ saving: true })))
    rerender(show(failed))

    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    await userEvent.click(await screen.findByRole('button', { name: 'Discard' }))
    expect(failed.dismissError).toHaveBeenCalledTimes(1)
    await userEvent.click(screen.getByRole('tab', { name: 'OVERVIEW' }))
    // even while the session still holds the message, it is not this visit's
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    expect(within(infoEditor()).queryByRole('alert')).toBeNull()
    act(() => resetPopups())
  })

  it('opens clean after a refused save was left by SAVE with the edit taken back', async () => {
    const failed = editing({ error: 'failed to deploy to server.' })
    const show = (e: PassportEditing): React.JSX.Element => <ProfilePassport profile={profile} isSelf editing={e} onClose={vi.fn()} />
    const { rerender } = render(show(editing()))
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))
    rerender(show(editing({ saving: true })))
    rerender(show(failed))
    await userEvent.type(screen.getByLabelText('About me'), '{Backspace}')
    await userEvent.click(save(infoEditor()))
    expect(failed.save).not.toHaveBeenCalled()
    expect(failed.dismissError).toHaveBeenCalledTimes(1)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    expect(within(infoEditor()).queryByRole('alert')).toBeNull()
  })

  it('CANCEL asks before dropping an edit, and leaves at once when there is none', async () => {
    act(() => resetPopups())
    await openEditor(editing())
    await userEvent.type(screen.getByLabelText('About me'), '!')

    await userEvent.click(cancel(infoEditor()))
    await userEvent.click(await screen.findByRole('button', { name: 'Keep editing' }))
    expect((screen.getByLabelText('About me') as HTMLTextAreaElement).value).toMatch(/!$/)

    await userEvent.click(cancel(infoEditor()))
    await userEvent.click(await screen.findByRole('button', { name: 'Discard' }))
    expect(screen.queryByLabelText('About me')).toBeNull()

    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza')
    await userEvent.click(cancel(infoEditor()))
    expect(screen.queryByLabelText('About me')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Discard' })).toBeNull()
    act(() => resetPopups())
  })
})

describe('the keyboard follows an editor open and shut', () => {
  it('moves into the editor that replaced the pencil, and back to the pencil on CANCEL', async () => {
    render(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    expect(infoEditor()).toHaveFocus()
    await userEvent.click(within(infoEditor()).getByRole('button', { name: 'CANCEL' }))
    expect(screen.getByRole('button', { name: 'Edit profile' })).toHaveFocus()
  })

  it('does the same for the links', async () => {
    render(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
    expect(linksEditor()).toHaveFocus()
    await userEvent.click(within(linksEditor()).getByRole('button', { name: 'CANCEL' }))
    expect(screen.getByRole('button', { name: 'Edit links' })).toHaveFocus()
  })
})

describe('editing the links', () => {
  it('opens on its own pencil, beside the read-only About', async () => {
    await openLinks(editing())
    expect(screen.queryByLabelText('About me')).toBeNull()
    expect(screen.getByText('gm from the plaza')).toBeInTheDocument()
    expect(within(linksEditor()).getByText('x')).toBeInTheDocument()
    // A link being edited is not a link to follow.
    expect(screen.queryByRole('link', { name: 'x' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Edit links' })).toBeNull()
  })

  it('draws a link being edited as its own outlined chip: the mark, the title, then the remove button', async () => {
    await openLinks(editing())
    const chip = screen.getByRole('button', { name: 'Remove link x' }).parentElement as HTMLElement
    expect(chip.className).toMatch(/_chip_/)
    expect(Array.from(chip.children).map((el) => el.tagName.toLowerCase())).toEqual(['svg', 'span', 'button'])
    expect(chip.children[0]).toHaveAttribute('width', '20')
    expect(chip.children[1]).toHaveTextContent('x')
    expect(chip.children[1]!.className).toMatch(/_chipTitle_/)

    const css = readFileSync(join(__dirname, '../features/profile/ProfileEditForm.module.css'), 'utf8')
    const rule = /\n\.chip \{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(rule).toMatch(/display: inline-flex;/)
    expect(rule).toMatch(/align-items: center;/)
    expect(rule).toMatch(/height: 40px;/)
    expect(rule).toMatch(/border-radius: var\(--r-md\);/)
    expect(rule).toMatch(/box-shadow: inset 0 0 0 1\.5px var\(--dcl-transparencies-white-40\);/)
    expect(rule).toMatch(/font-size: var\(--type-14\);/)
    expect(rule).toMatch(/font-weight: var\(--fw-semibold\);/)
  })

  it('names only classes its stylesheets define, its own and the passport\'s', () => {
    const dir = join(__dirname, '../features/profile')
    const source = readFileSync(join(dir, 'ProfileEditForm.tsx'), 'utf8')
    const defined = (file: string): Set<string> => new Set(Array.from(readFileSync(join(dir, file), 'utf8').matchAll(/\.([A-Za-z][\w-]*)/g), (m) => m[1]!))
    const used = (object: string): string[] => Array.from(new Set(Array.from(source.matchAll(new RegExp(`\\b${object}\\.([A-Za-z]\\w*)`, 'g')), (m) => m[1]!)))
    const own = defined('ProfileEditForm.module.css')
    const passport = defined('ProfilePassport.module.css')
    expect(used('styles').length).toBeGreaterThan(0)
    expect(used('styles').filter((name) => !own.has(name))).toEqual([])
    expect(used('passportStyles').length).toBeGreaterThan(0)
    expect(used('passportStyles').filter((name) => !passport.has(name))).toEqual([])
  })

  it('removes a link', async () => {
    const edit = editing()
    await openLinks(edit)
    await userEvent.click(screen.getByRole('button', { name: 'Remove link x' }))
    await userEvent.click(save(linksEditor()))
    expect(edit.save).toHaveBeenCalledWith({ links: [] })
  })

  it('hands the keyboard to the next link when one is removed, and to ADD when none is left', async () => {
    const two = { ...profile, links: [{ title: 'x', url: 'https://x.com/mojito' }, { title: 'docs', url: 'https://docs.decentraland.org' }] }
    await openLinks(editing(), two)
    await userEvent.click(screen.getByRole('button', { name: 'Remove link x' }))
    expect(screen.getByRole('button', { name: 'Remove link docs' })).toHaveFocus()
    await userEvent.click(screen.getByRole('button', { name: 'Remove link docs' }))
    expect(screen.getByRole('button', { name: 'Add link' })).toHaveFocus()
  })

  it('hands the keyboard to the last link when the one before it is the last in the row', async () => {
    const two = { ...profile, links: [{ title: 'x', url: 'https://x.com/mojito' }, { title: 'docs', url: 'https://docs.decentraland.org' }] }
    await openLinks(editing(), two)
    await userEvent.click(screen.getByRole('button', { name: 'Remove link docs' }))
    expect(screen.getByRole('button', { name: 'Remove link x' })).toHaveFocus()
  })

  it('keeps two links with the same title and address apart', async () => {
    const edit = editing()
    const twin = { title: 'x', url: 'https://x.com/mojito' }
    await openLinks(edit, { ...profile, links: [twin, twin, { title: 'docs', url: 'https://docs.decentraland.org' }] })
    await userEvent.click(screen.getAllByRole('button', { name: 'Remove link x' })[0]!)
    await userEvent.click(save(linksEditor()))
    expect(edit.save).toHaveBeenCalledWith({ links: [twin, { title: 'docs', url: 'https://docs.decentraland.org' }] })
  })

  it('adds the link on Enter in either field, and keeps the press from anything behind the dialog', async () => {
    act(() => resetPopups())
    const behind = vi.fn()
    const edit = editing()
    render(
      <div onKeyDown={behind}>
        <ProfilePassport profile={profile} isSelf editing={edit} onClose={vi.fn()} />
        <PopupHost />
      </div>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
    await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
    // not a link yet: Enter adds nothing, and is still the dialog's
    await userEvent.type(within(dialog).getByLabelText('Link title'), 'Docs{Enter}')
    expect(screen.getByRole('dialog', { name: 'Add Link' })).toBeInTheDocument()
    await userEvent.type(within(dialog).getByLabelText('Link URL'), 'https://docs.decentraland.org{Enter}')
    expect(screen.queryByRole('dialog', { name: 'Add Link' })).toBeNull()
    expect(within(linksEditor()).getByText('Docs')).toBeInTheDocument()
    expect(behind.mock.calls.filter(([e]) => (e as React.KeyboardEvent).key === 'Enter')).toHaveLength(0)
    act(() => resetPopups())
  })

  it('says why an address is refused, as the description of its field, once the field is left', async () => {
    act(() => resetPopups())
    await openLinks(editing())
    await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
    const url = within(dialog).getByLabelText('Link URL')
    expect(url).not.toHaveAttribute('aria-describedby')
    // half an address is not wrong yet
    await userEvent.type(url, 'decentraland.org')
    expect(url).not.toHaveAttribute('aria-invalid')
    expect(within(dialog).queryByText(/Enter a full address/)).toBeNull()
    await userEvent.click(within(dialog).getByLabelText('Link title'))
    expect(url).toHaveAttribute('aria-invalid', 'true')
    expect(url).toHaveAccessibleDescription('Enter a full address that starts with http:// or https://')
    await userEvent.clear(url)
    await userEvent.type(url, 'https://decentraland.org')
    expect(url).not.toHaveAttribute('aria-describedby')
    expect(within(dialog).queryByText(/Enter a full address/)).toBeNull()
    act(() => resetPopups())
  })

  it('says why on Enter too, when the address typed cannot be added', async () => {
    act(() => resetPopups())
    await openLinks(editing())
    await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
    await userEvent.type(within(dialog).getByLabelText('Link title'), 'Docs')
    await userEvent.type(within(dialog).getByLabelText('Link URL'), 'decentraland.org{Enter}')
    expect(within(dialog).getByLabelText('Link URL')).toHaveAccessibleDescription(/Enter a full address/)
    act(() => resetPopups())
  })

  it("draws the dialog's SAVE after the section's, the order the end-to-end suite picks it by", async () => {
    act(() => resetPopups())
    await openLinks(editing())
    await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
    const saves = screen.getAllByRole('button', { name: 'SAVE' })
    expect(saves).toHaveLength(2)
    expect(linksEditor()).toContainElement(saves[0]!)
    expect(dialog).toContainElement(saves[1]!)
    act(() => resetPopups())
  })

  it('adds a link through its dialog, and stores nothing until the section is saved', async () => {
    act(() => resetPopups())
    const edit = editing()
    await openLinks(edit)
    await addLink(' Docs ', ' https://docs.decentraland.org ')
    expect(screen.queryByRole('dialog', { name: 'Add Link' })).toBeNull()
    expect(within(linksEditor()).getByText('Docs')).toBeInTheDocument()
    expect(edit.save).not.toHaveBeenCalled()

    await userEvent.click(save(linksEditor()))
    expect(edit.save).toHaveBeenCalledWith({
      links: [
        { title: 'x', url: 'https://x.com/mojito' },
        { title: 'Docs', url: 'https://docs.decentraland.org' }
      ]
    } satisfies ProfileEdit)
    act(() => resetPopups())
  })

  it('refuses a link that is not a real http(s) URL, or has no title', async () => {
    act(() => resetPopups())
    await openLinks(editing())
    await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
    const add = within(dialog).getByRole('button', { name: 'SAVE' })
    expect(add).toBeDisabled()

    await userEvent.type(within(dialog).getByLabelText('Link URL'), 'javascript:alert(1)')
    await userEvent.type(within(dialog).getByLabelText('Link title'), 'Bad')
    expect(within(dialog).getByLabelText('Link URL')).toHaveAttribute('aria-invalid', 'true')
    expect(add).toBeDisabled()

    await userEvent.clear(within(dialog).getByLabelText('Link URL'))
    await userEvent.type(within(dialog).getByLabelText('Link URL'), 'https://decentraland.org')
    expect(add).toBeEnabled()
    expect(within(dialog).getByLabelText('Link title')).toHaveAttribute('maxlength', '15')
    act(() => resetPopups())
  })

  it('adds nothing when the dialog is dismissed', async () => {
    act(() => resetPopups())
    await openLinks(editing())
    await userEvent.click(screen.getByRole('button', { name: 'Add link' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add Link' })
    await userEvent.type(within(dialog).getByLabelText('Link title'), 'Docs')
    await userEvent.click(within(dialog).getByRole('button', { name: 'CANCEL' }))
    expect(screen.queryByRole('dialog', { name: 'Add Link' })).toBeNull()
    expect(within(linksEditor()).queryByText('Docs')).toBeNull()
    act(() => resetPopups())
  })

  it('caps links at five', async () => {
    act(() => resetPopups())
    const many = { ...profile, links: Array.from({ length: 4 }, (_, i) => ({ title: `l${i}`, url: `https://e.com/${i}` })) }
    await openLinks(editing(), many)
    await addLink('l4', 'https://e.com/4')
    expect(within(linksEditor()).getByText('l4')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Add link' })).not.toBeInTheDocument()
    act(() => resetPopups())
  })

  it('shows its rejected save in its own section, not in the other', async () => {
    const edit = editing()
    const { rerender } = render(<ProfilePassport profile={profile} isSelf editing={edit} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
    await userEvent.click(screen.getByRole('button', { name: 'Remove link x' }))
    await userEvent.click(save(linksEditor()))
    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ saving: true })} onClose={vi.fn()} />)
    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ error: 'failed to deploy to server.' })} onClose={vi.fn()} />)
    expect(within(linksEditor()).getByRole('alert')).toHaveTextContent('failed to deploy to server.')
    expect(within(infoEditor()).queryByRole('alert')).toBeNull()
  })

  it('closes only itself once its save lands', async () => {
    const { rerender } = render(<ProfilePassport profile={profile} isSelf editing={editing()} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
    await userEvent.click(screen.getByRole('button', { name: 'Remove link x' }))
    await userEvent.click(save(linksEditor()))
    rerender(<ProfilePassport profile={profile} isSelf editing={editing({ saving: true })} onClose={vi.fn()} />)
    rerender(<ProfilePassport profile={{ ...profile, links: [] }} isSelf editing={editing()} onClose={vi.fn()} />)
    expect(screen.queryByRole('region', { name: 'Edit links' })).toBeNull()
    expect(screen.getByText('No links.')).toBeInTheDocument()
    expect(screen.getByLabelText('About me')).toBeInTheDocument()
  })
})

describe('profile edit helpers', () => {
  it('rejects non-http links, accepts http(s)', () => {
    expect(isValidLinkUrl('https://decentraland.org')).toBe(true)
    expect(isValidLinkUrl('http://decentraland.org')).toBe(true)
    expect(isValidLinkUrl('javascript:alert(1)')).toBe(false)
    expect(isValidLinkUrl('decentraland.org')).toBe(false)
  })

  it('accepts alphanumeric names up to 15 characters', () => {
    expect(isValidName('robtfm')).toBe(true)
    expect(isValidName('rob tfm')).toBe(false)
    expect(isValidName('')).toBe(false)
    expect(isValidName('a'.repeat(16))).toBe(false)
  })

  it('applies an edit the way a save will land', () => {
    const next = applyProfileEdit(profile, { description: '', infoPatch: { realName: '' }, links: [] }, [])
    expect(next.description).toBeUndefined()
    expect(next.links).toBeUndefined()
    expect(next.info).toEqual({ gender: 'Male' })
    // Untouched fields survive.
    expect(next.name).toBe('Mojito')
  })

  it('shows a renamed profile the way the world will — claimed NAMEs bare, anything else tagged', () => {
    const tagged = applyProfileEdit({ ...profile, address: '0xabcdef1234' }, { name: 'mojito2' }, ['Mojito'])
    expect(tagged).toMatchObject({ name: 'mojito2#1234', hasClaimedName: false })
    const claimed = applyProfileEdit({ ...profile, hasClaimedName: false }, { name: 'MojitoDCL' }, ['Mojito', 'MojitoDCL'])
    expect(claimed).toMatchObject({ name: 'MojitoDCL', hasClaimedName: true })
  })

  it('ships dropdown options with no stray whitespace', () => {
    for (const options of Object.values(FIELD_OPTIONS)) {
      for (const option of options ?? []) expect(option).toBe(option.trim())
    }
  })
})

describe('unsaved edits are announced upward', () => {
  const openWith = async (onClose: () => void, onDirtyChange?: (d: boolean) => void): Promise<void> => {
    render(
      <>
        <ProfilePassport
          profile={profile}
          isSelf
          editing={editing()}
          onClose={onClose}
          onDirtyChange={onDirtyChange}
        />
        <PopupHost />
      </>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
  }

  it('announces unsaved edits, so the popup layer can refuse a stray backdrop click', async () => {
    const onDirtyChange = vi.fn()
    await openWith(vi.fn(), onDirtyChange)
    expect(onDirtyChange).toHaveBeenLastCalledWith(false)

    await userEvent.type(screen.getByLabelText('About me'), '!')
    expect(onDirtyChange).toHaveBeenLastCalledWith(true)

    await userEvent.click(cancel(infoEditor()))
    await userEvent.click(screen.getByRole('button', { name: 'Discard' }))
    expect(onDirtyChange).toHaveBeenLastCalledWith(false)
  })

  it('announces an unsaved change to the links too', async () => {
    const onDirtyChange = vi.fn()
    await openWith(vi.fn(), onDirtyChange)
    await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
    expect(onDirtyChange).toHaveBeenLastCalledWith(false)
    await userEvent.click(screen.getByRole('button', { name: 'Remove link x' }))
    expect(onDirtyChange).toHaveBeenLastCalledWith(true)
  })
})

describe('clearing a field', () => {
  it('sends an empty description rather than dropping it — the schema requires the key', async () => {
    const edit = editing()
    await openEditor(edit)
    await userEvent.clear(screen.getByLabelText('About me'))
    await userEvent.click(save(infoEditor()))
    // Not undefined and not absent: the bridge turns this into `description: ''`, because a null
    // would remove a key the profile schema requires and the deploy would be rejected.
    expect(edit.save).toHaveBeenCalledWith(expect.objectContaining({ description: '' }))
  })
})

describe('opening the editor changes nothing by itself', () => {
  it('has nothing to save when the passport swaps its profile object mid-edit', async () => {
    // The passport renders the identity-only profile first and the rich fetch replaces it: a new
    // object with the same values, which must not register as an edit.
    const edit = editing()
    const { rerender } = render(
      <>
        <ProfilePassport profile={profile} isSelf editing={edit} onClose={vi.fn()} />
        <PopupHost />
      </>
    )
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    rerender(
      <>
        <ProfilePassport profile={{ ...profile, badges: [] }} isSelf editing={edit} onClose={vi.fn()} />
        <PopupHost />
      </>
    )
    await userEvent.click(save(infoEditor()))
    expect(edit.save).not.toHaveBeenCalled()
  })

  it('does not count the stored formatting as an edit', async () => {
    // Whitespace the profile happens to carry is normalised on BOTH sides of the comparison, so it
    // is not a change until the user makes one.
    const edit = editing()
    const onDirtyChange = vi.fn()
    render(
      <ProfilePassport
        profile={{ ...profile, description: '  gm  ', links: [{ title: ' x ', url: ' https://x.com ' }] }}
        isSelf
        editing={edit}
        onClose={vi.fn()}
        onDirtyChange={onDirtyChange}
      />
    )
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.click(screen.getByRole('button', { name: 'Edit links' }))
    expect(onDirtyChange).not.toHaveBeenCalledWith(true)
    await userEvent.click(save(infoEditor()))
    await userEvent.click(save(linksEditor()))
    expect(edit.save).not.toHaveBeenCalled()
  })
})

describe('the editors and the tabs', () => {
  it('holds the other tabs while a save is on its way with an editor open', async () => {
    const show = (e: PassportEditing): React.JSX.Element => <ProfilePassport profile={profile} isSelf editing={e} onClose={vi.fn()} />
    const { rerender } = render(show(editing()))
    await userEvent.click(screen.getByRole('button', { name: 'Edit profile' }))
    await userEvent.type(screen.getByLabelText('About me'), '!')
    await userEvent.click(save(infoEditor()))
    rerender(show(editing({ saving: true })))
    expect(screen.getByRole('tab', { name: 'BADGES' })).toBeDisabled()
    expect(screen.getByRole('tab', { name: 'OVERVIEW' })).toBeEnabled()
    // the refusal has its editor to be said in
    rerender(show(editing({ error: 'failed to deploy to server.' })))
    expect(within(infoEditor()).getByRole('alert')).toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'BADGES' })).toBeEnabled()
  })

  it('leaves the tabs alone during a save with no editor open', () => {
    render(<ProfilePassport profile={profile} isSelf editing={editing({ saving: true })} onClose={vi.fn()} />)
    expect(screen.getByRole('tab', { name: 'BADGES' })).toBeEnabled()
  })

  it('another tab closes an untouched editor without asking', async () => {
    act(() => resetPopups())
    await openEditor(editing())
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    expect(screen.getByRole('tab', { name: 'BADGES' })).toHaveAttribute('aria-selected', 'true')
    await userEvent.click(screen.getByRole('tab', { name: 'OVERVIEW' }))
    expect(screen.queryByLabelText('About me')).toBeNull()
    expect(screen.getByRole('button', { name: 'Edit profile' })).toBeInTheDocument()
    act(() => resetPopups())
  })

  it('another tab asks before dropping unsaved edits', async () => {
    act(() => resetPopups())
    await openEditor(editing())
    await userEvent.type(screen.getByLabelText('About me'), '!')

    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    await userEvent.click(await screen.findByRole('button', { name: 'Keep editing' }))
    expect(screen.getByRole('tab', { name: 'OVERVIEW' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByLabelText('About me')).toHaveValue('gm from the plaza!')

    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    await userEvent.click(await screen.findByRole('button', { name: 'Discard' }))
    expect(screen.getByRole('tab', { name: 'BADGES' })).toHaveAttribute('aria-selected', 'true')
    act(() => resetPopups())
  })
})
