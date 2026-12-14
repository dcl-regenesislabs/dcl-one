import { fireEvent, render, screen } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { ShopNamesHero } from './ShopNamesHero'

const hero = (over: Partial<Parameters<typeof ShopNamesHero>[0]> = {}) =>
  render(<ShopNamesHero value="" onChange={vi.fn()} maxLength={15} canClaim={false} onClaim={vi.fn()} {...over} />)

describe('ShopNamesHero', () => {
  it("draws the visitor's body render, and Decentraland's default avatar without one", () => {
    const { container, unmount } = hero({ avatar: 'https://example.com/body.png' })
    expect(container.querySelector('img[src="https://example.com/body.png"]')).not.toBeNull()
    unmount()
    const fallback = hero()
    expect(fallback.container.querySelector('img[src*="default-avatar-body"]')).not.toBeNull()
  })

  it("hands the picture to the live avatar, in a decorative box that takes no focus or pointer", () => {
    const live = vi.fn((snapshot: ReactNode) => <div data-testid="live">{snapshot}</div>)
    hero({ avatar: 'https://example.com/body.png', live })
    const stage = screen.getByTestId('names-hero-stage')
    expect(stage).toHaveAttribute('inert')
    expect(stage).toHaveAttribute('aria-hidden', 'true')
    expect(screen.getByTestId('live').parentElement).toBe(stage)
    expect(screen.getByTestId('live').querySelector('img[src="https://example.com/body.png"]')).not.toBeNull()
  })

  it('draws the picture alone in the box without a live avatar, as the in-world Shop does', () => {
    const { container } = hero({ avatar: 'https://example.com/body.png' })
    const stage = screen.getByTestId('names-hero-stage')
    expect(stage.children).toHaveLength(1)
    expect(stage.firstElementChild).toBe(container.querySelector('img[src="https://example.com/body.png"]'))
  })

  it('falls back to the default avatar when the body render fails', () => {
    const { container } = hero({ avatar: 'https://example.com/broken.png' })
    fireEvent.error(container.querySelector('img[src="https://example.com/broken.png"]')!)
    expect(container.querySelector('img[src*="default-avatar-body"]')).not.toBeNull()
  })

  it("draws the same markup whatever the viewport, so the server's HTML already has the phone's CLAIM NAME", () => {
    const original = window.matchMedia
    const markup = (matches: boolean) => {
      window.matchMedia = ((media: string) => ({
        matches,
        media,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false
      })) as typeof window.matchMedia
      const { container, unmount } = hero({ value: 'Nacho', canClaim: true, price: 100 })
      // useId's ids differ from one root to the next; everything else must not.
      const html = container.innerHTML.replace(/(id|for|aria-labelledby|aria-describedby)="[^"]*"/g, '$1=""')
      unmount()
      return html
    }
    try {
      expect(markup(true)).toBe(markup(false))
    } finally {
      window.matchMedia = original
    }
  })

  it('mirrors the NAME in the nametag and counts it', () => {
    hero({ value: 'Nacho' })
    expect(screen.getByTestId('names-nametag')).toHaveTextContent('Nacho')
    expect(screen.getByText('5/15')).toBeInTheDocument()
  })

  it('reads the field, then the line under it, then CLAIM NAME, whatever the layout puts where', () => {
    hero({ value: 'Nacho', message: 'Checking availability…' })
    const field = screen.getByRole('textbox', { name: 'Search for a NAME' })
    const line = screen.getByText('Checking availability…')
    const claim = screen.getByTestId('names-claim')
    expect(field.compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(line.compareDocumentPosition(claim) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })

  it('keeps the counter over a message, and describes the field with the message', () => {
    hero({ value: 'Nacho', message: 'Checking availability…' })
    expect(screen.getByText('5/15')).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Search for a NAME' })).toHaveAccessibleDescription(
      'Checking availability…'
    )
  })

  it('puts an error in place of the counter, with its action under it, and describes the field with the error only', () => {
    hero({
      value: 'taken',
      invalid: true,
      error: 'This NAME is taken.',
      action: <a href="/resale">Make offer</a>,
      price: 100
    })
    expect(screen.queryByText('5/15')).toBeNull()
    const field = screen.getByRole('textbox', { name: 'Search for a NAME' })
    expect(field).toHaveAttribute('aria-invalid', 'true')
    expect(field).toHaveAccessibleDescription('This NAME is taken.')
    expect(screen.getByText('This NAME is taken.').closest('[role="status"]')).not.toBeNull()
    expect(screen.getByRole('link', { name: 'Make offer' })).toHaveAttribute('href', '/resale')
    // A NAME that can't be claimed still shows its price on the disabled CLAIM NAME.
    expect(screen.getByTestId('names-claim')).toBeDisabled()
    expect(screen.getByTestId('names-claim')).toHaveTextContent('100')
  })

  it('keeps the reserved error out of the text and of assistive technology', () => {
    const { container } = hero({ value: 'Nacho', reserve: 'This NAME is taken. Choose another NAME.' })
    const reserve = container.querySelector('[data-text]')
    expect(reserve).toHaveAttribute('aria-hidden', 'true')
    expect(reserve).toHaveAttribute('data-text', 'This NAME is taken. Choose another NAME.')
    expect(reserve).toBeEmptyDOMElement()
    expect(screen.queryByText(/This NAME is taken/)).toBeNull()
  })

  it('describes the field with nothing while there is no line under it', () => {
    hero({ value: 'Nacho' })
    expect(screen.getByRole('textbox', { name: 'Search for a NAME' })).not.toHaveAttribute('aria-describedby')
  })
})
