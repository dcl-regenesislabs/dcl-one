import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { Alert } from './Alert'

describe('Alert', () => {
  describe('when it is a warning', () => {
    it('should be a status with its message, its tone and a decorative icon', () => {
      render(<Alert tone="warning">Insufficient Funds. You will need to buy 95 Credits to purchase this NAME.</Alert>)
      const alert = screen.getByRole('status')
      expect(alert).toHaveAttribute('data-tone', 'warning')
      expect(alert).toHaveTextContent('Insufficient Funds. You will need to buy 95 Credits to purchase this NAME.')
      expect(alert.firstElementChild).toHaveAttribute('aria-hidden', 'true')
      expect(alert.firstElementChild).toBeEmptyDOMElement()
    })
  })

  describe('when it is an error', () => {
    it('should interrupt as an alert', () => {
      render(<Alert tone="error">Something went wrong.</Alert>)
      expect(screen.getByRole('alert')).toHaveTextContent('Something went wrong.')
    })
  })

  describe('when it has a title and an action', () => {
    it('should put the title above the message and end the message with the action', () => {
      render(
        <Alert tone="warning" title="Heads up" action={<a href="/shop/credits">Learn more</a>}>
          You need more Credits.
        </Alert>
      )
      const title = screen.getByText('Heads up')
      const link = screen.getByRole('link', { name: 'Learn more' })
      expect(title.nextElementSibling).toBe(link.parentElement)
      expect(link.parentElement).toHaveTextContent('You need more Credits. Learn more')
    })
  })

  describe('when no tone is given', () => {
    it('should be an info status', () => {
      render(<Alert>Saved.</Alert>)
      expect(screen.getByRole('status')).toHaveAttribute('data-tone', 'info')
    })
  })
})
