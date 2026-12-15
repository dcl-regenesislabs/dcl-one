// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { act, renderHook, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'

const getIsFeatureEnabled = vi.fn()
vi.mock('@/data/lib/creators/featureFlags', async importOriginal => ({
  ...(await importOriginal<typeof import('@/data/lib/creators/featureFlags')>()),
  getIsFeatureEnabled: () => getIsFeatureEnabled()
}))
const measureDownlinkMbps = vi.fn()
vi.mock('@web-core/connection-speed', () => ({ measureDownlinkMbps: () => measureDownlinkMbps() }))
const track = vi.fn()
vi.mock('@/data/lib/creators/analytics', () => ({ track: (...args: unknown[]) => track(...args) }))

// The failure is the page load's: each test loads the hook as a new module instance, a fresh page load, with the
// mocks above.
let hook: typeof import('./usePreviewRenderer')
let pageLoads = 0

function wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>
}

beforeEach(async () => {
  getIsFeatureEnabled.mockReset()
  measureDownlinkMbps.mockReset()
  track.mockReset()
  const fresh = `./usePreviewRenderer?page-load=${++pageLoads}`
  hook = (await import(/* @vite-ignore */ fresh)) as typeof import('./usePreviewRenderer')
})

describe('usePreviewRenderer', () => {
  it('draws with Bevy at once, reading neither the flag nor the link, and reports it once per page load', () => {
    const first = renderHook(() => hook.usePreviewRenderer(), { wrapper })
    const second = renderHook(() => hook.usePreviewRenderer(), { wrapper })

    expect(first.result.current).toBe('bevy')
    expect(second.result.current).toBe('bevy')
    expect(getIsFeatureEnabled).not.toHaveBeenCalled()
    expect(measureDownlinkMbps).not.toHaveBeenCalled()
    expect(track).toHaveBeenCalledTimes(1)
    expect(track).toHaveBeenCalledWith('bd_preview_renderer_picked', {
      renderer: 'bevy',
      reason: 'bevy-default',
      measured_mbps: null
    })
  })

  it('after Bevy failed, waits for the flag and the probe, then falls back to Unity over a good link and reports it', async () => {
    getIsFeatureEnabled.mockResolvedValue(true)
    measureDownlinkMbps.mockResolvedValue(48.26)
    const { result } = renderHook(() => hook.usePreviewRenderer(), { wrapper })
    expect(result.current).toBe('bevy')

    act(() => hook.reportBevyFailed())
    expect(result.current).toBeUndefined()
    await waitFor(() => expect(result.current).toBe('unity'))
    expect(track).toHaveBeenLastCalledWith('bd_preview_renderer_picked', {
      renderer: 'unity',
      reason: 'connection-ok',
      measured_mbps: 48.3
    })
    expect(track).toHaveBeenCalledTimes(2)
  })

  it('after Bevy failed with the flag off, has no renderer left and does not probe the link', async () => {
    getIsFeatureEnabled.mockResolvedValue(false)
    const { result } = renderHook(() => hook.usePreviewRenderer(), { wrapper })

    act(() => hook.reportBevyFailed())
    await waitFor(() => expect(result.current).toBe('none'))
    expect(measureDownlinkMbps).not.toHaveBeenCalled()
    expect(track).toHaveBeenLastCalledWith(
      'bd_preview_renderer_picked',
      expect.objectContaining({ renderer: 'none', reason: 'flag-off' })
    )
  })

  it('after Bevy failed, counts a flag that cannot be read as off: no renderer, not a spinner', async () => {
    getIsFeatureEnabled.mockRejectedValue(new Error('flag service down'))
    const { result } = renderHook(() => hook.usePreviewRenderer(), { wrapper })

    act(() => hook.reportBevyFailed())
    await waitFor(() => expect(result.current).toBe('none'))
    expect(measureDownlinkMbps).not.toHaveBeenCalled()
    expect(track).toHaveBeenLastCalledWith(
      'bd_preview_renderer_picked',
      expect.objectContaining({ renderer: 'none', reason: 'flag-off' })
    )
  })

  it("after Bevy failed, does not spend a data-saver user's data on a probe", async () => {
    getIsFeatureEnabled.mockResolvedValue(true)
    Object.defineProperty(navigator, 'connection', { value: { saveData: true }, configurable: true })
    try {
      const { result } = renderHook(() => hook.usePreviewRenderer(), { wrapper })
      act(() => hook.reportBevyFailed())
      await waitFor(() => expect(result.current).toBe('none'))
      expect(measureDownlinkMbps).not.toHaveBeenCalled()
    } finally {
      Object.defineProperty(navigator, 'connection', { value: undefined, configurable: true })
    }
  })

  it('moves every preview on the page to the next renderer, decided once, however many report the failure', async () => {
    getIsFeatureEnabled.mockResolvedValue(true)
    measureDownlinkMbps.mockResolvedValue(3)
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const shared = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    )
    const editor = renderHook(() => hook.usePreviewRenderer(), { wrapper: shared })
    const processor = renderHook(() => hook.usePreviewRenderer(), { wrapper: shared })

    act(() => {
      hook.reportBevyFailed()
      hook.reportBevyFailed()
    })
    await waitFor(() => expect(editor.result.current).toBe('none'))
    expect(processor.result.current).toBe('none')
    expect(getIsFeatureEnabled).toHaveBeenCalledTimes(1)
    expect(track).toHaveBeenLastCalledWith(
      'bd_preview_renderer_picked',
      expect.objectContaining({ renderer: 'none', reason: 'slow-connection' })
    )
  })

  it('still mounts the preview when reporting the decision throws', async () => {
    getIsFeatureEnabled.mockResolvedValue(true)
    measureDownlinkMbps.mockResolvedValue(50)
    track.mockImplementation(() => {
      throw new Error('segment down')
    })
    const { result } = renderHook(() => hook.usePreviewRenderer(), { wrapper })
    expect(result.current).toBe('bevy')
    act(() => hook.reportBevyFailed())
    await waitFor(() => expect(result.current).toBe('unity'))
  })
})
