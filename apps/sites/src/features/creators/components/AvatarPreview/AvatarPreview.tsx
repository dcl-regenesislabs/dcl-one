import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { PreviewEmote, PreviewEmoteEventType, PreviewUnityMode } from '@dcl/schemas'
import { EmptyState } from '@dcl/one-ui'
import { Env } from '@/data/lib/creators/config'
import {
  WearablePreview,
  createWearablePreviewController,
  type WearablePreviewController
} from '../WearablePreview'
import { config } from '@/data/lib/creators/config'
import { useTranslation } from '@/data/lib/creators/intl'
import { usePreviewRenderer } from '../../hooks/usePreviewRenderer'
import { useBevyFrameFailures } from '../../hooks/useBevyFrameFailures'
import { blobId } from '../WearablePreview/WearablePreview'
import type { AvatarAttributes } from '@/data/lib/creators/avatar'
import type { FrameRenderer } from '@/data/lib/creators/pickRenderer'
import {
  PREVIEW_WHEEL_START,
  PREVIEW_WHEEL_ZOOM,
  buildPreviewOptions,
  getPreviewZoom,
  isEmoteSubject,
  type AvatarPreviewSource
} from '@/data/lib/creators/preview'
import { createPreviewBridge, type PreviewBridge } from '@/data/lib/creators/previewBridge'
import { useAvatarPreview } from '../../store/avatarPreview'
import styles from './AvatarPreview.module.css'

export type { AvatarPreviewSource }

type Props = {
  id: string
  source: AvatarPreviewSource
  avatar: AvatarAttributes
  /** Ignored while an emote item is the subject: the item owns the animation then. */
  emote?: PreviewEmote
  onLoad?: (renderer?: string) => void
  onError?: (error: Error) => void
  /** Called with the frame's controller once it mounts, and with null when that frame goes away. */
  onController?: (controller: WearablePreviewController | null) => void
  /** Keeps the loader up while the subject's files are still being read. */
  isPending?: boolean
  /** Shown over the preview when the subject can't be drawn. */
  error?: string
  /** Overlay slot along the bottom (playback, customizer, badges). */
  children?: ReactNode
  testId?: string
}

/** The subject as a value that changes with it: its items and definition, a file told apart by its identity. */
function contentKey(source: AvatarPreviewSource): string {
  return JSON.stringify(source, (_key, value: unknown) => (value instanceof Blob ? `blob:${blobId(value)}` : value))
}

/**
 * The shared avatar preview. Mounts the WearablePreview with the page's renderer (`usePreviewRenderer`) and a frozen
 * snapshot of the URL-bound options, and pushes every later change through `lib/previewBridge`, so avatar and item
 * changes never reload the iframe. A Bevy frame that fails to start moves the page to the next renderer, which mounts
 * afresh; with none left, the preview shows its load-failed state. A Bevy frame that dies after its engine started,
 * before drawing, is mounted again once; a second such death is this subject's failure (`useBevyFrameFailures`).
 */
export function AvatarPreview(props: Props) {
  const renderer = usePreviewRenderer()
  const content = useMemo(() => contentKey(props.source), [props.source])
  const failures = useBevyFrameFailures(content)
  const testId = props.testId ?? 'avatar-preview'
  if (renderer === 'none') return <FailedPreview testId={testId} />
  if (renderer === undefined) {
    return (
      <div className={styles.wrap} data-testid={testId} data-loading>
        <div className={styles.loader} aria-busy="true" data-testid={`${testId}-loading`}>
          <span className="spinner" aria-hidden />
        </div>
      </div>
    )
  }
  return (
    <MountedPreview
      key={`${renderer}-${failures.attempt}`}
      {...props}
      renderer={renderer}
      failures={renderer === 'bevy' ? failures : undefined}
    />
  )
}

/**
 * No renderer can draw on this page: a line saying so, with no frame and no controls over it. Not reported through
 * `onError`: it is an expected outcome, which the renderer telemetry already records.
 */
function FailedPreview({ testId }: { testId: string }) {
  const { t } = useTranslation()
  return (
    <div className={styles.wrap} data-testid={testId} data-failed>
      <div className={styles.error}>
        <EmptyState
          variant="inline"
          tone="error"
          title={t('avatar_preview.unavailable')}
          role="alert"
          data-testid={`${testId}-unavailable`}
        />
      </div>
    </div>
  )
}

function MountedPreview({
  id,
  source,
  avatar,
  emote = PreviewEmote.IDLE,
  renderer,
  onLoad,
  onError,
  onController,
  isPending = false,
  error,
  children,
  testId = 'avatar-preview',
  failures
}: Props & { renderer: FrameRenderer; failures?: ReturnType<typeof useBevyFrameFailures> }) {
  const [snapshot] = useState(() => ({ ...avatar, emote, emoteSubject: isEmoteSubject(source) }))
  const [isLoading, setLoading] = useState(true)
  const bridgeRef = useRef<PreviewBridge | null>(null)
  const showSceneBoundaries = useAvatarPreview(state => state.showSceneBoundaries)
  const options = useMemo(
    () => buildPreviewOptions(source, avatar, emote, showSceneBoundaries),
    [source, avatar, emote, showSceneBoundaries]
  )
  const optionsRef = useRef(options)
  optionsRef.current = options
  const onLoadRef = useRef(onLoad)
  onLoadRef.current = onLoad
  const onErrorRef = useRef(onError)
  onErrorRef.current = onError
  const onControllerRef = useRef(onController)
  onControllerRef.current = onController

  // The iframe exists once the preview has committed; the bridge and the controller attach to it by id.
  useEffect(() => {
    const iframe = document.getElementById(id)
    if (!(iframe instanceof HTMLIFrameElement)) return
    // The iframe app draws its own loader once it has booted (READY); ours only covers the blank gap before that.
    const bridge = createPreviewBridge({ iframe, onBoot: () => setLoading(false) })
    bridgeRef.current = bridge
    bridge.update(optionsRef.current)

    // Created at mount, not in onLoad: Babylon fires PLAY right after LOAD and a late subscriber misses it.
    const controller = createWearablePreviewController(id)
    const { setPlaying, endEmote } = useAvatarPreview.getState()
    const onPlay = () => setPlaying(true)
    const onPause = () => setPlaying(false)
    const onEnd = () => endEmote()
    controller.emote.events.on(PreviewEmoteEventType.ANIMATION_PLAY, onPlay)
    controller.emote.events.on(PreviewEmoteEventType.ANIMATION_PAUSE, onPause)
    controller.emote.events.on(PreviewEmoteEventType.ANIMATION_END, onEnd)
    onControllerRef.current?.(controller)

    return () => {
      bridge.dispose()
      bridgeRef.current = null
      controller.emote.events.off(PreviewEmoteEventType.ANIMATION_PLAY, onPlay)
      controller.emote.events.off(PreviewEmoteEventType.ANIMATION_PAUSE, onPause)
      controller.emote.events.off(PreviewEmoteEventType.ANIMATION_END, onEnd)
      setPlaying(false)
      // Controls bound to this frame must not outlive it (a switch to another renderer, or to none).
      onControllerRef.current?.(null)
    }
  }, [id])

  useEffect(() => {
    bridgeRef.current?.update(options)
  }, [options])

  return (
    <div className={styles.wrap} data-testid={testId} data-loading={(!error && (isLoading || isPending)) || undefined}>
      <WearablePreview
        id={id}
        bodyShape={snapshot.bodyShape}
        skin={snapshot.skin}
        eyes={snapshot.eyes}
        hair={snapshot.hair}
        urns={snapshot.baseWearableUrns}
        disableDefaultWearables={snapshot.hasOutfit}
        emote={snapshot.emoteSubject ? undefined : snapshot.emote}
        disableDefaultEmotes={snapshot.emoteSubject || undefined}
        disableAutoRotate
        disableBackground
        zoom={getPreviewZoom(snapshot.emoteSubject ? undefined : snapshot.emote)}
        wheelZoom={PREVIEW_WHEEL_ZOOM}
        wheelStart={PREVIEW_WHEEL_START}
        renderer={renderer}
        unityMode={PreviewUnityMode.BUILDER}
        dev={config.is(Env.DEVELOPMENT)}
        onLoad={renderer => {
          setLoading(false)
          onLoadRef.current?.(renderer)
        }}
        onError={error => {
          // the error of a frame that is mounted again: not this subject's yet
          if (failures?.dropsError()) return
          setLoading(false)
          onErrorRef.current?.(error)
        }}
        onRendererFailed={failures?.onRendererFailed}
      />
      {error ? (
        <div className={styles.error}>
          <EmptyState variant="inline" tone="error" title={error} role="alert" data-testid={`${testId}-error`} />
        </div>
      ) : (
        (isLoading || isPending) && (
          <div className={styles.loader} aria-busy="true" data-testid={`${testId}-loading`}>
            <span className="spinner" aria-hidden />
          </div>
        )
      )}
      {children && (
        <div
          className={styles.overlay}
          data-testid={`${testId}-overlay`}
          data-emote-subject={isEmoteSubject(source) || undefined}
        >
          {children}
        </div>
      )}
    </div>
  )
}
