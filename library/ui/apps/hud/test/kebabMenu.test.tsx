import { describe, it, expect, vi } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { KebabMenu } from '../design'

// The HUD's KebabMenu follows the HUD's focus rule (lib/pressedWith.ts): a pointer press keeps no focus, so the next
// key is the game's; a keyboard press keeps it and moves it into the menu.
function renderMenu() {
  const onView = vi.fn()
  render(<KebabMenu size="sm" label="Participant options" items={(close) => [{ label: 'View profile', onClick: () => (close(), onView()) }]} />)
  return { button: screen.getByRole('button', { name: 'Participant options' }), onView }
}

describe('when the HUD KebabMenu is opened', () => {
  it('should leave no focus on its button after a pointer press, with the menu open', async () => {
    const { button } = renderMenu()
    await userEvent.click(button)
    expect(screen.getByRole('menu', { name: 'Participant options' })).toBeInTheDocument()
    await waitFor(() => expect(button).not.toHaveFocus())
    expect(document.activeElement).toBe(document.body)
  })

  it('should move the focus into the menu after a keyboard press', async () => {
    const { button } = renderMenu()
    button.focus()
    await userEvent.keyboard('{Enter}')
    expect(screen.getByRole('menuitem', { name: 'View profile' })).toHaveFocus()
  })

  it('should run a row a pointer picks and close the menu', async () => {
    const { button, onView } = renderMenu()
    await userEvent.click(button)
    await userEvent.click(screen.getByRole('menuitem', { name: 'View profile' }))
    expect(onView).toHaveBeenCalledOnce()
    expect(screen.queryByRole('menu')).toBeNull()
  })
})
