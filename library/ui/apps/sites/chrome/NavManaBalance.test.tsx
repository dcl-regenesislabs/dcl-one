import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ComponentPropsWithoutRef } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { NavManaBalance } from './NavManaBalance'

describe('NavManaBalance', () => {
  describe('when rendered with a balance and a link', () => {
    it('should link the amount with the network mark hidden from assistive technology', () => {
      render(
        <NavManaBalance
          network="ethereum"
          label="12.5"
          href="/account/wallets"
          aria-label="12.5 MANA on Ethereum"
        />
      )
      const link = screen.getByRole('link', { name: '12.5 MANA on Ethereum' })
      expect(link).toHaveAttribute('href', '/account/wallets')
      expect(link).toHaveAttribute('data-network', 'ethereum')
      expect(link).toHaveTextContent('12.5')
      expect(link.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    })
  })

  describe('when given a tooltip', () => {
    it('should name the currency and its network on hover', async () => {
      const user = userEvent.setup()
      render(
        <NavManaBalance network="polygon" label="3" href="#wallets" tooltip="MANA on Polygon" />
      )
      const link = screen.getByRole('link')
      await user.hover(link)
      expect(screen.getByRole('tooltip').textContent).toBe('MANA on Polygon')
    })
  })

  describe('when given the app router link', () => {
    it('should render through it, keep the caller class and forward the click', () => {
      const onClick = vi.fn()
      const RouterLink = (props: ComponentPropsWithoutRef<'a'>) => <a data-router="" {...props} />
      render(
        <NavManaBalance
          as={RouterLink}
          network="polygon"
          label="0"
          href="/account/wallets"
          className="hook"
          onClick={onClick}
        />
      )
      const link = screen.getByRole('link', { name: '0' })
      expect(link).toHaveAttribute('data-router')
      expect(link).toHaveAttribute('data-network', 'polygon')
      expect(link).toHaveClass('root', 'hook')
      fireEvent.click(link)
      expect(onClick).toHaveBeenCalledTimes(1)
    })
  })
})
