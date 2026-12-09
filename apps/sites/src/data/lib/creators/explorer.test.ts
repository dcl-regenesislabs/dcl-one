// @vitest-environment jsdom
import './test/setup'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { config } from './config'
import {
  buildCollectionPreviewDeepLink,
  buildCollectionPreviewUrl,
  launchCollectionPreview,
  previewCollection,
  previewCollectionFromDetail
} from './explorer'
import { track } from './analytics'
import { openExternal, openProtocolLink } from './navigation'

vi.mock('./navigation', () => ({ openExternal: vi.fn(), openProtocolLink: vi.fn() }))
vi.mock('./analytics', () => ({ track: vi.fn() }))

describe('buildCollectionPreviewDeepLink', () => {
  it('deep-links the desktop client to the collection self-preview in the preview world with the backpack open', () => {
    const url = new URL(buildCollectionPreviewDeepLink('col-1'))
    expect(url.protocol).toBe('decentraland:')
    expect(url.searchParams.get('self-preview-builder-collections')).toBe('col-1')
    expect(url.searchParams.get('realm')).toBe('wemotes.dcl.eth')
    expect(url.searchParams.get('force-open-backpack')).toBe('true')
    expect(url.searchParams.has('position')).toBe(false)
  })

  it('targets the development environment', () => {
    const url = new URL(buildCollectionPreviewDeepLink('col-1'))
    expect(url.searchParams.get('dclenv')).toBe('zone')
  })
})

describe('buildCollectionPreviewUrl', () => {
  it('opens /play on the collection self-preview in the preview world with the backpack open', () => {
    const url = new URL(buildCollectionPreviewUrl('col-1'), window.location.origin)
    expect(url.pathname).toMatch(/\/play\/$/)
    expect(url.searchParams.get('selfPreviewBuilderCollections')).toBe('col-1')
    expect(url.searchParams.get('realm')).toBe('wemotes.dcl.eth')
    expect(url.searchParams.get('forceOpenBackpack')).toBe('true')
  })
})

describe('previewCollection on the web', () => {
  beforeEach(() => {
    vi.mocked(openProtocolLink).mockReset()
    vi.mocked(openExternal).mockReset()
  })

  it('opens /play in a new tab within the click, and never the deep link', async () => {
    const done = previewCollection('col-1', 'web')
    expect(openExternal).toHaveBeenCalledTimes(1)
    expect(openExternal).toHaveBeenCalledWith(buildCollectionPreviewUrl('col-1'))
    await expect(done).resolves.toBe(true)
    expect(openProtocolLink).not.toHaveBeenCalled()
  })
})

describe('launchCollectionPreview', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.mocked(openProtocolLink).mockReset()
    vi.mocked(openExternal).mockReset()
  })
  afterEach(() => vi.useRealTimers())

  it('reports success when the tab loses focus after opening the deep link', async () => {
    const launched = launchCollectionPreview('col-1')
    expect(openProtocolLink).toHaveBeenCalledWith(expect.stringContaining('self-preview-builder-collections=col-1'))

    window.dispatchEvent(new Event('blur'))
    await vi.runAllTimersAsync()
    await expect(launched).resolves.toBe(true)
  })

  it('reports failure when nothing takes over the tab within the timeout', async () => {
    const launched = launchCollectionPreview('col-1', { timeoutMs: 100 })
    await vi.advanceTimersByTimeAsync(100)
    await expect(launched).resolves.toBe(false)
  })

  it('reports failure when the browser refuses the protocol navigation', async () => {
    vi.mocked(openProtocolLink).mockImplementation(() => {
      throw new Error('blocked')
    })
    await expect(launchCollectionPreview('col-1')).resolves.toBe(false)
  })

  it('sends the user to the download page when no desktop client picks up the link', async () => {
    const done = previewCollection('col-1', 'desktop')
    await vi.runAllTimersAsync()
    await expect(done).resolves.toBe(false)
    expect(openExternal).toHaveBeenCalledWith(config.get('DOWNLOAD_URL'))
  })

  it('does not open the download page once the desktop client took over', async () => {
    const done = previewCollection('col-1', 'desktop')
    window.dispatchEvent(new Event('blur'))
    await vi.runAllTimersAsync()
    await expect(done).resolves.toBe(true)
    expect(openExternal).not.toHaveBeenCalled()
  })
})

describe('previewCollectionFromDetail', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.mocked(openProtocolLink).mockReset()
    vi.mocked(openExternal).mockReset()
    vi.mocked(track).mockReset()
  })
  afterEach(() => vi.useRealTimers())

  it('opens the deep link and tracks the launch from the collection page', async () => {
    previewCollectionFromDetail('col-1', 4, 'desktop')
    expect(openProtocolLink).toHaveBeenCalledTimes(1)
    await vi.runAllTimersAsync()
    expect(track).toHaveBeenCalledWith('bd_preview_in_world_opened', {
      collection_id: 'col-1',
      item_count: 4,
      launched: false,
      target: 'desktop',
      trigger: 'detail'
    })
  })

  it('opens /play from the collection page with the web flag, and tracks it as a web launch', async () => {
    previewCollectionFromDetail('col-2', 4, 'web')
    expect(openExternal).toHaveBeenCalledWith(buildCollectionPreviewUrl('col-2'))
    expect(openProtocolLink).not.toHaveBeenCalled()
    await vi.runAllTimersAsync()
    expect(track).toHaveBeenCalledWith('bd_preview_in_world_opened', {
      collection_id: 'col-2',
      item_count: 4,
      launched: true,
      target: 'web',
      trigger: 'detail'
    })
  })

  it('ignores a second click while the first launch is settling, and allows one after', async () => {
    previewCollectionFromDetail('col-1', 4, 'desktop')
    previewCollectionFromDetail('col-1', 4, 'desktop')
    expect(openProtocolLink).toHaveBeenCalledTimes(1)
    await vi.runAllTimersAsync()
    previewCollectionFromDetail('col-1', 4, 'desktop')
    expect(openProtocolLink).toHaveBeenCalledTimes(2)
  })
})
