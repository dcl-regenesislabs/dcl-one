// Deleting and downloading several photos. Plain functions over the session's delete, the toast store
// and the browser, not the gallery component: a batch the player started runs to its end after the
// gallery closes, and its toast says how it went.

import { createElement, useSyncExternalStore } from 'react'
import { track } from '@explorer-core/lib/analytics'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import { dismissToast, showToast } from '../../design'
import { photoTime, type ReelWrite } from '../session/useEngineSession'
import { DownloadedToast } from './DownloadedToast'
import { REEL_MESSAGES, downloadReel, fetchReelBlob, reelFileName, reelToastIcon, reelToastPlace, reelZipName, saveBlob, withImageExtension } from './reelActions'
import type { ReelList, RemovedPhotos } from './useReelList'
import { ZIP_MAX_BYTES, ZIP_MAX_ENTRIES, crc32, zipStore, type ZipEntry } from './zipStore'

export const REEL_BATCH_LIMIT = 4
/** Above this many photos the player is asked before the zip is built. */
export const ZIP_WARN_OVER = 300

const PHOTO_FETCH_TIMEOUT_MS = 60_000
const RESULT_TOAST_MS = 3000
// Each batch has its own toast: the single-photo toasts share one key and would replace a progress count.
const DELETE_TOAST = 'camera-reel-delete'
const DOWNLOAD_TOAST = 'camera-reel-download'
// A zip entry's header and name, counted against the zip's size limit.
const ENTRY_OVERHEAD = 512
const NATIVE_SAVE_BASE_MS = 30_000
const NATIVE_SAVE_MS_PER_MB = 100
// The zip's blob is released a minute after the save starts, long enough for the browser to read it.
const ZIP_REVOKE_AFTER_MS = 60_000

/** Runs `work` over `items`, at most `limit` at a time. `work` must not throw. */
export async function inLanes<T>(items: readonly T[], limit: number, work: (item: T) => Promise<void>): Promise<void> {
  let next = 0
  const lane = async (): Promise<void> => {
    while (next < items.length) await work(items[next++])
  }
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, lane))
}

// A batch is running: the gallery's Download and Delete wait for it. Module state, so a gallery
// reopened (or the lobby's, remounted) mid-batch still knows.
let running = 0
const listeners = new Set<() => void>()
const subscribe = (cb: () => void): (() => void) => {
  listeners.add(cb)
  return () => listeners.delete(cb)
}
function setRunning(delta: number): void {
  running += delta
  listeners.forEach((l) => l())
}

export function useReelBatchBusy(): boolean {
  return useSyncExternalStore(subscribe, () => running > 0)
}

/** This many failures in a row end a batch: the service is down or hung, and with a minute's timeout
 *  per photo the rest would hold the Gallery for hours. What was not tried counts as failed. */
export const REEL_BATCH_STOP_AFTER = 8

export type BatchList = Pick<ReelList, 'removeMany' | 'settleOne' | 'settleRemoved' | 'setStorage'>

// Delete batches still running, with the photos they have no answer for yet and every list that hides
// them: the one that started the batch, and any Gallery opened since (the lobby's mounts a new list).
interface RunningDelete {
  unanswered: Set<string>
  lists: Array<{ list: BatchList; removed: RemovedPhotos }>
}
const runningDeletes = new Set<RunningDelete>()

/** A Gallery list that opens while a batch deletes keeps the photos it has no answer for out of view,
 *  and is settled with the batch. Asking again for a list already following is a no-op. */
export function followReelBatches(list: BatchList): void {
  for (const batch of runningDeletes) {
    if (batch.unanswered.size === 0 || batch.lists.some((l) => l.list.removeMany === list.removeMany)) continue
    batch.lists.push({ list, removed: list.removeMany([...batch.unanswered], true) })
  }
}

export interface DeleteHost {
  del: (id: string) => Promise<ReelWrite>
  list: BatchList
  /** Runs the failed photos again (the toast's Try again). */
  retry: (failed: GalleryPhoto[]) => void
  /** Whether the list that started the batch is still the one on screen. A Try again for a list that
   *  was left would reach nothing, so the toast then offers none. */
  current: () => boolean
}

// The delete toast now offers Try again, which a Gallery that closes must take down.
let retryOffered = false

/** Takes down the delete toast if it offers Try again, as the Gallery that could run it closes. A
 *  batch still counting keeps its toast. */
export function dismissDeleteRetry(): void {
  if (!retryOffered) return
  retryOffered = false
  dismissToast(DELETE_TOAST)
}

/** The photos leave the list at once and come back if their delete fails. Resolves the photos that failed. */
export async function deleteReels(photos: readonly GalleryPhoto[], host: DeleteHost): Promise<GalleryPhoto[]> {
  const n = photos.length
  if (n === 0) return []
  setRunning(1)
  const batch: RunningDelete = { unanswered: new Set(photos.map((p) => p.id)), lists: [] }
  try {
    batch.lists.push({ list: host.list, removed: host.list.removeMany(photos.map((p) => p.id)) })
    runningDeletes.add(batch)
    const progress = (settled: number): void => {
      retryOffered = false
      showToast(REEL_MESSAGES.deleting(settled, n), { key: DELETE_TOAST, duration: null, busy: true, at: reelToastPlace() })
    }
    progress(0)

    const failed: GalleryPhoto[] = []
    // With several deletes in flight the answers can come back in another order than the service
    // applied them. The count only falls during a batch, so the lowest one is the latest state.
    const storage: { current?: number; max?: number } = {}
    let settled = 0
    let inARow = 0
    await inLanes(photos, REEL_BATCH_LIMIT, async (photo) => {
      const r: ReelWrite =
        inARow >= REEL_BATCH_STOP_AFTER
          ? { ok: false }
          : await host.del(photo.id).catch((e: unknown): ReelWrite => {
              console.warn('[gallery] delete failed', e)
              return { ok: false }
            })
      batch.unanswered.delete(photo.id)
      if (!r.ok) {
        inARow += 1
        failed.push(photo)
      } else {
        inARow = 0
        for (const { list } of batch.lists) list.settleOne(photo.id)
        track('delete_photo')
        if (r.current != null && r.max != null && (storage.current == null || r.current < storage.current)) {
          storage.current = r.current
          storage.max = r.max
        }
      }
      progress(++settled)
    })

    // The failed photos are back first: the service's count is the truth after them.
    runningDeletes.delete(batch)
    const failedIds = new Set(failed.map((p) => p.id))
    for (const { list, removed } of batch.lists) {
      list.settleRemoved(removed, failedIds)
      if (storage.current != null && storage.max != null) list.setStorage(storage.current, storage.max)
    }

    retryOffered = false
    if (failed.length === 0) {
      showToast(n === 1 ? REEL_MESSAGES.deleted : REEL_MESSAGES.deletedMany(n), {
        key: DELETE_TOAST,
        duration: RESULT_TOAST_MS,
        icon: reelToastIcon('default'),
        at: reelToastPlace()
      })
    } else {
      retryOffered = host.current()
      showToast(REEL_MESSAGES.deleteFailed(failed.length), {
        key: DELETE_TOAST,
        duration: null,
        tone: 'error',
        icon: reelToastIcon('error'),
        dismissible: true,
        action: retryOffered ? { label: 'Try again', onClick: () => host.retry(failed) } : undefined,
        at: reelToastPlace()
      })
    }
    return failed
  } finally {
    runningDeletes.delete(batch)
    setRunning(-1)
  }
}

/** A zip entry name that stays in the folder it is extracted to: no path, no characters Windows refuses. */
export function safeEntryName(name: string): string {
  const base = name.slice(Math.max(name.lastIndexOf('/'), name.lastIndexOf('\\')) + 1)
  // eslint-disable-next-line no-control-regex
  const clean = base.replace(/[\u0000-\u001f\u007f:*?"<>|]/g, '').trim()
  return clean === '' || /^\.+$/.test(clean) ? 'photo' : clean
}

/** Names a repeated file ` (2)`, ` (3)` before its extension. Names that differ only in case count as
 *  repeated: Windows and macOS would extract them over each other. */
function uniqueName(name: string, used: Set<string>): string {
  const key = (s: string): string => s.normalize('NFC').toLowerCase()
  let candidate = name
  if (used.has(key(candidate))) {
    const dot = name.lastIndexOf('.')
    const stem = dot > 0 ? name.slice(0, dot) : name
    const ext = dot > 0 ? name.slice(dot) : ''
    for (let i = 2; used.has(key(candidate)); i++) candidate = `${stem} (${i})${ext}`
  }
  used.add(key(candidate))
  return candidate
}

/** One photo, saved as itself. It holds the batch lock like a zip does, so Download stays disabled until
 *  the save ends and a second press can't save it twice. */
export async function downloadOneReel(photo: GalleryPhoto): Promise<void> {
  setRunning(1)
  try {
    if (await downloadReel(photo.url)) track('download_photo')
  } finally {
    setRunning(-1)
  }
}

/** One zip of the photos' full images, in the order given. Photos that can't be read are left out. */
export async function downloadReels(photos: readonly GalleryPhoto[]): Promise<void> {
  const n = photos.length
  if (n === 0) return
  setRunning(1)
  try {
    const progress = (settled: number): void =>
      showToast(REEL_MESSAGES.downloading(settled, n), { key: DOWNLOAD_TOAST, duration: null, busy: true, at: reelToastPlace() })
    progress(0)

    // By position, so the zip keeps the gallery's order whatever order the reads end in.
    const slots: Array<{ photo: GalleryPhoto; data: Blob; crc: number } | null> = photos.map(() => null)
    let bytes = 0
    let held = 0
    let settled = 0
    let inARow = 0
    await inLanes(photos.map((photo, at) => ({ photo, at })), REEL_BATCH_LIMIT, async ({ photo, at }) => {
      // After a run of failures the rest are skipped like photos that failed.
      if (inARow >= REEL_BATCH_STOP_AFTER) {
        progress(++settled)
        return
      }
      try {
        const data = await fetchReelBlob(photo.url, AbortSignal.timeout(PHOTO_FETCH_TIMEOUT_MS))
        inARow = 0
        const crc = crc32(new Uint8Array(await data.arrayBuffer()))
        // What the zip can't hold is skipped like a photo that failed.
        if (held < ZIP_MAX_ENTRIES && bytes + data.size + ENTRY_OVERHEAD <= ZIP_MAX_BYTES) {
          bytes += data.size + ENTRY_OVERHEAD
          held += 1
          slots[at] = { photo, data, crc }
        }
      } catch (e) {
        inARow += 1
        console.warn('[gallery] photo download failed', e)
      }
      progress(++settled)
    })

    const used = new Set<string>()
    const entries: ZipEntry[] = []
    for (const slot of slots) {
      if (slot == null) continue
      entries.push({
        name: uniqueName(withImageExtension(safeEntryName(reelFileName(slot.photo.url)), slot.data.type), used),
        data: slot.data,
        crc: slot.crc,
        modified: photoTime(slot.photo.dateTime) || Date.now()
      })
    }

    if (entries.length === 0) {
      showToast(REEL_MESSAGES.downloadedNone, { key: DOWNLOAD_TOAST, duration: RESULT_TOAST_MS, tone: 'error', icon: reelToastIcon('error'), at: reelToastPlace() })
      return
    }
    try {
      const { dir } = await saveBlob(zipStore(entries), reelZipName(), {
        nativeTimeoutMs: NATIVE_SAVE_BASE_MS + NATIVE_SAVE_MS_PER_MB * Math.ceil(bytes / 1_048_576),
        revokeAfterMs: ZIP_REVOKE_AFTER_MS
      })
      for (let i = 0; i < entries.length; i++) track('download_photo')
      const message = entries.length === n ? REEL_MESSAGES.downloadedMany(n) : REEL_MESSAGES.downloadedSome(entries.length, n - entries.length)
      showToast(dir == null ? message : createElement(DownloadedToast, { message, dir }), {
        key: DOWNLOAD_TOAST,
        duration: RESULT_TOAST_MS,
        icon: reelToastIcon('default'),
        at: reelToastPlace()
      })
    } catch (e) {
      console.warn('[gallery] download failed', e)
      showToast(REEL_MESSAGES.failure, { key: DOWNLOAD_TOAST, duration: RESULT_TOAST_MS, tone: 'error', icon: reelToastIcon('error'), at: reelToastPlace() })
    }
  } finally {
    setRunning(-1)
  }
}
