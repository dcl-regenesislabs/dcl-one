import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { render, screen, within, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as auth from '@explorer-core/features/auth/sso'
import { PlacesBrowser } from '../../features/places/PlacesBrowser'
import { clearPlacesCache } from '@explorer-core/features/places/placesApi'

// A signed-in personal section signs its request, which needs this app's packages.
afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks() })
beforeEach(clearPlacesCache)

describe('when a personal section of the places browser is open', () => {
  const signedIn: auth.StoredLogin = {
    address: '0x1111111111111111111111111111111111111111',
    identity: {
      ephemeralIdentity: { address: '0x2222222222222222222222222222222222222222', publicKey: '', privateKey: '01'.repeat(32) },
      expiration: '2099-01-01T00:00:00Z',
      authChain: [{ type: 'SIGNER', payload: '0x1111111111111111111111111111111111111111', signature: '' }]
    }
  }

  async function openSection(name: RegExp): Promise<HTMLElement> {
    render(<PlacesBrowser onPick={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name }))
    const results = screen.getByRole('region', { name: 'Places results' })
    await waitFor(() => expect(results).toHaveAttribute('aria-busy', 'false'))
    return results
  }

  describe('and the player is signed in', () => {
    beforeEach(() => {
      vi.spyOn(auth, 'getLogin').mockResolvedValue(signedIn)
    })

    it('should say an empty Favorites list has no favourites yet, without asking to sign in', async () => {
      vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response(JSON.stringify({ ok: true, total: 0, data: [] })))))
      const results = await openSection(/Favorites/)
      expect(within(results).getByText('No favourites yet')).toBeInTheDocument()
      expect(within(results).getByText("You haven't favourited any places yet.")).toBeInTheDocument()
      expect(within(results).queryByText(/Sign in/)).toBeNull()
      expect(within(results).queryByRole('button', { name: 'Retry' })).toBeNull()
    })

    it('should say an empty My Places list has no places of your own, without asking to sign in', async () => {
      vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response(JSON.stringify({ ok: true, total: 0, data: [] })))))
      const results = await openSection(/My Places/)
      expect(within(results).getByText('No places of your own')).toBeInTheDocument()
      expect(within(results).getByText('Places you own will show up here.')).toBeInTheDocument()
      expect(within(results).queryByText(/Sign in/)).toBeNull()
    })

    it('should offer Retry when the Favorites request fails', async () => {
      vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response('unavailable', { status: 503 }))))
      const results = await openSection(/Favorites/)
      expect(within(results).getByText("Couldn't load places")).toBeInTheDocument()
      expect(within(results).getByRole('button', { name: 'Retry' })).toBeInTheDocument()
      expect(within(results).queryByText('No favourites yet')).toBeNull()
    })
  })
})
