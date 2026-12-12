import { act, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useRef, useState } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useArrowFocusHandoff } from '../hooks/useArrowFocusHandoff'

// Positions 0 to `last` (three by default): Previous is disabled on the first, Next on the last. `Jump` moves the
// arrows on without a press of either, the way a host can.
function Arrows({ last = 2 }: { last?: number }) {
  const [position, setPosition] = useState(1)
  const previous = useRef<HTMLButtonElement>(null)
  const next = useRef<HTMLButtonElement>(null)
  const note = useArrowFocusHandoff(previous, next, position)
  return (
    <>
      <button
        ref={previous}
        disabled={position === 0}
        onClick={() => {
          note()
          setPosition(position - 1)
        }}
      >
        Previous
      </button>
      <button
        ref={next}
        disabled={position === last}
        onClick={() => {
          note()
          setPosition(position + 1)
        }}
      >
        Next
      </button>
      <span data-testid="position">{position}</span>
      <input aria-label="Jump" onChange={(event) => setPosition(Number(event.target.value))} />
    </>
  )
}

const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement

beforeEach(() => {
  // jsdom does not keep `:focus-visible` through a keyboard press; every focus here is the keyboard's.
  const matches = Element.prototype.matches
  vi.spyOn(Element.prototype, 'matches').mockImplementation(function (
    this: Element,
    selector: string
  ) {
    return selector === ':focus-visible'
      ? this === document.activeElement
      : matches.call(this, selector)
  })
  // What Chrome does and jsdom does not: a button that gets `disabled` loses the focus to the body at once.
  const setAttribute = Element.prototype.setAttribute
  vi.spyOn(Element.prototype, 'setAttribute').mockImplementation(function (
    this: Element,
    name: string,
    value: string
  ) {
    if (name === 'disabled' && this === document.activeElement) (this as HTMLElement).blur()
    setAttribute.call(this, name, value)
  })
})

afterEach(() => vi.restoreAllMocks())

describe('useArrowFocusHandoff', () => {
  describe('when the arrow the keyboard pressed gets disabled', () => {
    it('should move the focus to the other arrow', async () => {
      const keys = userEvent.setup()
      render(<Arrows />)
      button('Next').focus()
      await keys.keyboard('{Enter}')
      expect(button('Next').disabled).toBe(true)
      expect(button('Previous')).toHaveFocus()
    })
  })

  describe('when the focus has left the arrows after a handoff', () => {
    it('should not pull it back when the arrows later reach the same end without a press', async () => {
      const keys = userEvent.setup()
      render(<Arrows />)
      button('Next').focus()
      await keys.keyboard('{Enter}')
      expect(button('Previous')).toHaveFocus()
      act(() => button('Previous').blur())
      const jump = screen.getByRole('textbox', { name: 'Jump' })
      for (const value of ['1', '2']) fireEvent.change(jump, { target: { value } })
      expect(screen.getByTestId('position').textContent).toBe('2')
      expect(document.body).toHaveFocus()
    })
  })

  describe('when a keyboard press moves the arrows on with both still enabled', () => {
    it('should not hand the focus over when the arrows later reach an end without a press', async () => {
      const keys = userEvent.setup()
      render(<Arrows last={3} />)
      button('Next').focus()
      await keys.keyboard('{Enter}')
      expect(screen.getByTestId('position').textContent).toBe('2')
      expect(button('Next')).toHaveFocus()
      act(() => button('Next').blur())
      fireEvent.change(screen.getByRole('textbox', { name: 'Jump' }), { target: { value: '3' } })
      expect(button('Next').disabled).toBe(true)
      expect(document.body).toHaveFocus()
    })
  })
})
