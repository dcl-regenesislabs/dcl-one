import { act, fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { chosenStagePreset, knownStagePresets } from '@explorer-core/engine/lobbyStage'
import { LobbyStageTab, fadeTo } from '../../features/settings/LobbyStageTab'

const ALL = ['game-world', 'halloween-2026', 'holidays-2026']

describe('Settings → Lobby', () => {
  it('lists the looks on offer in their order, marks the chosen one and picks another', () => {
    const onPick = vi.fn()
    render(<LobbyStageTab preset="halloween-2026" offered={ALL} onPick={onPick} />)
    const looks = screen.getAllByRole('radio')
    expect(looks.map((l) => l.getAttribute('title'))).toEqual(['Game World', 'Halloween 2026', 'Holidays 2026'])
    expect(screen.getByRole('radio', { name: 'Halloween 2026' })).toHaveAttribute('aria-checked', 'true')
    fireEvent.click(screen.getByRole('radio', { name: 'Game World' }))
    expect(onPick).toHaveBeenCalledWith('game-world')
  })

  it('leaves out a look the session does not offer, the default one first', () => {
    render(<LobbyStageTab preset="holidays-2026" offered={['holidays-2026', 'game-world']} onPick={vi.fn()} />)
    expect(screen.getAllByRole('radio').map((l) => l.getAttribute('title'))).toEqual(['Holidays 2026', 'Game World'])
    expect(screen.queryByRole('radio', { name: 'Halloween 2026' })).toBeNull()
    expect(screen.getByRole('radio', { name: 'Holidays 2026' })).toHaveAttribute('aria-checked', 'true')
  })

  it('is one tab stop, and the arrow keys pick the next look, wrapping around', () => {
    const onPick = vi.fn()
    render(<LobbyStageTab preset="holidays-2026" offered={['holidays-2026', 'game-world']} onPick={onPick} />)
    const chosen = screen.getByRole('radio', { name: 'Holidays 2026' })
    expect(chosen).toHaveAttribute('tabindex', '0')
    expect(screen.getByRole('radio', { name: 'Game World' })).toHaveAttribute('tabindex', '-1')
    act(() => chosen.focus())
    fireEvent.keyDown(chosen, { key: 'ArrowRight' })
    expect(onPick).toHaveBeenLastCalledWith('game-world')
    expect(screen.getByRole('radio', { name: 'Game World' })).toHaveFocus()
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' })
    expect(onPick).toHaveBeenLastCalledWith('holidays-2026')
  })

  it('marks the first look on offer for a choice that is not offered', () => {
    render(<LobbyStageTab preset="halloween-2026" offered={['holidays-2026', 'game-world']} onPick={vi.fn()} />)
    expect(screen.getByRole('radio', { name: 'Holidays 2026' })).toHaveAttribute('aria-checked', 'true')
  })

  it('says the backgrounds are loading, with no look and no preview, while none is known to be on offer', () => {
    render(<LobbyStageTab preset={null} offered={[]} onPick={vi.fn()} />)
    expect(screen.getByRole('status')).toHaveTextContent('Loading backgrounds…')
    expect(screen.queryByRole('radiogroup')).toBeNull()
    expect(screen.queryAllByRole('radio')).toHaveLength(0)
    expect(screen.queryByRole('img')).toBeNull()
  })
})

describe('the look on show', () => {
  it('is the stored choice while it is on offer, else the first one offered', () => {
    expect(chosenStagePreset('game-world', ['holidays-2026', 'game-world'])).toBe('game-world')
    expect(chosenStagePreset('halloween-2026', ['holidays-2026', 'game-world'])).toBe('holidays-2026')
    expect(chosenStagePreset(null, ['holidays-2026', 'game-world'])).toBe('holidays-2026')
    expect(chosenStagePreset('retired-look', ALL)).toBe('game-world')
    expect(chosenStagePreset('game-world', [])).toBeNull()
  })

  it('keeps only the ids that are looks, each once, in the order given', () => {
    expect(knownStagePresets(['holidays-2026', 'nope', 'game-world', 'holidays-2026', 7])).toEqual(['holidays-2026', 'game-world'])
    expect(knownStagePresets('holidays-2026')).toEqual([])
    expect(knownStagePresets(null)).toEqual([])
  })
})

describe("the preview's fade", () => {
  const preview = (): HTMLElement => screen.getAllByRole('img').find((el) => el.tagName === 'DIV')!
  const pictures = (): (string | null)[] => [...preview().querySelectorAll('img')].map((img) => img.getAttribute('src'))

  it('fades the hovered look in over the chosen one, then keeps it alone', () => {
    render(<LobbyStageTab preset="holidays-2026" offered={['holidays-2026', 'game-world']} onPick={vi.fn()} />)
    expect(pictures()).toHaveLength(1)
    const [chosen] = pictures()
    fireEvent.mouseEnter(screen.getByRole('radio', { name: 'Game World' }))
    expect(preview()).toHaveAccessibleName('Game World')
    expect(pictures()).toHaveLength(2)
    expect(pictures()[0]).toBe(chosen)
    const hovered = pictures()[1]
    const incoming = preview().querySelectorAll('img')[1]
    fireEvent.animationEnd(incoming)
    // jsdom has no AnimationEvent, so React listens for the prefixed name there
    fireEvent(incoming, new Event('webkitAnimationEnd', { bubbles: true }))
    expect(pictures()).toEqual([hovered])
  })

  it('cut short, leaves its look whole under the next one', () => {
    render(<LobbyStageTab preset="holidays-2026" offered={['holidays-2026', 'game-world']} onPick={vi.fn()} />)
    const [chosen] = pictures()
    const other = screen.getByRole('radio', { name: 'Game World' })
    fireEvent.mouseEnter(other)
    const hovered = pictures()[1]
    fireEvent.mouseLeave(other)
    expect(preview()).toHaveAccessibleName('Holidays 2026')
    expect(pictures()).toEqual([hovered, chosen])
  })

  it('does not fade from or to an empty preview, nor to the look already shown', () => {
    const whole = { target: 'a', base: 'a', incoming: null }
    expect(fadeTo(whole, 'a')).toBe(whole)
    expect(fadeTo(whole, 'b')).toEqual({ target: 'b', base: 'a', incoming: 'b' })
    expect(fadeTo({ target: 'b', base: 'a', incoming: 'b' }, 'c')).toEqual({ target: 'c', base: 'b', incoming: 'c' })
    expect(fadeTo(whole, null)).toEqual({ target: null, base: null, incoming: null })
    expect(fadeTo({ target: null, base: null, incoming: null }, 'a')).toEqual({ target: 'a', base: 'a', incoming: null })
  })
})
