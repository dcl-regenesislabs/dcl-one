// How a control was pressed, and what the HUD does with its focus afterwards. The HUD sits over the game: a key
// press after a click is the game's, and Chrome would ring a control a click left focused (and Space or Enter would
// press it again). A pointer press therefore keeps no focus; a keyboard press, or a screen reader's, keeps it and
// moves it into what opens.

import { useCallback, useState } from 'react'
import { pressedWith, type PressedWith } from '@dcl/one-ui'

export { pressedWith, type PressedWith } from '@dcl/one-ui'

/** After a pointer click, drops the focus the click gave the control. */
export function releasePointerFocus(event: React.MouseEvent<HTMLElement>): void {
  if (pressedWith(event) === 'pointer') event.currentTarget.blur()
}

/** A menu's button, and how it last pressed the menu open. */
export interface MenuOpener<T = true> {
  /** How the open menu was last pressed; null while it is closed. */
  openedWith: PressedWith | null
  /** What the open menu is for (a photo, a point to place it at); null while it is closed. */
  target: T | null
  /** How many keyboard presses it took, each of which moves the focus into the menu, also while it is open. */
  keyboardPresses: number
  /** Opens the menu, or presses it again while open. A pointer press leaves the button unfocused. */
  press: (event: React.MouseEvent<HTMLElement>, ...target: T extends true ? [] : [T]) => void
  close: () => void
}

/** How a menu was opened, held one way for every HUD menu: from the keyboard, its first row takes the focus, which
 *  goes back to the button when the menu closes with it inside; from the pointer, neither. */
export function useMenuOpener<T = true>(): MenuOpener<T> {
  const [state, setState] = useState<{ openedWith: PressedWith | null; target: T | null; keyboardPresses: number }>({
    openedWith: null,
    target: null,
    keyboardPresses: 0
  })
  const press = useCallback((event: React.MouseEvent<HTMLElement>, ...target: T extends true ? [] : [T]): void => {
    releasePointerFocus(event)
    const by = pressedWith(event)
    const on = (target.length > 0 ? target[0] : true) as T
    setState((was) => ({ openedWith: by, target: on, keyboardPresses: was.keyboardPresses + (by === 'keyboard' ? 1 : 0) }))
  }, [])
  const close = useCallback((): void => setState((was) => ({ ...was, openedWith: null, target: null })), [])
  return { ...state, press, close }
}
