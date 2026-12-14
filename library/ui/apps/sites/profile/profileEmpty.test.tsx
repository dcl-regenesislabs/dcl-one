import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { CollectiblesPanel } from './collectibles'
import { ProfileCommunities } from './ProfileCommunities'
import { PlacesOwnerEmpty, ProfilePlaces } from './ProfilePlaces'

// Vitest runs from library/ui (its config's root), where jsdom gives no file URL for this module.
const css = (file: string) => readFileSync(join(process.cwd(), 'apps/sites/profile', file), 'utf8')
const emptyRule = /\n\.empty \{\n {2}margin-top: var\(--dcl-space-48\);\n\}/

describe('when a profile tab with filters has nothing to show', () => {
  it('announces the owner title once through the existing communities status', () => {
    const props = { own: true, failed: false, retry: () => {}, exploreHref: '/communities' }
    const { rerender } = render(<ProfileCommunities {...props} />)
    const status = screen.getByRole('status')
    expect(status).toHaveTextContent('Loading communities')
    rerender(<ProfileCommunities {...props} communities={[]} />)
    expect(screen.getByRole('status')).toBe(status)
    expect(status).toHaveTextContent('No communities yet')
    expect(screen.getByText('No communities yet', { selector: 'p' })).toHaveAttribute(
      'aria-hidden',
      'true'
    )
    expect(screen.getByRole('link', { name: 'Explore communities' })).toBeVisible()
  })

  it('should hold the Assets and Photos empty state 48px under the filters', () => {
    render(
      <CollectiblesPanel
        filters={<div role="radiogroup" aria-label="Assets shown" />}
        state={{ kind: 'empty', label: 'No assets yet', children: <p>No assets yet</p> }}
      />
    )
    expect(
      screen.getByText('No assets yet', { selector: 'p:not([role])' }).parentElement
    ).toHaveClass('empty')
    expect(css('collectibles.module.css')).toMatch(emptyRule)
  })

  it('should hold the Places empty state 48px under the filters', () => {
    render(
      <ProfilePlaces
        own
        view="places"
        onView={() => {}}
        state={{ kind: 'empty', title: 'Nothing here yet', children: <p>Owner empty</p> }}
      />
    )
    expect(screen.getByText('Owner empty').parentElement).toHaveClass('empty')
    expect(css('ProfilePlaces.module.css')).toMatch(emptyRule)
  })
})

describe('when the owner has no NAME yet', () => {
  it('should draw the Get a name glyph in the button’s own ink, not the coloured badge', () => {
    render(
      <PlacesOwnerEmpty hasClaimedName={false} manageWorldHref="/worlds" getNameHref="/names" />
    )
    const glyph = screen.getByRole('link', { name: 'Get a name' }).querySelector('svg')!
    const paints = [...glyph.querySelectorAll('[fill], [stroke]')].flatMap((node) => [
      node.getAttribute('fill'),
      node.getAttribute('stroke')
    ])
    expect(
      paints.filter(
        (paint) =>
          paint &&
          paint !== 'none' &&
          paint !== 'currentColor' &&
          paint !== '#000' &&
          paint !== '#fff'
      )
    ).toEqual([])
  })
})
