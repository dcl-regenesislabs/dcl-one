import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { BadgeModel, badgePose, IDLE_LOOP_S } from '../features/profile/BadgeModel'
import { ProfilePassport } from '../features/profile/ProfilePassport'
import type { Profile } from '@explorer-core/engine/protocol'

const textures = { baseColor: 'https://x/basecolor.png', normal: 'https://x/normal.png', hrm: 'https://x/hrm.png' }

afterEach(() => vi.unstubAllGlobals())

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

  it('waits with a spinner, not the picture, and falls back to the picture when a texture fails', async () => {
    const pending: Array<{ onerror: (() => void) | null }> = []
    vi.stubGlobal('WebGL2RenderingContext', class {})
    vi.stubGlobal(
      'Image',
      class {
        onload: (() => void) | null = null
        onerror: (() => void) | null = null
        crossOrigin = ''
        set src(_url: string) {
          pending.push(this)
        }
      }
    )
    render(
      <BadgeModel textures={textures} still={false} alt="Citizen">
        <img src="https://x/citizen.png" alt="Citizen" />
      </BadgeModel>
    )
    expect(screen.getByRole('status')).toBeInTheDocument()
    expect(screen.queryByRole('img', { name: 'Citizen' })).toBeNull()
    expect(pending).toHaveLength(3)
    await act(async () => pending[1].onerror?.())
    expect(screen.queryByRole('status')).toBeNull()
    expect(screen.getByRole('img', { name: 'Citizen' })).toHaveAttribute('src', 'https://x/citizen.png')
  })
})
