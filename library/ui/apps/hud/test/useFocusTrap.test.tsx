import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, render } from '@testing-library/react'
import { useRef } from 'react'
import { useFocusTrap } from '../lib/useFocusTrap'

function Trap({ active }: { active: boolean }): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  useFocusTrap(ref, active)
  return (
    <>
      <button>outside</button>
      <div ref={ref} tabIndex={-1}>
        <button>inside</button>
      </div>
    </>
  )
}

afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

describe('useFocusTrap', () => {
  it('moves a Tab from the page into the trap', () => {
    vi.useFakeTimers()
    const { getByRole } = render(<Trap active />)
    ;(document.activeElement as HTMLElement).blur()
    document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
    vi.runAllTimers()
    expect(getByRole('button', { name: 'inside' })).toHaveFocus()
  })

  it('does not pull the focus back into a trap that let go before its Tab correction ran', () => {
    vi.useFakeTimers()
    const { getByRole, rerender } = render(<Trap active />)
    ;(document.activeElement as HTMLElement).blur()
    document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
    rerender(<Trap active={false} />)
    const outside = getByRole('button', { name: 'outside' })
    outside.focus()
    vi.runAllTimers()
    expect(outside).toHaveFocus()
  })
})
