// The sounds of the HUD's controls, handled once on the HUD's root rather than on each control: a
// press when one is clicked, a highlight when the pointer comes onto one. What a control is
// decides its sound:
//   - a close or dismiss button (by its accessible name) presses softer;
//   - a tab sounds its own press, and nothing while it is already the selected one;
//   - a switch or checkbox sounds on or off, by the state the click leaves it in;
//   - a button that opens a menu sounds the menu opening;
//   - a dropdown's field and options press with no highlight, and a slider sounds as it moves.
// A control says otherwise with `data-ui-sound`: "soft" for the softer press, "press" for a press
// with no highlight (the buttons of a dense grid or of every chat line), "tab" for a button that
// selects a page, "menu" for one that opens a menu, "equip" or "unequip" for one that puts an item on or takes it
// off, "map" for the map's own highlight and click (a marker), "hover" for a highlight alone,
// where the feature sounds the press itself (a zoom button, which sounds only when the map
// zooms). `data-ui-sound="off"` silences a control and everything under it. A disabled control,
// `aria-disabled` included, is silent. Only "close" and "dismiss" are read from a name: a name may
// be a player's or a creator's text (an item's card is named after the item).
// A text field marked `data-ui-sound="typing"` (the search fields) sounds as its text changes.
import type { UiSound } from '@explorer-core/engine/protocol'

const SOUND_ATTR = 'data-ui-sound'
const SILENCED = `[${SOUND_ATTR}="off"]`
const CONTROLS = 'button, [role="button"], [role="tab"], [role="option"], [role="menuitemcheckbox"], input[type="checkbox"]'
const CLOSES = /^(close|dismiss)\b/i

const isCheckbox = (el: Element): el is HTMLInputElement => el instanceof HTMLInputElement && el.type === 'checkbox'

function disabled(control: HTMLElement): boolean {
  if (control.getAttribute('aria-disabled') === 'true') return true
  if (control instanceof HTMLButtonElement || control instanceof HTMLInputElement) return control.disabled
  // a menu's toggle row is as disabled as the switch it holds
  return control.querySelector<HTMLInputElement>('input[role="switch"]')?.disabled ?? false
}

/** The control a click or the pointer at `target` is on, unless it is silent. */
function controlAt(target: EventTarget | null): HTMLElement | null {
  if (!(target instanceof Element) || target.closest(SILENCED) != null) return null
  const control = target.closest<HTMLElement>(CONTROLS)
  return control == null || disabled(control) ? null : control
}

/** Whether a click at `target` is on the label of a checkbox and not on the checkbox itself: the
 *  browser clicks the checkbox next, and that click is the one that sounds. */
function onCheckboxLabel(target: EventTarget | null): boolean {
  if (!(target instanceof Element) || isCheckbox(target)) return false
  return target.closest('label')?.querySelector('input[type="checkbox"]') != null
}

const selected = (control: HTMLElement): boolean => {
  const current = control.getAttribute('aria-current')
  return control.getAttribute('aria-selected') === 'true' || (current != null && current !== 'false')
}

/** The sound of a click at `target`, if it is on a control that sounds. */
export function clickSound(target: EventTarget | null): UiSound | null {
  if (onCheckboxLabel(target)) return null
  const control = controlAt(target)
  if (control == null) return null
  const role = control.getAttribute('role')
  switch (control.getAttribute(SOUND_ATTR)) {
    case 'soft':
      return 'buttonClose'
    case 'press':
      return 'buttonPress'
    case 'tab':
      return selected(control) ? null : 'tabSelect'
    case 'menu':
      return control.getAttribute('aria-expanded') === 'true' ? 'buttonPress' : 'contextMenuOpen'
    case 'equip':
      return 'backpackEquip'
    case 'unequip':
      return 'backpackUnequip'
    case 'map':
      return 'mapClick'
    case 'hover':
      return null
  }
  // a checkbox already holds the state its click gives it; a toggle row still announces the old one
  if (isCheckbox(control)) return control.checked ? 'toggleOn' : 'toggleOff'
  if (role === 'menuitemcheckbox') return control.getAttribute('aria-checked') === 'true' ? 'toggleOff' : 'toggleOn'
  if (role === 'tab') return selected(control) ? null : 'tabSelect'
  if (control.getAttribute('aria-haspopup') === 'menu') return control.getAttribute('aria-expanded') === 'true' ? 'buttonPress' : 'contextMenuOpen'
  if (CLOSES.test(control.getAttribute('aria-label') ?? '')) return 'buttonClose'
  return 'buttonPress'
}

/** The sound of the pointer coming onto `target` from `from`, if that is coming onto a control
 *  that highlights. */
export function hoverSound(target: EventTarget | null, from: EventTarget | null): UiSound | null {
  const control = controlAt(target)
  if (control == null || control.getAttribute(SOUND_ATTR) === 'press') return null
  if (isCheckbox(control) || control.getAttribute('role') === 'option' || control.getAttribute('aria-haspopup') === 'listbox') return null
  // moving between a control's own children is not coming onto it again
  if (from instanceof Node && control.contains(from)) return null
  return control.getAttribute(SOUND_ATTR) === 'map' ? 'mapHover' : 'buttonHover'
}

/** The sound of the value at `target` changing: a slider moving, a search field's text. */
export function changeSound(target: EventTarget | null): UiSound | null {
  if (!(target instanceof HTMLInputElement) || target.disabled || target.closest(SILENCED) != null) return null
  if (target.type === 'range') return 'sliderStep'
  return target.getAttribute(SOUND_ATTR) === 'typing' ? 'searchInput' : null
}

export function uiSoundHandlers(play: (sound: UiSound) => void): {
  onClickCapture: (e: React.MouseEvent) => void
  onPointerOverCapture: (e: React.PointerEvent) => void
  onPointerOutCapture: (e: React.PointerEvent) => void
  onChangeCapture: (e: React.FormEvent) => void
} {
  const sound = (s: UiSound | null): void => {
    if (s != null) play(s)
  }
  // The control the pointer is on. What a control shows may change under a still pointer (a tab
  // that swaps its icon once selected), and the browser then reports the pointer over the new
  // content: that is not coming onto the control again.
  let over: Element | null = null
  return {
    onClickCapture: (e) => sound(clickSound(e.target)),
    onPointerOverCapture: (e) => {
      const control = e.target instanceof Element ? e.target.closest(CONTROLS) : null
      const stayed = control === over
      over = control
      // a touch has no hover: its press is the only sound
      if (!stayed && e.pointerType !== 'touch') sound(hoverSound(e.target, e.relatedTarget))
    },
    // out of the page altogether: coming back onto the same control is coming onto it
    onPointerOutCapture: (e) => {
      if (e.relatedTarget == null) over = null
    },
    onChangeCapture: (e) => sound(changeSound(e.target))
  }
}
