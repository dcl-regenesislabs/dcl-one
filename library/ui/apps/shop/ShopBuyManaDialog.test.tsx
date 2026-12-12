import { createRef } from 'react'
import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { ShopBuyManaDialog, type ShopBuyManaStep } from './ShopBuyManaDialog'

/** A press and a release on the dialog's backdrop, outside its box (jsdom lays the box out at 0 × 0). */
function pressBackdrop() {
  const dialog = screen.getByRole('dialog')
  fireEvent.pointerDown(dialog, { clientX: -10, clientY: -10 })
  fireEvent.click(dialog, { clientX: -10, clientY: -10 })
}

const status = (over: Partial<Extract<ShopBuyManaStep, { kind: 'status' }>> = {}): ShopBuyManaStep => ({
  kind: 'status',
  outcome: 'pending',
  network: 'polygon',
  ...over
})

describe('ShopBuyManaDialog', () => {
  describe('when it introduces buying MANA (buy-mana/introduction)', () => {
    it('should say what MANA is and how buying it works, on the titled modal, and continue to Transak', () => {
      const onContinue = vi.fn()
      render(<ShopBuyManaDialog step={{ kind: 'intro', onContinue }} onClose={() => undefined} />)
      const dialog = screen.getByRole('dialog', { name: 'Buy MANA' })
      expect(dialog).toHaveAttribute('data-layout', 'titled')
      expect(screen.getByText(/MANA is Decentraland's cryptocurrency/)).toBeInTheDocument()
      const benefits = within(screen.getByRole('list')).getAllByRole('listitem')
      expect(benefits.map((item) => item.textContent)).toEqual([
        'Buy with a credit or debit card',
        'MANA is added directly to your account',
        'Your purchase may take a few minutes'
      ])
      expect(screen.getByText('Payments are securely processed by Transak.')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: 'Continue to Transak' }))
      expect(onContinue).toHaveBeenCalledTimes(1)
    })

    it('should wait while Transak is being prepared, and say why it did not open', () => {
      const onContinue = vi.fn()
      render(
        <ShopBuyManaDialog step={{ kind: 'intro', onContinue, busy: true, error: "Card purchases aren't available right now." }} onClose={() => undefined} />
      )
      expect(screen.getByRole('alert')).toHaveTextContent("Card purchases aren't available right now.")
      fireEvent.click(screen.getByRole('button', { name: /Continue to Transak/ }))
      expect(onContinue).not.toHaveBeenCalled()
    })

    it('should close on a press on the backdrop', () => {
      const onClose = vi.fn()
      render(<ShopBuyManaDialog step={{ kind: 'intro', onContinue: vi.fn() }} onClose={onClose} />)
      pressBackdrop()
      expect(onClose).toHaveBeenCalled()
    })
  })

  describe('when the widget is open', () => {
    it("should show Transak's checkout in a frame that may use the camera and payments", () => {
      render(<ShopBuyManaDialog step={{ kind: 'widget', url: 'https://global.transak.com/?sessionId=s-1' }} onClose={() => undefined} />)
      const frame = screen.getByTitle('Transak checkout')
      expect(frame).toHaveAttribute('src', 'https://global.transak.com/?sessionId=s-1')
      expect(frame).toHaveAttribute('allow', 'camera;microphone;payment')
    })

    it('should wait for Transak with no frame, saying what it waits on', () => {
      const view = render(<ShopBuyManaDialog step={{ kind: 'widget', url: null }} onClose={() => undefined} />)
      expect(screen.getByRole('progressbar', { name: 'Opening Transak' })).toBeInTheDocument()
      expect(screen.queryByTitle('Transak checkout')).toBeNull()
      view.rerender(<ShopBuyManaDialog step={{ kind: 'widget', url: null, waiting: 'Checking your order' }} onClose={() => undefined} />)
      expect(screen.getByRole('progressbar', { name: 'Checking your order' })).toBeInTheDocument()
    })

    it('should stay open on a press on the backdrop, so a click beside the checkout does not drop the purchase', () => {
      const onClose = vi.fn()
      render(<ShopBuyManaDialog step={{ kind: 'widget', url: 'https://global.transak.com/?sessionId=s-1' }} onClose={onClose} />)
      pressBackdrop()
      expect(onClose).not.toHaveBeenCalled()
    })
  })

  describe('when the purchase is processing (buy-mana/processing)', () => {
    it('should show the status, the amount floored to the cent, the note and the two actions', () => {
      const onClose = vi.fn()
      render(<ShopBuyManaDialog step={status({ manaAmount: 12.341 })} onClose={onClose} />)
      expect(screen.getByRole('heading', { name: 'Your MANA is on its way!' })).toBeInTheDocument()
      expect(screen.getByText(/Your purchase is being processed/)).toBeInTheDocument()
      expect(screen.getByText('Purchase status').nextElementSibling).toHaveTextContent('Processing')
      expect(screen.getByText('Amount').nextElementSibling).toHaveTextContent('12.34')
      expect(screen.getByText("We'll notify you as soon as your MANA is available.")).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'View transaction details' })).toBeDisabled()
      fireEvent.click(screen.getByRole('button', { name: 'Continue exploring' }))
      expect(onClose).toHaveBeenCalled()
    })

    it('should leave the amount out until it is known, and link the transaction once there is one', () => {
      render(<ShopBuyManaDialog step={status({ txHref: 'https://polygonscan.com/tx/0x1' })} onClose={() => undefined} />)
      expect(screen.queryByText('Amount')).toBeNull()
      expect(screen.getByRole('link', { name: 'View transaction details' })).toHaveAttribute('href', 'https://polygonscan.com/tx/0x1')
    })
  })

  describe('when the MANA arrived (buy-mana/success-generic)', () => {
    it('should show the amount received and lead to the balance or back to shopping', () => {
      const onClose = vi.fn()
      const onViewBalance = vi.fn()
      render(<ShopBuyManaDialog step={status({ outcome: 'completed', manaAmount: 8000, onViewBalance })} onClose={onClose} />)
      expect(screen.getByRole('heading', { name: "You're all set!" })).toBeInTheDocument()
      expect(screen.getByText('+8,000')).toBeInTheDocument()
      expect(screen.getByText('Your MANA has been added to your account and is ready to use.')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: 'View balance' }))
      expect(onViewBalance).toHaveBeenCalled()
      fireEvent.click(screen.getByRole('button', { name: 'Continue shopping' }))
      expect(onClose).toHaveBeenCalled()
    })

    it('should offer only Continue shopping when there is no balance to show', () => {
      render(<ShopBuyManaDialog step={status({ outcome: 'completed', manaAmount: 8000 })} onClose={() => undefined} />)
      expect(screen.queryByRole('button', { name: 'View balance' })).toBeNull()
      expect(screen.getByRole('button', { name: 'Continue shopping' })).toBeInTheDocument()
    })
  })

  describe('when the order ended without MANA, or the dialog stopped checking (not designed)', () => {
    it('should say the payment failed, with Transak\'s reason, and offer to try again', () => {
      const onRetry = vi.fn()
      render(<ShopBuyManaDialog step={status({ outcome: 'failed', reason: 'Card declined', onRetry })} onClose={() => undefined} />)
      expect(screen.getByRole('heading', { name: "The payment didn't go through" })).toBeInTheDocument()
      expect(screen.getByText(/No MANA was sent/)).toBeInTheDocument()
      expect(screen.getByText('Card declined')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
      expect(onRetry).toHaveBeenCalled()
    })

    it('should say the MANA still arrives once it stopped checking, with no way to buy again', () => {
      const onClose = vi.fn()
      render(<ShopBuyManaDialog step={status({ outcome: 'untracked' })} onClose={onClose} />)
      expect(screen.getByRole('heading', { name: 'We stopped checking this order' })).toBeInTheDocument()
      expect(screen.getByText(/still arrives in your account/)).toBeInTheDocument()
      expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull()
      // The action is "Done", so only the title bar's control is named "Close".
      expect(screen.getAllByRole('button', { name: 'Close' })).toHaveLength(1)
      fireEvent.click(screen.getByRole('button', { name: 'Done' }))
      expect(onClose).toHaveBeenCalled()
    })
  })

  describe('when it closes', () => {
    it('should return focus to the element the caller names, or to its fallback when that one left the page', () => {
      const target = document.createElement('button')
      const fallback = document.createElement('button')
      document.body.append(target, fallback)
      const returnFocusRef = createRef<HTMLElement>() as { current: HTMLElement | null }
      const returnFocusFallbackRef = createRef<HTMLElement>() as { current: HTMLElement | null }
      returnFocusRef.current = target
      returnFocusFallbackRef.current = fallback
      const view = render(
        <ShopBuyManaDialog
          step={status({ outcome: 'failed' })}
          onClose={() => undefined}
          returnFocusRef={returnFocusRef}
          returnFocusFallbackRef={returnFocusFallbackRef}
        />
      )
      view.unmount()
      expect(document.activeElement).toBe(target)

      target.remove()
      const again = render(
        <ShopBuyManaDialog
          step={status({ outcome: 'failed' })}
          onClose={() => undefined}
          returnFocusRef={returnFocusRef}
          returnFocusFallbackRef={returnFocusFallbackRef}
        />
      )
      again.unmount()
      expect(document.activeElement).toBe(fallback)
      fallback.remove()
    })
  })
})
