import { fireEvent, render, screen, within } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { NAME_PRICE_SLIDER_MAX, ShopNamesFilters, namePriceAt, namePricePosition } from './ShopNamesFilters'

const HREFS = { wearables: '/w', emotes: '/e', lands: '/l' }

function filters(over: Partial<Parameters<typeof ShopNamesFilters>[0]> = {}) {
  const onPrice = vi.fn()
  const onOnSale = vi.fn()
  render(
    <ShopNamesFilters
      hrefs={HREFS}
      minPrice=""
      maxPrice=""
      onPrice={onPrice}
      priceProblem={({ minPrice }) => (minPrice === 'x' ? 'Enter a MANA amount.' : null)}
      onSale
      onOnSale={onOnSale}
      {...over}
    />
  )
  return { onPrice, onOnSale }
}

describe('the NAMEs price slider scale', () => {
  it('puts 10,000 MANA at the middle of the track and 4,000,000 at its end', () => {
    expect(namePriceAt(0)).toBe(0)
    expect(namePriceAt(90)).toBe(10_000)
    expect(namePriceAt(180)).toBe(NAME_PRICE_SLIDER_MAX)
  })

  it('maps every position back to itself through its price', () => {
    for (let position = 0; position <= 180; position++) expect(namePricePosition(namePriceAt(position))).toBe(position)
  })
})

describe('ShopNamesFilters', () => {
  it('checks NAMEs and links the other categories', () => {
    filters()
    expect(screen.getByText('NAMEs').closest('[aria-current]')).toHaveAttribute('aria-current', 'page')
    expect(screen.getByRole('link', { name: 'Wearables' })).toHaveAttribute('href', '/w')
    expect(screen.getByRole('link', { name: 'Emotes' })).toHaveAttribute('href', '/e')
    expect(screen.getByRole('link', { name: 'Lands' })).toHaveAttribute('href', '/l')
  })

  it('applies the typed range on Enter, normalized, and holds back one the page refuses', () => {
    const { onPrice } = filters({ normalizePrice: (r) => ({ minPrice: r.minPrice.trim(), maxPrice: r.maxPrice.trim() }) })
    const form = screen.getByRole('form', { name: 'Price in MANA' })
    fireEvent.change(within(form).getByRole('textbox', { name: 'Minimum price in MANA' }), { target: { value: 'x' } })
    fireEvent.submit(form)
    expect(screen.getByRole('alert')).toHaveTextContent('Enter a MANA amount.')
    expect(onPrice).not.toHaveBeenCalled()
    fireEvent.change(within(form).getByRole('textbox', { name: 'Minimum price in MANA' }), { target: { value: ' 5 ' } })
    fireEvent.submit(form)
    expect(onPrice).toHaveBeenCalledWith({ minPrice: '5', maxPrice: '' })
  })

  it('switches On Sale off', () => {
    const { onOnSale } = filters()
    fireEvent.click(screen.getByRole('switch', { name: 'Only NAMEs on sale' }))
    expect(onOnSale).toHaveBeenCalledWith(false)
  })
})

/** The page's loop: an applied range comes back as the filters' bounds (the URL), and a chip can clear them. */
function Page({ onPrice }: { onPrice: (range: { minPrice: string; maxPrice: string }) => void }) {
  const [range, setRange] = useState({ minPrice: '', maxPrice: '' })
  return (
    <>
      <ShopNamesFilters
        hrefs={HREFS}
        minPrice={range.minPrice}
        maxPrice={range.maxPrice}
        onPrice={(next) => {
          onPrice(next)
          setRange(next)
        }}
        priceProblem={() => null}
        onSale
        onOnSale={vi.fn()}
      />
      <button type="button" onClick={() => setRange({ minPrice: '', maxPrice: '' })}>
        Clear price
      </button>
    </>
  )
}

describe('ShopNamesFilters, as the page feeds the applied range back', () => {
  it('keeps the focus on a handle moved with the keyboard, step after step', () => {
    const onPrice = vi.fn()
    render(<Page onPrice={onPrice} />)
    const handle = screen.getByRole('slider', { name: 'Minimum price' })
    handle.focus()
    for (const position of ['1', '2']) {
      fireEvent.keyDown(handle, { key: 'ArrowRight' })
      fireEvent.change(handle, { target: { value: position } })
      fireEvent.keyUp(handle, { key: 'ArrowRight' })
      expect(handle.isConnected).toBe(true)
      expect(document.activeElement).toBe(handle)
    }
    expect(onPrice).toHaveBeenLastCalledWith({ minPrice: '220', maxPrice: '' })
  })

  it('keeps the focus in Min after Enter applies it', () => {
    render(<Page onPrice={vi.fn()} />)
    const min = screen.getByRole('textbox', { name: 'Minimum price in MANA' })
    min.focus()
    fireEvent.change(min, { target: { value: '5' } })
    fireEvent.submit(screen.getByRole('form', { name: 'Price in MANA' }))
    expect(min.isConnected).toBe(true)
    expect(document.activeElement).toBe(min)
    expect(min).toHaveValue('5')
  })

  it('empties the boxes when the bounds are cleared from outside, as a chip or Back does', () => {
    render(<Page onPrice={vi.fn()} />)
    const min = screen.getByRole('textbox', { name: 'Minimum price in MANA' })
    fireEvent.change(min, { target: { value: '5' } })
    fireEvent.submit(screen.getByRole('form', { name: 'Price in MANA' }))
    fireEvent.click(screen.getByRole('button', { name: 'Clear price' }))
    expect(min).toHaveValue('')
  })

  it('follows a later move back to the range it applied', () => {
    function Steps() {
      const [range, setRange] = useState({ minPrice: '', maxPrice: '' })
      return (
        <>
          <ShopNamesFilters
            hrefs={HREFS}
            minPrice={range.minPrice}
            maxPrice={range.maxPrice}
            onPrice={setRange}
            priceProblem={() => null}
            onSale
            onOnSale={vi.fn()}
          />
          <button type="button" onClick={() => setRange({ minPrice: '', maxPrice: '' })}>
            Clear price
          </button>
          <button type="button" onClick={() => setRange({ minPrice: '5', maxPrice: '' })}>
            Back to 5
          </button>
        </>
      )
    }
    render(<Steps />)
    const min = screen.getByRole('textbox', { name: 'Minimum price in MANA' })
    fireEvent.change(min, { target: { value: '5' } })
    fireEvent.submit(screen.getByRole('form', { name: 'Price in MANA' }))
    fireEvent.click(screen.getByRole('button', { name: 'Clear price' }))
    expect(min).toHaveValue('')
    fireEvent.click(screen.getByRole('button', { name: 'Back to 5' }))
    expect(min).toHaveValue('5')
  })

  it('follows a later move to the range it sent once the page stored the range in another form', () => {
    function Normalizing() {
      const [range, setRange] = useState({ minPrice: '', maxPrice: '' })
      return (
        <>
          <ShopNamesFilters
            hrefs={HREFS}
            minPrice={range.minPrice}
            maxPrice={range.maxPrice}
            onPrice={(next) => setRange({ ...next, minPrice: next.minPrice ? `${next.minPrice}.00` : '' })}
            priceProblem={() => null}
            onSale
            onOnSale={vi.fn()}
          />
          <button type="button" onClick={() => setRange({ minPrice: '5', maxPrice: '' })}>
            Back to 5
          </button>
        </>
      )
    }
    render(<Normalizing />)
    const min = screen.getByRole('textbox', { name: 'Minimum price in MANA' })
    fireEvent.change(min, { target: { value: '5' } })
    fireEvent.submit(screen.getByRole('form', { name: 'Price in MANA' }))
    expect(min).toHaveValue('5.00')
    fireEvent.click(screen.getByRole('button', { name: 'Back to 5' }))
    expect(min).toHaveValue('5')
  })

  it('applies a handle left without letting go once, not twice', () => {
    const onPrice = vi.fn()
    render(<Page onPrice={onPrice} />)
    const handle = screen.getByRole('slider', { name: 'Maximum price' })
    handle.focus()
    fireEvent.change(handle, { target: { value: '100' } })
    fireEvent.blur(handle, { relatedTarget: document.body })
    expect(onPrice).toHaveBeenCalledTimes(1)
  })
})
