import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { useMenuOpener } from '../lib/pressedWith'

function Opener(): React.JSX.Element {
  const menu = useMenuOpener<string>()
  return (
    <>
      <button type="button" onClick={(e) => menu.press(e, 'photo')}>
        Open
      </button>
      <button type="button" onClick={menu.close}>
        Close
      </button>
      <output>{`${menu.openedWith ?? 'closed'} ${menu.target ?? '-'} ${menu.keyboardPresses}`}</output>
    </>
  )
}

describe('useMenuOpener', () => {
  it('records how the menu was opened and what for, and counts keyboard presses', () => {
    render(<Opener />)
    const open = screen.getByRole('button', { name: 'Open' })
    open.focus()
    fireEvent.click(open, { detail: 1 })
    expect(screen.getByRole('status')).toHaveTextContent('pointer photo 0')
    // a pointer press leaves the button unfocused
    expect(open).not.toHaveFocus()
    fireEvent.click(open, { detail: 0 })
    expect(screen.getByRole('status')).toHaveTextContent('keyboard photo 1')
    fireEvent.click(screen.getByRole('button', { name: 'Close' }), { detail: 0 })
    expect(screen.getByRole('status')).toHaveTextContent('closed - 1')
  })
})
