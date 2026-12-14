import { afterEach, describe, it, expect, vi } from 'vitest'
import { act, render, screen, fireEvent } from '@testing-library/react'
import { EmotesWheel } from '../../features/emotes/EmotesWheel'
import { fakeSession } from '../harness'
import { setBindingsSnapshot } from '../../lib/bindingLabels'

afterEach(() => setBindingsSnapshot([])) // module store leaks across tests

describe('emotes wheel slot play', () => {
  it('clicking a filled slot plays that emote', () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true, list: [{ slot: 1, urn: 'urn:wave', name: 'Wave' }], play: vi.fn() }
    render(<EmotesWheel emotes={s.emotes} />)
    fireEvent.click(screen.getByText('1')) // slot numbered 1 (bubbles to the slot's onClick)
    expect(vi.mocked(s.emotes.play)).toHaveBeenCalledWith('urn:wave')
  })

  it('empty slots do nothing', () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true, list: [], play: vi.fn() }
    render(<EmotesWheel emotes={s.emotes} />)
    fireEvent.click(screen.getByText('3'))
    expect(vi.mocked(s.emotes.play)).not.toHaveBeenCalled()
  })

  it('"Customise [E]" — click and the E key both open the backpack on the Emotes tab', () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true }
    const onCustomise = vi.fn()
    render(<EmotesWheel emotes={s.emotes} onCustomise={onCustomise} />)
    fireEvent.click(screen.getByRole('button', { name: /Customise/i }))
    expect(onCustomise).toHaveBeenCalledTimes(1)
    fireEvent.keyDown(window, { key: 'e' })
    expect(onCustomise).toHaveBeenCalledTimes(2)
  })

  it('the centre is one button named "Customise [E]" that holds the title and the hint', () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true }
    const onCustomise = vi.fn()
    render(<EmotesWheel emotes={s.emotes} onCustomise={onCustomise} />)
    const centre = screen.getByRole('button', { name: 'Customise [E]' })
    expect(centre).toContainElement(screen.getByText('EMOTES'))
    expect(centre).toHaveAccessibleDescription("Press [1 .. 0] to play a slot's emote")
    expect(centre).toHaveAttribute('data-ui-sound', 'press') // the pointer crosses it between slots: no highlight
    fireEvent.click(screen.getByText('EMOTES')) // anywhere in the centre, not only its label
    expect(onCustomise).toHaveBeenCalledTimes(1)
  })

  it("the hint names the first and last slot's bound keys", () => {
    act(() =>
      setBindingsSnapshot([
        [{ System: 'QuickEmote1' }, ['Numpad1', 'Digit1']],
        [{ System: 'QuickEmote0' }, ['KeyZ']]
      ])
    )
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true }
    render(<EmotesWheel emotes={s.emotes} onCustomise={vi.fn()} />)
    expect(screen.getByRole('button', { name: 'Customise [E]' })).toHaveAccessibleDescription(
      "Press [Num 1 .. Z] to play a slot's emote"
    )
  })
})

describe('emotes wheel keys', () => {
  const wheel = () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true }
    const onCustomise = vi.fn()
    render(<EmotesWheel emotes={s.emotes} onCustomise={onCustomise} />)
    return { onCustomise }
  }

  it('E in a chord, or typed into a text field, does not open the backpack', () => {
    const { onCustomise } = wheel()
    fireEvent.keyDown(window, { key: 'e', ctrlKey: true })
    fireEvent.keyDown(window, { key: 'e', metaKey: true })
    fireEvent.keyDown(window, { key: 'e', altKey: true })
    const field = document.createElement('input')
    document.body.append(field)
    fireEvent.keyDown(field, { key: 'e' })
    field.remove()
    expect(onCustomise).not.toHaveBeenCalled()
  })

  it('E held since before the wheel opened does not open the backpack on its repeats', () => {
    const { onCustomise } = wheel()
    fireEvent.keyDown(window, { key: 'e', repeat: true })
    expect(onCustomise).not.toHaveBeenCalled()
    fireEvent.keyDown(window, { key: 'e' })
    expect(onCustomise).toHaveBeenCalledTimes(1)
  })
})

describe('emotes wheel slot hover', () => {
  const rim = (slot: HTMLElement): string | null | undefined => slot.querySelector('svg > path[stroke]')?.getAttribute('stroke')

  it('a slot that holds an emote is highlighted under the pointer, and names its emote in the centre', () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true, list: [{ slot: 1, urn: 'urn:wave', name: 'Wave' }] }
    render(<EmotesWheel emotes={s.emotes} />)
    const slot = screen.getByRole('button', { name: 'Emote slot 1: Wave' })
    const resting = rim(slot)
    expect(resting).not.toMatch(/^url\(/)

    fireEvent.mouseEnter(slot)
    expect(rim(slot)).toMatch(/^url\(#rim-/)
    expect(screen.getByRole('button', { name: 'Customise [E]' })).toHaveTextContent('Wave')

    fireEvent.mouseLeave(slot)
    expect(rim(slot)).toBe(resting)
    expect(screen.getByRole('button', { name: 'Customise [E]' })).not.toHaveTextContent('Wave')
  })

  it('a slot clicked under the pointer is not highlighted when the wheel opens again', () => {
    const s = fakeSession()
    const open = { ...s.emotes, open: true, list: [{ slot: 1, urn: 'urn:wave', name: 'Wave' }], play: vi.fn() }
    const { rerender } = render(<EmotesWheel emotes={open} />)
    fireEvent.mouseEnter(screen.getByRole('button', { name: 'Emote slot 1: Wave' }))
    // the click closes the wheel: the slot goes with it and no mouseleave follows
    rerender(<EmotesWheel emotes={{ ...open, open: false }} />)
    rerender(<EmotesWheel emotes={open} />)

    expect(rim(screen.getByRole('button', { name: 'Emote slot 1: Wave' }))).not.toMatch(/^url\(/)
    expect(screen.getByRole('button', { name: 'Customise [E]' })).not.toHaveTextContent('Wave')
  })

  it('an empty slot is not highlighted', () => {
    const s = fakeSession()
    s.emotes = { ...s.emotes, open: true, list: [] }
    render(<EmotesWheel emotes={s.emotes} />)
    const slot = screen.getByRole('button', { name: 'Emote slot 4' })
    fireEvent.mouseEnter(slot)
    expect(rim(slot)).not.toMatch(/^url\(/)
  })
})
