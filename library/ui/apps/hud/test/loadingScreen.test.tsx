import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, fireEvent, render, screen, within } from '@testing-library/react'
import { SceneLoadingOverlay } from '../features/session/SceneLoadingOverlay'
import { TIP_ROTATE_MS } from '../features/session/loadingTips'
import { countLaunch } from '@explorer-core/lib/launchCount'

const loading = (over: Partial<{ realmConnected: boolean; pendingAssets: number | null }> = {}) => ({
  visible: true,
  realmConnected: true,
  title: '',
  pendingAssets: null,
  ...over
})

afterEach(() => {
  vi.useRealTimers()
})

const heading = (): string | null => screen.getByRole('heading').textContent
const tipNames = () => within(screen.getByRole('group', { name: 'Choose a tip' })).getAllByRole('button').map((dot) => dot.getAttribute('aria-label'))

describe('loading screen', () => {
  beforeEach(() => {
    localStorage.clear()
    countLaunch()
  })

  it('shows new players the new-player tips, with art and an action pill', () => {
    render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    expect(heading()).toBe('Say Hi!')
    expect(screen.getByRole('img', { name: 'Say Hi!' })).toBeInTheDocument()
    expect(screen.getByText('Enter')).toBeInTheDocument()
    expect(tipNames()).toEqual(['Say Hi!', 'Live Now', 'Add Friends', 'Make a Move'])
  })

  it('shows returning players their tips, skipping ones we have no feature for', () => {
    localStorage.setItem('launchCount', '2')
    countLaunch()
    render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    expect(tipNames()).toEqual(['Hang Out', 'Your People', 'Earn Badges', 'Live Now'])
  })

  it('shows the tips the flag lists for the audience, in its order and any case', () => {
    const tips = { newUsers: ['MAKE_MOVE', 'say_hi'], returningUsers: ['earn_badges'] }
    render(<SceneLoadingOverlay scene={loading()} progress={0} tips={tips} />)
    expect(tipNames()).toEqual(['Make a Move', 'Say Hi!'])
  })

  it('leaves out the keys it has no tip for, and keeps a key listed twice', () => {
    const tips = { newUsers: ['take_shot', 'constructor', 'live_now', 'unknown', 'live_now'], returningUsers: [] }
    render(<SceneLoadingOverlay scene={loading()} progress={0} tips={tips} />)
    expect(tipNames()).toEqual(['Live Now', 'Live Now'])
  })

  it('requests the yellow pagination tone for loading tips', () => {
    render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    expect(screen.getByRole('group', { name: 'Choose a tip' })).toHaveAttribute('data-tone', 'yellow')
  })

  it('shows a single tip without a tip selector', () => {
    render(<SceneLoadingOverlay scene={loading()} progress={0} tips={{ newUsers: ['say_hi'], returningUsers: [] }} />)
    expect(heading()).toBe('Say Hi!')
    expect(screen.queryByRole('group', { name: 'Choose a tip' })).toBeNull()
  })

  it('shows the built-in tips when the flag lists none this client has for the audience', () => {
    const tips = { newUsers: ['take_shot'], returningUsers: ['hang_out'] }
    render(<SceneLoadingOverlay scene={loading()} progress={0} tips={tips} />)
    expect(tipNames()).toEqual(['Say Hi!', 'Live Now', 'Add Friends', 'Make a Move'])
  })

  it('keeps the tips a loading screen opened with when the flag answers later', () => {
    const { rerender } = render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    rerender(<SceneLoadingOverlay scene={loading()} progress={0} tips={{ newUsers: ['earn_badges'], returningUsers: [] }} />)
    expect(tipNames()).toHaveLength(4)
  })

  it('starts after the tip the last loading screen ended on', () => {
    localStorage.setItem('loadingLastTip', '1')
    render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    expect(heading()).toBe('Add Friends')
  })

  it('rotates every 10s; the arrows restart the clock and the dots do not', () => {
    vi.useFakeTimers()
    render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    const wait = (ms: number): void => {
      act(() => vi.advanceTimersByTime(ms))
      act(() => vi.advanceTimersByTime(300))
    }
    wait(TIP_ROTATE_MS)
    expect(heading()).toBe('Live Now')
    act(() => vi.advanceTimersByTime(5000))
    fireEvent.click(screen.getByRole('button', { name: 'Next tip' }))
    wait(0)
    expect(heading()).toBe('Add Friends')
    wait(TIP_ROTATE_MS - 1000)
    expect(heading()).toBe('Add Friends')
    wait(1000)
    expect(heading()).toBe('Make a Move')
    act(() => vi.advanceTimersByTime(5000))
    const dots = within(screen.getByRole('group', { name: 'Choose a tip' }))
    fireEvent.click(dots.getByRole('button', { name: 'Say Hi!' }))
    expect(dots.getByRole('button', { name: 'Say Hi!' })).toHaveAttribute('aria-current', 'true')
    wait(0)
    expect(heading()).toBe('Say Hi!')
    wait(TIP_ROTATE_MS - 5600)
    expect(heading()).toBe('Live Now')
  })

  it('shows the session progress, and RECONNECTING when the realm drops', () => {
    const { rerender } = render(<SceneLoadingOverlay scene={loading({ pendingAssets: 6 })} progress={52} />)
    expect(screen.getByText('LOADING 52%')).toBeInTheDocument()
    rerender(<SceneLoadingOverlay scene={loading({ realmConnected: false })} progress={52} />)
    expect(screen.getByText('RECONNECTING…')).toBeInTheDocument()
  })

  it('the progress fill starts 67px wide, like the reference bar', () => {
    render(<SceneLoadingOverlay scene={loading()} progress={0} />)
    expect(document.querySelector('[class*="fill"]')).toHaveStyle({ width: 'calc(0% + 67px)' })
  })
})
