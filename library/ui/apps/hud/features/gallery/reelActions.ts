import { createElement, type ReactNode } from 'react'
import { showConfirm, showToast, topPopupOrder } from '../../design'
import { DownloadedToast } from './DownloadedToast'
import checkIcon from '../../assets/lobby/checkmark-icn-thin.png'
import warningIcon from '../../assets/startup/warning.png'
import { isNativeHud, serviceUrl } from '@hud-host'
import { cefDownloadOutcome } from '@explorer-core/lib/cefNativeBridge'
import { worldOfRealm } from '@explorer-core/features/lobby/goto'
import type { MapState, TravelOutcome } from '../session/useEngineSession'
import { MaskIcon } from '@dcl/one-ui'

export const REEL_MESSAGES = {
  shareToX: 'Happening right now in @decentraland.\n\nCome hang out 👋\n\n',
  deleted: 'Photo successfully deleted',
  updated: 'Photo successfully updated',
  downloaded: 'Photo successfully downloaded',
  linkCopied: 'Link copied!',
  failure: 'There was an error while trying to process your request. Please try again!',
  confirmDelete: 'Are you sure you want to permanently delete this photo?',
  confirmDeleteMany: (n: number) => `Are you sure you want to permanently delete ${n} photos?`,
  deletedMany: (n: number) => `${n} photos successfully deleted`,
  deleting: (done: number, of: number) => `Deleting ${done} of ${of}`,
  deleteFailed: (n: number) => (n === 1 ? "1 photo couldn't be deleted." : `${n} photos couldn't be deleted.`),
  downloading: (done: number, of: number) => `Downloading ${done} of ${of}`,
  downloadedMany: (n: number) => `${n} photos successfully downloaded`,
  downloadedSome: (n: number, skipped: number) => `${n} photos downloaded, ${skipped} skipped`,
  downloadedNone: 'None of the photos could be downloaded.',
  confirmLargeZip: (n: number) => `Download ${n} photos?`,
  largeZipBody: 'A download this large is built in memory first and can take a while.',
  loadAllFailed: "Couldn't load all your photos. Please try again!"
} as const

const TOAST_MS = 3000
const TOAST_KEY = 'camera-reel'
const NATIVE_DOWNLOAD_TIMEOUT_MS = 30_000

export type OpenExternalUrl = (url: string) => Promise<boolean>

export function reelToastIcon(tone: 'default' | 'error'): ReactNode {
  return tone === 'error' ? createElement(MaskIcon, { src: warningIcon, size: 24 }) : createElement(MaskIcon, { src: checkIcon, width: 24, height: 14 })
}

/** Where a notice's centre goes on the canvas: `y` from the screen's top edge, `dx` from its middle. */
export type ReelToastPlace = { y: number; dx?: number }
/** The Gallery page's notices sit on the middle of its header band. */
export const GALLERY_TOAST_PLACE: ReelToastPlace = { y: 104 }
/** The opened photo's notices sit 44px under the top of the photo, on the photo's middle. */
export const viewerToastPlace = (infoPanelOpen: boolean): ReelToastPlace => ({ y: 44, dx: infoPanelOpen ? -INFO_PANEL_WIDTH / 2 : 0 })
// The info panel's width: `.panel` in PhotoDetail.module.css.
const INFO_PANEL_WIDTH = 480

// The surfaces showing the camera reel, each with the popup it is (0 for a page under every popup). A notice goes
// to the place of the one on top; when what is on top names none (a passport or a dialog over the Gallery or
// over an opened photo, the lobby's Gallery) it joins the stack at the top of the screen.
const places: { place: ReelToastPlace; popup: number }[] = []

/**
 * Shows the camera reel's notices at `place` until the returned function is called, while the surface is on top:
 * `popup` is its place in the popup order (`topPopupOrder()` as it opened), 0 for a page.
 */
export function placeReelToasts(place: ReelToastPlace, popup = 0): () => void {
  const entry = { place, popup }
  places.push(entry)
  return () => {
    const i = places.indexOf(entry)
    if (i >= 0) places.splice(i, 1)
  }
}

/** Where a camera reel notice shown now goes; undefined for the stack at the top of the screen. */
export function reelToastPlace(): ReelToastPlace | undefined {
  const top = topPopupOrder()
  for (let i = places.length - 1; i >= 0; i--) if (places[i].popup === top) return places[i].place
  return undefined
}

export function reelToast(content: ReactNode, tone: 'default' | 'error' = 'default'): void {
  showToast(content, { duration: TOAST_MS, tone, key: TOAST_KEY, icon: reelToastIcon(tone), at: reelToastPlace() })
}

/** A web page outside the HUD: the engine opens it on native, where the HUD has no tabs. */
export function openExternal(url: string, openExternalUrl?: OpenExternalUrl): void {
  if (isNativeHud() && openExternalUrl != null) void openExternalUrl(url)
  else window.open(url, '_blank', 'noopener')
}

function reelLink(id: string): string {
  return `${serviceUrl('reels')}/${id}`
}

export function shareToXUrl(id: string): string {
  return `https://x.com/intent/post?text=${encodeURIComponent(REEL_MESSAGES.shareToX)}&url=${encodeURIComponent(reelLink(id))}`
}

/** The intent url is also copied, so the post can be pasted where the browser can't open it; no
 *  toast. The native HUD has no browser tabs of its own, so there the engine opens the url. */
export function shareReelToX(id: string, openExternalUrl?: OpenExternalUrl): void {
  const url = shareToXUrl(id)
  void navigator.clipboard?.writeText(url).catch(() => undefined)
  openExternal(url, openExternalUrl)
}

export function copyReelLink(id: string): void {
  const write = navigator.clipboard?.writeText(reelLink(id))
  if (write == null) {
    reelToast(REEL_MESSAGES.failure, 'error')
    return
  }
  write.then(
    () => reelToast(REEL_MESSAGES.linkCopied),
    () => reelToast(REEL_MESSAGES.failure, 'error')
  )
}

export function reelFileName(url: string): string {
  try {
    const name = new URL(url).pathname.split('/').pop()
    return name != null && name !== '' ? decodeURIComponent(name) : 'photo.jpg'
  } catch {
    return 'photo.jpg'
  }
}

/** The photo's bytes. Fetched rather than linked: a cross-origin link's `download` is ignored, so the
 *  browser would open the image instead of saving it. */
export async function fetchReelBlob(url: string, signal?: AbortSignal): Promise<Blob> {
  const res = await (signal == null ? fetch(url) : fetch(url, { signal }))
  if (!res.ok) {
    // Release the unread error body rather than leave the connection holding it.
    await res.body?.cancel()
    throw new Error(`HTTP ${res.status}`)
  }
  return res.blob()
}

/** Gives a blob to the browser's download. On native the engine saves the file, so this waits for
 *  its report; throws when it did not. `dir` is the folder it saved to, on native. */
export async function saveBlob(
  blob: Blob,
  name: string,
  { nativeTimeoutMs = NATIVE_DOWNLOAD_TIMEOUT_MS, revokeAfterMs = 1000 }: { nativeTimeoutMs?: number; revokeAfterMs?: number } = {}
): Promise<{ dir?: string }> {
  const href = URL.createObjectURL(blob)
  const saved = cefDownloadOutcome(href, nativeTimeoutMs)
  const a = document.createElement('a')
  a.href = href
  a.download = name
  a.rel = 'noopener'
  document.body.appendChild(a)
  a.click()
  a.remove()
  if (saved == null) {
    setTimeout(() => URL.revokeObjectURL(href), revokeAfterMs)
    return {}
  }
  const { ok, dir } = await saved
  URL.revokeObjectURL(href)
  if (!ok) throw new Error('the engine did not save the file')
  return { dir }
}

/** Resolves whether it was saved. */
export async function downloadReel(url: string): Promise<boolean> {
  try {
    const { dir } = await saveBlob(await fetchReelBlob(url), reelFileName(url))
    reelToast(dir == null ? REEL_MESSAGES.downloaded : createElement(DownloadedToast, { message: REEL_MESSAGES.downloaded, dir }))
    return true
  } catch (e) {
    console.warn('[gallery] download failed', e)
    reelToast(REEL_MESSAGES.failure, 'error')
    return false
  }
}

/** A file name always ends in an extension, so an image saved from a link like `/800` still opens: the
 *  image's own type when it has one a photo can be, else `.jpg`. */
export function withImageExtension(name: string, type: string): string {
  if (/\.[A-Za-z0-9]{1,5}$/.test(name)) return name
  const ext = { 'image/png': '.png', 'image/webp': '.webp', 'image/gif': '.gif' }[type.split(';')[0].trim().toLowerCase()]
  return name + (ext ?? '.jpg')
}

/** `decentraland-photos-YYYY-MM-DD.zip`, for the local date. */
export function reelZipName(now = new Date()): string {
  const pad = (n: number): string => String(n).padStart(2, '0')
  return `decentraland-photos-${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}.zip`
}

export function confirmReelDelete(count = 1): Promise<boolean> {
  const title = count > 1 ? REEL_MESSAGES.confirmDeleteMany(count) : REEL_MESSAGES.confirmDelete
  return showConfirm({ title, cancelLabel: 'CANCEL', confirmLabel: 'DELETE' })
}

const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']

/** `MMMM dd, yyyy` in local time, e.g. "March 08, 2025". */
export function photoDate(ms: number): string {
  if (!ms) return ''
  const d = new Date(ms)
  return `${MONTHS[d.getMonth()]} ${String(d.getDate()).padStart(2, '0')}, ${d.getFullYear()}`
}

/** Where a photo was taken: a world's realm (`name.dcl.eth`) or Genesis City, and the parcel. */
export interface PhotoPlace {
  realm?: string
  x: number
  y: number
}

export function photoDestination(place: PhotoPlace): { kind: 'world'; realm: string } | { kind: 'parcel'; x: number; y: number } {
  return place.realm != null && worldOfRealm(place.realm) != null ? { kind: 'world', realm: place.realm } : { kind: 'parcel', x: place.x, y: place.y }
}

/** A world's photo changes realm to the world; any other teleports to its Genesis City parcel,
 *  leaving a world first. */
export function travelToPhoto(place: PhotoPlace, map: Pick<MapState, 'teleportToPlace' | 'changeRealm'>): TravelOutcome {
  const dest = photoDestination(place)
  return dest.kind === 'world' ? map.changeRealm(dest.realm) : map.teleportToPlace(dest.x, dest.y)
}
