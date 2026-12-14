import '@testing-library/jest-dom/vitest'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { InputExplorerNames } from '../InputExplorerNames/InputExplorerNames'
import { InputWebCreatorTools } from '../InputWebCreatorTools/InputWebCreatorTools'

// What the browser draws is test/number-steppers.browser.build.test.ts's: the field's computed appearance in Chrome.
describe.each([
  ['InputWebCreatorTools', InputWebCreatorTools],
  ['InputExplorerNames', InputExplorerNames]
] as const)('%s with a number', (_, Field) => {
  describe('when steppers is left out', () => {
    it('should keep the browser arrows and pass no steppers attribute to the input', () => {
      render(<Field label="Amount" type="number" />)
      const input = screen.getByRole('spinbutton', { name: 'Amount' })
      expect(input).not.toHaveAttribute('data-steppers')
      expect(input).not.toHaveAttribute('steppers')
    })
  })

  describe('when steppers is false', () => {
    it('should mark the input for the rule that hides its arrows', () => {
      render(<Field label="Amount" type="number" steppers={false} />)
      expect(screen.getByRole('spinbutton', { name: 'Amount' })).toHaveAttribute('data-steppers', 'hidden')
    })
  })
})
