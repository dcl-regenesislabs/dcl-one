import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { AnchorHTMLAttributes } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { GeneralLeftArrow, GeneralRightArrow } from '../../foundations/icons/general'
import { TextArrow } from './TextArrow'

function iconMarkup(Icon: typeof GeneralLeftArrow) {
  const { container, unmount } = render(<Icon />)
  const markup = container.querySelector('svg')!.innerHTML
  unmount()
  return markup
}

describe('TextArrow', () => {
  describe('when it renders with only the required props', () => {
    it('should be a link named by its label, with the chevron after it and hidden', () => {
      render(<TextArrow href="/places" label="See all" />)
      const link = screen.getByRole('link', { name: 'See all' })
      expect(link).toHaveAttribute('href', '/places')
      expect(link).toHaveAttribute('data-arrow', 'end')
      expect(link).toHaveAttribute('data-size', 'sm')
      expect(link).toHaveAttribute('data-viewport', 'desktop')
      expect(link.lastElementChild?.tagName.toLowerCase()).toBe('svg')
      expect(link.lastElementChild).toHaveAttribute('aria-hidden', 'true')
      expect(link.lastElementChild!.innerHTML).toBe(iconMarkup(GeneralRightArrow))
    })
  })

  describe('when the arrow is at the start', () => {
    it('should put the chevron before the label and no chevron after it', () => {
      render(<TextArrow href="/blog" label="Back" arrow="start" />)
      const link = screen.getByRole('link', { name: 'Back' })
      expect(link.firstElementChild?.tagName.toLowerCase()).toBe('svg')
      expect(link.querySelectorAll('svg')).toHaveLength(1)
      expect(link.firstElementChild!.innerHTML).toBe(iconMarkup(GeneralLeftArrow))
      expect(link.lastElementChild).toHaveTextContent('Back')
    })
  })

  describe('when a size, a viewport and a class are given', () => {
    it('should expose them and keep its own class', () => {
      render(<TextArrow href="/x" label="See all" size="lg" viewport="responsive" className="extra" />)
      const link = screen.getByRole('link', { name: 'See all' })
      expect(link).toHaveAttribute('data-size', 'lg')
      expect(link).toHaveAttribute('data-viewport', 'responsive')
      expect(link.className).toMatch(/extra/)
      expect(link.className.split(' ')).toHaveLength(2)
    })
  })

  describe('when the caller passes its router link as `as`', () => {
    it('should render that component with its own props and forward clicks', async () => {
      const onClick = vi.fn()
      function RouterLink({ to, ...props }: AnchorHTMLAttributes<HTMLAnchorElement> & { to: string }) {
        return <a {...props} href={to} data-router="true" />
      }
      render(<TextArrow as={RouterLink} to="/shop/creator" label="View all" onClick={onClick} />)
      const link = screen.getByRole('link', { name: 'View all' })
      expect(link).toHaveAttribute('data-router', 'true')
      expect(link).toHaveAttribute('href', '/shop/creator')
      await userEvent.click(link)
      expect(onClick).toHaveBeenCalledTimes(1)
    })
  })

  describe.each(['', '   ', undefined as unknown as string])('when the label is %j', (label) => {
    it('should throw instead of rendering a nameless link', () => {
      vi.spyOn(console, 'error').mockImplementation(() => {})
      expect(() => render(<TextArrow href="/x" label={label} />)).toThrow(
        'TextArrow requires a non-empty label'
      )
    })
  })
  describe('when it is a plain anchor without an href', () => {
    it('should throw instead of rendering a link keyboard users cannot reach', () => {
      vi.spyOn(console, 'error').mockImplementation(() => {})
      expect(() => render(<TextArrow label="See all" />)).toThrow('TextArrow requires an href')
    })

    it('should throw the same when `as` names the plain anchor', () => {
      vi.spyOn(console, 'error').mockImplementation(() => {})
      expect(() => render(<TextArrow as="a" label="See all" />)).toThrow('TextArrow requires an href')
    })
  })

  describe('when its stylesheet is read', () => {
    const css = readFileSync(join(process.cwd(), 'components/TextArrow/TextArrow.module.css'), 'utf8')
    const reduced = css.slice(css.indexOf('@media (prefers-reduced-motion: reduce)'))

    it('should draw the arrow in the primary action colour and the label in Snow', () => {
      expect(css).toMatch(/\.chevron \{[^}]*color: var\(--dcl-primary-primary\);/)
      expect(css).toMatch(/\.root \{[^}]*color: var\(--dcl-neutrals-snow\);/)
    })

    it('should draw the underline transparent at rest and fade it in', () => {
      expect(css).toMatch(
        /\.label \{\s*text-decoration: underline;\s*text-decoration-color: transparent;\s*transition: text-decoration-color 100ms ease-out;/
      )
    })

    it('should show the underline on hover on desktop and from 768px on a responsive link', () => {
      expect(css).toMatch(
        /@media \(hover: hover\) \{\s*\.root\[data-viewport='desktop'\]:hover \.label \{\s*text-decoration-color: currentColor;/
      )
      expect(css).toMatch(
        /@media \(hover: hover\) and \(min-width: 768px\) \{\s*\.root\[data-viewport='responsive'\]:hover \.label \{\s*text-decoration-color: currentColor;/
      )
      expect(css).not.toMatch(/data-viewport='mobile'\]:hover/)
    })

    it('should turn the fade off under reduced motion', () => {
      expect(reduced).toMatch(/\.label \{\s*transition: none;/)
    })
  })
})
