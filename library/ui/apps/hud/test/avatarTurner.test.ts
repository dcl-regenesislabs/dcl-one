// The page's turn of a preview avatar (the Backpack's, the Shop's and the lobby's): a drag in screen pixels sets
// a speed, the avatar coasts after the drag and stops, and stopping the turner ends it at once.
import { describe, it, expect, vi, afterEach } from 'vitest'
import { waitFor } from '@testing-library/react'
import { createAvatarTurner } from '../features/engine/avatarTurner'

const frame = (): Promise<void> => new Promise((r) => setTimeout(r, 40))
/** The drag window: a drag keeps its speed this long after its last move, then the avatar coasts. */
const DRAG_WINDOW_MS = 100

/** A turner on fake time: each frame 16ms, every turn it hands on kept with the time it came. */
function onFakeTime() {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame', 'performance'] })
  const turns: Array<{ at: number; degrees: number }> = []
  const start = performance.now()
  const turner = createAvatarTurner((degrees) => turns.push({ at: performance.now() - start, degrees }))
  const run = (ms: number): void => {
    for (let t = 0; t < ms; t += 16) vi.advanceTimersByTime(16)
  }
  return { turner, turns, run }
}
const sum = (calls: unknown[][]): number => calls.reduce((total, [d]) => total + (d as number), 0)
async function settled(rotate: ReturnType<typeof vi.fn>): Promise<void> {
  let seen = -1
  while (seen !== rotate.mock.calls.length) {
    seen = rotate.mock.calls.length
    await frame()
    await frame()
  }
}

describe('createAvatarTurner', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  describe('when the avatar is dragged and let go', () => {
    it('should turn it the way the pointer goes, coast, stop, and count what it turned', async () => {
      const rotate = vi.fn()
      const turner = createAvatarTurner(rotate)
      turner.drag(200)
      await waitFor(() => expect(rotate).toHaveBeenCalled())
      await settled(rotate)
      expect(rotate.mock.calls.length).toBeGreaterThan(1)
      expect(rotate.mock.calls.every(([d]) => (d as number) < 0)).toBe(true)
      expect(turner.turned()).toBeCloseTo(sum(rotate.mock.calls))
    })
  })

  describe('when the screen has more pixels than CSS ones', () => {
    it('should count the drag in screen pixels, turning further', async () => {
      const turnBy = async (dpr: number): Promise<number> => {
        vi.stubGlobal('devicePixelRatio', dpr)
        const rotate = vi.fn()
        const turner = createAvatarTurner(rotate)
        turner.drag(100)
        await waitFor(() => expect(rotate).toHaveBeenCalled())
        await settled(rotate)
        return Math.abs(turner.turned())
      }
      expect(await turnBy(2)).toBeGreaterThan(await turnBy(1))
    })
  })

  describe('when the drag window has passed', () => {
    afterEach(() => {
      vi.useRealTimers()
    })

    it('should keep turning the avatar, a little less each frame, until it stops', () => {
      const { turner, turns, run } = onFakeTime()
      turner.drag(200)
      run(1000)
      const coasting = turns.filter((t) => t.at > DRAG_WINDOW_MS + 16).map((t) => Math.abs(t.degrees))
      expect(coasting.length).toBeGreaterThan(3)
      coasting.slice(1).forEach((d, i) => expect(d).toBeLessThan(coasting[i]!))
      // and then no more
      const stoppedAt = turns.length
      run(200)
      expect(turns).toHaveLength(stoppedAt)
    })

    describe('and the turner is stopped while the avatar coasts', () => {
      it('should turn it no further', () => {
        const { turner, turns, run } = onFakeTime()
        turner.drag(200)
        run(DRAG_WINDOW_MS + 48)
        // coasting: the last frames turned it less than the one before
        const last = turns.slice(-2).map((t) => Math.abs(t.degrees))
        expect(last[1]).toBeLessThan(last[0]!)
        turner.stop()
        const stopped = turns.length
        run(300)
        expect(turns).toHaveLength(stopped)
      })
    })
  })
})
