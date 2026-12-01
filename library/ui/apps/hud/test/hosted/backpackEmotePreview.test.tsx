import { describe, it, expect, vi } from 'vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { BackpackPage } from '../../features/backpack/BackpackPage'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeProfileState, fakeSession } from '../harness'

function renderBackpack(initialTab: 'wearables' | 'emotes' = 'emotes') {
  const s = fakeSession()
  const emotes = { ...s.emotes, list: [{ urn: 'urn:wave', name: 'Wave', slot: 1 }, { urn: 'urn:dance', name: 'Dance' }], equip: vi.fn() }
  const backpack = { ...s.backpack, open: true, emote: vi.fn() }
  const page = (open: boolean) => (
    <SessionProvider value={s}>
      <BackpackPage backpack={{ ...backpack, open }} emotes={emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} initialTab={initialTab} />
    </SessionProvider>
  )
  const view = render(page(true))
  return { emote: backpack.emote, equip: emotes.equip, close: () => view.rerender(page(false)) }
}

describe('backpack emote preview', () => {
  it('selecting an emote plays it on the preview avatar, and again on every click', async () => {
    const { emote } = renderBackpack()
    const card = screen.getByRole('button', { name: 'Dance' })
    await userEvent.click(card)
    await userEvent.click(card)
    expect(emote.mock.calls).toEqual([['urn:dance'], ['urn:dance']])
  })

  it('selecting a wheel slot plays the emote in it, and an empty slot plays nothing', async () => {
    const { emote } = renderBackpack()
    await userEvent.click(screen.getByRole('button', { name: /^2\s*None/ }))
    expect(emote).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: /^1\s*Wave/ }))
    expect(emote.mock.calls).toEqual([['urn:wave']])
  })

  it('an emote put in a slot with the number key plays', () => {
    const { emote, equip } = renderBackpack()
    fireEvent.mouseEnter(screen.getByRole('button', { name: 'Dance' }))
    fireEvent.keyDown(window, { key: '3' })
    expect(equip).toHaveBeenCalledWith(3, 'urn:dance')
    expect(emote.mock.calls).toEqual([['urn:dance']])
  })

  it('taking an emote out of its slot plays nothing', async () => {
    const { emote, equip } = renderBackpack()
    await userEvent.click(screen.getByRole('button', { name: 'Unequip Wave' }))
    expect(equip).toHaveBeenCalledWith(1, '')
    expect(emote).not.toHaveBeenCalled()
  })

  it('leaving the Emotes tab stops the emote it played, once', async () => {
    const { emote } = renderBackpack()
    await userEvent.click(screen.getByRole('button', { name: 'Dance' }))
    await userEvent.click(screen.getByRole('tab', { name: 'Wearables' }))
    expect(emote.mock.calls).toEqual([['urn:dance'], [null]])
  })

  it('closing the Backpack stops the emote it played', async () => {
    const { emote, close } = renderBackpack()
    await userEvent.click(screen.getByRole('button', { name: 'Dance' }))
    close()
    expect(emote.mock.calls).toEqual([['urn:dance'], [null]])
  })

  it('stops nothing when it played nothing, so the lobby avatar keeps its own emote', async () => {
    const { emote, close } = renderBackpack()
    await userEvent.click(screen.getByRole('tab', { name: 'Wearables' }))
    close()
    expect(emote).not.toHaveBeenCalled()
  })
})
