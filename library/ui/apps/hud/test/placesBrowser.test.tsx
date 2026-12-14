import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { fireEvent, render, screen, within, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as auth from '@explorer-core/features/auth/sso'
import { PlacesBrowser } from '../features/places/PlacesBrowser'
import { clearPlacesCache, type DiscoverPlace } from '@explorer-core/features/places/placesApi'
import { isEditableTarget } from '../lib/bindingLabels'
import { renderSettled } from './harness'

const place = (id: string, title: string, extra: Partial<DiscoverPlace> = {}): DiscoverPlace => ({
  id,
  title,
  description: '',
  image: `https://img/${id}.png`,
  positions: ['1,1'],
  base_position: '1,1',
  owner: '0xabc',
  ...extra
})

// The empty states' icons, as drawn: a filled heart for Favorites, a map pin for My Places.
const HEART_PATH = 'M12 20.5S3.5 15.4 3.5 9.2A4.7 4.7 0 0 1 12 6.6a4.7 4.7 0 0 1 8.5 2.6c0 6.2-8.5 11.3-8.5 11.3z'
const PIN_PATH = 'M12 2a7 7 0 0 0-7 7c0 5 7 13 7 13s7-8 7-13a7 7 0 0 0-7-7Zm0 9.5A2.5 2.5 0 1 1 12 6.5a2.5 2.5 0 0 1 0 5Z'
const emptyStateIconPaths = (results: HTMLElement): (string | null)[] =>
  [...results.querySelectorAll('[data-variant="inline"] > [aria-hidden="true"] svg path')].map((path) => path.getAttribute('d'))

const busy = place('busy', 'Busy Club', { user_count: 5 })
const empty = place('empty', 'Quiet Gallery', { user_count: 0 })
const curated = place('curated', 'Curated World', { world: true, world_name: 'curated.dcl.eth', highlighted: true })
const other = place('other', 'Other Scene')
const junk = place('junk', 'Empty', { image: 'https://api.decentraland.org/v2/map.png' })

function servePlaces(): void {
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string) => {
      const data = url.includes('only_highlighted=true') ? [curated] : url.includes('limit=40') ? [busy, empty] : [busy, empty, curated, other, junk]
      return Promise.resolve(new Response(JSON.stringify({ ok: true, total: data.length, data })))
    })
  )
}

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks() })
beforeEach(clearPlacesCache)

describe('when a Places section tab is chosen', () => {
  beforeEach(servePlaces)

  it('should select the next section with ArrowRight and keep the selected tab in the tab order', async () => {
    render(<PlacesBrowser onPick={vi.fn()} />)
    const user = userEvent.setup()
    const tabs = within(screen.getByRole('tablist', { name: 'Places sections' }))
    const explore = tabs.getByRole('tab', { name: 'Explore' })
    const recent = tabs.getByRole('tab', { name: 'Recent' })
    explore.focus()

    await user.keyboard('{ArrowRight}')

    expect(recent).toHaveFocus()
    expect(recent).toHaveAttribute('aria-selected', 'true')
    expect(recent.tabIndex).toBe(0)
    expect(explore.tabIndex).toBe(-1)
  })

  it('should release focus from a section the pointer clicks, so a later ArrowRight switches no section', async () => {
    render(<PlacesBrowser onPick={vi.fn()} />)
    const user = userEvent.setup()
    const tabs = within(screen.getByRole('tablist', { name: 'Places sections' }))
    const recent = tabs.getByRole('tab', { name: 'Recent' })

    await user.click(recent)
    await user.keyboard('{ArrowRight}')

    expect(recent).not.toHaveFocus()
    expect(recent).toHaveAttribute('aria-selected', 'true')
    expect(tabs.getByRole('tab', { name: 'Favorites' })).toHaveAttribute('aria-selected', 'false')
  })
})

describe('when the Places browser shows its category chips', () => {
  beforeEach(servePlaces)

  it('should list them in the product order, with All first, Featured after it and Shop last', async () => {
    await renderSettled(<PlacesBrowser onPick={vi.fn()} />)

    const chips = within(screen.getByRole('group', { name: 'Categories' })).getAllByRole('button')

    expect(chips.map((chip) => chip.textContent)).toEqual(['all', 'featured', 'social', 'game', 'music', 'art', 'fashion', 'sports', 'education', 'business', 'shop'])
  })
})

describe('when the Featured chip is chosen', () => {
  const requests = (): string[] => vi.mocked(fetch).mock.calls.map(([url]) => String(url))
  const chip = (name: string): HTMLElement => within(screen.getByRole('group', { name: 'Categories' })).getByRole('button', { name })

  beforeEach(servePlaces)

  it('should show the curated places only, read from the destinations feed with no category', async () => {
    render(<PlacesBrowser onPick={vi.fn()} />)
    const results = screen.getByRole('region', { name: 'Places results' })
    expect(await within(results).findByRole('button', { name: /Busy Club/ })).toBeInTheDocument()

    await userEvent.click(chip('featured'))

    expect(await within(results).findByRole('button', { name: /Curated World/ })).toBeInTheDocument()
    expect(within(results).queryByRole('button', { name: /Busy Club/ })).not.toBeInTheDocument()
    expect(chip('featured')).toHaveAttribute('aria-pressed', 'true')
    const read = requests().at(-1)!
    expect(read).toContain('/destinations?')
    expect(read).toContain('only_highlighted=true')
    expect(read).not.toContain('categories=')
  })

  it('should turn Filter & Sort off, and on again with another chip', async () => {
    render(<PlacesBrowser onPick={vi.fn()} />)
    const sort = screen.getByRole('button', { name: /Filter & Sort/ })
    expect(sort).toBeEnabled()

    await userEvent.click(chip('featured'))
    expect(sort).toBeDisabled()

    await userEvent.click(chip('all'))
    expect(sort).toBeEnabled()
  })

  it('should leave the sort chosen before it aside, and take it up again with another chip', async () => {
    render(<PlacesBrowser onPick={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /Filter & Sort/ }))
    await userEvent.click(screen.getByRole('option', { name: 'Most liked' }))
    await waitFor(() => expect(requests().at(-1)).toContain('order_by=like_score_best'))

    await userEvent.click(chip('featured'))
    await waitFor(() => expect(requests().at(-1)).toContain('only_highlighted=true'))
    expect(requests().at(-1)).toContain('/destinations?')
    expect(requests().at(-1)).not.toContain('like_score_best')

    await userEvent.click(chip('art'))
    await waitFor(() => expect(requests().at(-1)).toContain('categories=art'))
    expect(requests().at(-1)).toContain('order_by=like_score_best')
  })

  it('should leave the Recent section for Explore, and Recent should leave it for All', async () => {
    render(<PlacesBrowser onPick={vi.fn()} />)
    const tab = (name: string): HTMLElement => screen.getByRole('tab', { name })
    await userEvent.click(tab('Recent'))
    await waitFor(() => expect(requests().at(-1)).toContain('order_by=created_at'))

    await userEvent.click(chip('featured'))
    expect(tab('Explore')).toHaveAttribute('aria-selected', 'true')
    await waitFor(() => expect(requests().at(-1)).toContain('only_highlighted=true'))

    const results = screen.getByRole('region', { name: 'Places results' })
    expect(await within(results).findByRole('button', { name: /Curated World/ })).toBeInTheDocument()
    expect(within(results).queryByRole('button', { name: /Busy Club/ })).not.toBeInTheDocument()

    await userEvent.click(tab('Recent'))
    expect(chip('all')).toHaveAttribute('aria-pressed', 'true')
    expect(chip('featured')).toHaveAttribute('aria-pressed', 'false')
    // the newest places again, which the cache still holds
    expect(await within(results).findByRole('button', { name: /Busy Club/ })).toBeInTheDocument()
  })
})

describe('places browser', () => {
  it('shows the places a search finds when the worlds search is down', async () => {
    const fetchMock = vi.fn((url: string) =>
      url.includes('/worlds')
        ? Promise.reject(new Error('worlds down'))
        : Promise.resolve(new Response(JSON.stringify({ ok: true, total: 1, data: url.includes('search=other') ? [other] : [busy] })))
    )
    vi.stubGlobal('fetch', fetchMock)
    render(<PlacesBrowser onPick={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /Filter & Sort/ }))
    await userEvent.click(await screen.findByRole('option', { name: 'Most liked' }))
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'other' } })
    await waitFor(() => expect(fetchMock).toHaveBeenCalledWith(expect.stringContaining('/worlds?'), expect.anything()))
    expect(await screen.findByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
    expect(screen.queryByText(/Couldn't load/)).toBeNull()
  })
  it('offers Retry when a search finds neither places nor worlds because both are down', async () => {
    const fetchMock = vi.fn((url: string) =>
      url.includes('search=')
        ? Promise.reject(new Error('down'))
        : Promise.resolve(new Response(JSON.stringify({ ok: true, total: 1, data: [busy] })))
    )
    vi.stubGlobal('fetch', fetchMock)
    render(<PlacesBrowser onPick={vi.fn()} />)
    await userEvent.click(screen.getByRole('button', { name: /Filter & Sort/ }))
    await userEvent.click(await screen.findByRole('option', { name: 'Most liked' }))
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'other' } })
    expect(await screen.findByText("Couldn't load places")).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })
  it('keeps loaded cards visible while Retry requests the failed next page', async () => {
    let failed = false
    vi.stubGlobal('fetch', vi.fn(async (input: string) => {
      const url = new URL(input)
      if (url.searchParams.has('only_highlighted') || url.searchParams.get('limit') === '40') return new Response(JSON.stringify({ ok: true, total: 0, data: [] }))
      if (url.searchParams.get('offset') === '48' && !failed) { failed = true; throw new Error('page unavailable') }
      return new Response(JSON.stringify({ ok: true, total: 49, data: url.searchParams.get('offset') === '48' ? [other] : [busy] }))
    }))
    render(<PlacesBrowser onPick={vi.fn()} />)
    await userEvent.click(await screen.findByRole('button', { name: 'Load more places' }))
    expect(await screen.findByText("Couldn't load more places")).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /Busy Club/ })).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }))
    expect(await screen.findByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Load more places' })).toBeNull()
  })

  it('disables sorting in personal sections and restores it for public discovery', async () => {
    servePlaces()
    vi.spyOn(auth, 'getLogin').mockResolvedValue(null)
    render(<PlacesBrowser onPick={vi.fn()} />)
    expect(screen.getByRole('button', { name: /Filter & Sort/ })).toBeEnabled()
    await userEvent.click(screen.getByRole('tab', { name: /Favorites/ }))
    await waitFor(() => expect(screen.getByRole('button', { name: /Filter & Sort/ })).toBeDisabled())
    await userEvent.click(screen.getByRole('tab', { name: /Explore/ }))
    expect(screen.getByRole('button', { name: /Filter & Sort/ })).toBeEnabled()
  })
  it('returns to the busiest order when Explore follows Recent through a personal section', async () => {
    servePlaces()
    vi.spyOn(auth, 'getLogin').mockResolvedValue(null)
    render(<PlacesBrowser onPick={vi.fn()} />)
    await userEvent.click(screen.getByRole('tab', { name: /Recent/ }))
    await userEvent.click(screen.getByRole('tab', { name: /Favorites/ }))
    await userEvent.click(screen.getByRole('tab', { name: /Explore/ }))
    await userEvent.click(screen.getByRole('button', { name: /Filter & Sort/ }))
    expect(screen.getByRole('option', { name: 'Most active' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('option', { name: 'Newest' })).toHaveAttribute('aria-selected', 'false')
  })
  // There are no Live Now or Featured rows: one grid holds every destination once.
  it('shows every destination once in one grid, without unfinished deploys', async () => {
    servePlaces()
    render(<PlacesBrowser onPick={vi.fn()} />)
    const results = screen.getByRole('region', { name: 'Places results' })
    expect(await within(results).findByRole('button', { name: /Busy Club/ })).toBeInTheDocument()
    expect(screen.getAllByRole('button', { name: /Busy Club/ })).toHaveLength(1)
    expect(within(results).getByRole('button', { name: /Quiet Gallery/ })).toBeInTheDocument()
    expect(within(results).getByRole('button', { name: /Curated World/ })).toBeInTheDocument()
    expect(within(results).getByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /\bEmpty\b/ })).not.toBeInTheDocument()
  })

  it('shows a search match even when its record looks like an unfinished deploy', async () => {
    const untitled = place('tortilla', 'My Scene', {
      world: true,
      world_name: 'tortilla.dcl.eth',
      image: 'https://peer/content/contents/bafkreidj26s7aenyxfthfdibnqonzqm5ptc4iamml744gmcyuokewkr76y',
      user_count: 0
    })
    vi.stubGlobal(
      'fetch',
      vi.fn((url: string) => {
        const data = url.includes('search=tortilla') ? [untitled] : []
        return Promise.resolve(new Response(JSON.stringify({ ok: true, total: data.length, data })))
      })
    )
    render(<PlacesBrowser onPick={vi.fn()} />)
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'tortilla' } })
    expect(await screen.findByRole('button', { name: /My Scene/ }, { timeout: 2000 })).toBeInTheDocument()
  })

  it('marks the results loading until they answer the current search', async () => {
    let answer: ((response: Response) => void) | undefined
    vi.stubGlobal(
      'fetch',
      vi.fn((url: string) => {
        if (!url.includes('search=gallery')) return Promise.resolve(new Response(JSON.stringify({ ok: true, total: 1, data: [other] })))
        return new Promise<Response>((resolve) => {
          answer = resolve
        })
      })
    )
    render(<PlacesBrowser onPick={vi.fn()} />)
    const results = screen.getByRole('region', { name: 'Places results' })
    await screen.findByRole('button', { name: /Other Scene/ })
    expect(results).toHaveAttribute('aria-busy', 'false')

    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'gallery' } })
    // the old cards stay while the box waits out its debounce: the panel says they are not this search's
    expect(screen.getByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
    expect(results).toHaveAttribute('aria-busy', 'true')
    await waitFor(() => expect(answer).toBeDefined(), { timeout: 2000 })
    expect(results).toHaveAttribute('aria-busy', 'true')

    answer!(new Response(JSON.stringify({ ok: true, total: 1, data: [empty] })))
    await screen.findByRole('button', { name: /Quiet Gallery/ })
    expect(results).toHaveAttribute('aria-busy', 'false')
  })

  describe('when a personal section is open', () => {
    const signedIn: auth.StoredLogin = {
      address: '0x1111111111111111111111111111111111111111',
      identity: {
        ephemeralIdentity: { address: '0x2222222222222222222222222222222222222222', publicKey: '', privateKey: '01'.repeat(32) },
        expiration: '2099-01-01T00:00:00Z',
        authChain: [{ type: 'SIGNER', payload: '0x1111111111111111111111111111111111111111', signature: '' }]
      }
    }
    const personalRequests = (fetchMock: ReturnType<typeof vi.fn>): unknown[] =>
      fetchMock.mock.calls.filter(([url]) => String(url).includes('only_favorites=true') || String(url).includes('owner='))

    async function openSection(name: RegExp): Promise<HTMLElement> {
      render(<PlacesBrowser onPick={vi.fn()} />)
      await userEvent.click(screen.getByRole('tab', { name }))
      const results = screen.getByRole('region', { name: 'Places results' })
      await waitFor(() => expect(results).toHaveAttribute('aria-busy', 'false'))
      return results
    }

    describe.each([
      ['signed out', null],
      ['a guest', { ...signedIn, guest: true }]
    ])('and the player is %s', (_label, login) => {
      let fetchMock: ReturnType<typeof vi.fn>

      beforeEach(() => {
        fetchMock = vi.fn(() => Promise.resolve(new Response(JSON.stringify({ ok: true, total: 0, data: [] }))))
        vi.stubGlobal('fetch', fetchMock)
        vi.spyOn(auth, 'getLogin').mockResolvedValue(login)
      })

      it('should ask to sign in on Favorites, with no error and no Retry', async () => {
        const results = await openSection(/Favorites/)
        expect(within(results).getByText('No favourites yet')).toBeInTheDocument()
        expect(within(results).getByText('Sign in and favourite places to find them here.')).toBeInTheDocument()
        expect(emptyStateIconPaths(results)).toEqual([HEART_PATH])
        expect(within(results).queryByText("Couldn't load places")).toBeNull()
        expect(within(results).queryByRole('button', { name: 'Retry' })).toBeNull()
        expect(personalRequests(fetchMock)).toEqual([])
      })

      it('should ask to sign in on My Places, with no error and no Retry', async () => {
        const results = await openSection(/My Places/)
        expect(within(results).getByText('No places of your own')).toBeInTheDocument()
        expect(within(results).getByText('Sign in to see the places you created.')).toBeInTheDocument()
        expect(emptyStateIconPaths(results)).toEqual([PIN_PATH])
        expect(within(results).queryByText("Couldn't load places")).toBeNull()
        expect(within(results).queryByRole('button', { name: 'Retry' })).toBeNull()
        expect(personalRequests(fetchMock)).toEqual([])
      })
    })
  })

  it('should say nothing matched a search with no results, with no error and no Retry', async () => {
    vi.stubGlobal('fetch', vi.fn((url: string) => {
      const data = url.includes('search=zzzz') ? [] : [busy]
      return Promise.resolve(new Response(JSON.stringify({ ok: true, total: data.length, data })))
    }))
    render(<PlacesBrowser onPick={vi.fn()} />)
    const results = screen.getByRole('region', { name: 'Places results' })
    await within(results).findByRole('button', { name: /Busy Club/ })
    fireEvent.change(screen.getByPlaceholderText('Search'), { target: { value: 'zzzz' } })
    expect(await within(results).findByText('No results', undefined, { timeout: 2000 })).toBeInTheDocument()
    expect(within(results).getByText('Nothing matched your search.')).toBeInTheDocument()
    expect(within(results).queryByRole('button', { name: 'Retry' })).toBeNull()
  })

  describe('when the player uses the search field', () => {
    let fetchMock: ReturnType<typeof vi.fn>
    const searched = (term: string): unknown[] => fetchMock.mock.calls.filter(([url]) => String(url).includes(`search=${term}`))

    beforeEach(() => {
      fetchMock = vi.fn((url: string) => {
        const data = url.includes('search=plaza') ? [other] : [busy]
        return Promise.resolve(new Response(JSON.stringify({ ok: true, total: data.length, data })))
      })
      vi.stubGlobal('fetch', fetchMock)
    })

    it('should be the search box named Search places, a text field that keeps typed keys from the game', async () => {
      await renderSettled(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      expect(field).toHaveAttribute('placeholder', 'Search')
      expect(isEditableTarget(field)).toBe(true)
    })

    it('should focus the field from a pointer click anywhere on its box', async () => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      await userEvent.click(field.parentElement!)
      expect(field).toHaveFocus()
    })

    it('should run the search on Enter without waiting out the debounce', async () => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      fireEvent.change(field, { target: { value: 'plaza' } })
      expect(searched('plaza')).toEqual([])
      fireEvent.keyDown(field, { key: 'Enter' })
      await waitFor(() => expect(searched('plaza')).toHaveLength(1), { timeout: 150 })
    })

    it('should empty the query on Escape, as the native search field did, and bring the places back', async () => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      await userEvent.type(field, 'plaza{Enter}')
      expect(await screen.findByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
      await userEvent.keyboard('{Escape}')
      expect(field).toHaveValue('')
      expect(await screen.findByRole('button', { name: /Busy Club/ }, { timeout: 2000 })).toBeInTheDocument()
    })

    it('should leave Enter and Escape of an IME composition to the composition: no early search, no emptied query', async () => {
      await renderSettled(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      fireEvent.change(field, { target: { value: 'plaza' } })
      fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', isComposing: true })
      fireEvent.keyDown(field, { key: 'Escape', code: 'Escape', keyCode: 229 })
      expect(field).toHaveValue('plaza')
      expect(searched('plaza')).toEqual([])
    })

    it('should empty the field from its clear button, bring the places back and give the keys back to the game', async () => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      expect(screen.queryByRole('button', { name: 'Clear search' })).toBeNull()
      await userEvent.type(field, 'plaza{Enter}')
      expect(await screen.findByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
      await userEvent.click(screen.getByRole('button', { name: 'Clear search' }))
      expect(field).toHaveValue('')
      expect(await screen.findByRole('button', { name: /Busy Club/ }, { timeout: 2000 })).toBeInTheDocument()
      expect(isEditableTarget(document.activeElement)).toBe(false)
    })

    it.each([
      ['its clear button', async () => userEvent.click(screen.getByRole('button', { name: 'Clear search' }))],
      ['Escape', async () => userEvent.keyboard('{Escape}')]
    ])('should bring the places back from %s without waiting out the debounce, as Enter does', async (_, clear) => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      await userEvent.type(field, 'plaza{Enter}')
      expect(await screen.findByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
      await clear()
      expect(field).toHaveValue('')
      // The debounce is 300 ms: the places are back well before it.
      expect(await screen.findByRole('button', { name: /Busy Club/ }, { timeout: 150 })).toBeInTheDocument()
    })

    it('should keep the keyboard on the field box, not the page, when the keyboard presses Clear search, and give the keys back to the game', async () => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const field = screen.getByRole('searchbox', { name: 'Search places' })
      await userEvent.type(field, 'plaza{Enter}')
      expect(await screen.findByRole('button', { name: /Other Scene/ })).toBeInTheDocument()
      await userEvent.tab()
      expect(screen.getByRole('button', { name: 'Clear search' })).toHaveFocus()
      await userEvent.keyboard('{Enter}')
      expect(field).toHaveValue('')
      expect(document.activeElement).toBe(field.parentElement)
      expect(isEditableTarget(document.activeElement)).toBe(false)
    })

    it('should not search for a query of spaces only', async () => {
      render(<PlacesBrowser onPick={vi.fn()} />)
      const results = screen.getByRole('region', { name: 'Places results' })
      await within(results).findByRole('button', { name: /Busy Club/ })
      const before = fetchMock.mock.calls.length
      fireEvent.change(screen.getByRole('searchbox', { name: 'Search places' }), { target: { value: '   ' } })
      fireEvent.keyDown(screen.getByRole('searchbox', { name: 'Search places' }), { key: 'Enter' })
      expect(results).toHaveAttribute('aria-busy', 'false')
      expect(fetchMock.mock.calls.slice(before).filter(([url]) => String(url).includes('search='))).toEqual([])
      expect(within(results).getByRole('button', { name: /Busy Club/ })).toBeInTheDocument()
    })
  })
})
