import '@testing-library/jest-dom/vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { Pager, pageWindow } from './Pager'

describe('pageWindow', () => {
  it('shows every page when there are five or fewer', () => {
    expect(pageWindow(0, 1)).toEqual([0])
    expect(pageWindow(0, 3)).toEqual([0, 1, 2])
    expect(pageWindow(3, 4)).toEqual([0, 1, 2, 3])
    expect(pageWindow(2, 5)).toEqual([0, 1, 2, 3, 4])
  })

  it('starts at the first page until the current one passes the middle', () => {
    expect(pageWindow(0, 20)).toEqual([0, 1, 2, 3, 4])
    expect(pageWindow(1, 20)).toEqual([0, 1, 2, 3, 4])
    expect(pageWindow(2, 20)).toEqual([0, 1, 2, 3, 4])
  })

  it('centres the current page', () => {
    expect(pageWindow(3, 20)).toEqual([1, 2, 3, 4, 5])
    expect(pageWindow(9, 20)).toEqual([7, 8, 9, 10, 11])
  })

  it('clamps at the last pages', () => {
    expect(pageWindow(18, 20)).toEqual([15, 16, 17, 18, 19])
    expect(pageWindow(19, 20)).toEqual([15, 16, 17, 18, 19])
  })

  it('stays inside the pages for a current page outside them', () => {
    expect(pageWindow(-1, 9)).toEqual([0, 1, 2, 3, 4])
    expect(pageWindow(12, 9)).toEqual([4, 5, 6, 7, 8])
  })
})

describe('Pager', () => {
  describe('when there is nothing to page through', () => {
    it.each([0, 1])('renders nothing for %s pages', (count) => {
      const { container } = render(<Pager page={0} count={count} onChange={() => {}} />)
      expect(container).toBeEmptyDOMElement()
    })
  })

  describe('when there are several pages', () => {
    it('is a navigation with the pages numbered from one and the current one marked', () => {
      render(<Pager page={2} count={9} onChange={() => {}} className="mine" />)
      const nav = screen.getByRole('navigation', { name: 'Pages' })
      expect(nav).toHaveClass('mine')
      expect(nav).toHaveAttribute('data-variant', 'backpack')
      expect(screen.getByRole('button', { name: '3' })).toHaveAttribute('aria-current', 'page')
      expect(screen.getByRole('button', { name: '1' })).not.toHaveAttribute('aria-current')
      expect(screen.queryByText('...')).toBeNull()
    })

    it('goes to the page that is clicked', () => {
      const onChange = vi.fn()
      render(<Pager page={2} count={9} onChange={onChange} />)
      fireEvent.click(screen.getByRole('button', { name: '5' }))
      expect(onChange).toHaveBeenCalledWith(4)
    })

    it('steps back and forward with the arrows', () => {
      const onChange = vi.fn()
      render(<Pager page={2} count={9} onChange={onChange} />)
      fireEvent.click(screen.getByRole('button', { name: 'Previous page' }))
      fireEvent.click(screen.getByRole('button', { name: 'Next page' }))
      expect(onChange).toHaveBeenNthCalledWith(1, 1)
      expect(onChange).toHaveBeenNthCalledWith(2, 3)
    })

    it('wraps from the first page to the last and back', () => {
      const onChange = vi.fn()
      const { rerender } = render(<Pager page={0} count={9} onChange={onChange} />)
      fireEvent.click(screen.getByRole('button', { name: 'Previous page' }))
      rerender(<Pager page={8} count={9} onChange={onChange} />)
      fireEvent.click(screen.getByRole('button', { name: 'Next page' }))
      expect(onChange).toHaveBeenNthCalledWith(1, 8)
      expect(onChange).toHaveBeenNthCalledWith(2, 0)
    })

    it('draws a chevron in both arrows by default', () => {
      render(<Pager page={0} count={3} onChange={() => {}} />)
      expect(
        screen.getByRole('button', { name: 'Previous page' }).querySelector('svg')
      ).not.toBeNull()
      expect(screen.getByRole('button', { name: 'Next page' }).querySelector('svg')).not.toBeNull()
    })

    it('marks no page current when the current page is outside the pages', () => {
      render(<Pager page={12} count={9} onChange={() => {}} />)
      expect(screen.getByRole('button', { name: '9' })).not.toHaveAttribute('aria-current')
      expect(
        screen.getAllByRole('button').filter((b) => b.hasAttribute('aria-current'))
      ).toHaveLength(0)
    })

    it('names the landmark and the arrows as the caller says', () => {
      render(
        <Pager
          page={0}
          count={3}
          onChange={() => {}}
          label="Catalog pages"
          previousLabel="Previous catalog page"
          nextLabel="Next catalog page"
        />
      )
      expect(screen.getByRole('navigation', { name: 'Catalog pages' })).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Previous catalog page' })).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Next catalog page' })).toBeInTheDocument()
    })

    it("draws the caller's glyph in both arrows", () => {
      render(<Pager page={0} count={3} onChange={() => {}} arrowIcon={<i data-testid="glyph" />} />)
      expect(screen.getAllByTestId('glyph')).toHaveLength(2)
    })
  })

  describe('when it is the shop variant', () => {
    it('shows an ellipsis while pages follow the window', () => {
      render(<Pager variant="shop" page={0} count={9} onChange={() => {}} />)
      expect(screen.getByRole('navigation')).toHaveAttribute('data-variant', 'shop')
      expect(screen.getByText('...')).toHaveAttribute('aria-hidden', 'true')
    })

    it('shows none once the window reaches the last page', () => {
      render(<Pager variant="shop" page={8} count={9} onChange={() => {}} />)
      expect(screen.queryByText('...')).toBeNull()
    })
  })
})

describe('the web catalogue pager', () => {
  it('disables the outward arrow and keeps the first and last pages reachable', () => {
    const onChange = vi.fn()
    const { rerender } = render(
      <Pager variant="catalogue" page={0} count={40} onChange={onChange} />
    )
    expect(screen.getByRole('button', { name: 'Previous page' })).toBeDisabled()
    fireEvent.click(screen.getByRole('button', { name: '40' }))
    expect(onChange).toHaveBeenLastCalledWith(39)
    rerender(<Pager variant="catalogue" page={39} count={40} onChange={onChange} />)
    expect(screen.getByRole('button', { name: 'Next page' })).toBeDisabled()
    fireEvent.click(screen.getByRole('button', { name: '1' }))
    expect(onChange).toHaveBeenLastCalledWith(0)
  })
})
