import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { Avatar } from '../design/Avatar'

// PRIMITIVE: Avatar — a face that fails falls back to the initial and is probed again for about 8
// minutes: a fresh profile's snapshot URL is published before the server has drawn the picture. The
// failure is shared by URL, so every Avatar showing it comes back together.
// (The failure store is module state: each test uses its own URLs.)
class FakeImage {
  static probes: FakeImage[] = []
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  set src(_: string) {
    FakeImage.probes.push(this)
  }
}

describe('Avatar', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    FakeImage.probes = []
    vi.stubGlobal('Image', FakeImage)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  const imgs = (): HTMLElement[] => screen.queryAllByRole('img')
  const nextProbe = (): FakeImage => {
    act(() => vi.advanceTimersByTime(60_000))
    const probe = FakeImage.probes.shift()
    expect(probe).toBeDefined()
    return probe!
  }

  it('brings a failed picture back everywhere it is shown once a probe loads it', () => {
    render(
      <>
        <Avatar src="https://faces/a.png" name="robtfm" />
        <Avatar src="https://faces/a.png" name="robtfm" />
      </>
    )
    fireEvent.error(imgs()[0])
    expect(imgs()).toHaveLength(0)
    expect(screen.getAllByText('R')).toHaveLength(2)

    act(() => nextProbe().onerror?.())
    expect(imgs()).toHaveLength(0)

    act(() => nextProbe().onload?.())
    expect(imgs()).toHaveLength(2)
  })

  it('probes after 10, 20 and 40 seconds, then every minute, ten times', () => {
    render(<Avatar src="https://faces/l.png" name="robtfm" />)
    fireEvent.error(imgs()[0])
    for (const wait of [10_000, 20_000, 40_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000]) {
      act(() => vi.advanceTimersByTime(wait - 1))
      expect(FakeImage.probes).toHaveLength(0)
      act(() => vi.advanceTimersByTime(1))
      expect(FakeImage.probes).toHaveLength(1)
      act(() => FakeImage.probes.shift()!.onerror?.())
    }
    act(() => vi.advanceTimersByTime(600_000))
    expect(FakeImage.probes).toHaveLength(0)
    expect(screen.getByText('R')).toBeInTheDocument()
  })

  it('gives up after its retries, keeping the initial, and the next Avatar to mount tries again', () => {
    render(<Avatar src="https://faces/b.png" name="robtfm" />)
    fireEvent.error(imgs()[0])
    for (let attempt = 0; attempt < 10; attempt++) act(() => nextProbe().onerror?.())
    act(() => vi.advanceTimersByTime(600_000))
    expect(FakeImage.probes).toHaveLength(0)
    expect(imgs()).toHaveLength(0)

    render(<Avatar src="https://faces/b.png" name="robtfm" />)
    expect(imgs()).toHaveLength(1)
  })

  it('probes once when a picture fails again after an <img> loaded it', () => {
    render(
      <>
        <Avatar src="https://faces/e.png" name="robtfm" />
        <Avatar src="https://faces/e.png" name="robtfm" />
      </>
    )
    // the second <img> finishes loading before the failure has taken both down
    const [first, second] = imgs()
    act(() => {
      fireEvent.error(first)
      fireEvent.load(second)
    })
    fireEvent.error(imgs()[0])
    act(() => vi.advanceTimersByTime(60_000))
    expect(FakeImage.probes).toHaveLength(1)
  })

  describe('when the last Avatar showing a failed picture unmounts', () => {
    it('should leave no retry timer that builds a probe after teardown', () => {
      const { unmount } = render(<Avatar src="https://faces/f.png" name="robtfm" />)
      fireEvent.error(imgs()[0])
      unmount()
      // the test environment is gone: a probe built now would throw, as after a test file's teardown
      vi.stubGlobal('Image', undefined)
      expect(vi.getTimerCount()).toBe(0)
      expect(() => vi.advanceTimersByTime(600_000)).not.toThrow()
      expect(FakeImage.probes).toHaveLength(0)
    })

    it('should keep probing while another Avatar still shows it', () => {
      const { unmount } = render(<Avatar src="https://faces/g.png" name="robtfm" />)
      render(<Avatar src="https://faces/g.png" name="robtfm" />)
      fireEvent.error(imgs()[0])
      unmount()
      act(() => nextProbe().onload?.())
      expect(imgs()).toHaveLength(1)
    })

    it('should try the picture again straight away when it is shown again, and retry it afresh if it fails', () => {
      const { unmount } = render(<Avatar src="https://faces/h.png" name="robtfm" />)
      fireEvent.error(imgs()[0])
      for (let attempt = 0; attempt < 3; attempt++) act(() => nextProbe().onerror?.())
      unmount()
      act(() => vi.advanceTimersByTime(600_000))
      expect(FakeImage.probes).toHaveLength(0)

      render(<Avatar src="https://faces/h.png" name="robtfm" />)
      expect(imgs()).toHaveLength(1)
      fireEvent.error(imgs()[0])
      // the first retry of a fresh failure, not the fourth of the old one
      act(() => vi.advanceTimersByTime(10_000))
      expect(FakeImage.probes).toHaveLength(1)
    })

    it('should schedule nothing when a probe in flight fails after the unmount', () => {
      const { unmount } = render(<Avatar src="https://faces/i.png" name="robtfm" />)
      fireEvent.error(imgs()[0])
      const probe = nextProbe()
      unmount()
      probe.onerror?.()
      expect(vi.getTimerCount()).toBe(0)

      render(<Avatar src="https://faces/i.png" name="robtfm" />)
      expect(imgs()).toHaveLength(1)
      expect(vi.getTimerCount()).toBe(0)
    })
  })

  describe('when another Avatar mounts with a failed picture', () => {
    it('should keep one retry timer while a retry waits', () => {
      render(<Avatar src="https://faces/j.png" name="robtfm" />)
      fireEvent.error(imgs()[0])
      render(<Avatar src="https://faces/j.png" name="robtfm" />)
      expect(vi.getTimerCount()).toBe(1)
    })

    it('should keep one retry timer when the probe loading meanwhile fails', () => {
      render(<Avatar src="https://faces/k.png" name="robtfm" />)
      fireEvent.error(imgs()[0])
      const probe = nextProbe()
      render(<Avatar src="https://faces/k.png" name="robtfm" />)
      expect(vi.getTimerCount()).toBe(0)
      act(() => probe.onerror?.())
      expect(vi.getTimerCount()).toBe(1)
    })
  })

  it('shows a different picture straight away', () => {
    const { rerender } = render(<Avatar src="https://faces/c.png" name="robtfm" />)
    fireEvent.error(imgs()[0])
    expect(imgs()).toHaveLength(0)
    rerender(<Avatar src="https://faces/d.png" name="robtfm" />)
    expect(imgs()[0].getAttribute('src')).toBe('https://faces/d.png')
  })
})
