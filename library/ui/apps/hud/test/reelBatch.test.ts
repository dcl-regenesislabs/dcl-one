import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, renderHook, screen } from '@testing-library/react'
import type { ReactElement } from 'react'
import { pending } from '@explorer-core/lib/analytics'
import { expectConsoleOutput } from '@explorer-core/test/console'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'

const { showToast, dismissToast } = vi.hoisted(() => ({ showToast: vi.fn(), dismissToast: vi.fn() }))
vi.mock('../design', async (original) => ({ ...(await original<object>()), showToast, dismissToast }))

const { REEL_MESSAGES } = await import('../features/gallery/reelActions')
const { REEL_BATCH_STOP_AFTER, deleteReels, dismissDeleteRetry, downloadOneReel, downloadReels, followReelBatches, inLanes, useReelBatchBusy } = await import(
  '../features/gallery/reelBatch'
)
type DeleteHost = Parameters<typeof deleteReels>[1]

const photo = (id: string, url = `https://img/${id}.jpg`): GalleryPhoto => ({ id, url, dateTime: '1707000000' })
const reel = (n: number): GalleryPhoto[] => Array.from({ length: n }, (_, i) => photo(`p${i}`))

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (reason: unknown) => void
}
function deferred<T>(): Deferred<T> {
  const d = {} as Deferred<T>
  d.promise = new Promise<T>((resolve, reject) => {
    d.resolve = resolve
    d.reject = reject
  })
  return d
}

/** Every toast as its text and options, in the order shown. */
const toasts = (): Array<[unknown, Record<string, unknown>]> => showToast.mock.calls.map((c) => [c[0], c[1] as Record<string, unknown>])
const messages = (): unknown[] => toasts().map(([text]) => text)
const lastToast = (): [unknown, Record<string, unknown>] => toasts().at(-1) as [unknown, Record<string, unknown>]

type Listener = (payload: unknown) => void
// The page subscribes to the engine's download reports once for its lifetime.
const listeners = new Map<string, Listener>()
const hadCef = 'cef' in window
let queuedBefore = 0
const sent = (): string[] => pending().slice(queuedBefore).map((e) => e.event)

beforeEach(() => {
  showToast.mockReset()
  dismissToast.mockReset()
  queuedBefore = pending().length
  URL.createObjectURL = vi.fn(() => 'blob:cef://localhost/zip')
  URL.revokeObjectURL = vi.fn()
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.useRealTimers()
  if (!hadCef) delete (window as { cef?: unknown }).cef
})

describe('inLanes', () => {
  it('runs at most four at a time and finishes every item', async () => {
    let active = 0
    let most = 0
    const finished: number[] = []
    const gates = Array.from({ length: 10 }, () => deferred<void>())
    const all = inLanes([...gates.keys()], 4, async (i) => {
      active += 1
      most = Math.max(most, active)
      await gates[i].promise
      active -= 1
      finished.push(i)
    })
    await act(async () => {})
    expect(active).toBe(4)
    for (const gate of gates) {
      gate.resolve()
      await act(async () => {})
    }
    await all
    expect(most).toBe(4)
    expect(finished.sort((a, b) => a - b)).toEqual([...gates.keys()])
  })

  it('does nothing for no items', async () => {
    const work = vi.fn(async () => {})
    await inLanes([], 4, work)
    expect(work).not.toHaveBeenCalled()
  })
})

describe('deleteReels', () => {
  function setup(del: DeleteHost['del']): { host: DeleteHost; removed: { epoch: number; entries: [] } } {
    const removed = { epoch: 3, entries: [] as [] }
    const host: DeleteHost = {
      del,
      list: { removeMany: vi.fn(() => removed), settleOne: vi.fn(), settleRemoved: vi.fn(), setStorage: vi.fn() },
      retry: vi.fn(),
      current: () => true
    }
    return { host, removed }
  }

  it('drops the photos at once, deletes four at a time and reports progress', async () => {
    const photos = reel(6)
    const gates = new Map(photos.map((p) => [p.id, deferred<{ ok: boolean; current: number; max: number }>()]))
    let active = 0
    let most = 0
    const { host, removed } = setup(async (id) => {
      active += 1
      most = Math.max(most, active)
      const r = await gates.get(id)!.promise
      active -= 1
      return r
    })
    const done = deleteReels(photos, host)
    await act(async () => {})
    expect(host.list.removeMany).toHaveBeenCalledWith(photos.map((p) => p.id))
    expect(active).toBe(4)
    expect(lastToast()[0]).toBe(REEL_MESSAGES.deleting(0, 6))
    expect(lastToast()[1]).toMatchObject({ key: 'camera-reel-delete', duration: null, busy: true })
    for (const [i, p] of photos.entries()) {
      gates.get(p.id)!.resolve({ ok: true, current: 100 - i, max: 500 })
      await act(async () => {})
    }
    expect(await done).toEqual([])
    expect(most).toBe(4)
    expect(messages()).toEqual([0, 1, 2, 3, 4, 5, 6].map((n) => REEL_MESSAGES.deleting(n, 6)).concat(REEL_MESSAGES.deletedMany(6)))
    expect(lastToast()[1]).toMatchObject({ key: 'camera-reel-delete', duration: 3000 })
    expect(host.list.settleRemoved).toHaveBeenCalledWith(removed, new Set())
  })

  it('says "deleted" for one photo, as the single delete does', async () => {
    const { host } = setup(async () => ({ ok: true, current: 0, max: 500 }))
    await deleteReels([photo('a')], host)
    expect(lastToast()[0]).toBe(REEL_MESSAGES.deleted)
  })

  it('puts back only the photos that failed and offers Try again', async () => {
    const photos = reel(5)
    const { host, removed } = setup(async (id) => ({ ok: id !== 'p1' && id !== 'p3', current: 3, max: 500 }))
    const failed = await deleteReels(photos, host)
    expect(failed.map((p) => p.id)).toEqual(['p1', 'p3'])
    expect(host.list.settleRemoved).toHaveBeenCalledWith(removed, new Set(['p1', 'p3']))
    const [text, options] = lastToast()
    expect(text).toBe("2 photos couldn't be deleted.")
    expect(options).toMatchObject({ key: 'camera-reel-delete', tone: 'error', duration: null, dismissible: true, action: { label: 'Try again' } })
  })

  it('counts delete_photo once for each photo the service deleted, as the single delete does', async () => {
    expectConsoleOutput('warn', [['[gallery] delete failed', new Error('offline')]])
    const { host } = setup(async (id) => {
      if (id === 'p4') throw new Error('offline')
      return { ok: id !== 'p1' }
    })
    await deleteReels(reel(5), host)
    expect(sent().filter((e) => e === 'delete_photo')).toHaveLength(3)
    // Each answered delete leaves the storage count as it lands, not at the end of the batch.
    expect(vi.mocked(host.list.settleOne).mock.calls.map(([id]) => id).sort()).toEqual(['p0', 'p2', 'p3'])
  })

  it('offers no Try again for a list that is no longer on screen', async () => {
    const { host } = setup(async () => ({ ok: false }))
    await deleteReels(reel(2), { ...host, current: () => false })
    const [text, options] = lastToast()
    expect(text).toBe("2 photos couldn't be deleted.")
    expect(options).toMatchObject({ tone: 'error', duration: null, dismissible: true })
    expect(options.action).toBeUndefined()
  })

  it('takes the Try again toast down on request, but not a count in progress or a result', async () => {
    const gate = deferred<{ ok: boolean }>()
    const { host } = setup(() => gate.promise)
    const running = deleteReels(reel(1), host)
    await act(async () => {})
    dismissDeleteRetry()
    expect(dismissToast).not.toHaveBeenCalled()
    gate.resolve({ ok: true })
    await running
    dismissDeleteRetry()
    expect(dismissToast).not.toHaveBeenCalled()

    const failing = setup(async () => ({ ok: false }))
    await deleteReels(reel(1), failing.host)
    dismissDeleteRetry()
    expect(dismissToast).toHaveBeenCalledTimes(1)
    expect(dismissToast).toHaveBeenCalledWith('camera-reel-delete')
    // Once it is down there is nothing left to take down.
    dismissDeleteRetry()
    expect(dismissToast).toHaveBeenCalledTimes(1)
  })

  it('names a single failure in the singular', async () => {
    const { host } = setup(async () => ({ ok: false }))
    await deleteReels([photo('a')], host)
    expect(lastToast()[0]).toBe("1 photo couldn't be deleted.")
  })

  it('Try again hands only the failed photos back', async () => {
    const { host } = setup(async (id) => ({ ok: id === 'p0' }))
    const failed = await deleteReels(reel(3), host)
    expect(host.retry).not.toHaveBeenCalled()
    const action = (lastToast()[1] as { action: { onClick: () => void } }).action
    action.onClick()
    expect(host.retry).toHaveBeenCalledWith(failed)
    expect(failed.map((p) => p.id)).toEqual(['p1', 'p2'])
  })

  it("sets the storage from the lowest count the service answered, after the failed photos are back", async () => {
    const photos = reel(3)
    const gates = new Map(photos.map((p) => [p.id, deferred<{ ok: boolean; current: number; max: number }>()]))
    const { host } = setup((id) => gates.get(id)!.promise)
    const done = deleteReels(photos, host)
    await act(async () => {})
    // Answered out of the order the service applied them.
    gates.get('p2')!.resolve({ ok: true, current: 97, max: 500 })
    gates.get('p0')!.resolve({ ok: true, current: 95, max: 500 })
    gates.get('p1')!.resolve({ ok: true, current: 96, max: 500 })
    await done
    expect(host.list.setStorage).toHaveBeenCalledTimes(1)
    expect(host.list.setStorage).toHaveBeenCalledWith(95, 500)
    expect(vi.mocked(host.list.settleRemoved).mock.invocationCallOrder[0]).toBeLessThan(vi.mocked(host.list.setStorage).mock.invocationCallOrder[0])
  })

  it('leaves the storage alone when no answer carried the counts', async () => {
    const { host } = setup(async () => ({ ok: true }))
    await deleteReels(reel(2), host)
    expect(host.list.setStorage).not.toHaveBeenCalled()
  })

  it('keeps going when a delete rejects, counting it as failed', async () => {
    const boom = new Error('bridge gone')
    expectConsoleOutput('warn', [['[gallery] delete failed', boom]])
    const { host } = setup(async (id) => {
      if (id === 'p1') throw boom
      return { ok: true, current: 1, max: 500 }
    })
    const failed = await deleteReels(reel(3), host)
    expect(failed.map((p) => p.id)).toEqual(['p1'])
    expect(host.list.settleRemoved).toHaveBeenCalledWith(expect.anything(), new Set(['p1']))
  })

  it('stops after a run of failures, and what it did not try comes back as failed with Try again', async () => {
    const del = vi.fn(async () => ({ ok: false }))
    const { host } = setup(del)
    const failed = await deleteReels(reel(40), host)
    expect(failed).toHaveLength(40)
    // The four lanes finish what they had started when the run reached its end.
    expect(del.mock.calls.length).toBeGreaterThanOrEqual(REEL_BATCH_STOP_AFTER)
    expect(del.mock.calls.length).toBeLessThan(REEL_BATCH_STOP_AFTER + 4)
    expect(lastToast()[0]).toBe("40 photos couldn't be deleted.")
    expect(lastToast()[1]).toMatchObject({ action: { label: 'Try again' } })
  })

  it('keeps going through failures that are not in a row', async () => {
    const del = vi.fn(async (id: string) => ({ ok: Number(id.slice(1)) % 2 === 0 }))
    const { host } = setup(del)
    const failed = await deleteReels(reel(40), host)
    expect(del).toHaveBeenCalledTimes(40)
    expect(failed).toHaveLength(20)
  })

  it('does nothing for no photos', async () => {
    const { host } = setup(async () => ({ ok: true }))
    expect(await deleteReels([], host)).toEqual([])
    expect(host.list.removeMany).not.toHaveBeenCalled()
    expect(showToast).not.toHaveBeenCalled()
  })
})

describe('a list that opens while a batch deletes', () => {
  const batchList = (): DeleteHost['list'] => ({
    removeMany: vi.fn(() => ({ epoch: 0, entries: [] })),
    settleOne: vi.fn(),
    settleRemoved: vi.fn(),
    setStorage: vi.fn()
  })

  it('hides the photos still being deleted, and is settled with the batch', async () => {
    const photos = reel(3)
    const gates = new Map(photos.map((p) => [p.id, deferred<{ ok: boolean; current?: number; max?: number }>()]))
    const host: DeleteHost = { del: (id) => gates.get(id)!.promise, list: batchList(), retry: vi.fn(), current: () => true }
    const done = deleteReels(photos, host)
    await act(async () => {})
    gates.get('p0')!.resolve({ ok: true, current: 2, max: 1000 })
    await act(async () => {})

    const lobby = batchList()
    followReelBatches(lobby)
    followReelBatches(lobby)
    // Only the photos with no answer yet, kept out of pages it has not read either; once.
    expect(lobby.removeMany).toHaveBeenCalledTimes(1)
    expect(lobby.removeMany).toHaveBeenCalledWith(['p1', 'p2'], true)

    gates.get('p1')!.resolve({ ok: true, current: 1, max: 1000 })
    gates.get('p2')!.resolve({ ok: false })
    await act(async () => {
      await done
    })
    expect(lobby.settleOne).toHaveBeenCalledWith('p1')
    expect(lobby.settleOne).not.toHaveBeenCalledWith('p2')
    expect(lobby.settleRemoved).toHaveBeenCalledWith({ epoch: 0, entries: [] }, new Set(['p2']))
    expect(lobby.setStorage).toHaveBeenCalledWith(1, 1000)
    expect(host.list.settleRemoved).toHaveBeenCalledWith(expect.anything(), new Set(['p2']))
  })

  it('follows nothing once the batch is over', async () => {
    const host: DeleteHost = { del: async () => ({ ok: true }), list: batchList(), retry: vi.fn(), current: () => true }
    await deleteReels(reel(2), host)
    const lobby = batchList()
    followReelBatches(lobby)
    expect(lobby.removeMany).not.toHaveBeenCalled()
  })

  it('does not follow the batch twice from the list that started it', async () => {
    const gate = deferred<{ ok: boolean }>()
    const host: DeleteHost = { del: () => gate.promise, list: batchList(), retry: vi.fn(), current: () => true }
    const done = deleteReels(reel(1), host)
    await act(async () => {})
    followReelBatches({ ...host.list })
    expect(host.list.removeMany).toHaveBeenCalledTimes(1)
    gate.resolve({ ok: true })
    await act(async () => {
      await done
    })
  })
})

describe('the batch lock', () => {
  it('is busy while a batch runs, and free after it ends or fails', async () => {
    const { result } = renderHook(() => useReelBatchBusy())
    expect(result.current).toBe(false)

    const gate = deferred<{ ok: boolean }>()
    const host: DeleteHost = {
      del: () => gate.promise,
      list: { removeMany: vi.fn(() => ({ epoch: 0, entries: [] })), settleOne: vi.fn(), settleRemoved: vi.fn(), setStorage: vi.fn() },
      retry: vi.fn(),
      current: () => true
    }
    let done!: ReturnType<typeof deleteReels>
    act(() => {
      done = deleteReels(reel(1), host)
    })
    await act(async () => {})
    expect(result.current).toBe(true)
    gate.resolve({ ok: true })
    await act(async () => {
      await done
    })
    expect(result.current).toBe(false)

    const broken: DeleteHost = {
      ...host,
      list: {
        ...host.list,
        removeMany: () => {
          throw new Error('list gone')
        }
      }
    }
    await act(async () => {
      await expect(deleteReels(reel(1), broken)).rejects.toThrow('list gone')
    })
    expect(result.current).toBe(false)
  })
})

/** The zip's file names, in order, from its central directory. */
async function zipNames(zip: Blob): Promise<string[]> {
  const raw = new Uint8Array(await zip.arrayBuffer())
  const view = new DataView(raw.buffer)
  const end = raw.length - 22
  const names: string[] = []
  let at = view.getUint32(end + 16, true)
  for (let i = 0; i < view.getUint16(end + 10, true); i++) {
    const length = view.getUint16(at + 28, true)
    names.push(new TextDecoder().decode(raw.subarray(at + 46, at + 46 + length)))
    at += 46 + length
  }
  return names
}

/** A jsdom blob answers `fetch`, as a Node `Response` would not take one. */
const okBody = (text = 'jpeg'): { ok: true; status: 200; blob: () => Promise<Blob> } => ({ ok: true, status: 200, blob: async () => new Blob([text]) })

describe('downloadReels', () => {
  const saves: Array<{ blob: Blob; name: string }> = []
  beforeEach(() => {
    saves.length = 0
    URL.createObjectURL = vi.fn((blob: Blob | MediaSource) => {
      saves.push({ blob: blob as Blob, name: '' })
      return 'blob:cef://localhost/zip'
    })
    // jsdom cannot follow the download link
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      saves[saves.length - 1].name = this.download
    })
  })

  it('reads four at a time and saves one zip named for today', async () => {
    vi.useFakeTimers({ toFake: ['Date'] })
    vi.setSystemTime(new Date(2026, 11, 3, 9, 30))
    const photos = reel(6)
    const gates = photos.map(() => deferred<ReturnType<typeof okBody>>())
    let at = 0
    let active = 0
    let most = 0
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => {
        const gate = gates[at++]
        active += 1
        most = Math.max(most, active)
        const res = await gate.promise
        active -= 1
        return res
      })
    )
    const done = downloadReels(photos)
    await act(async () => {})
    expect(active).toBe(4)
    expect(lastToast()[0]).toBe(REEL_MESSAGES.downloading(0, 6))
    for (const gate of gates) {
      gate.resolve(okBody())
      await act(async () => {})
    }
    await done
    expect(most).toBe(4)
    expect(saves).toHaveLength(1)
    expect(saves[0].name).toBe('decentraland-photos-2026-12-03.zip')
    expect(await zipNames(saves[0].blob)).toEqual(photos.map((p) => `${p.id}.jpg`))
    expect(lastToast()[0]).toBe(REEL_MESSAGES.downloadedMany(6))
    expect(lastToast()[1]).toMatchObject({ key: 'camera-reel-download', duration: 3000 })
    expect(messages()).toContain(REEL_MESSAGES.downloading(6, 6))
  })

  it('leaves out the photos that failed and says how many were skipped', async () => {
    const failure = new Error('HTTP 404')
    expectConsoleOutput('warn', [
      ['[gallery] photo download failed', failure],
      ['[gallery] photo download failed', failure]
    ])
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => (url.endsWith('/p1.jpg') || url.endsWith('/p3.jpg') ? { ok: false, status: 404, body: { cancel: vi.fn(async () => {}) } } : okBody()))
    )
    await downloadReels(reel(5))
    expect(await zipNames(saves[0].blob)).toEqual(['p0.jpg', 'p2.jpg', 'p4.jpg'])
    expect(lastToast()[0]).toBe(REEL_MESSAGES.downloadedSome(3, 2))
  })

  it('saves nothing when every photo fails', async () => {
    expectConsoleOutput('warn', [
      ['[gallery] photo download failed', new Error('offline')],
      ['[gallery] photo download failed', new Error('offline')]
    ])
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new Error('offline'))))
    await downloadReels(reel(2))
    expect(saves).toHaveLength(0)
    expect(lastToast()[0]).toBe(REEL_MESSAGES.downloadedNone)
    expect(lastToast()[1]).toMatchObject({ tone: 'error', duration: 3000 })
    expect(sent()).not.toContain('download_photo')
  })

  it("keeps the gallery's order whatever order the reads end in, and renames a repeated file name", async () => {
    const photos = [photo('a', 'https://img/one.jpg'), photo('b', 'https://img/two.jpg'), photo('c', 'https://other/one.jpg')]
    const gates = new Map(photos.map((p) => [p.url, deferred<ReturnType<typeof okBody>>()]))
    vi.stubGlobal('fetch', vi.fn((url: string) => gates.get(url)!.promise))
    const done = downloadReels(photos)
    await act(async () => {})
    for (const p of [...photos].reverse()) {
      gates.get(p.url)!.resolve(okBody(p.id))
      await act(async () => {})
    }
    await done
    expect(await zipNames(saves[0].blob)).toEqual(['one.jpg', 'two.jpg', 'one (2).jpg'])
  })

  it('ends every entry in an extension when the link has none, by the image type', async () => {
    const photos = [photo('a', 'https://img/800'), photo('b', 'https://img/800'), photo('c', 'https://img/png-one'), photo('d', 'https://img/real.jpeg')]
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => ({ ok: true, status: 200, blob: async () => new Blob(['x'], { type: url.endsWith('png-one') ? 'image/png' : 'image/jpeg' }) }))
    )
    await downloadReels(photos)
    expect(await zipNames(saves[0].blob)).toEqual(['800.jpg', '800 (2).jpg', 'png-one.png', 'real.jpeg'])
  })

  it('names every entry inside the zip, whatever the link decodes to', async () => {
    const photos = [
      photo('a', 'https://img/..%2F..%2Fescape.jpg'),
      photo('b', 'https://img/C%3A%5Cwin%5Cbad.jpg'),
      photo('c', 'https://img/n%00ul%3F%3Cl%3E.jpg'),
      photo('d', 'https://img/..'),
      photo('e', 'https://img/%2E%2E')
    ]
    vi.stubGlobal('fetch', vi.fn(async () => okBody()))
    await downloadReels(photos)
    expect(await zipNames(saves[0].blob)).toEqual(['escape.jpg', 'bad.jpg', 'null.jpg', 'photo.jpg', 'photo (2).jpg'])
  })

  it('renames names that differ only in case, which Windows and macOS would extract over each other', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => okBody()))
    await downloadReels([photo('a', 'https://img/Shot.jpg'), photo('b', 'https://other/shot.JPG')])
    expect(await zipNames(saves[0].blob)).toEqual(['Shot.jpg', 'shot (2).JPG'])
  })

  it('holds the batch lock while one photo saves, and counts it once', async () => {
    const { result } = renderHook(() => useReelBatchBusy())
    const gate = deferred<ReturnType<typeof okBody>>()
    vi.stubGlobal('fetch', vi.fn(() => gate.promise))
    let done!: ReturnType<typeof downloadOneReel>
    act(() => {
      done = downloadOneReel(photo('a'))
    })
    await act(async () => {})
    expect(result.current).toBe(true)
    gate.resolve(okBody())
    await act(async () => {
      await done
    })
    expect(result.current).toBe(false)
    expect(saves).toHaveLength(1)
    expect(sent().filter((e) => e === 'download_photo')).toHaveLength(1)
  })

  it('stops reading after a run of failures and saves nothing when none was read', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const fetch = vi.fn(async () => ({ ok: false, status: 503, body: null }))
    vi.stubGlobal('fetch', fetch)
    await downloadReels(reel(40))
    expect(fetch.mock.calls.length).toBeGreaterThanOrEqual(REEL_BATCH_STOP_AFTER)
    expect(fetch.mock.calls.length).toBeLessThan(REEL_BATCH_STOP_AFTER + 4)
    expect(warn).toHaveBeenCalledTimes(fetch.mock.calls.length)
    expect(saves).toHaveLength(0)
    expect(lastToast()[0]).toBe(REEL_MESSAGES.downloadedNone)
  })

  it('counts download_photo once for each photo in the zip', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => okBody()))
    await downloadReels(reel(3))
    expect(sent().filter((e) => e === 'download_photo')).toHaveLength(3)
  })

  it('does not count the photos left out of the zip', async () => {
    expectConsoleOutput('warn', [['[gallery] photo download failed', new Error('HTTP 500')]])
    vi.stubGlobal('fetch', vi.fn(async (url: string) => (url.endsWith('/p0.jpg') ? { ok: false, status: 500, body: null } : okBody())))
    await downloadReels(reel(3))
    expect(sent().filter((e) => e === 'download_photo')).toHaveLength(2)
  })

  describe('on native', () => {
    const emit = vi.fn()
    beforeEach(() => {
      emit.mockReset()
      ;(window as { cef?: unknown }).cef = { emit, listen: (id: string, cb: Listener) => listeners.set(id, cb) }
      vi.stubGlobal('fetch', vi.fn(async () => okBody()))
    })

    it("waits for the engine's report, and the toast names the folder", async () => {
      const done = downloadReels(reel(2))
      await vi.waitFor(() => expect(URL.createObjectURL).toHaveBeenCalled())
      expect(sent()).not.toContain('download_photo')
      expect(lastToast()[0]).toBe(REEL_MESSAGES.downloading(2, 2))
      listeners.get('download')?.(JSON.stringify({ url: 'blob:cef://localhost/zip', ok: true, dir: '/home/ada/Downloads' }))
      await done
      expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:cef://localhost/zip')
      expect(sent().filter((e) => e === 'download_photo')).toHaveLength(2)
      expect(lastToast()[1]).toMatchObject({ duration: 3000 })
      render(lastToast()[0] as ReactElement)
      expect(screen.getByText(REEL_MESSAGES.downloadedMany(2))).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Open /home/ada/Downloads' })).toBeInTheDocument()
    })

    it('reports a zip the engine refused, and counts nothing', async () => {
      expectConsoleOutput('warn', [['[gallery] download failed', new Error('the engine did not save the file')]])
      const done = downloadReels(reel(2))
      await vi.waitFor(() => expect(URL.createObjectURL).toHaveBeenCalled())
      listeners.get('download')?.(JSON.stringify({ url: 'blob:cef://localhost/zip', ok: false }))
      await done
      expect(lastToast()[0]).toBe(REEL_MESSAGES.failure)
      expect(lastToast()[1]).toMatchObject({ tone: 'error' })
      expect(sent()).not.toContain('download_photo')
    })
  })
})
