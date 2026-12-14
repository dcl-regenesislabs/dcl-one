import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { DownloadActions, StoreBadge } from './DownloadActions'

describe('DownloadActions', () => {
  describe('when the visitor has an installer and the Epic store', () => {
    it('should name the installer link with its platform', () => {
      render(
        <DownloadActions
          appearance="source"
          primary={{ label: 'Download for', os: 'windows', osName: 'Windows', href: '/win.exe' }}
        />
      )
      expect(screen.getByRole('link', { name: 'Download for Windows' }).getAttribute('href')).toBe(
        '/win.exe'
      )
    })

    it('should open the Epic store in a new tab without a handle on this page', () => {
      render(
        <DownloadActions
          appearance="source"
          epic={{ label: 'Download on', iconLabel: 'Epic Games', href: 'https://epic.example' }}
        />
      )
      const epic = screen.getByRole('link', { name: 'Download on Epic Games' })
      expect(epic.getAttribute('target')).toBe('_blank')
      expect(epic.getAttribute('rel')).toBe('noopener noreferrer')
    })
  })

  describe('when the installer is for a Mac', () => {
    it('should name the link by its label and the OS mark', () => {
      render(
        <DownloadActions
          primary={{ label: 'Download for', os: 'macos', osName: 'macOS', href: '/download' }}
        />
      )
      expect(screen.getByRole('link', { name: 'Download for macOS' })).toHaveAttribute(
        'href',
        '/download'
      )
    })
  })

  describe('when neither an installer nor the Epic store is offered', () => {
    it('should render no call to action', () => {
      render(<DownloadActions downloads="+400K" />)
      expect(screen.queryByRole('link')).toBeNull()
      expect(screen.getByText('+400K')).toBeTruthy()
    })
  })

  describe('when an alternative opens a dialog instead of a link', () => {
    it('should call its handler from a button named by the platform', async () => {
      const onClick = vi.fn()
      render(<DownloadActions alternativeGroups={[[{ icon: 'ios', label: 'iOS', onClick }]]} />)
      await userEvent.click(screen.getByRole('button', { name: 'iOS' }))
      expect(onClick).toHaveBeenCalledOnce()
    })
  })
})

describe('StoreBadge', () => {
  it.each([
    ['app_store', 'Download on App Store'],
    ['google_play', 'Download on Google Play']
  ] as const)('should open the %s store in a new tab named by its store', (store, name) => {
    render(<StoreBadge badge={store} href="https://store.example" />)
    const badge = screen.getByRole('link', { name })
    expect(badge.getAttribute('target')).toBe('_blank')
    expect(badge.getAttribute('rel')).toBe('noopener noreferrer')
  })
})
