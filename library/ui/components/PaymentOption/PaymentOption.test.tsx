import { useState } from 'react'
import { render, screen } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { PaymentOption, type PaymentOptionProps } from './PaymentOption'

type Row = Omit<PaymentOptionProps, 'name' | 'checked' | 'onSelect'>

const CREDITS: Row = {
  value: 'credits',
  currency: 'credits',
  label: 'Credits',
  balanceLabel: 'Credits Balance:',
  balance: '200',
  price: '97'
}
const MANA: Row = {
  value: 'mana',
  currency: 'mana',
  label: 'Ethereum MANA',
  balanceLabel: 'MANA Balance:',
  balance: '1,000',
  price: '970',
  rate: '1 Credit = 10 MANA'
}
const POLYGON: Row = {
  value: 'polygon',
  currency: 'mana',
  label: 'Polygon MANA',
  balanceLabel: 'MANA Balance:',
  balance: '2,000',
  price: '970'
}

function Choice({ rows, initial, onPay }: { rows: Row[]; initial: string; onPay?: (value: string) => void }) {
  const [picked, setPicked] = useState(initial)
  return (
    <form
      aria-label="Pay"
      onSubmit={(event) => {
        event.preventDefault()
        onPay?.(picked)
      }}
    >
      <fieldset>
        <legend>Payment method</legend>
        {rows.map((row) => (
          <PaymentOption key={row.value} {...row} name="pay" checked={picked === row.value} onSelect={setPicked} />
        ))}
      </fieldset>
      <button type="submit">Buy</button>
    </form>
  )
}

describe('PaymentOption', () => {
  let user: UserEvent

  beforeEach(() => {
    user = userEvent.setup()
  })

  describe('when three rows make one choice', () => {
    it('should be three radios named by their labels, exactly one checked', () => {
      render(<Choice rows={[CREDITS, MANA, POLYGON]} initial="credits" />)
      const radios = screen.getAllByRole('radio')
      expect(radios).toHaveLength(3)
      expect(radios.map((radio) => radio.getAttribute('aria-labelledby') && radio.closest('label')?.dataset.checked)).toEqual([
        'true',
        undefined,
        undefined
      ])
      expect(screen.getByRole('radio', { name: 'Credits' })).toBeChecked()
      expect(screen.getByRole('radio', { name: 'Ethereum MANA' })).not.toBeChecked()
      expect(screen.getByRole('radio', { name: 'Polygon MANA' })).not.toBeChecked()
    })

    it('should describe each radio with its balance, price and rate, each read with its unit', () => {
      render(<Choice rows={[CREDITS, MANA]} initial="credits" />)
      // jsdom's computation drops the spaces between inline parts that a browser keeps.
      expect(screen.getByRole('radio', { name: 'Credits' })).toHaveAccessibleDescription(
        /^Credits Balance:\s*200\s*Credits\s*97\s*Credits$/
      )
      expect(screen.getByRole('radio', { name: 'Ethereum MANA' })).toHaveAccessibleDescription(
        /^MANA Balance:\s*1,000\s*MANA\s*970\s*MANA\s*1 Credit = 10 MANA$/
      )
    })

    it('should move the choice with the arrows, skipping a disabled row, and pay with the checked one', async () => {
      const onPay = vi.fn()
      render(
        <Choice
          rows={[CREDITS, { ...MANA, disabled: true, unavailableText: 'Not enough MANA' }, POLYGON]}
          initial="credits"
          onPay={onPay}
        />
      )
      screen.getByRole('radio', { name: 'Credits' }).focus()
      await user.keyboard('{ArrowDown}')
      expect(screen.getByRole('radio', { name: 'Polygon MANA' })).toBeChecked()
      expect(screen.getByRole('radio', { name: 'Ethereum MANA' })).not.toBeChecked()
      await user.click(screen.getByRole('button', { name: 'Buy' }))
      expect(onPay).toHaveBeenCalledWith('polygon')
    })
  })

  describe('when a row is disabled', () => {
    it('should not be picked by a click and say why under its balance', async () => {
      render(<Choice rows={[{ ...CREDITS, disabled: true, unavailableText: 'Not enough Credits' }, MANA]} initial="mana" />)
      await user.click(screen.getByText('200'))
      const credits = screen.getByRole('radio', { name: 'Credits' })
      expect(credits).toBeDisabled()
      expect(credits).not.toBeChecked()
      expect(screen.getByRole('radio', { name: 'Ethereum MANA' })).toBeChecked()
      expect(credits).toHaveAccessibleDescription(expect.stringContaining('Not enough Credits'))
    })
  })

  describe('when the whole row is clicked', () => {
    it('should pick that row', async () => {
      render(<Choice rows={[CREDITS, MANA]} initial="credits" />)
      await user.click(screen.getByText('1,000'))
      expect(screen.getByRole('radio', { name: 'Ethereum MANA' })).toBeChecked()
    })
  })
})
