// The popups a notification opens on its own as it arrives (a reward, a gift): one on screen at a
// time, in arrival order, each opening as the one before it closes. They render through the shared
// popup layer.

import { openPopup } from '../../design'

export interface ArrivalPopup {
  kind: 'reward' | 'gift'
  /** Tells a popup on screen or waiting from a new one: one with the same kind and key is not
   *  queued again. Without a key every popup is queued. */
  key?: string
  render: Parameters<typeof openPopup>[0]
  /** Whether a click on the scrim closes it. */
  backdropClickCloses: boolean
}

let queue: ArrivalPopup[] = []
let shown: { popup: ArrivalPopup; close: () => void } | null = null

function showNext(): void {
  shown = null
  const next = queue.shift()
  if (next == null) return
  const close = openPopup(next.render, { backdropClickCloses: next.backdropClickCloses, onClose: showNext })
  shown = { popup: next, close }
}

const same = (a: ArrivalPopup, b: ArrivalPopup): boolean => a.key != null && a.kind === b.kind && a.key === b.key

/** Open the popup, after the ones already on screen or waiting. */
export function queueArrivalPopup(popup: ArrivalPopup): void {
  if ((shown != null && same(shown.popup, popup)) || queue.some((q) => same(q, popup))) return
  queue.push(popup)
  if (shown == null) showNext()
}

/** How many popups of this kind are on screen or waiting. */
export function countArrivalPopups(kind: ArrivalPopup['kind']): number {
  return queue.filter((q) => q.kind === kind).length + (shown?.popup.kind === kind ? 1 : 0)
}

/** Close the popup of this kind on screen and drop the ones of this kind waiting. */
export function clearArrivalPopups(kind: ArrivalPopup['kind']): void {
  queue = queue.filter((q) => q.kind !== kind)
  const open = shown
  if (open == null || open.popup.kind !== kind) return
  shown = null
  open.close()
  // Closing shows the next one; a popup the layer no longer holds closes nothing, so show it here.
  if (shown == null) showNext()
}
