import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { renderToString } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { CloseButton } from './CloseButton'

describe('CloseButton', () => {
  describe('when rendered without a name', () => {
    it('is a button named Close that does not submit a form', () => {
      render(<CloseButton />)
      const button = screen.getByRole('button', { name: 'Close' })
      expect(button).toHaveAttribute('type', 'button')
    })

    it('hides its glyph from assistive technology', () => {
      render(<CloseButton />)
      const glyph = screen.getByRole('button', { name: 'Close' }).querySelector('svg')
      expect(glyph).toHaveAttribute('aria-hidden', 'true')
    })
  })

  describe('when the caller names it', () => {
    it('uses the given name', () => {
      render(<CloseButton aria-label="Cerrar" />)
      expect(screen.getByRole('button', { name: 'Cerrar' })).toBeInTheDocument()
    })
  })

  describe.each(['solid', 'filled', 'plain', 'thick'] as const)(
    'when the variant is %s',
    (variant) => {
      it('draws one glyph and records the variant', () => {
        render(<CloseButton variant={variant} />)
        const button = screen.getByRole('button', { name: 'Close' })
        expect(button).toHaveAttribute('data-variant', variant)
        expect(button.querySelectorAll('svg')).toHaveLength(1)
      })
    }
  )

  it('hides both cover close glyphs from assistive technology', () => {
    render(<CloseButton variant="filled" appearance="desktop-cover" />)
    const button = screen.getByRole('button', { name: 'Close' })
    const glyphs = button.querySelectorAll('svg')
    expect(glyphs).toHaveLength(2)
    for (const glyph of glyphs) {
      expect(glyph).toHaveAttribute('aria-hidden', 'true')
    }
  })

  describe('when the cover is asked for at every width', () => {
    it('should draw the thick cross alone and record the appearance', () => {
      render(<CloseButton variant="filled" appearance="cover" />)
      const button = screen.getByRole('button', { name: 'Close' })
      expect(button).toHaveAttribute('data-variant', 'filled')
      expect(button).toHaveAttribute('data-appearance', 'cover')
      const glyphs = button.querySelectorAll('svg')
      expect(glyphs).toHaveLength(1)
      expect(glyphs[0]).toHaveAttribute('aria-hidden', 'true')
      expect(glyphs[0]!.getAttribute('class')).not.toMatch(/coverIcon/)
    })

    it('should take the cover fill outside any width query', () => {
      const css = readFileSync(join(process.cwd(), 'components/CloseButton/CloseButton.module.css'), 'utf8')
      const at = css.indexOf(".root[data-appearance='cover'] {")
      expect(at).toBeGreaterThan(0)
      // Every at-rule of the sheet's layer block comes after it: the rule sits in no media query.
      expect(css.slice(css.indexOf('@layer dcl.components {'), at)).not.toMatch(/@media/)
      const rule = css.slice(at, css.indexOf('}', at))
      expect(rule).toMatch(/--filled-close-background: var\(--dcl-transparencies-black-60\);/)
      expect(rule).toMatch(/--filled-close-hover: var\(--dcl-transparencies-black-40\);/)
    })
  })

  describe('when the thick look is large', () => {
    it('should draw the 36px cross and record the size', () => {
      render(<CloseButton variant="thick" size="lg" />)
      const button = screen.getByRole('button', { name: 'Close' })
      expect(button).toHaveAttribute('data-size', 'lg')
      expect(button.querySelector('svg')).toHaveAttribute('width', '36')
    })
  })

  describe('when another look is given a size', () => {
    it('should not type-check, and keep its one size for a caller without types', () => {
      // @ts-expect-error only the thick look takes a size
      render(<CloseButton variant="plain" size="lg" />)
      expect(screen.getByRole('button', { name: 'Close' })).not.toHaveAttribute('data-size')
    })
  })

  describe('when pressed', () => {
    it('calls onClick for a click, Enter and Space', async () => {
      const onClick = vi.fn()
      const user = userEvent.setup()
      render(<CloseButton onClick={onClick} />)
      await user.click(screen.getByRole('button', { name: 'Close' }))
      await user.keyboard('{Enter}')
      await user.keyboard(' ')
      expect(onClick).toHaveBeenCalledTimes(3)
    })
  })

  describe('when disabled', () => {
    it('is really disabled and ignores a click', async () => {
      const onClick = vi.fn()
      const user = userEvent.setup()
      render(<CloseButton disabled onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Close' })
      expect(button).toBeDisabled()
      await user.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })
  })

  describe('when the caller passes native attributes', () => {
    it('keeps them and adds its class to the caller’s', () => {
      render(<CloseButton className="mine" data-testid="close" aria-controls="panel" />)
      const button = screen.getByTestId('close')
      expect(button).toHaveClass('mine')
      expect(button).toHaveAttribute('aria-controls', 'panel')
    })
  })

  it('renders on the server without a browser', () => {
    expect(renderToString(<CloseButton variant="plain" />)).toContain('aria-label="Close"')
  })
})
