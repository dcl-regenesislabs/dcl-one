// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { describe, it, expect, vi, beforeEach } from 'vitest'
import type { ReactNode } from 'react'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { TranslationProvider } from '@/data/lib/creators/intl'
import { FeatureFlag } from '@/data/lib/creators/featureFlags'
import { setFeatureFlags } from '@/data/lib/creators/test/featureFlags'
import { EditorPreviewLaunch } from './EditorPreviewLaunch'

const state = vi.hoisted(() => ({ track: vi.fn(), previewCollection: vi.fn() }))
vi.mock('@/data/lib/creators/analytics', () => ({ track: state.track }))
vi.mock('@/data/lib/creators/explorer', () => ({ previewCollection: state.previewCollection }))
vi.mock('@/data/lib/creators/featureFlags', async () => {
  const actual = await vi.importActual<typeof import('@/data/lib/creators/featureFlags')>('@/data/lib/creators/featureFlags')
  const mock = await import('@/data/lib/creators/test/featureFlags')
  return { ...actual, getIsFeatureEnabled: mock.getIsFeatureEnabled }
})

function renderLaunch(props: Partial<Parameters<typeof EditorPreviewLaunch>[0]> = {}) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={queryClient}>
      <TranslationProvider>{children}</TranslationProvider>
    </QueryClientProvider>
  )
  return {
    queryClient,
    ...render(<EditorPreviewLaunch collectionId="c1" itemCount={3} reviewing={false} {...props} />, { wrapper })
  }
}

async function flagRead(queryClient: QueryClient) {
  await waitFor(() => expect(queryClient.isFetching()).toBe(0))
}

beforeEach(() => {
  state.track.mockReset()
  state.previewCollection.mockReset().mockResolvedValue(true)
})

describe('EditorPreviewLaunch', () => {
  it('opens the collection in the desktop client for a curator and tracks it as a review launch', async () => {
    const { queryClient } = renderLaunch({ reviewing: true })
    await flagRead(queryClient)
    fireEvent.click(screen.getByTestId('editor-preview'))
    expect(state.previewCollection).toHaveBeenCalledWith('c1', 'desktop')
    await waitFor(() =>
      expect(state.track).toHaveBeenCalledWith('bd_review_preview_in_world_opened', {
        collection_id: 'c1',
        item_count: 3,
        launched: true,
        target: 'desktop'
      })
    )
  })

  it('tracks a creator launch from the editor', async () => {
    state.previewCollection.mockResolvedValue(false)
    const { queryClient } = renderLaunch()
    await flagRead(queryClient)
    fireEvent.click(screen.getByTestId('editor-preview'))
    await waitFor(() =>
      expect(state.track).toHaveBeenCalledWith('bd_preview_in_world_opened', {
        collection_id: 'c1',
        item_count: 3,
        launched: false,
        target: 'desktop',
        trigger: 'editor'
      })
    )
  })

  it('opens the web Explorer with the flag on, without waiting on a client', async () => {
    setFeatureFlags(FeatureFlag.PREVIEW_IN_WORLD_WEB)
    const { queryClient } = renderLaunch()
    await flagRead(queryClient)
    fireEvent.click(screen.getByTestId('editor-preview'))
    expect(state.previewCollection).toHaveBeenCalledWith('c1', 'web')
    expect(screen.getByTestId('editor-preview')).not.toHaveAttribute('aria-busy')
    await waitFor(() =>
      expect(state.track).toHaveBeenCalledWith('bd_preview_in_world_opened', {
        collection_id: 'c1',
        item_count: 3,
        launched: true,
        target: 'web',
        trigger: 'editor'
      })
    )
  })

  it('shows it is busy while a desktop launch settles', async () => {
    let settle!: (launched: boolean) => void
    state.previewCollection.mockReturnValue(new Promise<boolean>(resolve => (settle = resolve)))
    const { queryClient } = renderLaunch()
    await flagRead(queryClient)
    fireEvent.click(screen.getByTestId('editor-preview'))
    expect(screen.getByTestId('editor-preview')).toHaveAttribute('aria-busy', 'true')
    settle(true)
    await waitFor(() => expect(screen.getByTestId('editor-preview')).not.toHaveAttribute('aria-busy'))
  })

  it('has nothing to preview in a collection without items', () => {
    renderLaunch({ reviewing: true, itemCount: 0 })
    expect(screen.getByTestId('editor-preview')).toBeDisabled()
  })
})
