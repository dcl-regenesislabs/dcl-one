import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { QuantityStepper } from './QuantityStepper'

const labels = {
  label: 'Quantity of credits packs',
  decreaseLabel: 'Fewer credits packs',
  increaseLabel: 'More credits packs'
}

describe('QuantityStepper', () => {
  const onChange = vi.fn()

  beforeEach(() => {
    onChange.mockClear()
  })

  describe('when the caller controls the quantity', () => {
    it('should request changes and show the caller value in a polite status region', async () => {
      const user = userEvent.setup()
      const { rerender } = render(<QuantityStepper {...labels} value={2} onChange={onChange} />)
      const group = screen.getByRole('group', { name: labels.label })
      const output = within(group).getByRole('status')
      const decrease = within(group).getByRole('button', { name: labels.decreaseLabel })
      const increase = within(group).getByRole('button', { name: labels.increaseLabel })

      await user.click(increase)
      expect(onChange).toHaveBeenLastCalledWith(3)
      expect(output).toHaveTextContent('2')

      rerender(<QuantityStepper {...labels} value={3} onChange={onChange} />)
      expect(output).toHaveAttribute('aria-live', 'polite')
      expect(output).toHaveTextContent('3')

      await user.click(decrease)
      expect(onChange).toHaveBeenLastCalledWith(2)
    })
  })

  describe('when the value reaches a bound', () => {
    it.each([
      { value: 1, max: undefined, blocked: labels.decreaseLabel, available: labels.increaseLabel },
      { value: 4, max: 4, blocked: labels.increaseLabel, available: labels.decreaseLabel }
    ])('should disable only $blocked at value $value', async ({ value, max, blocked, available }) => {
      const user = userEvent.setup()
      render(<QuantityStepper {...labels} value={value} max={max} onChange={onChange} />)

      const button = screen.getByRole('button', { name: blocked })
      expect(button).toBeDisabled()
      expect(screen.getByRole('button', { name: available })).toBeEnabled()
      await user.click(button)
      expect(onChange).not.toHaveBeenCalled()
    })
  })

  describe('when the supplied value is outside a changed range', () => {
    it.each([
      { value: 7, action: labels.decreaseLabel, next: 4 },
      { value: 0, action: labels.increaseLabel, next: 3 }
    ])('should request the closest allowed quantity from $value', async ({ value, action, next }) => {
      const user = userEvent.setup()
      render(<QuantityStepper {...labels} value={value} min={3} max={4} onChange={onChange} />)
      await user.click(screen.getByRole('button', { name: action }))
      expect(onChange).toHaveBeenCalledWith(next)
    })
  })

  describe('when the control cannot change quantity', () => {
    it.each([
      { value: 2, disabled: true },
      { value: 2.5 },
      { value: 2, min: 1.5 },
      { value: 2, max: 4.5 },
      { value: 2, min: 3, max: 1 },
      { value: 2, min: 2, max: 2 }
    ])('should keep both actions disabled for %o', async (props) => {
      const user = userEvent.setup()
      render(<QuantityStepper {...labels} {...props} onChange={onChange} />)

      for (const button of screen.getAllByRole('button')) {
        expect(button).toBeDisabled()
        await user.click(button)
      }
      expect(onChange).not.toHaveBeenCalled()
    })
  })
})
