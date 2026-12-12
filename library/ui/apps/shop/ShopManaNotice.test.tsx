import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { SHOP_MANA_ON_ITS_WAY, ShopManaNotice } from './ShopManaNotice'

describe('ShopManaNotice', () => {
  describe('when it is in its default state', () => {
    it('should show a note with its words, the MANA mark in a hidden chip, and its action', () => {
      render(
        <ShopManaNotice processing={false} lead="LAND purchases require MANA." rest="Buy some." action={<button type="button">Buy MANA</button>} />
      )
      const note = screen.getByRole('note')
      expect(note.querySelector('p')).toHaveTextContent('LAND purchases require MANA. Buy some.')
      expect(note.querySelector('strong')).toHaveTextContent('LAND purchases require MANA.')
      expect(screen.queryByRole('progressbar', { hidden: true })).toBeNull()
      expect(note.querySelector('[aria-hidden="true"] svg')).not.toBeNull()
      expect(screen.getByRole('button', { name: 'Buy MANA' }).parentElement).toBe(note)
    })
  })

  describe('when an order is on its way', () => {
    it('should show the spinner in place of the mark, and say the MANA is on its way', () => {
      render(
        <ShopManaNotice
          processing
          lead={SHOP_MANA_ON_ITS_WAY.lead}
          rest={SHOP_MANA_ON_ITS_WAY.rest}
          action={<button type="button">View status</button>}
        />
      )
      // The chip is decoration: its spinner is hidden from assistive technology with it.
      expect(screen.getByRole('progressbar', { hidden: true }).closest('[aria-hidden="true"]')).not.toBeNull()
      expect(screen.getByRole('note').querySelector('p')).toHaveTextContent("Your MANA is on its way. We'll notify you once it's available.")
    })
  })

  describe('when its words are live', () => {
    it('should announce a change of its words from the same paragraph', () => {
      const { rerender } = render(
        <ShopManaNotice processing={false} live lead="A." rest="B." action={<button type="button">Act</button>} />
      )
      const words = screen.getByRole('note').querySelector('p')!
      expect(words).toHaveAttribute('aria-live', 'polite')
      rerender(<ShopManaNotice processing live lead="C." rest="D." action={<button type="button">Act</button>} />)
      expect(screen.getByRole('note').querySelector('p')).toBe(words)
      expect(words).toHaveTextContent('C. D.')
    })

    it('should not be a live region unless asked', () => {
      render(<ShopManaNotice processing={false} lead="A." rest="B." action={null} />)
      expect(screen.getByRole('note').querySelector('p')).not.toHaveAttribute('aria-live')
    })
  })
})
