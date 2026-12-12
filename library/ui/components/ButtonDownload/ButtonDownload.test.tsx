import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { ButtonDownload } from './ButtonDownload'

describe('ButtonDownload', () => {
  describe('when rendered with defaults', () => {
    it('is an xl primary button named "Download for Windows"', () => {
      render(<ButtonDownload />)
      const button = screen.getByRole('button', { name: 'Download for Windows' })
      expect(button).toHaveAttribute('type', 'button')
      expect(button).toHaveAttribute('data-variant', 'primary')
      expect(button).toHaveClass('root', 'xl')
    })
  })

  describe('when given a platform', () => {
    it.each([
      ['apple', 'Download for macOS'],
      ['google-play', 'Download on Google Play']
    ] as const)('names the %s mark in the accessible name', (platform, name) => {
      render(<ButtonDownload platform={platform} />)
      expect(screen.getByRole('button', { name })).toBeInTheDocument()
    })

    it('lets the consumer rename the mark and the label', () => {
      render(<ButtonDownload platform="apple" platformLabel="Mac" label="Get it for" size="sm" />)
      expect(screen.getByRole('button', { name: 'Get it for Mac' })).toHaveClass('sm')
    })
  })

  describe('when secondary', () => {
    it('shows the Epic Games copy and ignores the platform', () => {
      render(<ButtonDownload variant="secondary" platform="apple" />)
      const button = screen.getByRole('button', { name: 'Download on Epic Games' })
      expect(button).toHaveAttribute('data-variant', 'secondary')
      expect(screen.queryByRole('img', { name: 'macOS' })).not.toBeInTheDocument()
    })
  })

  describe('when given an href', () => {
    it('renders a link that passes its attributes and clicks through', () => {
      const onClick = vi.fn()
      render(<ButtonDownload href="/download.exe" target="_blank" className="extra" onClick={onClick} />)
      const link = screen.getByRole('link', { name: 'Download for Windows' })
      expect(link).toHaveAttribute('href', '/download.exe')
      expect(link).toHaveAttribute('target', '_blank')
      expect(link).toHaveAttribute('rel', 'noopener noreferrer')
      expect(link).toHaveClass('extra')
      fireEvent.click(link)
      expect(onClick).toHaveBeenCalledTimes(1)
    })

    it.each([['disabled'], ['loading']] as const)(
      'drops the href, leaves the tab order and blocks clicks when %s',
      (state) => {
        const onClick = vi.fn()
        render(<ButtonDownload href="/download.exe" {...{ [state]: true }} onClick={onClick} />)
        const link = screen.getByRole('link', { name: 'Download for Windows' })
        expect(link).not.toHaveAttribute('href')
        expect(link).toHaveAttribute('aria-disabled', 'true')
        expect(link).toHaveAttribute('tabindex', '-1')
        fireEvent.click(link)
        expect(onClick).not.toHaveBeenCalled()
      }
    )
  })

  describe('when disabled', () => {
    it('disables the native button so clicks never fire', () => {
      const onClick = vi.fn()
      render(<ButtonDownload disabled onClick={onClick} />)
      const button = screen.getByRole('button')
      expect(button).toBeDisabled()
      expect(button).toHaveAttribute('data-disabled', 'true')
      fireEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })
  })

  describe('when loading', () => {
    it('keeps the name, replaces the mark with the spinner and blocks clicks', () => {
      const onClick = vi.fn()
      const { container } = render(<ButtonDownload platform="apple" loading onClick={onClick} />)
      const button = screen.getByRole('button', { name: 'Download for macOS' })
      expect(button).toHaveAttribute('aria-busy', 'true')
      expect(button).toHaveAttribute('aria-disabled', 'true')
      expect(button).not.toBeDisabled()
      expect(container.querySelector('.spinner')).toBeInTheDocument()
      expect(container.querySelector('svg.mark')).not.toBeInTheDocument()
      fireEvent.click(button)
      expect(onClick).not.toHaveBeenCalled()
    })
  })
})
