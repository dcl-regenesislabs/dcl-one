import { useCallback, useLayoutEffect, useRef, type RefObject } from 'react'

/**
 * Keeps a keyboard user on a pair of previous/next arrows when the focused one gets `hidden` or `disabled` at an
 * end: the focus moves to the other arrow. Chrome takes the focus off a button the moment it is hidden or disabled,
 * before an effect can see where the focus was, so call the returned `note` right before each change of position.
 * A pointer click can focus the arrow too, but not as `:focus-visible`, so it is not noted; a host that sees the
 * click passes `keyboard` false for a pointer click, since Chrome keeps `:focus-visible` on an arrow the keyboard focused before.
 * `position` is what changes when the arrows move on, such as the page.
 */
export function useArrowFocusHandoff(
  previous: RefObject<HTMLButtonElement | null>,
  next: RefObject<HTMLButtonElement | null>,
  position: unknown
): (keyboard?: boolean) => void {
  const keyboardArrow = useRef<HTMLButtonElement | null>(null)
  const note = useCallback(
    (keyboard = true) => {
      const arrow = [previous.current, next.current].find(
        (button) => button != null && button === document.activeElement
      )
      keyboardArrow.current = keyboard && arrow?.matches(':focus-visible') ? arrow : null
    },
    [previous, next]
  )

  // Not if the focus has gone somewhere else meanwhile. Chrome has moved it to the body by now; a browser that
  // leaves it on the arrow is handled the same.
  useLayoutEffect(() => {
    const held = keyboardArrow.current
    // Used once, by the first change of position even when it needs no handoff: a later change, by a press or not,
    // must not pull the focus back from wherever it went since.
    keyboardArrow.current = null
    if (held == null || !(held.hidden || held.disabled)) return
    const focused = document.activeElement
    if (focused != null && focused !== held && focused !== document.body) return
    const other = held === previous.current ? next.current : previous.current
    other?.focus()
  }, [position, previous, next])

  return note
}
