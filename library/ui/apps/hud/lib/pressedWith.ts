// How a control was pressed, and what the HUD does with its focus afterwards. The HUD sits over the game: a key
// press after a click is the game's, and Chrome would ring a control a click left focused (and Space or Enter would
// press it again). A pointer press therefore keeps no focus; a keyboard press, or a screen reader's, keeps it and
// moves it into what opens.

import { pressedWith } from '@dcl/one-ui'

export { pressedWith, type PressedWith } from '@dcl/one-ui'

/** After a pointer click, drops the focus the click gave the control. */
export function releasePointerFocus(event: React.MouseEvent<HTMLElement>): void {
  if (pressedWith(event) === 'pointer') event.currentTarget.blur()
}
