/**
 * How far to move a popup sideways so that it stays `gutter` pixels inside the viewport: towards the start when its
 * end passes the viewport's, but never so far that its start passes the start gutter.
 */
export function viewportShift(box: { left: number; right: number }, gutter: number): number {
  const room = document.documentElement.clientWidth - gutter
  if (box.right > room) return Math.max(room - box.right, gutter - box.left)
  return box.left < gutter ? gutter - box.left : 0
}
