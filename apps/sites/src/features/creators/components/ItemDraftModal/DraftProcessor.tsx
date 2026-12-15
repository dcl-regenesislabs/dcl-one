import { useEffect, useMemo, useRef, useState } from 'react'
import { PreviewProjection } from '@dcl/schemas'
import { WearablePreview, createWearablePreviewController } from '../WearablePreview'
import { DOWNLOAD_TIMEOUT_MS, START_TIMEOUT_MS } from '../WearablePreview/WearablePreview'
import { reportBevyFailed, usePreviewRenderer } from '../../hooks/usePreviewRenderer'
import { Env, config } from '@/data/lib/creators/config'
import { track } from '@/data/lib/creators/analytics'
import { captureError } from '@/data/lib/creators/monitoring'
import { ItemType, hasEmptyModelMetrics, type ItemMetrics } from '@/data/lib/creators/items'
import {
  isDraftModelFailure,
  isModelFailure,
  isPreviewEmpty,
  retryWhilePreviewReloads,
  toEmoteWithBlobs,
  toWearableWithBlobs
} from '@/data/lib/creators/preview'
import { renderPosedThumbnail } from '@/data/lib/creators/renderPosedThumbnail'
import { getThumbnailPose, isAutoThumbnailStale } from '@/data/lib/creators/thumbnailPose'
import type { PreviewDraft, PreviewResult } from '@/data/lib/creators/draftPreview'
import styles from './ItemDraftModal.module.css'

const PREVIEW_ID = 'draft-processor'
const THUMBNAIL_SIZE = 1024
// A controller call against a scene being replaced throws ("The scene was disposed, a newer render
// has replaced it"); a few attempts absorb that without hiding a genuinely broken file.
const MAX_ATTEMPTS = 4
const RETRY_DELAY_MS = 750
// A scene that never loads wedges the instance for every later draft, so a run that overruns its budget
// remounts the iframe once and then fails the draft instead of holding the queue. A fresh iframe has to boot first:
// a Bevy frame's boot is timed from its engine module's arrival (`onModuleLoaded`), with the frame's own allowance, and
// the download before it gets a minute more than the frame's allowance for it, so a module that never arrives fails
// the frame's start first.
export const BOOT_BUDGET_MS = START_TIMEOUT_MS
export const DOWNLOAD_BUDGET_MS = DOWNLOAD_TIMEOUT_MS + 60_000
export const RUN_BUDGET_MS = 20_000
// Once the model's LOAD is in, the reads may still wait out Unity reloads (up to 30s each) and retries.
export const READ_BUDGET_MS = 75_000

/** `unavailable`: no renderer can draw on this device, so no draft can be previewed. */
export type PreviewFailure = 'timeout' | 'error' | 'unavailable'

type Props = {
  draft: PreviewDraft
  /** Tags the error report and the telemetry event. */
  flow: 'add_items' | 'item_file_change'
  /** Files in the batch the draft belongs to. */
  batchSize?: number
  /** Apply with `applyPreviewResult`, onto the draft as it is by then. */
  onResult: (id: string, result: PreviewResult) => void
  onError: (id: string, reason: PreviewFailure) => void
}

type Run = {
  runKey: string
  done: boolean
  busy: boolean
  /** A LOAD landed while an attempt was running; that attempt may have read the previous scene. */
  loadPending: boolean
  attempts: number
  retryTimer: number
  startedAt: number
  mounts: number
}

type LoadPhase = 'idle' | 'update-sent' | 'loaded'

/**
 * Off-screen preview that fills a draft's metrics and auto thumbnail, one draft at a
 * time (the parent passes the next draft that still needs preview data). Categories with a
 * thumbnail pose are rendered offscreen instead of screenshotting the preview, and re-rendered
 * when the category change alters the pose. When the page moves to another renderer (a Bevy frame
 * failed to start), the iframe mounts again under it and the current draft runs again; the drafts
 * already done keep their results. With no renderer left, each draft fails at once.
 */
export function DraftProcessor({ draft, flow, batchSize = 1, onResult, onError }: Props) {
  const renderer = usePreviewRenderer()
  const [mountCount, setMountCount] = useState(0)
  // A controller call can still fail mid-flight when the scene is being replaced, so attempts are
  // retried until one round-trip completes against a live scene.
  const pose = draft.type === ItemType.WEARABLE ? getThumbnailPose(draft.category) : null
  // A pose change on an already-processed draft is a new run against the same iframe.
  const runKey = `${draft.id}:${pose ?? ''}`
  const runRef = useRef<Run>({
    runKey: '',
    done: false,
    busy: false,
    loadPending: false,
    attempts: 0,
    retryTimer: 0,
    startedAt: 0,
    mounts: 1
  })

  if (runRef.current.runKey !== runKey) {
    const previous = runRef.current
    window.clearTimeout(previous.retryTimer)
    runRef.current = {
      runKey,
      done: false,
      busy: false,
      loadPending: false,
      attempts: 0,
      retryTimer: 0,
      startedAt: performance.now(),
      // A pose change on the same draft keeps its remount count, so "remount once, then fail" still holds.
      mounts: previous.runKey.startsWith(`${draft.id}:`) ? previous.mounts : 1
    }
  }

  const isEmote = draft.type === ItemType.EMOTE
  // Emote-only options are URL params, so a type switch is a fresh iframe too, as is a new renderer.
  const iframeKey = `${renderer ?? 'pending'}-${isEmote ? 'emote' : 'wearable'}-${mountCount}`
  // Until a fresh iframe's first LOAD, the run's budget also covers the boot.
  const bootedRef = useRef({ iframeKey: '', booted: false, moduleLoaded: false })
  if (bootedRef.current.iframeKey !== iframeKey) bootedRef.current = { iframeKey, booted: false, moduleLoaded: false }

  const report = (run: Run, outcome: 'ok' | PreviewFailure) => {
    track('bd_item_preview_processed', {
      flow,
      renderer: renderer ?? null,
      item_type: draft.type,
      outcome,
      duration_ms: Math.round(performance.now() - run.startedAt),
      attempts: run.mounts,
      batch_size: batchSize
    })
  }

  const fail = (run: Run, reason: PreviewFailure) => {
    run.done = true
    window.clearTimeout(run.retryTimer)
    report(run, reason)
    onError(draft.id, reason)
  }

  // The iframe is kept across drafts (a remount reboots the whole preview app), so a new draft's
  // model travels as an UPDATE message. Until that message is out, any LOAD still belongs to the
  // previous scene and must not trigger an attempt.
  const loadRef = useRef<{ draftId: string; phase: LoadPhase }>({ draftId: '', phase: 'idle' })
  if (loadRef.current.draftId !== draft.id) {
    loadRef.current = { draftId: draft.id, phase: 'idle' }
  }

  // Another renderer starts the current draft over on its fresh iframe, with its own remount: a fresh run object
  // orphans whatever the previous iframe still owes the old one.
  const rendererRef = useRef(renderer)
  // Whether this renderer's frame reported a failed start.
  const startFailedRef = useRef(false)
  // The error WearablePreview reports right after a death this processor handled itself (a fresh frame for the
  // draft, or the draft failed): it is not to be handled again.
  const dropErrorRef = useRef(false)
  // The settled run a fresh frame was already mounted for after its frame died: the same draft goes to that frame too,
  // so a second death there waits for the next draft instead of mounting frames in a loop.
  const remountedForDoneRef = useRef('')
  if (rendererRef.current !== renderer) {
    rendererRef.current = renderer
    startFailedRef.current = false
    const run = runRef.current
    window.clearTimeout(run.retryTimer)
    if (!run.done) runRef.current = { ...run, busy: false, loadPending: false, attempts: 0, retryTimer: 0, mounts: 1 }
    loadRef.current = { draftId: draft.id, phase: 'idle' }
  }

  // A wedged or failed frame: mount a fresh one and run the draft again, once; after that the draft fails.
  const remountOrGiveUp = (run: Run) => {
    if (runRef.current !== run || run.done) return
    if (run.mounts > 1) {
      captureError(new Error('The preview did not process the model in time'), {
        flow,
        step: 'preview_timeout',
        renderer,
        itemType: draft.type
      })
      fail(run, 'timeout')
      // The wedged instance would otherwise make the next draft wait out a whole budget too.
      setMountCount(count => count + 1)
      return
    }
    // A fresh run object orphans whatever the wedged iframe still owes the old one.
    window.clearTimeout(run.retryTimer)
    runRef.current = {
      ...run,
      busy: false,
      loadPending: false,
      attempts: 0,
      retryTimer: 0,
      mounts: run.mounts + 1
    }
    loadRef.current = { draftId: draft.id, phase: 'idle' }
    setMountCount(count => count + 1)
  }

  const watchdogRef = useRef(0)
  const armWatchdog = (budget: number) => {
    window.clearTimeout(watchdogRef.current)
    const run = runRef.current
    watchdogRef.current = window.setTimeout(() => remountOrGiveUp(run), budget)
  }

  const attempt = () => {
    const run = runRef.current
    if (run.done) return
    if (run.busy) {
      run.loadPending = true
      return
    }
    run.busy = true

    void (async () => {
      try {
        const controller = createWearablePreviewController(PREVIEW_ID)

        if (draft.type === ItemType.EMOTE) {
          // Screenshot a random frame, like the legacy modal.
          const length = await controller.emote.getLength()
          if (length > 0) {
            await controller.emote.goTo(Math.floor(Math.random() * length))
          }
        }

        // Waiting out a Unity reload is not a failed attempt: the item is still on its way into the scene.
        const screenshot = () =>
          retryWhilePreviewReloads(() => controller.scene.getScreenshot(THUMBNAIL_SIZE, THUMBNAIL_SIZE))
        // The iframe also announces its initial, model-less render, and that LOAD can land after the UPDATE
        // was sent: metrics read against that empty scene have no geometry on Babylon, an error on Unity. Not a
        // failure, the model just isn't in yet; the real render's own LOAD starts the next read.
        const metrics: ItemMetrics | null =
          draft.type === ItemType.WEARABLE
            ? await retryWhilePreviewReloads(() => controller.scene.getMetrics()).catch((error: unknown) => {
                if (isPreviewEmpty(error)) return null
                throw error
              })
            : (draft.metrics ?? {})
        if (!metrics || (draft.type === ItemType.WEARABLE && hasEmptyModelMetrics(metrics))) return

        const result: PreviewResult = { metrics, thumbnail: null, thumbnailCategory: draft.category }
        if (!draft.thumbnail || isAutoThumbnailStale(draft)) {
          result.thumbnail = pose
            ? await renderPosedThumbnail(draft.contents, draft.model, pose).catch((error: unknown) => {
                console.warn('Posed thumbnail render failed, falling back to preview screenshot', error)
                return screenshot()
              })
            : await screenshot()
        }

        if (runRef.current !== run || run.done) return
        run.done = true
        report(run, 'ok')
        onResult(draft.id, result)
      } catch (error) {
        if (runRef.current !== run || run.done) return
        run.attempts++
        if (run.attempts >= MAX_ATTEMPTS) {
          console.error('Preview processing failed:', error)
          fail(run, 'error')
          return
        }
        run.retryTimer = window.setTimeout(attempt, RETRY_DELAY_MS)
      } finally {
        run.busy = false
        if (run.loadPending && runRef.current === run && !run.done) {
          run.loadPending = false
          attempt()
        }
      }
    })()
  }

  // The iframe's onLoad only fires once per draft: a later pose change has to kick off its run here.
  useEffect(() => {
    if (loadRef.current.phase === 'loaded') attempt()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runKey])

  // No renderer can draw here: the draft cannot be previewed, and the queue moves on.
  useEffect(() => {
    const run = runRef.current
    if (renderer === 'none' && !run.done) fail(run, 'unavailable')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runKey, renderer])

  useEffect(() => {
    if (renderer !== 'bevy' && renderer !== 'unity') return
    const booting = renderer === 'bevy' && !bootedRef.current.moduleLoaded ? DOWNLOAD_BUDGET_MS : BOOT_BUDGET_MS
    armWatchdog(bootedRef.current.booted ? RUN_BUDGET_MS : booting)
    return () => window.clearTimeout(watchdogRef.current)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [runKey, iframeKey, renderer])

  // Rewrapping the same contents each render would reload the iframe endlessly.
  const blob = useMemo(
    () => (isEmote ? toEmoteWithBlobs(draft.contents, draft.id) : toWearableWithBlobs(draft.contents, draft.id)),
    [isEmote, draft.contents, draft.id]
  )

  return (
    <div className={styles.hiddenPreview} aria-hidden data-testid="draft-processor">
      {(renderer === 'bevy' || renderer === 'unity') && (
        <WearablePreview
          key={iframeKey}
          id={PREVIEW_ID}
          renderer={renderer}
          blob={blob}
          dev={config.is(Env.DEVELOPMENT)}
          disableBackground
          disableAutoRotate
          projection={PreviewProjection.ORTHOGRAPHIC}
          {...(isEmote ? { profile: 'default', disableFace: true, disableDefaultWearables: true, skin: '000000' } : {})}
          onModuleLoaded={() => {
            bootedRef.current.moduleLoaded = true
            if (!bootedRef.current.booted) armWatchdog(BOOT_BUDGET_MS)
          }}
          onUpdate={() => {
            if (loadRef.current.phase === 'idle') loadRef.current.phase = 'update-sent'
          }}
          onLoad={() => {
            // A LOAD before this iframe's UPDATE went out is its model-less boot scene: only a later one says the
            // model is on its way in.
            if (loadRef.current.phase === 'idle') return
            bootedRef.current.booted = true
            if (loadRef.current.phase === 'update-sent') armWatchdog(READ_BUDGET_MS)
            loadRef.current.phase = 'loaded'
            attempt()
          }}
          onError={error => {
            if (dropErrorRef.current) {
              dropErrorRef.current = false
              return
            }
            const run = runRef.current
            if (run.done || startFailedRef.current) return
            if (renderer === 'bevy') {
              // An error naming this draft's model, sent in place of its LOAD, means the model cannot be loaded.
              // One naming an earlier draft is late and belongs to it.
              if (isDraftModelFailure(error, draft.id)) {
                if (loadRef.current.phase !== 'idle') fail(run, 'error')
                return
              }
              // Any other error once the draft is on its way (a failed profile lookup, a failed apply) is not the
              // draft's fault, and no LOAD follows it: a fresh frame tries again.
              if (loadRef.current.phase !== 'idle' && !isModelFailure(error)) remountOrGiveUp(run)
              return
            }
            // Unity's iframe-level errors count as attempts so a broken preview can't hang forever.
            if (run.busy) return
            run.attempts++
            if (run.attempts >= MAX_ATTEMPTS) {
              fail(run, 'error')
            } else {
              window.clearTimeout(run.retryTimer)
              run.retryTimer = window.setTimeout(attempt, RETRY_DELAY_MS)
            }
          }}
          onRendererFailed={
            renderer === 'bevy'
              ? (fatal, detail) => {
                  const run = runRef.current
                  // A frame whose engine came up (`started`) and then died before drawing may have died on the
                  // draft's model: the draft runs again on a fresh frame, once. A frame mounted again for this same
                  // draft that dies that way too points at the model, not at the renderer: the draft fails, the page
                  // stays on Bevy, and a fresh frame takes the next draft. One that died before its engine was up
                  // (its module, its render device) is the renderer's, although the draft already went out to it on
                  // `ready`.
                  if (fatal && detail?.started) {
                    dropErrorRef.current = true
                    // a draft already settled (its model named as failed) leaves a dead frame: the next draft
                    // gets a fresh one, on Bevy, mounted once per settled run
                    if (run.done) {
                      if (remountedForDoneRef.current !== run.runKey) {
                        remountedForDoneRef.current = run.runKey
                        setMountCount(count => count + 1)
                      }
                    } else if (run.mounts > 1) {
                      fail(run, 'error')
                      setMountCount(count => count + 1)
                    } else remountOrGiveUp(run)
                    return
                  }
                  // The error that comes with it is the renderer's, not the draft's: the draft runs again elsewhere.
                  startFailedRef.current = true
                  reportBevyFailed()
                }
              : undefined
          }
        />
      )}
    </div>
  )
}
