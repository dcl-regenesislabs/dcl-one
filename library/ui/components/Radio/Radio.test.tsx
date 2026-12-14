import { render, screen } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import { beforeEach, describe, expect, it } from 'vitest'
import { Radio, RadioControl } from './Radio'
import styles from './Radio.module.css'
import { RadioLabel } from '../RadioLabel/RadioLabel'

describe('Radio and RadioLabel', () => {
  let user: UserEvent

  beforeEach(() => {
    user = userEvent.setup()
  })

  describe('when the controls share a form group', () => {
    beforeEach(() => {
      render(
        <form aria-label="Status">
          <Radio aria-label="All" name="status" value="all" defaultChecked />
          <RadioLabel label="On sale" name="status" value="on_sale" labelPosition="start" />
          <RadioLabel label="Not available" name="status" value="disabled" disabled />
        </form>
      )
    })

    it('should select through the visible label and submit only that value', async () => {
      await user.click(screen.getByText('On sale'))
      expect(screen.getByRole('radio', { name: 'On sale' })).toBeChecked()
      expect(screen.getByRole('radio', { name: 'All' })).not.toBeChecked()
      expect(new FormData(screen.getByRole<HTMLFormElement>('form')).get('status')).toBe('on_sale')
    })

    it('should keep the current value when the disabled label is clicked', async () => {
      await user.click(screen.getByText('Not available'))
      expect(screen.getByRole('radio', { name: 'Not available' })).toBeDisabled()
      expect(screen.getByRole('radio', { name: 'All' })).toBeChecked()
    })
  })

  describe('when the row has a help control', () => {
    beforeEach(() => {
      render(<RadioLabel label="Use default" help={<button type="button">Help</button>} />)
    })

    it('should keep help outside the accessible name and selection target', async () => {
      await user.click(screen.getByRole('button', { name: 'Help' }))
      expect(screen.getByRole('radio', { name: 'Use default' })).not.toBeChecked()
    })
  })

  describe('when it wears a look', () => {
    it('should keep the ring markup when no look is given', () => {
      const { container } = render(<Radio aria-label="Credits" name="pay" />)
      expect(container.querySelector('[data-look]')).toBeNull()
      expect(container.querySelector(`.${styles.ring}`)).not.toBeNull()
      expect(container.querySelector(`.${styles.box}`)).toBeNull()
    })

    it('should draw the checkbox box on a native radio that still moves with the arrows', async () => {
      const { container } = render(
        <fieldset>
          <legend>Pay with</legend>
          <RadioControl look="check" variant="filled" aria-label="Credits" name="pay" value="credits" defaultChecked />
          <RadioControl look="check" variant="filled" aria-label="MANA" name="pay" value="mana" />
        </fieldset>
      )
      expect(container.querySelectorAll('[data-look="check"]')).toHaveLength(2)
      expect(container.querySelector(`.${styles.ring}`)).toBeNull()
      expect(container.querySelectorAll(`.${styles.box} svg`)).toHaveLength(2)
      screen.getByRole('radio', { name: 'Credits' }).focus()
      await user.keyboard('{ArrowDown}')
      expect(screen.getByRole('radio', { name: 'MANA' })).toBeChecked()
      expect(screen.getByRole('radio', { name: 'Credits' })).not.toBeChecked()
    })
  })
})
