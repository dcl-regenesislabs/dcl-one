import { useEffect, useRef, useState } from 'react'
import { reportBevyFailed } from './usePreviewRenderer'

/**
 * What a Bevy preview frame's failure before its first `load` means for one preview showing `content` (any value that
 * changes when the content does):
 * - A failed start (a fatal error or the start clock before the page's `started`) is the renderer's: the page moves to
 *   the next renderer (`reportBevyFailed`).
 * - A fatal error after `started` may be the content's (a model that makes the engine panic): the preview mounts a
 *   fresh Bevy frame once (`attempt` changes; use it in the frame's key), and the error that comes with it is dropped.
 * - The fresh frame dying after `started` too points at the content: its error goes on as that content's failure, and
 *   the page stays on Bevy. Other content mounts a fresh frame again, and the rule starts over for it.
 */
export function useBevyFrameFailures(content: unknown) {
  const [attempt, setAttempt] = useState(0)
  const state = useRef({ content, deaths: 0, dropError: false })
  useEffect(() => {
    const now = state.current
    if (now.content === content) return
    // the frame that died on the content before is dead: other content needs a fresh one
    const dead = now.deaths > 1
    state.current = { content, deaths: 0, dropError: false }
    if (dead) setAttempt(n => n + 1)
  }, [content])

  /** For WearablePreview's `onRendererFailed`. */
  const onRendererFailed = (fatal?: Error, detail?: { started: boolean }) => {
    const now = state.current
    if (fatal && detail?.started) {
      now.deaths += 1
      if (now.deaths === 1) {
        now.dropError = true
        setAttempt(n => n + 1)
      }
      return
    }
    reportBevyFailed()
  }

  /** Whether the error WearablePreview reports right after `onRendererFailed` belongs to a frame mounted again. */
  const dropsError = () => {
    const now = state.current
    const drop = now.dropError
    now.dropError = false
    return drop
  }

  return { attempt, onRendererFailed, dropsError }
}
