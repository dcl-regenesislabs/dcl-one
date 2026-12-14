import { describe, it, expect, vi } from 'vitest'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { BackpackPage } from '../../features/backpack/BackpackPage'
import type { Wearable } from '@explorer-core/engine/protocol'
import type { BackpackState } from '../../features/session/useEngineSession'
import { fakeProfileState, fakeSession } from '../harness'

const hat: Wearable = { urn: 'urn:hat', name: 'Top Hat', rarity: 'rare', category: 'hat', equipped: true, hides: ['hair'] }
const hair: Wearable = { urn: 'urn:hair', name: 'Long Hair', rarity: 'rare', category: 'hair', equipped: true }

function renderBackpack(over: Partial<BackpackState> = {}): BackpackState {
  const s = fakeSession()
  const backpack: BackpackState = { ...s.backpack, open: true, list: [hat], total: 1, equipped: [hat, hair], setForceRender: vi.fn(), ...over }
  render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
  return backpack
}

describe('backpack hides', () => {
  it('a hidden slot says what hides it and offers to show it anyway', async () => {
    const backpack = renderBackpack()
    const slot = screen.getByRole('button', { name: 'Hair' })
    // the slot's button sits in the shared Slot, which the tooltip wraps
    const tip = within(slot.parentElement?.parentElement ?? slot).getByRole('tooltip')
    expect(tip).toHaveTextContent('Hidden by Hat')
    expect(tip).toHaveClass('tt__tip--arrow')
    // the toggle is the slot's own button, beside the slot's button and not inside it
    const toggle = within(slot.parentElement ?? slot).getByRole('button', { name: 'Show Hair' })
    expect(slot).not.toContainElement(toggle)
    await userEvent.click(toggle)
    expect(vi.mocked(backpack.setForceRender)).toHaveBeenCalledWith(['hair'])
  })

  it('a slot shown anyway keeps its toggle, which hides it again', async () => {
    const backpack = renderBackpack({ forceRender: ['hair'] })
    await userEvent.click(screen.getByRole('button', { name: 'Hide Hair' }))
    expect(vi.mocked(backpack.setForceRender)).toHaveBeenCalledWith([])
  })

  it('slots that nothing hides have no toggle', () => {
    renderBackpack()
    expect(screen.queryByRole('button', { name: /^(Show|Hide) Hat$/ })).toBeNull()
  })

  it('the info panel lists what the selected item hides', async () => {
    renderBackpack()
    await userEvent.click(screen.getByRole('button', { name: 'Top Hat' }))
    const label = screen.getByText('HIDES')
    expect(label.nextElementSibling).toHaveTextContent(/^Hair$/)
  })
})

describe('backpack breadcrumb', () => {
  it('All reads as pressed while it is the filter, and not once a category is picked', async () => {
    renderBackpack()
    expect(screen.getByRole('button', { name: 'All' })).toHaveAttribute('aria-pressed', 'true')
    await userEvent.click(screen.getByRole('button', { name: 'Hair' }))
    expect(screen.getByRole('button', { name: 'All' })).toHaveAttribute('aria-pressed', 'false')
    await userEvent.click(screen.getByRole('button', { name: 'All' }))
    expect(screen.getByRole('button', { name: 'All' })).toHaveAttribute('aria-pressed', 'true')
  })
})
