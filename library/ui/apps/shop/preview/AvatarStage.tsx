// An avatar dressed in a set of items, in the preview iframe: the fitting room and the outfit pages, as
// decentraland.org's Shop draws them (shop@32377959 FittingRoom, OutfitPreview). The Bevy avatar preview on every device
// with WebGL; Unity only once Bevy failed, with the `unity-wearable-preview` flag on and a full device. A renderer that
// fails to start or stays silent is not asked for again for the rest of the stage's life; one that errors after its
// frame has drawn is not asked again for those options only. Bevy whose engine started (`started`) and then could not
// draw the first options it was sent (an error not marked `fatal`) is not failed: those options get the stage's
// unavailable state, and the next ones are drawn with Bevy again. Where neither can draw the stage shows its still image.
// Covered until the preview has drawn what it was last sent. A stage that asks for `babylonOnly` (the names hero) draws
// with wearable-preview's Babylon and nothing else.

import { useState, type ReactNode } from 'react'
import {
  frameRenderer,
  rendererOptions,
  type FrameRenderer,
  type PreviewDeviceState
} from '../../../../shop/detail/lib/frameRenderer'
import PreviewFrame, {
  previewBase,
  UNITY_LOAD_TIMEOUT_MS,
  type PreviewFrameOptions
} from './PreviewFrame'

export type AvatarStageProps = {
  /** What the page knows of the device; null until it has read it on the client. */
  device: PreviewDeviceState | null
  unityFlag: boolean | null
  /** What to draw. The renderer is the stage's to pick. */
  options: Omit<PreviewFrameOptions, 'unity' | 'bevy' | 'unityMode'>
  /** Unity's mode, and Bevy's: `builder`, the default, draws a mannequin in exactly these items. */
  unityMode?: 'builder' | 'marketplace'
  /** Over the stage until the preview has drawn what it was last sent. */
  cover?: ReactNode
  /**
   * In the preview's place when it cannot draw: no WebGL, every renderer failed, or Bevy could not draw these options'
   * content. The cover when absent.
   */
  unavailable?: ReactNode
  /**
   * The preview stays invisible until it has drawn what it was last sent, then fades in: for a stage with no cover,
   * which would otherwise show the preview's own loading.
   */
  hiddenUntilDrawn?: boolean
  /**
   * Wearable-preview's Babylon only, never Bevy or Unity: for the names hero, whose fixed camera is calibrated to
   * Babylon. The Shop's own stages leave it off. A Babylon failure keeps the stage on `unavailable` for this visit only:
   * the next change of options tries again.
   */
  babylonOnly?: boolean
  /**
   * With `babylonOnly`: how long Babylon may go without drawing before the stage gives way to `unavailable`, counted
   * from its start and only while the page is visible. None by default, so a preview that never answers stays as it is,
   * covered or hidden.
   */
  babylonTimeoutMs?: number
}

export function AvatarStage({
  device,
  unityFlag,
  options,
  unityMode = 'builder',
  cover = null,
  unavailable,
  hiddenUntilDrawn = false,
  babylonOnly = false,
  babylonTimeoutMs
}: AvatarStageProps) {
  // A renderer failing sends the stage to the next one for the rest of its life.
  const [bevyFailed, setBevyFailed] = useState(false)
  const [unityFailed, setUnityFailed] = useState(false)
  // An error from a frame that has drawn is about the options it was last sent (a wearable that did not resolve): they
  // stay without Bevy, and the next change of options asks again.
  const optionsKey = `${unityMode}|${JSON.stringify(options)}`
  const [erroredOptions, setErroredOptions] = useState<string | null>(null)

  const renderer: FrameRenderer | 'babylon' | 'none' | null =
    device === null
      ? null
      : babylonOnly
        ? device.webgl
          ? 'babylon'
          : 'none'
        : frameRenderer(device, unityFlag, {
            bevy: bevyFailed || erroredOptions === optionsKey,
            unity: unityFailed
          })
  const settled = renderer !== null
  // The renderer and its mode are read once, from the mount URL: a new one is a new frame, drawn again from the start.
  const drawing = renderer === 'none' ? null : renderer
  const frame = `${drawing === 'babylon' ? 'babylon' : drawing ? `${drawing}:${unityMode}` : 'none'}|${previewBase(options.urns)}`
  const scene = `${frame}|${JSON.stringify(options)}`
  // Whether the preview has drawn or (Babylon) failed belongs to this visit to these options: coming back to options
  // drawn or failed before starts over, covered and mounted. Reset during render, so no frame shows the last visit's
  // answer.
  const [visit, setVisit] = useState({ scene, drawn: false, failed: false })
  const current = visit.scene === scene ? visit : { scene, drawn: false, failed: false }
  if (current !== visit) setVisit(current)
  const answer = (change: { drawn: true } | { failed: true }) =>
    setVisit((v) => (v.scene === scene ? { ...v, ...change } : v))
  // A Babylon failure, or Bevy's content error, keeps the stage down for this visit only: the next change tries again.
  const mounted = drawing !== null && !current.failed
  const ready = mounted && current.drawn

  return (
    <>
      {mounted && drawing ? (
        <PreviewFrame
          key={frame}
          options={drawing === 'babylon' ? options : { ...options, ...rendererOptions(drawing, unityMode) }}
          loadTimeoutMs={drawing === 'babylon' ? babylonTimeoutMs : UNITY_LOAD_TIMEOUT_MS}
          concealed={hiddenUntilDrawn && !ready}
          onLoad={() => answer({ drawn: true })}
          // A fresh iframe has drawn nothing yet, even for the same items (a renderer booting again).
          onReplaced={() => setVisit((v) => (v.scene === scene ? { ...v, drawn: false } : v))}
          // `contentError`: Bevy's engine started and could not draw these options' content, so this visit shows the
          // unavailable state and Bevy stays. `drawn`: the iframe that errored had answered before, so it booted and the
          // error is about its scene. Neither: Bevy failed to start.
          onError={(_message, detail) => {
            if (drawing === 'babylon') answer({ failed: true })
            else if (drawing === 'bevy') {
              if (detail?.contentError) answer({ failed: true })
              else if (detail?.drawn) setErroredOptions(optionsKey)
              else setBevyFailed(true)
            } else setUnityFailed(true)
          }}
        />
      ) : null}
      {ready ? null : settled && !mounted ? (unavailable ?? cover) : cover}
    </>
  )
}
