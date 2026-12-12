import { useState } from 'react'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { CreditsCard } from './CreditsCard'

function Packs({ onBuy, disabled = false }: { onBuy: () => void; disabled?: boolean }) {
  const [selected, setSelected] = useState('small')
  return (
    <fieldset>
      <legend>Credit packs</legend>
      {[
        { value: 'small', amount: '500', price: '$4.99' },
        { value: 'large', amount: '1,000', price: '$9.99' }
      ].map((pack) => (
        <CreditsCard
          key={pack.value}
          {...pack}
          name="pack"
          creditsLabel="Credits"
          image={{ src: '/credits.webp' }}
          selected={selected === pack.value}
          onSelect={setSelected}
          disabled={disabled && pack.value === 'large'}
          action={{ kind: 'button', label: `Buy ${pack.amount}`, onClick: onBuy }}
        />
      ))}
    </fieldset>
  )
}

describe('CreditsCard', () => {
  describe('when selecting a pack with the keyboard', () => {
    let user: ReturnType<typeof userEvent.setup>
    let buy: Mock<() => void>

    beforeEach(() => {
      user = userEvent.setup()
      buy = vi.fn()
      render(<Packs onBuy={buy} />)
    })

    it('should select the next pack without buying it', async () => {
      await user.tab()
      expect(screen.getByRole('radio', { name: '500 Credits' })).toHaveFocus()
      await user.keyboard('{ArrowRight}')
      expect(screen.getByRole('radio', { name: '1,000 Credits' })).toHaveFocus()
      expect(screen.getByRole('radio', { name: '1,000 Credits' })).toBeChecked()
      expect(buy).not.toHaveBeenCalled()
    })
  })

  describe('when buying a pack directly', () => {
    let user: ReturnType<typeof userEvent.setup>
    let buy: Mock<() => void>

    beforeEach(() => {
      user = userEvent.setup()
      buy = vi.fn()
      render(<Packs onBuy={buy} />)
    })

    it('should invoke the purchase action without changing the selection', async () => {
      await user.click(screen.getByRole('button', { name: 'Buy 1,000, $9.99' }))
      expect(buy).toHaveBeenCalledTimes(1)
      expect(screen.getByRole('radio', { name: '500 Credits' })).toBeChecked()
    })
  })

  describe('when a pack has a quantity action', () => {
    let user: ReturnType<typeof userEvent.setup>
    let select: Mock<(value: string) => void>
    let changeQuantity: Mock<(value: number) => void>

    beforeEach(() => {
      user = userEvent.setup()
      select = vi.fn()
      changeQuantity = vi.fn()
      render(
        <CreditsCard
          name="pack"
          value="small"
          amount="500"
          price="$4.99"
          creditsLabel="Credits"
          image={{ src: '/credits.webp' }}
          selected={false}
          onSelect={select}
          action={{
            kind: 'stepper',
            stepper: {
              label: 'Pack quantity',
              value: 0,
              onChange: changeQuantity,
              min: 0,
              max: 1,
              decreaseLabel: 'Fewer packs',
              increaseLabel: 'More packs'
            }
          }}
        />
      )
    })

    it('should increment from zero without selecting the pack', async () => {
      await user.click(screen.getByRole('button', { name: 'More packs' }))
      expect(changeQuantity).toHaveBeenCalledExactlyOnceWith(1)
      expect(select).not.toHaveBeenCalled()
    })
  })

  describe('when the pack is disabled', () => {
    let user: ReturnType<typeof userEvent.setup>
    let buy: Mock<() => void>

    beforeEach(() => {
      user = userEvent.setup()
      buy = vi.fn()
      render(<Packs onBuy={buy} disabled />)
    })

    it('should disable selection and purchase', async () => {
      expect(screen.getByRole('radio', { name: '1,000 Credits' })).toBeDisabled()
      await user.click(screen.getByRole('button', { name: 'Buy 1,000, $9.99' }))
      expect(buy).not.toHaveBeenCalled()
    })
  })
})
