// usePlaces — owns the Places browser state (section / search / category / sort) and drives the
// fetches, the way decentraland.org/places does: the grid is a read of the places API's
// /destinations feed. A `cancelled` flag drops stale responses
// (we don't abort: placesApi shares cached promises across consumers).

import { useCallback, useEffect, useRef, useState } from 'react'
import { getLogin } from '@explorer-core/features/auth/sso'
import { track } from '@explorer-core/lib/analytics'
import {
  BROWSE_ARGS,
  fetchDestinations,
  fetchPlaces,
  fetchWorlds,
  type DiscoverPlace,
  type PlacesOrderBy,
  type PlacesResponse
} from '@explorer-core/features/places/placesApi'
import { FEATURED_CATEGORY } from './placeCategories'

export type PlacesSection = 'all' | 'favourites' | 'my'
export type PlacesSort = 'most_active' | 'like_score_best' | 'created_at' | 'name'

export interface UsePlaces {
  places: DiscoverPlace[]
  total: number
  loading: boolean
  loadingMore: boolean
  hasMore: boolean
  loadMore: () => void
  retry: () => void
  error: string | null
  /** A personal section (Favorites, My Places) is open without a signed-in account, so there is nothing to read. */
  signedOut: boolean
  search: string
  setSearch: (s: string) => void
  category: string
  setCategory: (c: string) => void
  sort: PlacesSort
  setSort: (s: PlacesSort) => void
  section: PlacesSection
  setSection: (s: PlacesSection) => void
}

interface Page {
  data: DiscoverPlace[]
  total: number
  more: boolean
  signedOut?: boolean
}

export function usePlaces(account?: string | null, report = false): UsePlaces {
  const [places, setPlaces] = useState<DiscoverPlace[]>([])
  const [total, setTotal] = useState(0)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [signedOut, setSignedOut] = useState(false)
  const [search, updateSearch] = useState('')
  // 'all' = no category filter; 'featured' = the curated set (only_highlighted).
  const [category, updateCategory] = useState('all')
  const [sort, updateSort] = useState<PlacesSort>('most_active')
  const [section, updateSection] = useState<PlacesSection>('all')
  const featured = category === FEATURED_CATEGORY
  // The curated set is read from the destinations feed alone, whatever sort was chosen before it.
  const effectiveSort = section === 'all' && !featured ? sort : 'most_active'
  const personalAccount = section === 'all' ? undefined : account?.toLowerCase()
  const key = JSON.stringify([search.trim(), category, effectiveSort, section, personalAccount])
  const [page, setPage] = useState({ key, offset: 0 })
  const offset = page.key === key ? page.offset : 0
  // The query the shown rows answer: until it is the current one the rows are loading, from the
  // render that changes the query (the fetch starts in an effect after it).
  const [resultKey, setResultKey] = useState<string | null>(null)
  const rowsKey = useRef(key)
  const reported = useRef({ search, category, sort: effectiveSort, section })
  const [hasMore, setHasMore] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const setSearch = useCallback((value: string) => updateSearch(value.trim()), [])
  const setCategory = useCallback((value: string) => updateCategory(value), [])
  const setSort = useCallback((value: PlacesSort) => updateSort(value), [])
  const setSection = useCallback((value: PlacesSection) => updateSection(value), [])
  useEffect(() => {
    setPage((previous) => previous.key === key ? previous : { key, offset: 0 })
  }, [key])

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError(null)

    const q = search.trim()
    const categories = category === 'all' || featured ? undefined : [category]

    // /destinations only orders by activity; the other sorts read the older per-type endpoints.
    const legacySort = async (): Promise<Page> => {
      const args = { limit: BROWSE_ARGS.limit, offset, order_by: effectiveSort as PlacesOrderBy, order: 'desc' as const, search: q || undefined }
      if (q) {
        // Each source on its own: one that is down leaves the other's results, as an empty page. Both
        // down is an error, so the player gets Retry rather than an empty list.
        const [ps, ws] = await Promise.allSettled([fetchPlaces(args), fetchWorlds(args)])
        if (ps.status === 'rejected' && ws.status === 'rejected') throw ps.reason
        const orEmpty = (r: PromiseSettledResult<PlacesResponse>): PlacesResponse => (r.status === 'fulfilled' ? r.value : { ok: false, data: [], total: 0 })
        const [p, w] = [orEmpty(ps), orEmpty(ws)]
        return { data: [...p.data, ...w.data], total: p.total + w.total, more: offset + p.data.length < p.total || offset + w.data.length < w.total }
      }
      const response = await fetchPlaces({ ...args, categories })
      return { data: response.data, total: response.total, more: offset + response.data.length < response.total }
    }

    const destinations = async (): Promise<Page> => {
      const login = section === 'all' ? null : await getLogin()
      // A guest has no favourites or places to read: an empty section that asks to sign in, not an error to retry.
      if (section !== 'all' && (!login || login.guest || (personalAccount != null && login.address.toLowerCase() !== personalAccount))) {
        return { data: [], total: 0, more: false, signedOut: true }
      }
      const response = await fetchDestinations({
        ...BROWSE_ARGS,
        offset,
        search: q || undefined,
        categories,
        only_highlighted: featured || undefined,
        only_favorites: section === 'favourites' || undefined,
        owner: section === 'my' ? login?.address : undefined
      }, login ?? undefined)
      return { data: response.data, total: response.total, more: offset + response.data.length < response.total }
    }

    const run = effectiveSort !== 'most_active' ? legacySort() : destinations()

    run
      .then(({ data, total, more, signedOut: needsSignIn = false }) => {
        if (cancelled) return
        if (report && offset === 0 && !needsSignIn) {
          const previous = reported.current
          reported.current = { search: q, category, sort: effectiveSort, section }
          if (q && previous.search !== q) track('places_searched', { results_count: total })
          if (previous.category !== category || previous.sort !== effectiveSort || previous.section !== section) {
            track('places_filtered', {
              section: section === 'favourites' ? 'favorites' : section === 'my' ? 'myplaces' : effectiveSort === 'created_at' ? 'recent' : 'browse',
              category,
              sortBy: effectiveSort === 'most_active' ? 'mostactive' : effectiveSort === 'like_score_best' ? 'bestrated' : effectiveSort
            })
          }
        }
        setSignedOut(needsSignIn)
        setTotal(total)
        const append = offset > 0 && rowsKey.current === key
        rowsKey.current = key
        setPlaces((previous) => append ? [...new Map([...previous, ...data].map((place) => [place.id, place])).values()] : data)
        setResultKey(key)
        setHasMore(data.length > 0 && more)
        setLoading(false)
      })
      .catch((e: unknown) => {
        if (cancelled) return
        setError(e instanceof Error ? e.message : 'Failed to load places')
        setSignedOut(false)
        if (offset === 0) {
          setPlaces([])
          setTotal(0)
          setResultKey(key)
          setHasMore(false)
        }
        setLoading(false)
      })

    return () => {
      cancelled = true
    }
  }, [search, category, featured, effectiveSort, section, key, offset, attempt, personalAccount, report])

  const current = resultKey === key
  const loadingMore = current && loading && offset > 0
  const loadMore = (): void => {
    if (!loading && hasMore) setPage({ key, offset: offset + BROWSE_ARGS.limit })
  }
  return { places: current ? places : [], total: current ? total : 0, loading: !current || (loading && !loadingMore), loadingMore, hasMore: current && hasMore, loadMore, retry: () => setAttempt((previous) => previous + 1), error, signedOut: current && signedOut, search, setSearch, category, setCategory, sort, setSort, section, setSection }
}
