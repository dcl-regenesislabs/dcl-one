// The page's turn of an engine preview avatar under a drag, as the passport's avatar turns: the drag sets a
// speed the avatar picks up over a second, a screen pixel a degree, and loses once the drag stops, so it
// coasts. The page works the turn out frame by frame (@explorer-core/engine/avatarTurn) and hands each
// frame's degrees on.

import { dragTurn, restingTurn, stepTurn } from '@explorer-core/engine/avatarTurn'

const nextFrame = (run: () => void): number =>
  typeof requestAnimationFrame === 'function' ? requestAnimationFrame(run) : (setTimeout(run, 16) as unknown as number)
const cancelFrame = (id: number): void => {
  if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(id)
  else clearTimeout(id)
}
const now = (): number => (typeof performance !== 'undefined' ? performance.now() : Date.now())
/** The frame a turn starts from rest assumes before it: a 60 Hz one. */
const FIRST_FRAME_MS = 1000 / 60
/** The longest frame counted, so a stalled tab does not spin the avatar on its return. */
const MAX_FRAME_SECONDS = 0.1

export type AvatarTurner = {
  /** The pointer moved `cssDx` CSS pixels across the avatar while dragging it. */
  drag: (cssDx: number) => void
  /** Degrees turned so far, coasting included. */
  turned: () => number
  /** Stops the turn where it is: no more frames, nothing more handed on. */
  stop: () => void
}

/** A turner that hands `rotate` the degrees the avatar turns each frame, while it is dragged or coasting. */
export function createAvatarTurner(rotate: (degrees: number) => void): AvatarTurner {
  let turn = restingTurn()
  let pendingPx = 0
  let frame = 0
  let lastFrame = 0
  let turned = 0

  const tick = (): void => {
    frame = 0
    const at = now()
    const dt = Math.min(MAX_FRAME_SECONDS, Math.max(0, (at - lastFrame) / 1000))
    lastFrame = at
    if (pendingPx !== 0) {
      // the frame's drag over the frame's time
      turn = dragTurn(turn, pendingPx, Math.max(1 / 240, dt))
      pendingPx = 0
    }
    const stepped = stepTurn(turn, dt)
    turn = stepped.turn
    if (stepped.degrees !== 0) {
      turned += stepped.degrees
      rotate(stepped.degrees)
    }
    if (turn.dragging || turn.velocity !== 0) frame = nextFrame(tick)
  }

  return {
    drag(cssDx) {
      if (!Number.isFinite(cssDx) || cssDx === 0) return
      // from rest the frame before is a frame ago, not whenever the last turn ended
      if (frame === 0) lastFrame = now() - FIRST_FRAME_MS
      // screen pixels: a degree a pixel
      pendingPx += cssDx * (typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1)
      if (frame === 0) frame = nextFrame(tick)
    },
    turned: () => turned,
    stop() {
      if (frame !== 0) cancelFrame(frame)
      frame = 0
      pendingPx = 0
      turn = restingTurn()
    }
  }
}
