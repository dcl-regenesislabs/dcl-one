import { act, cleanup, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useRef } from 'react'
import { useScrolledMark } from '../../hooks/useScrolledMark'
import SectionSubnav, { sectionField } from './SectionSubnav'
import styles from './SectionSubnav.module.css'

afterEach(cleanup)

function scrollTo(y: number) {
  act(() => {
    vi.spyOn(window, 'scrollY', 'get').mockReturnValue(y)
    window.dispatchEvent(new Event('scroll'))
  })
}

function FixedHeader() {
  const ref = useRef<HTMLElement>(null)
  useScrolledMark(ref, false)
  return <header ref={ref} />
}

describe('SectionSubnav', () => {
  afterEach(() => vi.restoreAllMocks())

  describe('when scroll marking is disabled', () => {
    beforeEach(() => {
      vi.spyOn(window, 'scrollY', 'get').mockReturnValue(400)
      render(<FixedHeader />)
      scrollTo(500)
    })

    it('should leave both the header and body unmarked', () => {
      expect(screen.getByRole('banner')).not.toHaveAttribute('data-scrolled')
      expect(document.body).not.toHaveAttribute('data-page-scrolled')
    })
  })

  it('marks a scrolled page in the scroll event itself, with hysteresis, and clears the mark on unmount', () => {
    vi.spyOn(window, 'scrollY', 'get').mockReturnValue(0)
    const { unmount } = render(<SectionSubnav data-testid="subnav" />)
    const subnav = screen.getByTestId('subnav')
    const marks = () => [subnav.hasAttribute('data-scrolled'), document.body.hasAttribute('data-page-scrolled')]

    expect(marks()).toEqual([false, false])
    scrollTo(100)
    expect(marks()).toEqual([true, true])
    scrollTo(10)
    expect(marks()).toEqual([true, true])
    scrollTo(0)
    expect(marks()).toEqual([false, false])
    scrollTo(30)
    unmount()
    expect(document.body.hasAttribute('data-page-scrolled')).toBe(false)
  })

  it('keeps the body mark while another scrolled instance stays mounted', () => {
    vi.spyOn(window, 'scrollY', 'get').mockReturnValue(0)
    render(<SectionSubnav data-testid="kept" />)
    const { unmount } = render(<SectionSubnav />)
    const pageScrolled = () => document.body.hasAttribute('data-page-scrolled')

    scrollTo(100)
    expect(pageScrolled()).toBe(true)
    unmount()
    expect(pageScrolled()).toBe(true)
    expect(screen.getByTestId('kept')).toHaveAttribute('data-scrolled')
    scrollTo(10)
    expect(pageScrolled()).toBe(true)
    scrollTo(0)
    expect(pageScrolled()).toBe(false)
  })

  it('starts marked on a page that opens already scrolled', () => {
    vi.spyOn(window, 'scrollY', 'get').mockReturnValue(400)
    render(<SectionSubnav data-testid="subnav" />)
    expect(screen.getByTestId('subnav')).toHaveAttribute('data-scrolled')
  })

  it('paints the page field and the wash unless told not to', () => {
    const { rerender } = render(<SectionSubnav data-testid="subnav" className="own" />)
    expect(screen.getByTestId('subnav').className.split(' ')).toEqual([styles.page, styles.wash, 'own'])

    rerender(<SectionSubnav data-testid="subnav" pageField={false} washed={false} />)
    expect(screen.getByTestId('subnav')).not.toHaveAttribute('class')
  })

  it('marks itself for the top bar above it, whatever it paints', () => {
    const { rerender } = render(<SectionSubnav data-testid="subnav" />)
    expect(screen.getByTestId('subnav')).toHaveAttribute('data-section-subnav')
    rerender(<SectionSubnav data-testid="subnav" pageField={false} washed={false} />)
    expect(screen.getByTestId('subnav')).toHaveAttribute('data-section-subnav')
  })

  it('names the field class for an element that paints it itself', () => {
    expect(sectionField).toBe(styles.field)
  })
})
