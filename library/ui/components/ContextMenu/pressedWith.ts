/**
 * How a control was pressed: with a pointing device, or from the keyboard or a screen reader, which move the focus
 * into what the press opens. A pointer click counts its clicks (`detail` 1 or more); Enter or Space on a focused
 * control, and `click()`, count none. Chrome dispatches a screen reader's press (Narrator's or NVDA's Enter, UI
 * Automation's Invoke) as a click that counts one, with no input device behind it (`sourceCapabilities` null), where a
 * mouse, a pen or a touch always has one. Engines without `sourceCapabilities` tell the two apart by `detail` alone.
 */
export type PressedWith = 'pointer' | 'keyboard'

export function pressedWith(event: { detail: number; nativeEvent?: Event }): PressedWith {
  if (event.detail === 0) return 'keyboard'
  const native = (event.nativeEvent ?? event) as Event & { sourceCapabilities?: unknown }
  return 'sourceCapabilities' in native && native.sourceCapabilities === null ? 'keyboard' : 'pointer'
}
