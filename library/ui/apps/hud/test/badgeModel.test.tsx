import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { badgePose, IDLE_LOOP_S } from '../features/profile/BadgeModel'
import { ProfilePassport } from '../features/profile/ProfilePassport'
import type { Profile } from '@explorer-core/engine/protocol'
import { expectConsoleOutput } from '@explorer-core/test/console'

const textures = { baseColor: 'https://x/basecolor.png', normal: 'https://x/normal.png', hrm: 'https://x/hrm.png' }

type FakeImage = { onload: (() => void) | null; onerror: (() => void) | null }
let images: FakeImage[] = []

// A WebGL2 context whose calls do nothing, recording each draw with the canvas's state at the time.
type FakeGl = { draws: Array<{ hidden: boolean; width: number }> }
function fakeGl(): FakeGl {
  const draws: FakeGl['draws'] = []
  let canvas: HTMLCanvasElement | undefined
  const gl = new Proxy(
    { draws },
    {
      get(target, key) {
        if (key === 'draws') return target.draws
        if (key === 'bind') return (c: HTMLCanvasElement) => (canvas = c)
        if (key === 'getShaderParameter' || key === 'getProgramParameter') return () => true
        if (key === 'getExtension') return () => null
        if (key === 'drawArrays') return () => draws.push({ hidden: canvas?.hasAttribute('hidden') ?? true, width: canvas?.width ?? 0 })
        if (typeof key === 'string' && /^[A-Z0-9_]+$/.test(key)) return 0
        return () => ({})
      }
    }
  )
  return gl as FakeGl
}

// BadgeModel asks once per module whether WebGL2 works, so each test loads a fresh copy.
async function freshModel(gl: FakeGl | null): Promise<typeof import('../features/profile/BadgeModel')> {
  vi.resetModules()
  images = []
  vi.stubGlobal('WebGL2RenderingContext', class {})
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockImplementation(function (this: HTMLCanvasElement) {
    ;(gl as unknown as { bind: (c: HTMLCanvasElement) => void } | null)?.bind(this)
    return gl as unknown as RenderingContext
  } as HTMLCanvasElement['getContext'])
  vi.stubGlobal(
    'Image',
    class {
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      crossOrigin = ''
      set src(_url: string) {
        images.push(this)
      }
    }
  )
  return await import('../features/profile/BadgeModel')
}

afterEach(() => {
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe('badge model', () => {
  it("follows the idle loop: rests turned -10°, peaks 0.5 up at 2 s, faces front at 2.5 s, and repeats", () => {
    expect(badgePose(0)).toEqual({ rise: 0, turnDeg: -10 })
    expect(badgePose(2).rise).toBeCloseTo(0.5)
    expect(badgePose(2.5).turnDeg).toBeCloseTo(0)
    expect(badgePose(1).rise).toBeCloseTo(0.25)
    expect(badgePose(IDLE_LOOP_S + 2).rise).toBeCloseTo(0.5)
    expect(badgePose(IDLE_LOOP_S).turnDeg).toBeCloseTo(-10)
  })

  it('shows the flat picture where the page cannot draw the model', async () => {
    const profile: Profile = {
      address: '0xabc0000000000000000000000000000000000001',
      name: 'tester',
      hasClaimedName: false,
      isGuest: false,
      badges: [
        {
          id: 'citizen',
          name: 'Citizen',
          image: 'https://x/citizen.png',
          unlockedAt: Date.UTC(2026, 9, 4),
          textures3d: { baseColor: 'https://x/basecolor.png', normal: 'https://x/normal.png', hrm: 'https://x/hrm.png' }
        }
      ]
    }
    const { container } = render(<ProfilePassport profile={profile} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    const hero = container.querySelector('[data-badge-model]')
    expect(hero).toHaveAttribute('hidden')
    expect(hero?.parentElement?.querySelector('img')).toHaveAttribute('src', 'https://x/citizen.png')
  })

  it('shows the picture at once, fetching nothing, where no WebGL2 context can be made', async () => {
    const { BadgeModel } = await freshModel(null)
    render(
      <BadgeModel textures={textures} still={false} alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    expect(screen.queryByRole('status')).toBeNull()
    expect(screen.getByRole('img', { name: 'Citizen' })).toHaveAttribute('src', 'https://x/citizen.png')
    expect(images).toHaveLength(0)
  })

  it('waits with a spinner, not the picture, and falls back to the picture when a texture fails', async () => {
    expectConsoleOutput('warn', [['[badge model] showing the picture instead', expect.any(Error)]])
    const { BadgeModel } = await freshModel(fakeGl())
    render(
      <BadgeModel textures={textures} still={false} alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    expect(screen.getByRole('status')).toBeInTheDocument()
    expect(screen.queryByRole('img', { name: 'Citizen' })).toBeNull()
    expect(images).toHaveLength(3)
    await act(async () => images[1].onerror?.())
    expect(screen.queryByRole('status')).toBeNull()
    expect(screen.getByRole('img', { name: 'Citizen' })).toHaveAttribute('src', 'https://x/citizen.png')
  })

  it('draws a still badge first once its canvas is shown, sized from its drawn box', async () => {
    const gl = fakeGl()
    const { BadgeModel } = await freshModel(gl)
    vi.spyOn(HTMLCanvasElement.prototype, 'getBoundingClientRect').mockReturnValue(DOMRect.fromRect({ width: 400, height: 400 }))
    const { container } = render(
      <BadgeModel textures={textures} still alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    await act(async () => images.forEach((img) => img.onload?.()))
    const canvas = container.querySelector('canvas')!
    expect(screen.queryByRole('status')).toBeNull()
    expect(gl.draws).toEqual([{ hidden: false, width: 400 * Math.min(window.devicePixelRatio || 1, 2) }])
    expect(canvas).not.toHaveAttribute('hidden')
    expect(screen.queryByRole('img', { name: 'Citizen' })).toBe(canvas)
  })

  it('draws a still badge again at its new size once the HUD scale is applied', async () => {
    const gl = fakeGl()
    const { BadgeModel } = await freshModel(gl)
    const { notifyHudScaleSubscribers } = await import('@explorer-core/lib/hudScale')
    const box = vi.spyOn(HTMLCanvasElement.prototype, 'getBoundingClientRect').mockReturnValue(DOMRect.fromRect({ width: 267, height: 267 }))
    render(
      <BadgeModel textures={textures} still alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    await act(async () => images.forEach((img) => img.onload?.()))
    box.mockReturnValue(DOMRect.fromRect({ width: 400, height: 400 }))
    notifyHudScaleSubscribers()
    expect(gl.draws.at(-1)).toEqual({ hidden: false, width: 400 * Math.min(window.devicePixelRatio || 1, 2) })
  })

  it('shows the picture when the browser takes the context back', async () => {
    const { BadgeModel } = await freshModel(fakeGl())
    const { container } = render(
      <BadgeModel textures={textures} still alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    await act(async () => images.forEach((img) => img.onload?.()))
    await act(async () => container.querySelector('canvas')!.dispatchEvent(new Event('webglcontextlost')))
    expect(screen.getByRole('img', { name: 'Citizen' })).toHaveAttribute('src', 'https://x/citizen.png')
  })

  it("holds the spinner for a tiered badge whose tiers are still on their way, fetching nothing", async () => {
    await freshModel(fakeGl())
    const { ProfilePassport: Passport } = await import('../features/profile/ProfilePassport')
    const profile: Profile = {
      address: '0xabc0000000000000000000000000000000000001',
      name: 'tester',
      hasClaimedName: false,
      isGuest: false,
      badges: [{ id: 'traveler', name: 'Traveler', image: 'https://x/traveler.png', unlockedAt: Date.UTC(2026, 9, 4), tiersPending: true }]
    }
    const { container } = render(<Passport profile={profile} onClose={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: 'BADGES' }))
    const hero = container.querySelector('[data-badge-model]')
    expect(hero?.parentElement?.querySelector('[role="status"]')).not.toBeNull()
    expect(hero?.parentElement?.querySelector('img')).toBeNull()
    expect(images).toHaveLength(0)
  })

  it('stops floating when reduced motion is turned on with the badge open', async () => {
    const media = { matches: false, listeners: new Set<() => void>() }
    vi.stubGlobal('matchMedia', () => ({
      get matches() { return media.matches },
      addEventListener: (_: string, l: () => void) => media.listeners.add(l),
      removeEventListener: (_: string, l: () => void) => media.listeners.delete(l)
    }))
    const { BadgeModel } = await freshModel(fakeGl())
    const raf = vi.spyOn(window, 'requestAnimationFrame').mockReturnValue(7)
    const cancel = vi.spyOn(window, 'cancelAnimationFrame')
    render(
      <BadgeModel textures={textures} still={false} alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    await act(async () => images.forEach((img) => img.onload?.()))
    expect(raf).toHaveBeenCalledTimes(1)
    media.matches = true
    act(() => media.listeners.forEach((l) => l()))
    expect(cancel).toHaveBeenCalledWith(7)
    expect(raf).toHaveBeenCalledTimes(1)
  })
})
