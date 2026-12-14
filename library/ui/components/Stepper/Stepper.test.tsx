import { render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { Stepper } from './Stepper'

describe('Stepper', () => {
  describe('when the second of three steps is current', () => {
    beforeEach(() => {
      render(<Stepper steps={['Details', 'Media', 'Review']} current={2} label="Step 2 of 3" testId="steps" />)
    })

    it('should identify the current step and keep the completed step in the list', () => {
      const list = screen.getByRole('list', { name: 'Step 2 of 3' })
      const steps = within(list).getAllByRole('listitem')
      expect(steps).toHaveLength(3)
      expect(steps[0]).not.toHaveAttribute('aria-current')
      expect(steps[1]).toHaveAttribute('aria-current', 'step')
      expect(screen.getByTestId('steps-1')).toHaveAttribute('data-state', 'done')
      expect(screen.getByTestId('steps-3')).toHaveAttribute('data-state', 'todo')
    })
  })
})
