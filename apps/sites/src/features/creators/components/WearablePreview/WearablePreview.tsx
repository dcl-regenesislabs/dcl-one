import { useEffect, useMemo, useRef } from 'react'
import { PreviewMessageType, sendMessage } from '@dcl/schemas/dist/dapps/preview'
import { getContentsStorageUrl } from '@/data/lib/creators/builder'
import { config } from '@/data/lib/creators/config'
import { isLocalName } from '@/data/lib/creators/config/env'
import styles from './WearablePreview.module.css'
import type { WearablePreviewProps } from './types'

// How long option changes are coalesced before they are pushed to the iframe.
const UPDATE_DEBOUNCE_MS = 500

/**
 * How long a mounted preview may go, while the page is visible, without coming up before it counts as failed to start:
 * a renderer that cannot start does not always say so. The Bevy page comes up when it posts `started` (its engine is
 * running) or its first `load`, and its clock starts when it posts `module_loaded` (the engine's module is in: `ready`
 * comes before that download), so a slow link is not taken for a broken device. Unity, which never posts `started`,
 * comes up at its first `load`, its clock starting at the mount; an `error` before that is a failed start.
 */
export const START_TIMEOUT_MS = 45_000

/**
 * How long, in visible time, the Bevy page may take to download its engine module (`module_loaded`) before its start
 * counts as failed: about 8 MB compressed, which this allows down to about 0.3 Mbps.
 */
export const DOWNLOAD_TIMEOUT_MS = 240_000

// The option each prop travels as in the iframe's URL, where its name differs.
const PARAM_NAMES: Record<string, string> = { urns: 'urn', unityMode: 'mode' }

/** Posted by the Bevy page once its engine has started; not part of the `@dcl/schemas` message types. */
const STARTED = 'started'

/** Posted by the Bevy page once its engine module is downloaded; not part of the `@dcl/schemas` message types. */
const MODULE_LOADED = 'module_loaded'

/** The page each renderer is served from: the Bevy preview by this site, Unity by wearable-preview. */
function baseUrlFor(renderer: WearablePreviewProps['renderer']): string {
  return renderer === 'bevy' ? `${window.location.origin}/avatar-preview/` : config.get('WEARABLE_PREVIEW_URL')
}

function toUrl(baseUrl: string, options: Record<string, unknown>, renderer: WearablePreviewProps['renderer'], dev: boolean): string {
  const params = new URLSearchParams()
  for (const [key, value] of Object.entries(options)) {
    // A blob and `blobs` hold files, which a URL cannot carry: they only travel by `update`.
    if (key === 'blob' || key === 'blobs' || value === undefined || value === null || value === '') continue
    for (const item of Array.isArray(value) ? value : [value]) params.append(PARAM_NAMES[key] ?? key, String(item))
  }
  if (renderer === 'unity') params.set('unity', 'true')
  if (dev) params.set('env', 'dev')
  return `${baseUrl}?${params}`
}

/**
 * The iframe's permissions. Chrome's Local Network Access blocks a deployed preview's reads of a builder on this
 * machine or network unless the page delegates it, which it does only for such a builder.
 */
function frameAllow(): string {
  const host = new URL(getContentsStorageUrl(), window.location.href).hostname.replace(/\.$/, '')
  return isLocalName(host) ? 'autoplay; local-network-access; local-network; loopback-network' : 'autoplay'
}

const blobIds = new WeakMap<object, number>()
let nextBlobId = 1

/** A number for a blob's identity: JSON drops a blob's files, so two of them are told apart by this. */
export function blobId(blob: object): number {
  let id = blobIds.get(blob)
  if (!id) blobIds.set(blob, (id = nextBlobId++))
  return id
}

/**
 * The avatar preview in an iframe: its options travel in the URL, and later changes (and a `blob`, always) as messages.
 * The renderer is picked at mount; a different one needs a new mount (a new `key`).
 */
export function WearablePreview({
  id,
  renderer,
  dev = false,
  onLoad,
  onError,
  onUpdate,
  onRendererFailed,
  onModuleLoaded,
  ...options
}: WearablePreviewProps) {
  const baseUrl = baseUrlFor(renderer)
  const origin = new URL(baseUrl).origin
  const frame = useRef<HTMLIFrameElement>(null)
  const callbacks = useRef({ onLoad, onError, onUpdate, onRendererFailed, onModuleLoaded })
  callbacks.current = { onLoad, onError, onUpdate, onRendererFailed, onModuleLoaded }

  // A blob holds files, which JSON drops: it is told apart by identity.
  const serialized = JSON.stringify({ ...options, blob: options.blob ? blobId(options.blob) : undefined })
  const url = useMemo(() => toUrl(baseUrl, options, renderer, dev), [baseUrl, serialized, renderer, dev])
  // The URL the iframe was mounted with: changing `src` would reload the preview, so it never changes.
  const src = useRef(url).current
  const allow = useMemo(frameAllow, [])

  const ready = useRef(false)
  // What the iframe already has. The mount URL carries everything but a blob and `blobs`.
  const delivered = useRef(options.blob || 'blobs' in options ? null : serialized)
  // Whether the renderer has come up (Bevy: `started` or its first `load`; Unity: its first `load`, or the `error`
  // that fails its start), whether it has drawn (its first `load`), and whether its start was reported as failed. An
  // `error` before it came up is a start failure; after, an error of this mount, except a Bevy one marked `fatal`
  // before the first `load`.
  const start = useRef({ answered: false, started: false, loaded: false, failed: false })
  const failRenderer = useRef((_fatal?: Error) => undefined as void)
  failRenderer.current = (fatal?: Error) => {
    if (start.current.failed) return
    start.current.failed = true
    stopClock.current()
    if (fatal) callbacks.current.onRendererFailed?.(fatal, { started: start.current.started || start.current.loaded })
    else callbacks.current.onRendererFailed?.()
  }
  const failStart = useRef(() => undefined as void)
  failStart.current = () => {
    if (!start.current.answered) failRenderer.current()
  }

  const push = useRef(() => undefined as void)
  push.current = () => {
    const target = frame.current?.contentWindow
    if (!ready.current || !target || delivered.current === serialized) return
    delivered.current = serialized
    // The options can hold the draft's files: only the preview's own origin may receive them.
    sendMessage(target, PreviewMessageType.UPDATE, { options } as never, origin)
    callbacks.current.onUpdate?.()
  }

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      // Another preview on the page posts the same messages: only this iframe's count.
      if (event.source !== frame.current?.contentWindow || event.origin !== origin) return
      const { type, payload } = (event.data ?? {}) as {
        type?: string
        payload?: { renderer?: string; message?: string; fatal?: unknown }
      }
      if (type === PreviewMessageType.READY) {
        ready.current = true
        push.current()
      } else if (type === MODULE_LOADED && renderer === 'bevy') {
        restartClock.current(START_TIMEOUT_MS)
        callbacks.current.onModuleLoaded?.()
      } else if (type === STARTED && renderer === 'bevy') {
        start.current.answered = true
        start.current.started = true
        stopClock.current()
      } else if (type === PreviewMessageType.LOAD) {
        // A preview that drew has come up, whether or not its page says `started`.
        start.current.answered = true
        start.current.loaded = true
        stopClock.current()
        callbacks.current.onLoad?.(payload?.renderer)
      } else if (type === PreviewMessageType.ERROR) {
        // Before the renderer came up, it could not start; after, the error is about this mount's content. The
        // Bevy page marks the errors of its fatal path (a panic, an error from the engine module) `fatal`: this
        // frame's engine is gone, before or after its first `load`. The host hears it with whether the engine had
        // come up (`started`, or a `load`, which a page that never says `started` sends only once it is up).
        if (renderer === 'bevy' && payload?.fatal === true) failRenderer.current(new Error(payload.message))
        else failStart.current()
        if (renderer === 'unity') start.current.answered = true
        callbacks.current.onError?.(new Error(payload?.message))
      }
    }
    window.addEventListener('message', onMessage)
    return () => window.removeEventListener('message', onMessage)
  }, [origin, renderer])

  const stopClock = useRef(() => undefined as void)
  const restartClock = useRef((_ms: number) => undefined as void)
  useEffect(() => {
    // Only visible time counts: a hidden tab runs no animation frames, so the preview cannot draw there.
    let left = renderer === 'bevy' ? DOWNLOAD_TIMEOUT_MS : START_TIMEOUT_MS
    let since = 0
    let stopped = false
    let timer: number | undefined
    const run = () => {
      since = performance.now()
      timer = window.setTimeout(() => failStart.current(), left)
    }
    const pause = () => {
      window.clearTimeout(timer)
      timer = undefined
      left = Math.max(0, left - (performance.now() - since))
    }
    const onVisibility = () => {
      if (document.hidden) {
        if (timer !== undefined) pause()
      } else if (timer === undefined) run()
    }
    const stop = () => {
      stopped = true
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', onVisibility)
    }
    stopClock.current = stop
    // The next stage of the start gets its own allowance, from now.
    restartClock.current = (ms: number) => {
      if (stopped) return
      window.clearTimeout(timer)
      timer = undefined
      left = ms
      if (!document.hidden) run()
    }
    if (!document.hidden) run()
    document.addEventListener('visibilitychange', onVisibility)
    return stop
    // The renderer is fixed for a mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => {
    const timeout = setTimeout(() => push.current(), UPDATE_DEBOUNCE_MS)
    return () => clearTimeout(timeout)
  }, [serialized])

  return <iframe id={id} ref={frame} className={styles.frame} src={src} allow={allow} title="" />
}
