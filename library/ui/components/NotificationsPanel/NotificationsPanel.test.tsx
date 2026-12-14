import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { NotificationsPanel } from './NotificationsPanel'

describe('NotificationsPanel', () => {
  describe('when a host renders its rows and actions', () => {
    beforeEach(() => {
      render(
        <NotificationsPanel
          product="web"
          title="Notifications"
          titleId="inbox-title"
          actions={<button type="button">Close</button>}
        >
          <ul>
            <li>Friend Request Received!</li>
          </ul>
        </NotificationsPanel>
      )
    })

    it('should give the title the id the host labels its dialog with', () => {
      expect(screen.getByRole('heading', { level: 2, name: 'Notifications' })).toHaveAttribute(
        'id',
        'inbox-title'
      )
    })

    it('should scroll the rows in a focusable region named by the title, with the header outside it', () => {
      const region = screen.getByRole('region', { name: 'Notifications' })
      expect(region).toHaveAttribute('tabindex', '0')
      expect(within(region).getByText('Friend Request Received!')).toBeInTheDocument()
      expect(region).not.toContainElement(screen.getByRole('heading', { name: 'Notifications' }))
      expect(region).not.toContainElement(screen.getByRole('button', { name: 'Close' }))
    })
  })
})

/** The declarations of the first top-level rule whose selector is exactly `selector`. */
function rule(file: string, selector: string): string {
  const css = readFileSync(join(process.cwd(), file), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')
  const match = new RegExp(`(?:^|\\n)${selector.replace(/[.[\]'=]/g, '\\$&')} \\{([^}]*)\\}`).exec(css)
  return match?.[1] ?? ''
}

describe('NotificationsPanel surfaces per product', () => {
  it('should paint the Explorer panel, native and web hosts alike, on bg/page and never on the web surface', () => {
    const root = rule('apps/hud/features/notifications/NotificationsPanel.module.css', '.root')
    expect(root).toMatch(/background: var\(--dcl-bg-page\);/)
    expect(readFileSync(join(process.cwd(), 'apps/hud/features/notifications/NotificationsPanel.module.css'), 'utf8')).not.toMatch(/surface-overlay/)
  })

  it('should paint the Sites inbox on bg/surface-overlay', () => {
    expect(rule('apps/sites/chrome/SitesNotificationsDialog.module.css', '.dialog')).toMatch(
      /background: var\(--dcl-bg-surface-overlay\);/
    )
  })

  it('should leave the surface to each product host, so the shared panel paints no background', () => {
    expect(readFileSync(join(process.cwd(), 'components/NotificationsPanel/NotificationsPanel.module.css'), 'utf8')).not.toMatch(/background/)
  })
})

describe('NotificationsPanel empty-inbox illustration', () => {
  it('should be one lossless 120x120 WebP with transparency, imported by both the Sites and the Explorer inbox', () => {
    const bytes = readFileSync(join(process.cwd(), 'assets/notifications-empty.webp'))
    expect(bytes.toString('latin1', 0, 4)).toBe('RIFF')
    expect(bytes.toString('latin1', 8, 16)).toBe('WEBPVP8L')
    const header = bytes.readUInt32LE(21)
    expect([(header & 0x3fff) + 1, ((header >>> 14) & 0x3fff) + 1, (header >>> 28) & 1]).toEqual([120, 120, 1])
    for (const host of ['apps/sites/chrome/SitesNotificationsDialog.tsx', 'apps/hud/features/notifications/NotificationsPanel.tsx']) {
      expect(readFileSync(join(process.cwd(), host), 'utf8')).toMatch(/from '(?:\.\.\/)+assets\/notifications-empty\.webp'/)
    }
  })
})
