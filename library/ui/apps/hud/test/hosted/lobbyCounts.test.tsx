import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { fetchConnected, fetchHighlighted, fetchLandingPlace, fetchRecents, placeOnline, type LobbyPlace } from '@explorer-core/features/lobby/lobbyApi'
import { LIVE_COUNT_REFRESH_MS, useLanding, usePlaces } from '../../features/lobby/useLobbyData'

vi.mock('@explorer-core/features/lobby/lobbyApi', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@explorer-core/features/lobby/lobbyApi')>()),
  fetchLandingPlace: vi.fn(),
  fetchConnected: vi.fn(),
  fetchRecents: vi.fn(),
  fetchHighlighted: vi.fn()
}))

const place = (over: Partial<LobbyPlace> = {}): LobbyPlace => ({ id: 'p1', title: 'Plaza', ...over }) as LobbyPlace
const wallets = (n: number): string[] => Array.from({ length: n }, (_, i) => `0x${i}`)

describe('placeOnline', () => {
  it('is the larger of the wallets in the room and the presence count', () => {
    // players can be present with an empty room roster: an empty room beside a count of three is three
    expect(placeOnline({ connected_addresses: [], user_count: 3 })).toBe(3)
    expect(placeOnline({ connected_addresses: wallets(3), user_count: 4 })).toBe(4)
    expect(placeOnline({ connected_addresses: wallets(5), user_count: 3 })).toBe(5)
    expect(placeOnline({ connected_addresses: wallets(2), user_count: 0 })).toBe(2)
  })

  it('falls back to what is known when one side is missing', () => {
    expect(placeOnline({ connected_addresses: null, user_count: 4 })).toBe(4)
    expect(placeOnline({ user_count: 4 })).toBe(4)
    expect(placeOnline({ connected_addresses: wallets(2) })).toBe(2)
    expect(placeOnline({})).toBe(0)
  })
})

describe('the lobby counts while it stays open', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    // no jitter: a refresh is due exactly LIVE_COUNT_REFRESH_MS after the last read
    vi.spyOn(Math, 'random').mockReturnValue(0)
    vi.mocked(fetchLandingPlace).mockResolvedValue(place())
    vi.mocked(fetchRecents).mockResolvedValue([])
    vi.mocked(fetchHighlighted).mockResolvedValue([])
  })
  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
    vi.clearAllMocks()
  })

  const home = { realm: null, parcel: '0,0', pinned: false }

  it('counts the landing place as the cards do, so an empty room roster does not hide the players the presence count has', async () => {
    vi.mocked(fetchConnected).mockResolvedValueOnce(place({ connected_addresses: [], user_count: 3 }))
    const { result } = renderHook(() => useLanding(home))
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
    expect(result.current.online).toBe(3)
  })

  it('reads the landing place again, so players who joined while the lobby was open are counted', async () => {
    vi.mocked(fetchConnected).mockResolvedValueOnce(place({ connected_addresses: wallets(1), user_count: 1 })).mockResolvedValue(place({ connected_addresses: wallets(40), user_count: 40 }))
    const { result } = renderHook(() => useLanding(home))
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
    expect(result.current.online).toBe(1)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(LIVE_COUNT_REFRESH_MS)
    })
    expect(result.current.online).toBe(40)
    expect(result.current.connected).toHaveLength(40)
  })

  it('keeps the last count when a refresh fails', async () => {
    vi.mocked(fetchConnected).mockResolvedValueOnce(place({ user_count: 7 })).mockRejectedValue(new Error('offline'))
    const { result } = renderHook(() => useLanding(home))
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
    await act(async () => {
      await vi.advanceTimersByTimeAsync(LIVE_COUNT_REFRESH_MS * 2)
    })
    expect(result.current.online).toBe(7)
  })

  it('does not read while the page is hidden, and reads at once when it shows again', async () => {
    vi.mocked(fetchConnected).mockResolvedValue(place({ user_count: 2 }))
    const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
    renderHook(() => useLanding(home))
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
    expect(fetchConnected).toHaveBeenCalledTimes(1)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(LIVE_COUNT_REFRESH_MS * 3)
    })
    expect(fetchConnected).toHaveBeenCalledTimes(1)
    visibility.mockReturnValue('visible')
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'))
      await vi.advanceTimersByTimeAsync(0)
    })
    expect(fetchConnected).toHaveBeenCalledTimes(2)
  })

  it('stops reading once the lobby is closed', async () => {
    vi.mocked(fetchConnected).mockResolvedValue(place({ user_count: 2 }))
    const { unmount } = renderHook(() => useLanding(home))
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
    unmount()
    await act(async () => {
      await vi.advanceTimersByTimeAsync(LIVE_COUNT_REFRESH_MS * 3)
    })
    expect(fetchConnected).toHaveBeenCalledTimes(1)
  })

  it('refreshes the recent and recommended cards, asking the service past the client cache', async () => {
    vi.mocked(fetchHighlighted).mockResolvedValueOnce([place({ id: 'a', user_count: 0 })]).mockResolvedValue([place({ id: 'a', user_count: 12 })])
    vi.mocked(fetchRecents).mockResolvedValueOnce([place({ id: 'b', user_count: 0 })]).mockResolvedValue([place({ id: 'b', user_count: 9 })])
    const { result } = renderHook(() => usePlaces())
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
    expect(result.current.recommended?.[0].user_count).toBe(0)
    expect(vi.mocked(fetchHighlighted).mock.calls[0]).toEqual([])
    await act(async () => {
      await vi.advanceTimersByTimeAsync(LIVE_COUNT_REFRESH_MS)
    })
    expect(result.current.recommended?.[0].user_count).toBe(12)
    expect(result.current.recent?.[0].user_count).toBe(9)
    expect(vi.mocked(fetchHighlighted).mock.calls[1]).toEqual([{ fresh: true }])
  })
})
