import { describe, expect, it, vi } from 'vitest'
import { renderHook } from '@testing-library/react'
import { usePanelSounds } from './usePanelSounds'

// DOMAIN: the sounds of the HUD's surfaces opening and closing.
describe('panel sounds', () => {
  const closed = { page: false, emotes: false, friends: false }
  const setup = (initial = closed): { played: () => string[]; show: (open: typeof closed) => void } => {
    const play = vi.fn()
    const { rerender } = renderHook(({ open }) => usePanelSounds(play, open), { initialProps: { open: initial } })
    return {
      played: () => {
        const sounds = play.mock.calls.map((c) => c[0] as string)
        play.mockClear()
        return sounds
      },
      show: (open) => rerender({ open })
    }
  }

  it('what is open when the HUD mounts is not a change', () => {
    expect(setup().played()).toEqual([])
    expect(setup({ page: true, emotes: true, friends: true }).played()).toEqual([])
  })

  it('a page sounds as it opens and as it closes, and not while another render leaves it as it was', () => {
    const h = setup()
    h.show({ ...closed, page: true })
    expect(h.played()).toEqual(['menuOpen'])
    // going from one page to another leaves a page open: only the page's own tab sounds
    h.show({ ...closed, page: true })
    expect(h.played()).toEqual([])
    h.show(closed)
    expect(h.played()).toEqual(['menuClose'])
  })

  it('the emotes wheel and the friends panel each have their own pair', () => {
    const h = setup()
    h.show({ ...closed, emotes: true })
    expect(h.played()).toEqual(['emoteWheelOpen'])
    // one surface giving way to another sounds both
    h.show({ ...closed, friends: true })
    expect(h.played()).toEqual(['emoteWheelClose', 'friendsOpen'])
    h.show(closed)
    expect(h.played()).toEqual(['friendsClose'])
  })
})
