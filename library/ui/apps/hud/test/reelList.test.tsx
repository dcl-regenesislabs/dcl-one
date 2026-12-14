import { describe, expect, it, vi } from 'vitest'
import { act, renderHook, waitFor } from '@testing-library/react'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import { useReelList, type RemovedPhotos } from '../features/gallery/useReelList'
import type { ReelPage } from '../features/session/useEngineSession'
import { expectConsoleOutput } from '@explorer-core/test/console'

const photo = (i: number | string): GalleryPhoto => ({ id: `p${i}`, url: `https://img/${i}.jpg`, dateTime: '1707000000' })
const reelOf = (n: number): GalleryPhoto[] => Array.from({ length: n }, (_, i) => photo(i))
const ids = (list: GalleryPhoto[]): string[] => list.map((p) => p.id)

/** A service that holds `reel` and answers each page at once. */
function service(reel: GalleryPhoto[]): ReturnType<typeof vi.fn<(offset: number, limit: number) => Promise<ReelPage>>> {
  return vi.fn(async (offset: number, limit: number): Promise<ReelPage> => ({ ok: true, photos: reel.slice(offset, offset + limit), total: reel.length, max: 500 }))
}

type Hook = { current: ReturnType<typeof useReelList> }
function removeMany(result: Hook, removedIds: string[], unheld = false): RemovedPhotos {
  let removed!: RemovedPhotos
  act(() => {
    removed = result.current.removeMany(removedIds, unheld)
  })
  return removed
}

async function mount(fetchPage: (offset: number, limit: number) => Promise<ReelPage>) {
  const hook = renderHook(({ listKey }: { listKey: string | null }) => useReelList(listKey, fetchPage), { initialProps: { listKey: 'own:1' as string | null } })
  await waitFor(() => expect(hook.result.current.loaded).toBe(true))
  return hook
}

describe('removeMany', () => {
  it('drops the photos and lowers the total once', async () => {
    const { result } = await mount(service(reelOf(5)))
    const removed = removeMany(result, ['p1', 'p3', 'gone-already'])
    expect(ids(result.current.photos)).toEqual(['p0', 'p2', 'p4'])
    expect(result.current.total).toBe(3)
    expect(removed.entries.map((e) => [e.photo.id, e.index])).toEqual([
      ['p1', 1],
      ['p3', 3]
    ])
  })

  it('during a page load asks for that page again once, from the corrected offset', async () => {
    const reel = reelOf(230)
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    const { result } = await mount(fetchPage)
    act(() => result.current.loadMore(99))
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 100])
    act(() => {
      result.current.removeMany(['p0', 'p1', 'p2'])
    })
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 100, 97])
    // The page asked from the old offset is dropped; the re-asked one lands.
    act(() => held[0]({ ok: true, photos: reel.slice(101, 201), total: 227, max: 500 }))
    act(() => held[1]({ ok: true, photos: reel.slice(100, 200), total: 227, max: 500 }))
    await waitFor(() => expect(result.current.photos).toHaveLength(197))
    expect(result.current.photos[96].id).toBe('p99')
  })

  it('does not ask again when nothing was held to remove', async () => {
    const fetchPage = vi.fn(() => new Promise<ReelPage>(() => {}))
    const { result } = renderHook(() => useReelList('own:1', fetchPage))
    expect(fetchPage).toHaveBeenCalledTimes(1)
    act(() => {
      result.current.removeMany(['nobody'])
    })
    expect(fetchPage).toHaveBeenCalledTimes(1)
  })

  it('keeps a page read before the service deleted them from bringing them back', async () => {
    const reel = reelOf(150)
    const fetchPage = service(reel)
    const { result } = await mount(fetchPage)
    act(() => {
      result.current.removeMany(['p1', 'p2'])
    })
    // The service has not applied the deletes yet, and still lists them in this page.
    fetchPage.mockImplementationOnce(async () => ({ ok: true, photos: [photo(1), photo(2), ...reel.slice(100)], total: 150, max: 500 }))
    act(() => result.current.loadMore(97))
    await waitFor(() => expect(result.current.photos).toHaveLength(148))
    expect(result.current.photos.some((p) => p.id === 'p1' || p.id === 'p2')).toBe(false)
  })

  it('with unheld, keeps photos it has not read yet out of later pages and off the count', async () => {
    const reel = reelOf(150)
    const fetchPage = service(reel)
    const { result } = await mount(fetchPage)
    // Another list's batch is deleting p120 and p121; this one has only read the first page.
    const removed = removeMany(result, ['p120', 'p121'], true)
    expect(removed.entries).toEqual([])
    expect(removed.unheld).toEqual(['p120', 'p121'])
    act(() => result.current.loadMore(99))
    await waitFor(() => expect(result.current.photos).toHaveLength(148))
    expect(result.current.photos.some((p) => p.id === 'p120' || p.id === 'p121')).toBe(false)
    expect(result.current.total).toBe(148)
    // p121's delete failed: it has no place to go back to, so the reel is read again and shows it.
    act(() => result.current.settleRemoved(removed, new Set(['p121'])))
    await waitFor(() => expect(fetchPage.mock.calls.filter(([offset]) => offset === 0)).toHaveLength(2))
    act(() => result.current.loadMore(99))
    await waitFor(() => expect(result.current.photos.some((p) => p.id === 'p121')).toBe(true))
  })

  it('keeps the optimistic total when a page lands mid-batch', async () => {
    const reel = reelOf(150)
    const { result } = await mount(service(reel))
    const removed = removeMany(result, ['p0', 'p1', 'p2'])
    expect(result.current.total).toBe(147)
    act(() => result.current.loadMore(96))
    await waitFor(() => expect(result.current.photos).toHaveLength(147))
    // The service still counts the photos it has yet to delete.
    expect(result.current.total).toBe(147)
    act(() => result.current.settleRemoved(removed, new Set()))
    expect(result.current.total).toBe(147)
  })
})

describe('the storage count during a batch', () => {
  it('is the page total less the photos whose delete is not answered, when the list is read again mid-batch', async () => {
    const fetchPage = service(reelOf(150))
    const { result, rerender } = await mount(fetchPage)
    const removed = removeMany(result, ['p0', 'p1', 'p2'])
    rerender({ listKey: 'own:2' })
    await waitFor(() => expect(result.current.loaded).toBe(true))
    expect(result.current.total).toBe(147)
    expect(result.current.max).toBe(500)
    // Every delete failed: the read again shows them and the count is the reel's, with no reopen.
    act(() => result.current.settleRemoved(removed, new Set(['p0', 'p1', 'p2'])))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(3))
    await waitFor(() => expect(result.current.total).toBe(150))
    expect(ids(result.current.photos).slice(0, 3)).toEqual(['p0', 'p1', 'p2'])
  })

  it('returns to the reel total when every delete fails and a page landed mid-batch', async () => {
    const { result } = await mount(service(reelOf(150)))
    const removed = removeMany(result, ['p0', 'p1', 'p2'])
    act(() => result.current.loadMore(96))
    await waitFor(() => expect(result.current.photos).toHaveLength(147))
    expect(result.current.total).toBe(147)
    act(() => result.current.settleRemoved(removed, new Set(['p0', 'p1', 'p2'])))
    expect(result.current.total).toBe(150)
    expect(result.current.photos).toHaveLength(150)
  })

  it('takes off only the photos not yet answered, when a page lands after some deletes went through', async () => {
    const reel = reelOf(150)
    const fetchPage = service(reel)
    const { result } = await mount(fetchPage)
    removeMany(result, ['p0', 'p1', 'p2'])
    // p0 and p1 are deleted, and the service no longer counts them; p2 is still on its way.
    act(() => {
      result.current.settleOne('p0')
      result.current.settleOne('p1')
    })
    fetchPage.mockImplementationOnce(async () => ({ ok: true, photos: reel.slice(99), total: 148, max: 500 }))
    act(() => result.current.loadMore(96))
    await waitFor(() => expect(result.current.photos).toHaveLength(147))
    expect(result.current.total).toBe(147)
  })

  it('counts a delete answered once the batch is over as the page says', async () => {
    const reel = reelOf(150)
    const fetchPage = service(reel)
    const { result } = await mount(fetchPage)
    const removed = removeMany(result, ['p0'])
    act(() => result.current.settleRemoved(removed, new Set()))
    // The service has applied it: it no longer counts the photo, and neither do we, once.
    fetchPage.mockImplementationOnce(async () => ({ ok: true, photos: reel.slice(100), total: 149, max: 500 }))
    act(() => result.current.loadMore(98))
    await waitFor(() => expect(result.current.photos).toHaveLength(149))
    expect(result.current.total).toBe(149)
  })
})

describe('a page held back by a batch', () => {
  it('is not asked for again until the batch settles, and scrolling then resumes', async () => {
    const reel = reelOf(250)
    let stale = true
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> => ({
      ok: true,
      photos: stale ? reel.slice(0, limit) : reel.slice(offset + 3, offset + 3 + limit),
      total: stale ? 250 : 247,
      max: 500
    }))
    const { result } = await mount(fetchPage)
    const removed = removeMany(result, ['p0', 'p1', 'p2'])
    act(() => result.current.loadMore(96))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    await act(async () => {})
    // The page was only photos held or hidden; scrolling on does not ask for it over and over.
    for (let i = 0; i < 5; i++) act(() => result.current.loadMore(96))
    await act(async () => {})
    expect(fetchPage).toHaveBeenCalledTimes(2)
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 97])
    stale = false
    act(() => result.current.settleRemoved(removed, new Set()))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(3))
    await waitFor(() => expect(result.current.photos).toHaveLength(197))
    // And the next page comes with the next scroll, as before.
    act(() => result.current.loadMore(196))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(4))
  })

  it('does not hold back a page that has something new, nor when no batch is open', async () => {
    const reel = reelOf(250)
    const fetchPage = service(reel)
    const { result } = await mount(fetchPage)
    removeMany(result, ['p0'])
    act(() => result.current.loadMore(98))
    await waitFor(() => expect(result.current.photos).toHaveLength(198))
    act(() => result.current.loadMore(197))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(3))
  })
})

describe('settleRemoved', () => {
  it.each([
    ['the middle one that failed', ['p1', 'p3'], ['p3'], ['p0', 'p2', 'p3', 'p4']],
    ['both of them', ['p1', 'p3'], ['p1', 'p3'], ['p0', 'p1', 'p2', 'p3', 'p4']],
    ['the first', ['p0'], ['p0'], ['p0', 'p1', 'p2', 'p3', 'p4']],
    ['the last', ['p4'], ['p4'], ['p0', 'p1', 'p2', 'p3', 'p4']],
    ['one of two adjacent', ['p1', 'p2'], ['p2'], ['p0', 'p2', 'p3', 'p4']],
    ['the first of two adjacent', ['p0', 'p1'], ['p0'], ['p0', 'p2', 'p3', 'p4']],
    ['the second of two adjacent', ['p0', 'p1'], ['p1'], ['p1', 'p2', 'p3', 'p4']]
  ])('puts back %s where it was', async (_name, removedIds, failedIds, expected) => {
    const { result } = await mount(service(reelOf(5)))
    const removed = removeMany(result, removedIds)
    act(() => result.current.settleRemoved(removed, new Set(failedIds)))
    expect(ids(result.current.photos)).toEqual(expected)
    expect(result.current.total).toBe(expected.length)
  })

  it('counts nothing back when every delete went through', async () => {
    const { result } = await mount(service(reelOf(5)))
    const removed = removeMany(result, ['p1', 'p3'])
    act(() => result.current.settleRemoved(removed, new Set()))
    expect(ids(result.current.photos)).toEqual(['p0', 'p2', 'p4'])
    expect(result.current.total).toBe(3)
  })

  it('after the reel was read again, reads it once more when photos failed', async () => {
    const reel = reelOf(5)
    const fetchPage = service(reel)
    const { result, rerender } = await mount(fetchPage)
    const removed = removeMany(result, ['p1', 'p3'])
    // The gallery is opened again meanwhile; the fresh read still lists them, and they stay hidden.
    rerender({ listKey: 'own:2' })
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    await waitFor(() => expect(ids(result.current.photos)).toEqual(['p0', 'p2', 'p4']))
    act(() => result.current.settleRemoved(removed, new Set(['p3'])))
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(3))
    // p1 went through, so it stays hidden even while the service still lists it; p3 shows again.
    await waitFor(() => expect(ids(result.current.photos)).toEqual(['p0', 'p2', 'p3', 'p4']))
  })

  it('after the reel was read again, reads nothing more when nothing failed', async () => {
    const fetchPage = service(reelOf(5))
    const { result, rerender } = await mount(fetchPage)
    const removed = removeMany(result, ['p1'])
    rerender({ listKey: 'own:2' })
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    act(() => result.current.settleRemoved(removed, new Set()))
    expect(fetchPage).toHaveBeenCalledTimes(2)
  })
})

describe('done', () => {
  it('is true once the last page is held, and false again after a reset', async () => {
    const fetchPage = service(reelOf(230))
    const { result, rerender } = await mount(fetchPage)
    expect(result.current.done).toBe(false)
    await act(async () => {
      await result.current.loadAll()
    })
    expect(result.current.done).toBe(true)
    rerender({ listKey: 'own:2' })
    await waitFor(() => expect(result.current.loaded).toBe(true))
    expect(result.current.done).toBe(false)
  })

  it('is true for a reel that fits one page', async () => {
    const { result } = await mount(service(reelOf(5)))
    expect(result.current.done).toBe(true)
  })
})

describe('loadAll', () => {
  it('reads every remaining page and resolves the ids', async () => {
    const fetchPage = service(reelOf(230))
    const { result } = await mount(fetchPage)
    let all!: Awaited<ReturnType<typeof result.current.loadAll>>
    await act(async () => {
      all = await result.current.loadAll()
    })
    expect(all).toEqual({ ids: reelOf(230).map((p) => p.id) })
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 100, 200])
    expect(result.current.photos).toHaveLength(230)
  })

  it('resolves the ids at once when the whole reel is held', async () => {
    const fetchPage = service(reelOf(3))
    const { result } = await mount(fetchPage)
    let all!: Awaited<ReturnType<typeof result.current.loadAll>>
    await act(async () => {
      all = await result.current.loadAll()
    })
    expect(all).toEqual({ ids: ['p0', 'p1', 'p2'] })
    expect(fetchPage).toHaveBeenCalledTimes(1)
  })

  it('resolves failed when a page fails, and retries it when called again', async () => {
    expectConsoleOutput('warn', [['[gallery] reel page failed', new Error('offline')]])
    const reel = reelOf(230)
    const fetchPage = service(reel)
    const { result } = await mount(fetchPage)
    fetchPage.mockImplementationOnce(async () => {
      throw new Error('offline')
    })
    let first!: Awaited<ReturnType<typeof result.current.loadAll>>
    await act(async () => {
      first = await result.current.loadAll()
    })
    expect(first).toBe('failed')
    expect(result.current.error).toBe(true)
    let second!: Awaited<ReturnType<typeof result.current.loadAll>>
    await act(async () => {
      second = await result.current.loadAll()
    })
    expect(second).toMatchObject({ ids: expect.any(Array) })
    expect((second as { ids: string[] }).ids).toHaveLength(230)
    expect(result.current.error).toBe(false)
  })

  it('resolves reset, not failed, when the reel is reset', async () => {
    const reel = reelOf(230)
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    const { result, rerender } = await mount(fetchPage)
    let all!: ReturnType<typeof result.current.loadAll>
    act(() => {
      all = result.current.loadAll()
    })
    await waitFor(() => expect(held).toHaveLength(1))
    rerender({ listKey: 'own:2' })
    await act(async () => {
      await expect(all).resolves.toBe('reset')
    })
  })

  it('settles a waiting loadAll as reset when the list unmounts, instead of leaving it pending', async () => {
    const reel = reelOf(230)
    const held: Array<(page: ReelPage) => void> = []
    const fetchPage = vi.fn((offset: number, limit: number): Promise<ReelPage> => {
      if (offset === 0) return Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
      return new Promise((resolve) => held.push(resolve))
    })
    const { result, unmount } = await mount(fetchPage)
    let all!: ReturnType<typeof result.current.loadAll>
    act(() => {
      all = result.current.loadAll()
    })
    await waitFor(() => expect(held).toHaveLength(1))
    unmount()
    await expect(all).resolves.toBe('reset')
    // The page that lands after is nobody's.
    act(() => held[0]({ ok: true, photos: reel.slice(100, 200), total: 230, max: 500 }))
  })

  it('waits for a batch that holds the next page back, then reads it', async () => {
    const reel = reelOf(150)
    let stale = true
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> => ({
      ok: true,
      // Before the service has applied the deletes, the page is the photos already held or hidden.
      photos: stale ? reel.slice(0, limit) : reel.slice(offset + 3, offset + 3 + limit),
      total: stale ? 150 : 147,
      max: 500
    }))
    const { result } = await mount(fetchPage)
    const removed = removeMany(result, ['p0', 'p1', 'p2'])
    let all!: ReturnType<typeof result.current.loadAll>
    act(() => {
      all = result.current.loadAll()
    })
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2))
    await act(async () => {})
    expect(fetchPage).toHaveBeenCalledTimes(2)
    stale = false
    act(() => result.current.settleRemoved(removed, new Set()))
    let done!: Awaited<typeof all>
    await act(async () => {
      done = await all
    })
    expect(done).toMatchObject({ ids: expect.any(Array) })
    expect((done as { ids: string[] }).ids).toHaveLength(147)
  })

  it('resolves failed after one more ask when a full page brings only photos already gone, with no batch open', async () => {
    // The service still lists a settled batch's photos at the front: the same page comes back on every ask.
    const answer = service(reelOf(230))
    // Past the asks expected, hold the page: a loop then waits instead of starving the timer.
    const fetchPage = vi.fn((offset: number, limit: number) => (fetchPage.mock.calls.length > 2 ? new Promise<ReelPage>(() => {}) : answer(offset, limit)))
    const { result } = await mount(fetchPage)
    const removed = removeMany(result, reelOf(100).map((p) => p.id))
    act(() => result.current.settleRemoved(removed, new Set()))
    let all!: Awaited<ReturnType<typeof result.current.loadAll>> | 'pending'
    await act(async () => {
      all = await Promise.race([result.current.loadAll(), new Promise<'pending'>((resolve) => setTimeout(() => resolve('pending'), 200))])
    })
    expect(all).toBe('failed')
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 0])
    expect(result.current.error).toBe(false)
  })

  it('resolves failed when a full page repeats only photos already held', async () => {
    const reel = reelOf(230)
    const fetchPage = vi.fn((_offset: number, limit: number): Promise<ReelPage> =>
      fetchPage.mock.calls.length > 2 ? new Promise(() => {}) : Promise.resolve({ ok: true, photos: reel.slice(0, limit), total: 230, max: 500 })
    )
    const { result } = await mount(fetchPage)
    let all!: Awaited<ReturnType<typeof result.current.loadAll>> | 'pending'
    await act(async () => {
      all = await Promise.race([result.current.loadAll(), new Promise<'pending'>((resolve) => setTimeout(() => resolve('pending'), 200))])
    })
    expect(all).toBe('failed')
    expect(fetchPage).toHaveBeenCalledTimes(2)
  })

  it('resolves the ids held when the next page comes back empty', async () => {
    const reel = reelOf(100)
    // The reel claims more than it serves: past the first page there is nothing.
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> => ({ ok: true, photos: reel.slice(offset, offset + limit), total: 120, max: 500 }))
    const { result } = await mount(fetchPage)
    let all!: Awaited<ReturnType<typeof result.current.loadAll>>
    await act(async () => {
      all = await result.current.loadAll()
    })
    expect(all).toEqual({ ids: ids(reel) })
    expect(fetchPage.mock.calls.map(([offset]) => offset)).toEqual([0, 100])
  })

  it('a stale page does not end a later loadAll that makes progress', async () => {
    const reel = reelOf(230)
    let repeat = true
    const fetchPage = vi.fn(async (offset: number, limit: number): Promise<ReelPage> => ({ ok: true, photos: repeat ? reel.slice(0, limit) : reel.slice(offset, offset + limit), total: 230, max: 500 }))
    const { result } = await mount(fetchPage)
    await act(async () => {
      expect(await result.current.loadAll()).toBe('failed')
    })
    repeat = false
    let all!: Awaited<ReturnType<typeof result.current.loadAll>>
    await act(async () => {
      all = await result.current.loadAll()
    })
    expect(all).toEqual({ ids: ids(reel) })
  })
})
