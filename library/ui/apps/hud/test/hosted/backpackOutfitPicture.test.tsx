import { describe, it, expect, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { BackpackPage } from '../../features/backpack/BackpackPage'
import type { Outfit } from '@explorer-core/engine/protocol'
import { fakeProfileState, fakeSession } from '../harness'

const grey = { r: 0.5, g: 0.5, b: 0.5, a: 1 }
const outfit: Outfit = { bodyShape: '', eyes: { color: grey }, hair: { color: grey }, skin: { color: grey }, wearables: ['urn:hat'], forceRender: [] }
const PICTURE = 'data:image/png;base64,AAAA'

describe('saved outfit pictures', () => {
  it('a saved outfit shows its picture, or a silhouette until it has one', async () => {
    const s = fakeSession()
    const outfits = [{ slot: 0, outfit, thumbnail: PICTURE }, { slot: 1, outfit }]
    render(<BackpackPage backpack={{ ...s.backpack, open: true, outfits }} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: /saved outfits/i }))
    expect(screen.getByRole('button', { name: 'Outfit 1' }).parentElement!.querySelector('img')).toHaveAttribute('src', PICTURE)
    expect(screen.getByRole('button', { name: 'Outfit 2' }).parentElement!.querySelector('img')).toBeNull()
  })

  it('tells the scene while the Saved Outfits are on screen, so it pictures the outfits without one', async () => {
    const s = fakeSession()
    const backpack = { ...s.backpack, open: true, outfits: [{ slot: 1, outfit }] }
    const { rerender } = render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    expect(backpack.showOutfits).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('tab', { name: /saved outfits/i }))
    expect(backpack.showOutfits).toHaveBeenLastCalledWith(true)
    await userEvent.click(screen.getByRole('tab', { name: /categories/i }))
    expect(backpack.showOutfits).toHaveBeenLastCalledWith(false)
    await userEvent.click(screen.getByRole('tab', { name: /saved outfits/i }))
    rerender(<BackpackPage backpack={{ ...backpack, open: false }} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    expect(backpack.showOutfits).toHaveBeenLastCalledWith(false)
    expect(backpack.showOutfits).toHaveBeenCalledTimes(4)
  })
})
