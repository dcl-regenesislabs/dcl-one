import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { CartItem } from './CartItem'

describe('CartItem', () => {
  describe('when it shows a NAME in a purchase', () => {
    it('should show the art, the name, the creator and the price, with no quantity', () => {
      const { container } = render(
        <CartItem
          art={<span data-testid="art" />}
          title="Nacho.dcl.eth"
          creator={{ name: 'Decentraland', avatar: <svg data-testid="avatar" /> }}
          price={<span>97 Credits</span>}
        />
      )
      expect(screen.getByTestId('art')).toBeInTheDocument()
      expect(screen.getByText('Nacho.dcl.eth')).toBeInTheDocument()
      expect(screen.getByText('Decentraland')).toBeInTheDocument()
      expect(screen.getByTestId('avatar').parentElement).toHaveAttribute('aria-hidden', 'true')
      expect(screen.getByText('97 Credits')).toBeInTheDocument()
      expect(container.textContent).toBe('Nacho.dcl.ethDecentraland97 Credits')
    })
  })

  describe('when it has a quantity', () => {
    it('should put the quantity after the price', () => {
      render(
        <CartItem
          art={null}
          title="Hat"
          price={<span>10 Credits</span>}
          quantity={<button type="button">Add one</button>}
        />
      )
      const price = screen.getByText('10 Credits').parentElement!
      expect(price.nextElementSibling).toContainElement(screen.getByRole('button', { name: 'Add one' }))
    })
  })
})
