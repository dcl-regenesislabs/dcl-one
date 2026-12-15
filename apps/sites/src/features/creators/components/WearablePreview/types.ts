import type {
  BodyShape,
  EmoteWithBlobs,
  IPreviewController,
  PreviewEmote,
  PreviewProjection,
  PreviewUnityMode,
  WearableWithBlobs
} from '@dcl/schemas'
import type { FrameRenderer } from '@/data/lib/creators/pickRenderer'

/** The part of the wearable-preview controller protocol the app calls; another implementation has to answer exactly these. */
export type WearablePreviewController = {
  emote: Pick<
    IPreviewController['emote'],
    'events' | 'getLength' | 'goTo' | 'play' | 'pause' | 'stop' | 'hasSound' | 'enableSound' | 'disableSound'
  >
  scene: Pick<IPreviewController['scene'], 'getScreenshot' | 'getMetrics' | 'changeZoom' | 'panCamera'>
  physics: Pick<IPreviewController['physics'], 'setSpringBonesParams'>
}

/**
 * Options baked into the preview at mount. It renders an iframe with `id` that speaks the
 * wearable-preview postMessage protocol, so `lib/previewBridge` and `createWearablePreviewController` can reach it.
 */
export type WearablePreviewProps = {
  id: string
  /** `bevy`: the Bevy avatar preview this site serves at /avatar-preview/; `unity`: wearable-preview's Unity renderer. */
  renderer: FrameRenderer
  blob?: WearableWithBlobs | EmoteWithBlobs
  profile?: string
  bodyShape?: BodyShape
  skin?: string
  eyes?: string
  hair?: string
  urns?: string[]
  emote?: PreviewEmote
  projection?: PreviewProjection
  zoom?: number
  wheelZoom?: number
  wheelStart?: number
  disableBackground?: boolean
  disableAutoRotate?: boolean
  disableFace?: boolean
  disableDefaultWearables?: boolean
  disableDefaultEmotes?: boolean
  /** `off`: no floor shadow under the subject (a wearable-preview option both renderers read). */
  shadow?: 'off'
  /** `off`: no floor glow under the subject (a wearable-preview option both renderers read). */
  glow?: 'off'
  unityMode?: PreviewUnityMode
  dev?: boolean
  /** The renderer the preview reports drawing with (`bevy`, `unity`, or `babylon` for Unity's own fallback). */
  onLoad?: (renderer?: string) => void
  onError?: (error: Error) => void
  /**
   * The renderer could not start, or this Bevy frame's engine is gone: an `error` before it came up, 45 seconds of
   * visible time without coming up (for Bevy, counted from its `module_loaded`, with up to 240 seconds for that
   * download before it), or a Bevy `error` marked `fatal`, before or after the first `load`. Called once per mount,
   * before that error's `onError`; any other error after the preview has come up reaches `onError` only. `fatal` is that
   * fatal error, when it was one, and `detail.started` whether the engine had come up before it (`started`, or a
   * `load`).
   */
  onRendererFailed?: (fatal?: Error, detail?: { started: boolean }) => void
  /** The Bevy page has downloaded its engine module (`module_loaded`): its start is timed from here. */
  onModuleLoaded?: () => void
  /** Fired when the iframe is sent new options. */
  onUpdate?: () => void
}

type ControlsProps = {
  previewId: string
  /** Share the page's controller: a second one drops the requests the first has in flight. */
  controller?: WearablePreviewController
  className?: string
}

export type EmoteControlsProps = ControlsProps & {
  hideFrameInput?: boolean
  hideSoundButton?: boolean
}

export type TranslationControlsProps = ControlsProps & {
  vertical?: boolean
  verticalPosition?: 'left' | 'right'
}
