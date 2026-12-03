import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { ManaWei } from '../../../shop/model/money'
import { ShopPaymentCtas } from './ShopPaymentCtas'

const MANA = (5n * 10n ** 18n) as ManaWei
const base = { creditsLabel: 'Buy with Credits', creditsFallback: null, manaShortfall: null }

describe('ShopPaymentCtas', () => {
  it('should pay on the rail its button names', () => {
    const onPay = vi.fn()
    render(
      <ShopPaymentCtas
        {...base}
        rails={[{ method: 'credits' }, { method: 'mana', manaWei: MANA, chainId: 137 }]}
        onPay={onPay}
      />
    )
    fireEvent.click(screen.getByTestId('pay-with-mana'))
    expect(onPay).toHaveBeenCalledWith({ method: 'mana', manaWei: MANA, chainId: 137 })
    fireEvent.click(screen.getByRole('button', { name: 'Buy with Credits' }))
    expect(onPay).toHaveBeenLastCalledWith({ method: 'credits' })
  })

  it('should keep the credits fallback when no rail covers the purchase', () => {
    const onClick = vi.fn()
    const onPay = vi.fn()
    render(
      <ShopPaymentCtas
        {...base}
        rails={[]}
        creditsFallback={{ label: 'Get Credits', onClick }}
        onPay={onPay}
      />
    )
    fireEvent.click(screen.getByTestId('pay-with-credits-topup'))
    expect(onClick).toHaveBeenCalledTimes(1)
    expect(onPay).not.toHaveBeenCalled()
  })

  it('should not offer the fallback beside a credits rail', () => {
    render(
      <ShopPaymentCtas
        {...base}
        rails={[{ method: 'credits' }]}
        creditsFallback={{ label: 'Get Credits', onClick: vi.fn() }}
        onPay={vi.fn()}
      />
    )
    expect(screen.queryByTestId('pay-with-credits-topup')).toBeNull()
  })

  it('should show MANA that cannot pay on a disabled button described by its reason', () => {
    const onPay = vi.fn()
    render(
      <ShopPaymentCtas
        {...base}
        rails={[]}
        manaShortfall={{ manaWei: MANA, chainId: 1 }}
        onPay={onPay}
      />
    )
    const button = screen.getByTestId('pay-with-mana-disabled')
    expect(button).toBeDisabled()
    expect(button).toHaveAccessibleDescription('Not enough MANA')
    fireEvent.click(button)
    expect(onPay).not.toHaveBeenCalled()
  })

  it('should disable every rail while busy and mark the group busy while working', () => {
    const onPay = vi.fn()
    const { container } = render(
      <ShopPaymentCtas
        {...base}
        rails={[{ method: 'credits' }, { method: 'mana', manaWei: MANA, chainId: 137 }]}
        busy
        working
        onPay={onPay}
      />
    )
    for (const button of screen.getAllByRole('button')) expect(button).toBeDisabled()
    expect(container.firstElementChild).toHaveAttribute('aria-busy', 'true')
    fireEvent.click(screen.getByTestId('pay-with-mana'))
    expect(onPay).not.toHaveBeenCalled()
  })
})
