import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { PlaceDetailPanel } from './PlaceDetailPanel'

describe('PlaceDetailPanel', () => {
  it('shows the supplied destination, counts and categories in the HUD order', () => {
    const close = vi.fn()
    render(
      <PlaceDetailPanel
        title="Music Hall"
        categoryIds={['music', 'social', 'featured']}
        location="music.dcl.eth"
        live
        liveName="Encore"
        online={2}
        parcels={3}
        visits="81"
        likeRate="86%"
        favorites="12"
        onClose={close}
      />
    )
    const dialog = within(screen.getByRole('dialog', { name: 'Music Hall' }))
    expect(dialog.getAllByRole('listitem').map((item) => item.textContent)).toEqual([
      'FEATURED',
      'SOCIAL',
      'MUSIC'
    ])
    expect(dialog.getByLabelText('Visits')).toHaveTextContent('81')
    expect(dialog.getByLabelText('Like rate')).toHaveTextContent('86%')
    expect(dialog.getByLabelText('Live: Encore')).toBeInTheDocument()
    expect(dialog.getByLabelText('2 online')).toBeInTheDocument()
    expect(dialog.getByText('music.dcl.eth')).toBeInTheDocument()
    fireEvent.click(dialog.getByRole('button', { name: 'Close place detail' }))
    expect(close).toHaveBeenCalledOnce()
  })

  it('leaves missing counts and host-only actions out of the web detail', () => {
    render(<PlaceDetailPanel title="Quiet" location="0,0" />)
    expect(screen.queryByLabelText('Visits')).toBeNull()
    expect(screen.queryByLabelText('Like rate')).toBeNull()
    expect(screen.queryByRole('heading', { name: 'FAVORITES' })).toBeNull()
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(screen.queryByRole('button')).toBeNull()
    expect(screen.getByText('No description.')).toBeInTheDocument()
  })
})
