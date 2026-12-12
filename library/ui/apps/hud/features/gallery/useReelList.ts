// The next page starts at the number of photos held, not the last offset plus the page size: a
// delete shifts the reel, and the fixed step would skip a photo.

import { useCallback, useEffect, useRef, useState } from 'react'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import type { ReelPage } from '../session/useEngineSession'

const REEL_PAGE_SIZE = 100
const REEL_LOAD_MORE_THRESHOLD = 12

export interface ReelList {
  photos: GalleryPhoto[]
  /** Photos in the reel in all, and the owner's storage limit, as the last page reported them. */
  total: number
  max: number
  loaded: boolean
  /** Every page is held: nothing is left to load. */
  done: boolean
  /** The last page asked for failed. Paging waits for `retry` rather than ask again on every scroll. */
  error: boolean
  retry: () => void
  loadMore: (lastVisibleIndex: number) => void
  /** Drop a photo (deleted, or made private on a public reel); returns where it was, or -1. */
  remove: (id: string) => number
  /** Put a dropped photo back at `index` (a write that dropped it first failed). */
  restore: (photo: GalleryPhoto, index: number) => void
  /** Drop several photos at once, before the service has deleted them. With `unheld`, ids not held yet
   *  are kept out of later pages too: a list that opens while another one's batch is still deleting. */
  removeMany: (ids: string[], unheld?: boolean) => RemovedPhotos
  /** The service has deleted this photo of an open batch: its count no longer includes it. */
  settleOne: (id: string) => void
  /** The batch `removeMany` opened is over: `failed` come back where they were. */
  settleRemoved: (removed: RemovedPhotos, failed: ReadonlySet<string>) => void
  /** Load every remaining page: the ids held when done; `failed` when a page failed; `reset` when the
   *  list was read again or left meanwhile, which is not a failure. */
  loadAll: () => Promise<LoadAllResult>
  setPublic: (id: string, isPublic: boolean) => void
  setStorage: (total: number, max: number) => void
}

export type LoadAllResult = { ids: string[] } | 'failed' | 'reset'

export interface RemovedPhotos {
  epoch: number
  /** In list order. */
  entries: Array<{ photo: GalleryPhoto; index: number }>
  /** Ids kept out of pages without being held (`removeMany`'s `unheld`). */
  unheld?: string[]
}

const FAILED_PAGE: ReelPage = { ok: false, photos: [], total: 0, max: 0 }

export function useReelList(key: string | null, fetchPage: (offset: number, limit: number) => Promise<ReelPage>): ReelList {
  const [photos, setPhotos] = useState<GalleryPhoto[]>([])
  const [storage, setStorageState] = useState({ total: 0, max: 0 })
  const [loaded, setLoaded] = useState(false)
  const [error, setError] = useState(false)
  const [done, setDone] = useState(false)
  // Read synchronously by loadMore, which the grid calls on every scroll. `ids` are the photos held:
  // a page that repeats one (the reel shifted under it) adds it once, and only new photos advance
  // the offset.
  // `epoch` counts resets, so a batch started before one knows the list was read again. `open` is the
  // removal batches not yet settled and `gone` the ids they removed: a page read before the service
  // applied the deletes still lists them. `pending` is those of them not yet answered as deleted (the
  // service may still count them), and `stalled` a page that held only such photos. `stale` is a full
  // page that brought nothing new with no batch open to wait for: asking again from the same offset
  // would get the same page.
  const state = useRef({
    generation: 0,
    epoch: 0,
    open: 0,
    loading: false,
    done: false,
    failed: false,
    stalled: false,
    stale: false,
    unmounted: false,
    count: 0,
    ids: new Set<string>(),
    gone: new Set<string>(),
    pending: new Set<string>()
  })
  const fetchRef = useRef(fetchPage)
  fetchRef.current = fetchPage
  const keyRef = useRef(key)
  keyRef.current = key
  // `loadAll` sleeps here until a page settles, the batch it waits for settles, or the list is reset.
  const waiters = useRef<Array<() => void>>([])
  const wake = useCallback(() => {
    const woken = waiters.current
    waiters.current = []
    for (const resolve of woken) resolve()
  }, [])

  const load = useCallback(() => {
    const s = state.current
    if (s.loading || s.done || s.stalled) return
    s.loading = true
    s.failed = false
    s.stale = false
    setError(false)
    // A retried first page shows the spinner again, not the empty reel.
    if (s.count === 0) setLoaded(false)
    const generation = s.generation
    const settle = (page: ReelPage): void => {
      if (generation !== s.generation) return
      s.loading = false
      if (page.ok) {
        const fresh = page.photos.filter((p) => !s.ids.has(p.id) && !s.gone.has(p.id))
        for (const p of fresh) s.ids.add(p.id)
        s.count += fresh.length
        // A short page is judged by what the service sent: photos it sent without a url are dropped,
        // and would make a full page look like the last one.
        s.done = s.count >= page.total || (page.received ?? page.photos.length) < REEL_PAGE_SIZE
        // While a batch is open, a full page of photos already held or being deleted would come back the
        // same on every ask: wait for the batch to settle instead.
        s.stalled = !s.done && s.open > 0 && fresh.length === 0
        s.stale = !s.done && !s.stalled && fresh.length === 0
        setPhotos((list) => [...list, ...fresh])
        setDone(s.done)
        // The service still counts the photos whose delete it has yet to answer.
        setStorageState({ total: Math.max(0, page.total - s.pending.size), max: page.max })
      } else {
        s.failed = true
        setError(true)
      }
      setLoaded(true)
      wake()
    }
    void fetchRef.current(s.count, REEL_PAGE_SIZE).then(settle, (e: unknown) => {
      console.warn('[gallery] reel page failed', e)
      settle(FAILED_PAGE)
    })
  }, [wake])

  const reset = useCallback(() => {
    const s = state.current
    s.generation += 1
    s.epoch += 1
    s.loading = false
    s.done = false
    s.failed = false
    s.stalled = false
    s.stale = false
    s.count = 0
    s.ids = new Set()
    setPhotos([])
    setStorageState({ total: 0, max: 0 })
    setLoaded(false)
    setError(false)
    setDone(false)
    wake()
    if (keyRef.current != null) load()
  }, [load, wake])

  // Leaving (the lobby's gallery unmounts) ends what is waiting on the list, as a reset does, and
  // drops the page on its way.
  useEffect(() => {
    const s = state.current
    s.unmounted = false
    return () => {
      s.unmounted = true
      s.generation += 1
      s.epoch += 1
      wake()
    }
  }, [wake])

  useEffect(() => {
    reset()
  }, [key, reset])

  const loadMore = useCallback(
    (lastVisibleIndex: number) => {
      const s = state.current
      if (s.failed || s.count - lastVisibleIndex >= REEL_LOAD_MORE_THRESHOLD) return
      load()
    },
    [load]
  )

  const photosRef = useRef(photos)
  photosRef.current = photos
  const remove = useCallback(
    (id: string): number => {
      const s = state.current
      if (!s.ids.has(id)) return -1
      const index = photosRef.current.findIndex((p) => p.id === id)
      s.ids.delete(id)
      s.count -= 1
      setPhotos((list) => list.filter((p) => p.id !== id))
      setStorageState((st) => ({ ...st, total: Math.max(0, st.total - 1) }))
      // A page already on its way asked from the old offset; if the service applied this removal
      // first, that page starts one photo late and skips one. Ask again from the corrected offset.
      if (s.loading) {
        s.generation += 1
        s.loading = false
        load()
      }
      return index
    },
    [load]
  )

  const restore = useCallback((photo: GalleryPhoto, index: number) => {
    const s = state.current
    if (s.ids.has(photo.id)) return
    s.ids.add(photo.id)
    s.count += 1
    setPhotos((list) => {
      const at = index < 0 ? list.length : Math.min(index, list.length)
      return [...list.slice(0, at), photo, ...list.slice(at)]
    })
    setStorageState((st) => ({ ...st, total: st.total + 1 }))
  }, [])

  const removeMany = useCallback(
    (ids: string[], unheld = false): RemovedPhotos => {
      const s = state.current
      const want = new Set(ids.filter((id) => s.ids.has(id)))
      const entries: RemovedPhotos['entries'] = []
      photosRef.current.forEach((photo, index) => {
        if (want.has(photo.id)) entries.push({ photo, index })
      })
      for (const id of want) s.ids.delete(id)
      for (const id of unheld ? ids : want) {
        s.gone.add(id)
        s.pending.add(id)
      }
      s.count -= want.size
      s.open += 1
      setPhotos((list) => list.filter((p) => !want.has(p.id)))
      setStorageState((st) => ({ ...st, total: Math.max(0, st.total - want.size) }))
      // As `remove` does, once for the whole batch: a page on its way asked from the old offset.
      if (want.size > 0 && s.loading) {
        s.generation += 1
        s.loading = false
        load()
      }
      return unheld ? { epoch: s.epoch, entries, unheld: ids.filter((id) => !want.has(id)) } : { epoch: s.epoch, entries }
    },
    [load]
  )

  // A page read after this answer no longer counts the photo, so it stops being taken off the total. A
  // failed delete stays pending: the photo is still hidden until the batch puts it back.
  const settleOne = useCallback((id: string): void => {
    state.current.pending.delete(id)
  }, [])

  const settleRemoved = useCallback(
    (removed: RemovedPhotos, failed: ReadonlySet<string>): void => {
      const s = state.current
      s.open = Math.max(0, s.open - 1)
      for (const { photo } of removed.entries) s.pending.delete(photo.id)
      for (const id of removed.unheld ?? []) s.pending.delete(id)
      for (const id of failed) {
        s.gone.delete(id)
        s.pending.delete(id)
      }
      // The page that found nothing but these photos can be asked again now, and so can whoever scrolls.
      const resume = s.stalled && s.open === 0
      if (resume) s.stalled = false
      if (s.unmounted) return
      // A failed photo with no place to go back to was kept out of pages without being held (`unheld`):
      // only a fresh read shows it.
      const placeless = [...failed].some((id) => !s.ids.has(id) && !removed.entries.some((e) => e.photo.id === id))
      if ((failed.size > 0 && removed.epoch !== s.epoch) || placeless) {
        // The list was read again meanwhile, while these ids were still hidden: read it once more.
        if (keyRef.current != null) reset()
        return
      }
      // Each failed photo goes back where it was, past the removed ones before it that stay removed.
      let staying = 0
      const back: Array<{ photo: GalleryPhoto; at: number }> = []
      for (const { photo, index } of removed.entries) {
        if (!failed.has(photo.id)) staying += 1
        else if (!s.ids.has(photo.id)) back.push({ photo, at: index - staying })
      }
      if (back.length > 0) {
        for (const { photo } of back) s.ids.add(photo.id)
        s.count += back.length
        setPhotos((list) => {
          const next = [...list]
          for (const { photo, at } of back) next.splice(Math.min(at, next.length), 0, photo)
          return next
        })
        setStorageState((st) => ({ ...st, total: st.total + back.length }))
      }
      if (resume) {
        if (keyRef.current != null) load()
        wake()
      }
    },
    [reset, load, wake]
  )

  const loadAll = useCallback(async (): Promise<LoadAllResult> => {
    const s = state.current
    const epoch = s.epoch
    for (;;) {
      if (s.epoch !== epoch) return 'reset'
      // The ids come from the ref: React has not rendered the last page when this resolves.
      if (s.done) return { ids: [...s.ids] }
      load() // no-op while a page is on its way or waits for a batch; asks again after a failure
      await new Promise<void>((resolve) => waiters.current.push(resolve))
      if (s.epoch !== epoch) return 'reset'
      if (s.failed) return 'failed'
      // No progress and nothing to wait for: the next ask would be the same page.
      if (s.stale) return 'failed'
    }
  }, [load])

  const setPublic = useCallback((id: string, isPublic: boolean) => {
    setPhotos((list) => list.map((p) => (p.id === id ? { ...p, isPublic } : p)))
  }, [])

  const setStorage = useCallback((total: number, max: number) => setStorageState({ total, max }), [])

  return { photos, total: storage.total, max: storage.max, loaded, done, error, retry: load, loadMore, remove, restore, removeMany, settleOne, settleRemoved, loadAll, setPublic, setStorage }
}
