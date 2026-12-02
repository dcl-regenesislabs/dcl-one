import { describe, expect, it } from 'vitest'
import { pressedWith } from './pressedWith'

const click = (detail: number, sourceCapabilities?: object | null) => {
  const event = new MouseEvent('click', { detail })
  if (sourceCapabilities !== undefined) Object.defineProperty(event, 'sourceCapabilities', { value: sourceCapabilities })
  return { detail, nativeEvent: event }
}

describe('pressedWith', () => {
  it('should tell a click that counts none (Enter, Space, click()) as the keyboard', () => {
    expect(pressedWith(click(0))).toBe('keyboard')
  })

  it("should tell a counted click with no input device behind it (a screen reader's, in Chrome) as the keyboard", () => {
    expect(pressedWith(click(1, null))).toBe('keyboard')
  })

  it('should tell a counted click from an input device as the pointer', () => {
    expect(pressedWith(click(1, { firesTouchEvents: false }))).toBe('pointer')
    expect(pressedWith(click(2, { firesTouchEvents: true }))).toBe('pointer')
  })

  it('should tell a counted click as the pointer where the engine has no sourceCapabilities', () => {
    expect(pressedWith(click(1))).toBe('pointer')
    expect(pressedWith({ detail: 1 })).toBe('pointer')
  })
})
