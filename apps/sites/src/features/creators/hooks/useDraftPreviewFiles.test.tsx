// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { renderHook, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import type { Session } from '@/data/lib/creators/auth'
import { ItemType, type Item } from '@/data/lib/creators/items'
import { privateKey } from '@/data/lib/creators/queryKeys'
import { BuilderServerError } from '@/data/lib/creators/builder'
import { useWallet } from '../store/wallet'

const api = vi.hoisted(() => ({ fetchContent: vi.fn() }))
vi.mock('@/data/lib/creators/builder', async importOriginal => ({ ...(await importOriginal<object>()), ...api }))

const page = vi.hoisted(() => ({ onDecentralandHost: false }))
vi.mock('@/data/lib/creators/config/env', async importOriginal => {
  const actual = await importOriginal<typeof import('@/data/lib/creators/config/env')>()
  return { ...actual, isDecentralandHost: () => page.onDecentralandHost }
})

const { useDraftPreviewFiles } = await import('./useDraftPreviewFiles')

const CREATOR = '0x00000000000000000000000000000000000000c1'
const MALE = 'urn:decentraland:off-chain:base-avatars:BaseMale'
const FEMALE = 'urn:decentraland:off-chain:base-avatars:BaseFemale'

function item(isPublished: boolean): Item {
  return {
    id: 'hat',
    name: 'Hat',
    thumbnail: 'thumbnail.png',
    isPublished,
    type: ItemType.WEARABLE,
    data: {
      category: 'hat',
      representations: [
        { bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseMale'], mainFile: 'male/hat.glb', contents: ['male/hat.glb'] },
        { bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseFemale'], mainFile: 'female/hat.glb', contents: ['female/hat.glb', 'female/tex.png'] }
      ]
    },
    contents: {
      'male/hat.glb': 'bafmale',
      'female/hat.glb': 'baffemale',
      'female/tex.png': 'baftex',
      'thumbnail.png': 'bafthumb',
      'video.mp4': 'bafvideo'
    }
  } as unknown as Item
}

let client: QueryClient
const wrapper = ({ children }: { children: ReactNode }) => (
  <QueryClientProvider client={client}>{children}</QueryClientProvider>
)

beforeEach(() => {
  page.onDecentralandHost = false
  client = new QueryClient({ defaultOptions: { queries: { retry: false, retryDelay: 0 } } })
  api.fetchContent.mockReset().mockImplementation(async (hash: string) => new Blob([hash]))
  useWallet.setState({ session: { address: CREATOR } as unknown as Session, restored: true })
})

afterEach(() => {
  useWallet.setState({ session: null, restored: false })
})

describe('when the item is a draft', () => {
  it('should be pending while its files are read', () => {
    api.fetchContent.mockImplementation(() => new Promise(() => undefined))
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], FEMALE).hat, { wrapper })
    expect(result.current).toEqual({ files: undefined, isPending: true, isError: false })
  })

  it('should read the files of the representation the avatar wears, signed, keyed by path', async () => {
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], FEMALE).hat, { wrapper })
    await waitFor(() => expect(result.current.files).toBeDefined())
    expect(result.current).toMatchObject({ isPending: false, isError: false })
    expect(Object.keys(result.current.files!).sort()).toEqual(['female/hat.glb', 'female/tex.png'])
    expect(await result.current.files!['female/tex.png'].text()).toBe('baftex')
    expect(api.fetchContent.mock.calls.map(([hash]) => hash).sort()).toEqual(['baffemale', 'baftex'])
  })

  it('should not fail for a file of the body shape the avatar does not wear', async () => {
    api.fetchContent.mockImplementation(async (hash: string) => {
      if (hash === 'baftex') throw new BuilderServerError('Not found', 404)
      return new Blob([hash])
    })
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], MALE).hat, { wrapper })
    await waitFor(() => expect(result.current.files).toBeDefined())
    expect(Object.keys(result.current.files!)).toEqual(['male/hat.glb'])
  })

  it('should share each read with the thumbnails, under the same cache entry', async () => {
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], FEMALE).hat, { wrapper })
    await waitFor(() => expect(result.current.files).toBeDefined())
    expect(client.getQueryData(privateKey(CREATOR, 'item-file', 'bafmale'))).toBe(result.current.files!['male/hat.glb'])
  })

  it('should keep the same files across renders, so the preview is not sent them again', async () => {
    const { result, rerender } = renderHook(({ draft }) => useDraftPreviewFiles([draft], FEMALE).hat, {
      wrapper,
      initialProps: { draft: item(false) }
    })
    await waitFor(() => expect(result.current.files).toBeDefined())
    const files = result.current.files
    rerender({ draft: item(false) })
    expect(result.current.files).toBe(files)
  })

  it('should fail when a file cannot be read', async () => {
    api.fetchContent.mockImplementation(async (hash: string) => {
      if (hash === 'baftex') throw new BuilderServerError('Not found', 404)
      return new Blob([hash])
    })
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], FEMALE).hat, { wrapper })
    await waitFor(() => expect(result.current.isError).toBe(true))
    expect(result.current).toEqual({ files: undefined, isPending: false, isError: true })
  })
})

describe('when a read fails', () => {
  it('should ask again after a transient failure', async () => {
    let failed = false
    api.fetchContent.mockImplementation(async (hash: string) => {
      if (hash === 'baftex' && !failed) {
        failed = true
        throw new BuilderServerError('Unavailable', 503)
      }
      return new Blob([hash])
    })
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], FEMALE).hat, { wrapper })
    await waitFor(() => expect(result.current.files).toBeDefined())
  })

  it('should fail without reading when a path has no stored file', () => {
    const draft = item(false)
    delete (draft.contents as Record<string, string>)['female/tex.png']
    const { result } = renderHook(() => useDraftPreviewFiles([draft], FEMALE).hat, { wrapper })
    expect(result.current.isError).toBe(true)
    expect(api.fetchContent).not.toHaveBeenCalledWith('baftex', expect.anything())
  })
})

describe('when several drafts are worn', () => {
  it('should read each one, keyed by item id', async () => {
    const other = { ...item(false), id: 'cap' }
    const { result } = renderHook(() => useDraftPreviewFiles([item(false), other, item(true)], FEMALE), { wrapper })
    await waitFor(() => expect(result.current.cap?.files).toBeDefined())
    expect(Object.keys(result.current).sort()).toEqual(['cap', 'hat'])
    expect(result.current.hat.files).toBeDefined()
    expect(api.fetchContent.mock.calls.map(([hash]) => hash).sort()).toEqual(['baffemale', 'baftex'])
  })

  it('should keep a draft files object when another draft is dressed', async () => {
    const { result, rerender } = renderHook(({ drafts }) => useDraftPreviewFiles(drafts, FEMALE), {
      wrapper,
      initialProps: { drafts: [item(false)] }
    })
    await waitFor(() => expect(result.current.hat?.files).toBeDefined())
    const files = result.current.hat.files
    rerender({ drafts: [item(false), { ...item(false), id: 'cap' }] })
    await waitFor(() => expect(result.current.cap?.files).toBeDefined())
    expect(result.current.hat.files).toBe(files)
  })

  it('should fail only the draft whose file cannot be read', async () => {
    const other = { ...item(false), id: 'cap', contents: { ...item(false).contents, 'female/tex.png': 'bafbroken' } }
    api.fetchContent.mockImplementation(async (hash: string) => {
      if (hash === 'bafbroken') throw new BuilderServerError('Not found', 404)
      return new Blob([hash])
    })
    const { result } = renderHook(() => useDraftPreviewFiles([item(false), other], FEMALE), { wrapper })
    await waitFor(() => expect(result.current.cap?.isError).toBe(true))
    await waitFor(() => expect(result.current.hat.files).toBeDefined())
  })
})

describe('when the page is on a Decentraland host, where stored files are served to anyone', () => {
  beforeEach(() => {
    page.onDecentralandHost = true
  })

  it('should read nothing, as the preview loads the draft from the storage address', () => {
    const { result } = renderHook(() => useDraftPreviewFiles([item(false)], FEMALE), { wrapper })
    expect(result.current).toEqual({})
    expect(api.fetchContent).not.toHaveBeenCalled()
  })
})

describe('when the item is published', () => {
  it('should read nothing, as the preview loads its public files', () => {
    const { result } = renderHook(() => useDraftPreviewFiles([item(true)], FEMALE), { wrapper })
    expect(result.current).toEqual({})
    expect(api.fetchContent).not.toHaveBeenCalled()
  })
})
