import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CreditsButton } from './CreditsButton'

describe('CreditsButton', () => {
  describe('when rendered without a label', () => {
    it('reads "Buy credits" as a button with the icon hidden from assistive technology', () => {
      const { container } = render(<CreditsButton />)
      expect(screen.getByRole('button', { name: 'Buy credits' })).toHaveAttribute('type', 'button')
      expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    })
  })

  describe('when given a label and a click handler', () => {
    it('shows the label and calls the handler', () => {
      const onClick = vi.fn()
      render(<CreditsButton label="Get credits" onClick={onClick} className="extra" />)
      const button = screen.getByRole('button', { name: 'Get credits' })
      expect(button).toHaveClass('root', 'extra')
      fireEvent.click(button)
      expect(onClick).toHaveBeenCalledTimes(1)
    })
  })

  describe('when disabled', () => {
    it('disables the native button and does not call the handler', () => {
      const onClick = vi.fn()
      render(<CreditsButton disabled onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Buy credits' })
      expect(button).toBeDisabled()
      fireEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })
  })

  describe('when loading', () => {
    it('keeps the accessible name, marks it busy, shows a spinner and blocks activation', () => {
      const onClick = vi.fn()
      const { container } = render(<CreditsButton loading onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Buy credits' })
      expect(button).toHaveAttribute('aria-busy', 'true')
      expect(button).toHaveAttribute('aria-disabled', 'true')
      expect(button).not.toBeDisabled()
      expect(container.querySelector('.spinner')).toHaveAttribute('aria-hidden', 'true')
      fireEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })

    it('shows no spinner when not loading', () => {
      const { container } = render(<CreditsButton />)
      expect(container.querySelector('.spinner')).toBeNull()
      expect(screen.getByRole('button')).not.toHaveAttribute('aria-busy')
    })
  })

  describe('when given an href', () => {
    it('renders a link and secures a new-tab target', () => {
      render(<CreditsButton href="/shop/credits" target="_blank" />)
      const link = screen.getByRole('link', { name: 'Buy credits' })
      expect(link).toHaveAttribute('href', '/shop/credits')
      expect(link.getAttribute('rel')).toContain('noopener')
    })

    it.each([['disabled'], ['loading']] as const)(
      'drops the href, leaves the tab order and blocks clicks when %s',
      (flag) => {
        const onClick = vi.fn()
        render(<CreditsButton href="/shop/credits" {...{ [flag]: true }} onClick={onClick} />)
        const link = screen.getByRole('link', { name: 'Buy credits' })
        expect(link).not.toHaveAttribute('href')
        expect(link).toHaveAttribute('aria-disabled', 'true')
        expect(link).toHaveAttribute('tabindex', '-1')
        fireEvent.click(link)
        expect(onClick).not.toHaveBeenCalled()
      }
    )
  })

  describe('the loading spinner', () => {
    it('draws its moving arc white at 100%, over the Spinner rule it overrides', () => {
      const css = readFileSync(join(__dirname, 'CreditsButton.module.css'), 'utf8')
      const start = css.indexOf('.root .spinner {')
      expect(start).toBeGreaterThanOrEqual(0)
      expect(css.slice(start, css.indexOf('}', start))).toContain('border-top-color: var(--dcl-neutrals-white);')
    })
  })
})
