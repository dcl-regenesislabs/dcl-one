// Avatar — the shared ProfilePic in its HUD look, with the HUD's handling of a picture that is not there yet:
// the host's picture URL, and a failed picture probed again and brought back everywhere it shows.

import { useEffect, useSyncExternalStore, type HTMLAttributes } from 'react'
import { nativeProfileImage } from '@hud-host'
import { ProfilePic } from '@dcl/one-ui'

/** A failed picture is probed again after each of these: a fresh profile's snapshot URL is published
 *  before the server has drawn it, which takes from seconds to minutes with the drawing queue, and
 *  nothing says when it lands: ten retries, 10 s doubling to a minute at most, about 8 minutes in all. */
const RETRY_DELAYS_MS = [10_000, 20_000, 40_000, ...Array<number>(7).fill(60_000)]

// Failed pictures, shared by every Avatar showing the same URL: one probe per retry, and a load
// (the probe's, or an <img> that was still in flight) puts the picture back up everywhere at once.
// Each failure is its own object, so a probe from an earlier failure of the same URL stands down.
// A URL is probed only while an Avatar shows it: the last one to unmount forgets its failure, so no
// timer outlives the pictures it is for, and the next to mount tries the <img> again.
interface Failure {
  attempt: number
  /** The pending retry, while one waits. */
  timer?: ReturnType<typeof setTimeout>
  /** A probe is loading; its result schedules the next retry. */
  probing?: boolean
}
const failedAttempts = new Map<string, Failure>()
const listeners = new Set<() => void>()
/** How many mounted Avatars show each URL. */
const shown = new Map<string, number>()

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

function show(src: string): () => void {
  shown.set(src, (shown.get(src) ?? 0) + 1)
  const failure = failedAttempts.get(src)
  if (failure && failure.timer === undefined && !failure.probing) scheduleProbe(src, failure)
  return () => {
    const count = (shown.get(src) ?? 1) - 1
    if (count > 0) {
      shown.set(src, count)
      return
    }
    shown.delete(src)
    const pending = failedAttempts.get(src)
    if (pending) {
      clearTimeout(pending.timer)
      failedAttempts.delete(src)
      notify()
    }
  }
}

function notify(): void {
  for (const listener of listeners) listener()
}

function loaded(src: string): void {
  const failure = failedAttempts.get(src)
  if (!failure) return
  clearTimeout(failure.timer)
  failedAttempts.delete(src)
  notify()
}

function failed(src: string): void {
  if (failedAttempts.has(src)) return
  const failure: Failure = { attempt: 0 }
  failedAttempts.set(src, failure)
  notify()
  scheduleProbe(src, failure)
}

function scheduleProbe(src: string, failure: Failure): void {
  if (failure.attempt >= RETRY_DELAYS_MS.length) {
    // out of retries: Avatars showing the initial keep it, the next one to mount tries again
    failedAttempts.delete(src)
    return
  }
  // an <img> that failed before its Avatar's effect ran: show() schedules the retry
  if (!shown.has(src)) return
  failure.timer = setTimeout(() => {
    failure.timer = undefined
    if (failedAttempts.get(src) !== failure) return
    failure.probing = true
    const probe = new Image()
    probe.onload = () => loaded(src)
    probe.onerror = () => {
      failure.probing = false
      if (failedAttempts.get(src) !== failure) return
      failure.attempt += 1
      scheduleProbe(src, failure)
    }
    probe.src = src
  }, RETRY_DELAYS_MS[failure.attempt])
}

type Status = 'online' | 'away' | 'offline'

/** Whether `src` failed and waits for a probe, and the handlers that report its `<img>`'s load or failure. The
 *  failure is shared by URL with every Avatar, so a picture that comes back shows everywhere at once. */
export function useRetriedPicture(src: string | undefined): { failed: boolean; onLoad?: () => void; onError?: () => void } {
  const isFailed = useSyncExternalStore(subscribe, () => src != null && failedAttempts.has(src))
  useEffect(() => (src ? show(src) : undefined), [src])
  return { failed: isFailed, onLoad: src ? () => loaded(src) : undefined, onError: src ? () => failed(src) : undefined }
}

interface AvatarProps extends Omit<HTMLAttributes<HTMLSpanElement>, 'children' | 'color'> {
  /** Face snapshot URL; falls back to the colored initial when absent or it fails. */
  src?: string
  /** Used for the initial fallback + alt text. */
  name: string
  /** The picture's text alternative when it is not the name; `""` for a picture shown beside the name. */
  alt?: string
  /** Fallback background / ring tint. */
  color?: string
  /** Diameter in px (default 32). */
  size?: number
  status?: Status
  /** The picture inset in its colour disc under a thin ring, as on the sidebar rail. */
  framed?: boolean
  /** Status dot corner: bottom-right (default) or a smaller dot at the top-right (friends list). */
  dotPosition?: 'bottom' | 'top'
}

export function Avatar({
  src: snapshot,
  name,
  color = 'var(--fill-4)',
  size = 32,
  status,
  framed = false,
  dotPosition = 'bottom',
  ...rest
}: AvatarProps): React.JSX.Element {
  const src = nativeProfileImage(snapshot)
  const picture = useRetriedPicture(src)
  return (
    <ProfilePic
      {...rest}
      appearance="hud"
      name={name}
      src={src && !picture.failed ? src : undefined}
      nameColor={color}
      size={size}
      status={status}
      framed={framed}
      dotPosition={dotPosition}
      onPictureLoad={picture.onLoad}
      onPictureError={picture.onError}
    />
  )
}
