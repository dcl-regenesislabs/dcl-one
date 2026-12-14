// @vitest-environment jsdom
import '@testing-library/jest-dom/vitest'

import { act, cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { sectionField } from '@dcl/one-ui'
import { SubNav } from './SubNav'

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true })
})

vi.mock('@/data/lib/creators/idle', () => ({ afterLoadIdle: () => () => undefined }))

afterEach(cleanup)

describe('SubNav', () => {
  describe('when on the overview', () => {
    beforeEach(() => {
      render(
        <MemoryRouter initialEntries={['/create']}>
          <SubNav />
        </MemoryRouter>
      )
    })

    it('should mark Overview as the current page', () => {
      expect(screen.getByRole('link', { name: 'Overview', current: 'page' })).toHaveAttribute('href', '/create')
    })

    it('should link Land/World to the Creator Hub download', () => {
      expect(screen.getByRole('link', { name: 'Land/World' })).toHaveAttribute('href', '/download/creator-hub')
    })

    it('should omit the curation route before the committee check', () => {
      expect(screen.queryByRole('link', { name: 'Curation' })).not.toBeInTheDocument()
    })
  })

  describe('when on a collection detail route', () => {
    beforeEach(() => {
      render(
        <MemoryRouter initialEntries={['/create/collections/example']}>
          <SubNav />
        </MemoryRouter>
      )
    })

    it('should mark Collections as the current section', () => {
      expect(screen.getByRole('link', { name: 'Collections', current: 'page' })).toHaveAttribute('href', '/create/collections')
    })
  })

  describe.each([
    ['a section page', false],
    ['the landing', true]
  ])('on %s', (_, landing) => {
    afterEach(() => vi.restoreAllMocks())

    it('should mark the tabs and the page once it scrolls, as the Shop does, and clear the mark on unmount', () => {
      vi.spyOn(window, 'scrollY', 'get').mockReturnValue(0)
      const { unmount } = render(
        <MemoryRouter initialEntries={['/create']}>
          <SubNav landing={landing} />
        </MemoryRouter>
      )
      const subnav = screen.getByTestId('subnav')
      expect(subnav).not.toHaveAttribute('data-scrolled')
      act(() => {
        vi.spyOn(window, 'scrollY', 'get').mockReturnValue(100)
        window.dispatchEvent(new Event('scroll'))
      })
      expect(subnav).toHaveAttribute('data-scrolled')
      expect(document.body).toHaveAttribute('data-page-scrolled')
      unmount()
      expect(document.body).not.toHaveAttribute('data-page-scrolled')
    })

    it(`should paint the violet field ${landing ? 'only behind the two bars' : 'behind the whole page'}`, () => {
      const { container } = render(
        <MemoryRouter initialEntries={['/create']}>
          <SubNav landing={landing} />
        </MemoryRouter>
      )
      expect(container.querySelectorAll(`.${CSS.escape(sectionField)}`)).toHaveLength(landing ? 1 : 0)
    })
  })
})
