/** A key of an IME composition, which belongs to the composition: Chromium reports its last keydown as keyCode 229. */
export const isComposingKey = (event: Partial<Pick<KeyboardEvent, 'isComposing' | 'keyCode'>>): boolean =>
  event.isComposing === true || event.keyCode === 229
