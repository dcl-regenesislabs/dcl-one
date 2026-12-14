import { describe, it, expect, vi, afterEach } from 'vitest'
import { render, screen, act } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { NameEditModal, openNameEdit } from '../../features/profile/NameEditModal'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeProfileState, fakeSession } from '../harness'
import { PopupHost, resetPopups } from '../../design'
import type { EngineSession } from '../../features/session/useEngineSession'
import type { Profile } from '@explorer-core/engine/protocol'

// COMPONENT: the name editor. A NAME is a different kind of choice from the rest of the profile —
// a claimed one is picked from what the wallet owns, anything else is free text that the protocol
// makes unique with four hex digits of the address — so it lives in its own popup, like
// unity-explorer's Edit Username.
afterEach(resetPopups)

const CLAIMED: Profile = { address: '0x6f395cb5ff248b7b5e877b959ab1078dd0f821cf', name: 'Mojito', hasClaimedName: true, isGuest: false }
const UNCLAIMED: Profile = { address: '0xbeef7cd7', name: 'bevyboy#7cd7', hasClaimedName: false, isGuest: false }

function renderModal(profile: Profile, names: string[], over: Partial<ReturnType<typeof fakeProfileState>> = {}): EngineSession {
  const s = fakeSession()
  s.profile = fakeProfileState({ data: profile, ownedNames: names, ...over })
  render(
    <SessionProvider value={s}>
      <NameEditModal onClose={vi.fn()} />
      <PopupHost />
    </SessionProvider>
  )
  return s
}

describe('with claimed NAMEs', () => {
  it('offers both kinds of name, starting on the claimed one', async () => {
    renderModal(CLAIMED, ['Mojito', 'MojitoDCL'])
    expect(screen.getByRole('tab', { name: 'UNIQUE NAME' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('tab', { name: 'NON-UNIQUE USERNAME' })).toHaveAttribute('aria-selected', 'false')
  })

  it('saves a NAME picked from the wallet', async () => {
    const s = renderModal(CLAIMED, ['Mojito', 'MojitoDCL'])
    await userEvent.click(screen.getByRole('button', { name: 'Claimed name' }))
    await userEvent.click(screen.getByRole('option', { name: 'MojitoDCL' }))
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(s.profile.save).toHaveBeenCalledWith({ name: 'MojitoDCL' })
  })

  it('still shows the address suffix on the free-text tab — a claimed name carries none', async () => {
    renderModal(CLAIMED, ['Mojito', 'MojitoDCL'])
    await userEvent.click(screen.getByRole('tab', { name: 'NON-UNIQUE USERNAME' }))
    expect(screen.getByText('#21cf')).toBeTruthy()
  })

  it('lets you switch to a free-text name instead', async () => {
    const s = renderModal(CLAIMED, ['Mojito', 'MojitoDCL'])
    await userEvent.click(screen.getByRole('tab', { name: 'NON-UNIQUE USERNAME' }))
    const field = screen.getByLabelText('Username')
    await userEvent.clear(field)
    await userEvent.type(field, 'mojito2')
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    expect(s.profile.save).toHaveBeenCalledWith({ name: 'mojito2' })
  })
})

describe('when the NAME list lands after the popup opened', () => {
  it('moves a claimed NAME\'s owner onto the picker once, and leaves a tab they chose alone', async () => {
    const s = fakeSession()
    s.profile = fakeProfileState({ data: CLAIMED, ownedNames: [] })
    const { rerender } = render(
      <SessionProvider value={s}>
        <NameEditModal onClose={vi.fn()} />
      </SessionProvider>
    )
    expect(screen.queryByRole('tab')).toBeNull()

    s.profile = { ...s.profile, ownedNames: ['Mojito', 'MojitoDCL'] }
    rerender(
      <SessionProvider value={{ ...s }}>
        <NameEditModal onClose={vi.fn()} />
      </SessionProvider>
    )
    expect(screen.getByRole('tab', { name: 'UNIQUE NAME' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('button', { name: 'Claimed name' })).toHaveTextContent('Mojito')

    await userEvent.click(screen.getByRole('tab', { name: 'NON-UNIQUE USERNAME' }))
    s.profile = { ...s.profile, ownedNames: ['Mojito', 'MojitoDCL', 'MojitoTwo'] }
    rerender(
      <SessionProvider value={{ ...s }}>
        <NameEditModal onClose={vi.fn()} />
      </SessionProvider>
    )
    expect(screen.getByRole('tab', { name: 'NON-UNIQUE USERNAME' })).toHaveAttribute('aria-selected', 'true')
  })
})

describe('without a claimed NAME', () => {
  it('offers only the free-text field, with the address suffix shown alongside', () => {
    renderModal(UNCLAIMED, [])
    expect(screen.queryByRole('tab')).toBeNull()
    expect(screen.getByLabelText('Username')).toHaveValue('bevyboy')
    // The protocol appends this; it is shown, not editable.
    expect(screen.getByText('#7cd7')).toBeTruthy()
    expect(screen.getByText('7/15')).toBeTruthy()
  })

  it('will not save a name the protocol would reject', async () => {
    const s = renderModal(UNCLAIMED, [])
    const field = screen.getByLabelText('Username')
    await userEvent.clear(field)
    await userEvent.type(field, 'bad name!')
    expect(screen.getByRole('button', { name: 'SAVE' })).toBeDisabled()
    expect(field).toHaveAttribute('aria-invalid', 'true')
    expect(s.profile.save).not.toHaveBeenCalled()
  })

  it('will not save the name you already have', () => {
    renderModal(UNCLAIMED, [])
    expect(screen.getByRole('button', { name: 'SAVE' })).toBeDisabled()
  })
})

describe('claiming, saving and failing', () => {
  it('always offers a way to buy a NAME', async () => {
    const open = vi.spyOn(window, 'open').mockImplementation(() => null)
    renderModal(UNCLAIMED, [])
    await userEvent.click(screen.getByRole('button', { name: 'CLAIM NAME' }))
    expect(open).toHaveBeenCalledWith('https://decentraland.org/marketplace/names/claim', '_blank', 'noopener')
    open.mockRestore()
  })

  it('puts the claim panel below the actions, at the foot of the dialog', () => {
    renderModal(UNCLAIMED, [])
    const save = screen.getByRole('button', { name: 'SAVE' })
    const claim = screen.getByRole('button', { name: 'CLAIM NAME' })
    // DOCUMENT_POSITION_FOLLOWING: claim comes after save in document order.
    expect(save.compareDocumentPosition(claim) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })

  // The save state is the session's, shared with the passport's editors behind the dialog.
  const shared = () => {
    const session = fakeSession()
    const onClose = vi.fn()
    const dismissSaveError = vi.fn()
    const save = vi.fn()
    const show = (saving: boolean, saveError: string | null) => (
      <SessionProvider value={{ ...session, profile: fakeProfileState({ data: UNCLAIMED, saving, saveError, save, dismissSaveError }) }}>
        <NameEditModal onClose={onClose} />
      </SessionProvider>
    )
    return { onClose, dismissSaveError, save, show }
  }
  const typeName = async (name: string): Promise<void> => {
    await userEvent.clear(screen.getByLabelText('Username'))
    await userEvent.type(screen.getByLabelText('Username'), name)
  }

  it('shows why its save failed instead of closing, and closes once one lands', async () => {
    const { onClose, show } = shared()
    const { rerender } = render(show(false, null))
    await typeName('mojito2')
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    rerender(show(true, null))
    rerender(show(false, 'failed to deploy to server.'))
    expect(screen.getByText('failed to deploy to server.')).toBeVisible()
    expect(onClose).not.toHaveBeenCalled()

    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    rerender(show(true, null))
    rerender(show(false, null))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it("stays open through a save it did not make (an editor's, behind it)", async () => {
    const { onClose, show } = shared()
    const { rerender } = render(show(true, null))
    await typeName('mojito2')
    rerender(show(false, null))
    expect(onClose).not.toHaveBeenCalled()
    expect(screen.getByLabelText('Username')).toHaveValue('mojito2')
  })

  it("leaves an editor's refused save alone: it is neither shown here nor dismissed by typing", async () => {
    const { dismissSaveError, show } = shared()
    render(show(false, 'Could not save your profile.'))
    expect(screen.queryByText('Could not save your profile.')).toBeNull()
    await typeName('mojito2')
    expect(dismissSaveError).not.toHaveBeenCalled()
  })

  it('takes its own refused save down as the name is changed', async () => {
    const { dismissSaveError, show } = shared()
    const { rerender } = render(show(false, null))
    await typeName('mojito2')
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    rerender(show(true, null))
    rerender(show(false, 'name taken'))
    await userEvent.type(screen.getByLabelText('Username'), '3')
    expect(dismissSaveError).toHaveBeenCalledTimes(1)
  })

  it('keeps a discarded draft for the same wallet and hides it from another account', async () => {
    const session = fakeSession()
    const onClose = vi.fn()
    const renderEditor = (data: Profile | null, saving: boolean, saveError: string | null) => (
      <SessionProvider value={{ ...session, profile: fakeProfileState({ data, saving, saveError }) }}>
        <NameEditModal onClose={onClose} />
      </SessionProvider>
    )
    const error = 'Your session changed before the save was confirmed.'
    const { rerender } = render(renderEditor(UNCLAIMED, false, null))
    await userEvent.clear(screen.getByLabelText('Username'))
    await userEvent.type(screen.getByLabelText('Username'), 'PrivateDraft')
    await userEvent.click(screen.getByRole('button', { name: 'SAVE' }))
    rerender(renderEditor(UNCLAIMED, true, null))
    rerender(renderEditor(null, false, error))
    expect(screen.queryByDisplayValue('PrivateDraft')).toBeNull()
    rerender(renderEditor(UNCLAIMED, false, error))
    expect(screen.getByText(error)).toBeVisible()
    expect(screen.getByLabelText('Username')).toHaveValue('PrivateDraft')
    expect(onClose).not.toHaveBeenCalled()
    rerender(renderEditor(CLAIMED, false, error))
    expect(screen.queryByDisplayValue('PrivateDraft')).toBeNull()
    expect(onClose).toHaveBeenCalled()
  })

  it('opens over the passport through the popup layer', () => {
    const s = fakeSession()
    s.profile = fakeProfileState({ data: CLAIMED, ownedNames: ['Mojito'] })
    render(
      <SessionProvider value={s}>
        <PopupHost />
      </SessionProvider>
    )
    act(() => {
      openNameEdit()
    })
    expect(screen.getByText('Edit Username')).toBeTruthy()
  })
})
