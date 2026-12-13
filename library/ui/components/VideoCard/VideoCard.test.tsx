import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { VideoCard } from './VideoCard'

const item = { id: 'a', image: '/a.webp', video: '/a.mp4', creator: { name: 'A' } }
const labels = {
  play: 'Play',
  pause: 'Pause',
  mute: 'Mute',
  unmute: 'Unmute',
  seek: 'Seek video',
  loading: 'Loading video'
}

describe('VideoCard', () => {
  beforeEach(() => {
    vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue(undefined)
    vi.spyOn(HTMLMediaElement.prototype, 'pause').mockImplementation(() => {})
    // A 22-second clip, so the seek bar is enabled and can take the focus.
    Object.defineProperty(HTMLMediaElement.prototype, 'duration', {
      configurable: true,
      get: () => 22
    })
  })
  afterEach(() => {
    vi.restoreAllMocks()
    delete (HTMLMediaElement.prototype as { duration?: number }).duration
  })

  describe('when a started clip waits for data after a seek', () => {
    it('should keep its seek bar, so the keyboard focus stays on it', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Play: A' })))
      const seek = screen.getByRole('slider', { name: 'Seek video' })
      seek.focus()
      act(() => {
        fireEvent(container.querySelector('video')!, new Event('waiting'))
      })
      expect(container.querySelector('[data-state]')?.getAttribute('data-state')).toBe('loading')
      expect(screen.getByRole('slider', { name: 'Seek video' })).toBe(seek)
      expect(document.activeElement).toBe(seek)
    })
  })

  describe('when a clip that never played is loading', () => {
    it('should show no controls yet', async () => {
      vi.spyOn(HTMLMediaElement.prototype, 'play').mockReturnValue(new Promise(() => {}))
      render(<VideoCard item={item} labels={labels} as="div" />)
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Play: A' })))
      expect(screen.queryByRole('slider', { name: 'Seek video' })).toBeNull()
    })
  })

  describe('when the clip has not played', () => {
    it('should show the duration badge and the play mark, and no controls', () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      expect(container.querySelector('[data-state]')?.getAttribute('data-state')).toBe('default')
      expect(container.textContent).toContain('0:22')
      expect(screen.queryByRole('slider')).toBeNull()
    })
  })

  describe('when the clip has no length yet, as a disabled carousel peek', () => {
    it('should show no duration badge instead of 0:00', () => {
      delete (HTMLMediaElement.prototype as { duration?: number }).duration
      const { container } = render(<VideoCard item={item} labels={labels} as="div" enabled={false} />)
      expect(container.textContent).not.toContain('0:00')
    })
  })

  describe('when a page-coherence script looks for the poster', () => {
    it('should mark it with a stable attribute', () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      expect(container.querySelector('img[data-video-card-poster]')).not.toBeNull()
    })
  })

  describe('when the creator has a line of info', () => {
    it('should show it in the footer, and leave it out when there is none', () => {
      const { rerender } = render(<VideoCard item={{ ...item, info: 'Creator info' }} labels={labels} as="div" />)
      expect(screen.getByText('Creator info')).toBeTruthy()
      rerender(<VideoCard item={item} labels={labels} as="div" />)
      expect(screen.queryByText('Creator info')).toBeNull()
    })
  })

  describe('when the creator has a profile link', () => {
    it('should link the name to it', () => {
      render(<VideoCard item={{ ...item, creator: { name: 'A', href: '/profile/a' } }} labels={labels} as="div" />)
      expect(screen.getByRole('link', { name: 'A' }).getAttribute('href')).toBe('/profile/a')
    })
  })

  describe('when the clip plays', () => {
    it('should show the controls and toggle the sound from the sound button', async () => {
      render(<VideoCard item={item} labels={labels} as="div" />)
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Play: A' })))
      expect(screen.getByRole('slider', { name: 'Seek video' })).toBeTruthy()
      const sound = screen.getByRole('button', { name: /^(Mute|Unmute)$/ })
      const before = sound.getAttribute('aria-label')
      fireEvent.click(sound)
      expect(screen.getByRole('button', { name: /^(Mute|Unmute)$/ }).getAttribute('aria-label')).not.toBe(before)
    })
  })

  describe('when a desktop mouse hovers the card', () => {
    beforeEach(() => {
      vi.stubGlobal('matchMedia', (query: string) => ({ matches: true, media: query }))
    })
    afterEach(() => vi.unstubAllGlobals())

    it('should play the clip muted, and go back to the poster when the mouse leaves', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      expect(card.getAttribute('data-state')).toBe('playing')
      expect(container.querySelector('video')!.muted).toBe(true)
      expect(screen.getByRole('button', { name: 'Unmute' })).toBeTruthy()
      act(() => {
        fireEvent.pointerLeave(card, { pointerType: 'mouse' })
      })
      expect(card.getAttribute('data-state')).toBe('default')
    })

    it('should keep playing after the mouse leaves once the viewer turned the sound on', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      fireEvent.click(screen.getByRole('button', { name: 'Unmute' }))
      act(() => {
        fireEvent.pointerLeave(card, { pointerType: 'mouse' })
      })
      expect(card.getAttribute('data-state')).toBe('playing')
      expect(container.querySelector('video')!.muted).toBe(false)
    })

    it('should keep playing with sound when the viewer presses the previewing clip', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      // The preview is not the viewer's playback: its surface reads as Play, unpressed.
      const surface = screen.getByRole('button', { name: 'Play: A' })
      expect(surface.getAttribute('aria-pressed')).toBe('false')
      await act(async () => fireEvent.click(surface))
      expect(card.getAttribute('data-state')).toBe('playing')
      expect(container.querySelector('video')!.muted).toBe(false)
      expect(screen.getByRole('button', { name: 'Pause: A' }).getAttribute('aria-pressed')).toBe('true')
      act(() => {
        fireEvent.pointerLeave(card, { pointerType: 'mouse' })
      })
      expect(card.getAttribute('data-state')).toBe('playing')
    })

    it('should keep the preview and the focused control when the mouse leaves with keyboard focus inside', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      const sound = screen.getByRole('button', { name: 'Unmute' })
      sound.focus()
      act(() => {
        fireEvent.pointerLeave(card, { pointerType: 'mouse' })
      })
      expect(card.getAttribute('data-state')).toBe('playing')
      expect(document.activeElement).toBe(sound)
    })

    it('should end the preview when the mouse leaves with the focus on the creator link, which stays mounted', async () => {
      const { container } = render(
        <VideoCard item={{ ...item, creator: { name: 'A', href: '/profile/a' } }} labels={labels} as="div" />
      )
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      screen.getByRole('link', { name: 'A' }).focus()
      act(() => {
        fireEvent.pointerLeave(card, { pointerType: 'mouse' })
      })
      expect(card.getAttribute('data-state')).toBe('default')
    })

    it('should not play when the mouse arrives with a button held, as at the end of a carousel drag', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse', buttons: 1 }))
      expect(card.getAttribute('data-state')).toBe('default')
    })

    it('should not play on hover in a carousel slide, which turns hover preview off', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" hoverPreview={false} />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      expect(card.getAttribute('data-state')).toBe('default')
    })

    it('should not play from a touch, which needs a tap', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'touch' }))
      expect(card.getAttribute('data-state')).toBe('default')
    })
  })

  describe('when the browser has no hover (a phone) or prefers reduced motion', () => {
    beforeEach(() => {
      vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query }))
    })
    afterEach(() => vi.unstubAllGlobals())

    it('should not play on hover', async () => {
      const { container } = render(<VideoCard item={item} labels={labels} as="div" />)
      const card = container.querySelector('[data-state]')!
      await act(async () => fireEvent.pointerEnter(card, { pointerType: 'mouse' }))
      expect(card.getAttribute('data-state')).toBe('default')
    })
  })
})
