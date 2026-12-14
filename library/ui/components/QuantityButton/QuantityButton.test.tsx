import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { QuantityButton } from './QuantityButton'

describe('QuantityButton', () => {
  const onClick = vi.fn()
  const onSubmit = vi.fn((event: React.FormEvent) => event.preventDefault())

  beforeEach(() => {
    onClick.mockClear()
    onSubmit.mockClear()
  })

  describe('when used inside a form', () => {
    it('should activate with the keyboard without submitting the form', async () => {
      const user = userEvent.setup()
      render(
        <form onSubmit={onSubmit}>
          <QuantityButton direction="increase" label="Add item" onClick={onClick} />
        </form>
      )

      await user.tab()
      expect(screen.getByRole('button', { name: 'Add item' })).toHaveFocus()
      await user.keyboard('{Enter}[Space]')

      expect(onClick).toHaveBeenCalledTimes(2)
      expect(onSubmit).not.toHaveBeenCalled()
    })
  })

  describe('when disabled', () => {
    it('should block pointer activation and skip the button in the tab order', async () => {
      const user = userEvent.setup()
      render(<QuantityButton direction="decrease" label="Remove item" onClick={onClick} disabled />)

      const button = screen.getByRole('button', { name: 'Remove item' })
      await user.click(button)
      await user.tab()

      expect(button).toBeDisabled()
      expect(button).not.toHaveFocus()
      expect(onClick).not.toHaveBeenCalled()
    })
  })
})
