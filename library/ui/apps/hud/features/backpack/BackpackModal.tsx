// A menu page as a modal over the lobby (the Backpack, the Shop): the page's content in a centred
// frame over a dimmed lobby, with its own close button and no menu bar, so the lobby is still where
// you return to.

import { useLayoutEffect, useRef } from 'react'
import { getHudScale, notifyHudScaleSubscribers, subscribeHudScale } from '@explorer-core/lib/hudScale'
import closeIcon from '../../assets/events/close-icn-thin.png'
import { useSession } from '../session/SessionContext'
import { holeClip } from '@explorer-core/lib/holeClip'
import { useFocusTrap } from '../../lib/useFocusTrap'
import styles from './BackpackModal.module.css'
import { Button, MaskIcon } from '@dcl/one-ui'

/** `page`: the Backpack's 1600×1000 frame. `wide`: the Shop's, 1740×1000, as wide as its header needs and as tall as the lobby's other modals (Events). */
export type LobbyModalSize = 'page' | 'wide'

const WIDE = { width: 1740, height: 1000 }

/**
 * The wide frame's own scale (`--frame-scale`, written on the frame) where the viewport can't hold it at the HUD's: a
 * window under 435px wide or 250px tall, the frame's size at the scale's 0.25 floor. The whole frame then shrinks to
 * fit, laid out as ever, so its header and pages stay whole and on screen.
 *
 * What measures the scaled layout (the engine's viewports, the Shop's stage) hears of the HUD's scale and of its own box,
 * and neither tells it of the frame's own scale or of the frame moving, so it is woken here, once that is in the DOM:
 * - when it mounts with a scale of its own (what it holds measured itself first, at the HUD's);
 * - when a new HUD scale gives the frame a new scale (the HUD woke them already, some before this frame changed);
 * - after a resize the HUD's scale didn't follow (at its floor, or one side only), which can still move or rescale the
 *   frame. That is read once a frame, after the HUD's own read of the same resize, so never against a stale scale.
 */
function useFitScale(frameRef: React.RefObject<HTMLDivElement | null>, on: boolean): void {
  useLayoutEffect(() => {
    const el = frameRef.current
    if (!on || el == null) return
    let applied: number | null = null
    /** Writes the frame's scale for the viewport now; true when it changed. */
    const fit = (): boolean => {
      const hud = getHudScale() || 1
      const next = Math.min(hud, window.innerWidth / WIDE.width, window.innerHeight / WIDE.height)
      const scale = next < hud ? next : null
      if (scale === applied) return false
      applied = scale
      if (scale == null) el.style.removeProperty('--frame-scale')
      else el.style.setProperty('--frame-scale', String(scale))
      return true
    }
    if (fit()) notifyHudScaleSubscribers()
    const unsubscribe = subscribeHudScale(() => {
      if (fit()) notifyHudScaleSubscribers()
    })
    let hudSeen = getHudScale()
    let frame: number | null = null
    const onResize = (): void => {
      if (frame != null) return
      frame = requestAnimationFrame(() => {
        frame = null
        const hud = getHudScale()
        if (fit() || hud === hudSeen) notifyHudScaleSubscribers()
        hudSeen = hud
      })
    }
    window.addEventListener('resize', onResize)
    return () => {
      window.removeEventListener('resize', onResize)
      if (frame != null) cancelAnimationFrame(frame)
      unsubscribe()
      // A frame that stops being wide keeps no scale of its own.
      el.style.removeProperty('--frame-scale')
    }
  }, [frameRef, on])
}

export function BackpackModal({ label = 'Backpack', size = 'page', onClose, children }: { label?: string; size?: LobbyModalSize; onClose: () => void; children: React.ReactNode }): React.JSX.Element {
  const frameRef = useRef<HTMLDivElement>(null)
  useFitScale(frameRef, size === 'wide')
  const { avatarPreviewRect: preview, avatarPreviewReady } = useSession()
  // Keyboard focus moves into the frame, Tab and Shift+Tab stay in it, and it goes back to the opener on close.
  useFocusTrap(frameRef, true)
  // the dim must not cover the engine's avatar, which shows through the frame's hole
  const hole = avatarPreviewReady && preview != null && frameRef.current != null ? modalHole(preview, frameRef.current) : null
  return (
    <div className={styles.root}>
      <div
        className={styles.dim}
        style={hole != null ? holeClip(hole.rect, hole.round) : undefined}
        onClick={(e) => {
          const frame = frameRef.current?.getBoundingClientRect()
          if (frame && e.clientX >= frame.left && e.clientX < frame.right && e.clientY >= frame.top && e.clientY < frame.bottom) return
          onClose()
        }}
        aria-hidden="true"
      />
      <div
        ref={frameRef}
        className={size === 'wide' ? `${styles.frame} ${styles.wide}` : styles.frame}
        role="dialog"
        aria-modal="true"
        aria-label={label}
        data-lobby-modal=""
        tabIndex={-1}
      >
        {children}
        {/* The lobby's modals' own close (ExploreSectionModal's, as on Events). */}
        <Button appearance="hud" size="bare" radius="md" variant="shade" className={styles.close} aria-label="Close" onClick={onClose}>
          <MaskIcon src={closeIcon} size={14} />
        </Button>
      </div>
    </div>
  )
}

type Rect = { x: number; y: number; width: number; height: number }

// The layers under the modal open their hole a little wider than the page's own, so its
// anti-aliased edge blends into the engine's backdrop rather than the dark layers beneath.
const HOLE_BLEED = 2

/** The part of `rect` inside the modal frame (both in screen CSS px), widened by the bleed, or null. */
export function clip(rect: Rect, frame: DOMRect): Rect | null {
  const x = Math.max(rect.x - HOLE_BLEED, frame.left)
  const y = Math.max(rect.y - HOLE_BLEED, frame.top)
  const width = Math.min(rect.x + rect.width + HOLE_BLEED, frame.right) - x
  const height = Math.min(rect.y + rect.height + HOLE_BLEED, frame.bottom) - y
  return width > 0 && height > 0 ? { x, y, width, height } : null
}

/** The hole a layer under the modal opens for `rect`: the part inside the frame, rounded where it
 *  reaches one of the frame's own rounded corners. */
export function modalHole(rect: Rect, frameEl: HTMLElement): { rect: Rect; round: { topLeft: number; topRight: number; bottomRight: number; bottomLeft: number } } | null {
  const frame = frameEl.getBoundingClientRect()
  const hole = clip(rect, frame)
  if (hole == null) return null
  const radius = (parseFloat(getComputedStyle(frameEl).borderTopLeftRadius) || 0) * (frame.width / (frameEl.offsetWidth || frame.width || 1))
  const left = hole.x <= frame.left
  const top = hole.y <= frame.top
  const right = hole.x + hole.width >= frame.right
  const bottom = hole.y + hole.height >= frame.bottom
  return {
    rect: hole,
    round: {
      topLeft: left && top ? radius : 0,
      topRight: right && top ? radius : 0,
      bottomRight: right && bottom ? radius : 0,
      bottomLeft: left && bottom ? radius : 0
    }
  }
}
