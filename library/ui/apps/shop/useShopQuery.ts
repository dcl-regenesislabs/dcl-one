import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'

import {
  DEFAULT_STALE_MS,
  forgetShopQuery,
  joinShopQuery,
  keyOf,
  prefetchShopQuery as prefetchWithController,
  shopQueryEntry,
  shopQueryGeneration,
  storeShopQuery,
  subscribeShopQueries
} from '../../../shop/discovery/queryCache'

const createController = () => new AbortController()

export function prefetchShopQuery<T>(
  key: readonly unknown[],
  fetcher: (signal: AbortSignal) => Promise<T>,
  staleMs = DEFAULT_STALE_MS
) {
  prefetchWithController(createController, key, fetcher, staleMs)
}

export type QueryResult<T> = {
  data: T | undefined
  error: unknown
  isLoading: boolean
  isPlaceholder: boolean
  isFetching: boolean
  refetch(): void
}

export type QueryOptions = {
  enabled?: boolean
  staleMs?: number
  keepPrevious?: boolean
}

export function useShopQuery<T>(
  key: readonly unknown[] | null,
  fetcher: (signal: AbortSignal) => Promise<T>,
  { enabled = true, staleMs = DEFAULT_STALE_MS, keepPrevious = false }: QueryOptions = {}
): QueryResult<T> {
  const id = key && enabled ? keyOf(key) : null
  const gen = useSyncExternalStore(subscribeShopQueries, shopQueryGeneration, shopQueryGeneration)
  const fetcherRef = useRef(fetcher)
  fetcherRef.current = fetcher
  // Fetching from the first render when the effect below will read again: a cached answer it is about to replace is
  // never this mount's own settled one.
  const [state, setState] = useState<{ id: string | null; error: unknown; fetching: boolean }>(
    () => {
      const cached = id ? shopQueryEntry(id) : undefined
      return { id, error: null, fetching: !!id && !(cached && Date.now() - cached.at < staleMs) }
    }
  )
  const [tick, setTick] = useState(0)
  const previous = useRef<{ data: T | undefined }>({ data: undefined })

  const entry = id ? shopQueryEntry(id) : undefined

  useEffect(() => {
    if (!id) return
    const cached = shopQueryEntry(id)
    if (cached && Date.now() - cached.at < staleMs) {
      setState({ id, error: null, fetching: false })
      return
    }
    let live = true
    setState({ id, error: null, fetching: true })
    const flight = joinShopQuery(createController, id, (signal) => fetcherRef.current(signal))
    flight.promise.then(
      (data) => {
        storeShopQuery(id, flight.signal, data)
        if (live) setState({ id, error: null, fetching: false })
      },
      (error) => {
        if (live && (error as { name?: string } | null)?.name !== 'AbortError')
          setState({ id, error, fetching: false })
      }
    )
    return () => {
      live = false
      flight.leave()
    }
  }, [id, gen, tick, staleMs])

  const data = entry?.data as T | undefined
  if (data !== undefined) previous.current = { data }
  const sameKey = state.id === id
  const error = sameKey ? state.error : null
  const isLoading = !!id && data === undefined && !error
  const isPlaceholder = isLoading && keepPrevious && previous.current.data !== undefined

  const refetch = useCallback(() => {
    if (id) forgetShopQuery(id)
    setTick((n) => n + 1)
  }, [id])

  return {
    data: data !== undefined ? data : isPlaceholder ? previous.current.data : undefined,
    error,
    isLoading,
    isPlaceholder,
    isFetching: sameKey ? state.fetching : !!id,
    refetch
  }
}

export type Page<T> = { items: T[]; total: number }

export type InfiniteResult<T, M> = {
  items: T[]
  total: number
  meta: M | undefined
  isLoading: boolean
  isPlaceholder: boolean
  error: unknown
  hasNextPage: boolean
  isFetchingNextPage: boolean
  isFetchNextPageError: boolean
  fetchNextPage(): void
  refetch(): void
}

export function useInfiniteShopQuery<T, M = undefined>(
  key: readonly unknown[] | null,
  fetchPage: (skip: number, signal: AbortSignal) => Promise<Page<T> & { meta?: M }>,
  { enabled = true, staleMs = DEFAULT_STALE_MS }: Omit<QueryOptions, 'keepPrevious'> = {}
): InfiniteResult<T, M> {
  const first = useShopQuery<Page<T> & { meta?: M }>(key, (signal) => fetchPage(0, signal), {
    enabled,
    staleMs,
    keepPrevious: true
  })
  const id = key && enabled ? keyOf(key) : null
  // The later pages belong to the first page they extend: a new first page (another key, or a fresh read of this one)
  // drops them. Derived during render rather than reset by an effect, so a page asked for between the first page's
  // commit and that effect is not cancelled.
  const base = first.isPlaceholder ? undefined : first.data
  const [more, setMore] = useState<{
    id: string | null
    base: unknown
    pages: T[][]
    loading: boolean
    failed: boolean
  }>({
    id,
    base,
    pages: [],
    loading: false,
    failed: false
  })
  const fetchRef = useRef(fetchPage)
  fetchRef.current = fetchPage
  const pending = useRef<{ controller: AbortController; id: string; base: unknown } | null>(null)

  // On a new key or first page: abort a read made for an older one, and drop state that is not the current page's, so
  // coming back to a key starts from its first page again, never with old pages or an aborted read's loading flag.
  // State made for the current page (a page asked for before this effect ran) is kept.
  useEffect(() => {
    const p = pending.current
    if (p && (p.id !== id || p.base !== base)) {
      p.controller.abort()
      pending.current = null
    }
    setMore((m) =>
      m.id === id && m.base === base ? m : { id, base, pages: [], loading: false, failed: false }
    )
  }, [id, base])
  useEffect(() => () => pending.current?.controller.abort(), [])

  const current = more.id === id && more.base === base
  const firstItems = first.isPlaceholder ? [] : (first.data?.items ?? [])
  const extra = current ? more.pages.flat() : []
  const items = useMemo(() => [...firstItems, ...extra], [firstItems, extra])
  const total = first.data?.total ?? 0
  const loading = current && more.loading
  const failed = current && more.failed
  const hasNextPage =
    !first.isLoading &&
    !first.error &&
    items.length < total &&
    ((current ? more.pages.at(-1)?.length : undefined) ?? 1) > 0

  const fetchNextPage = useCallback(() => {
    if (!id || loading || !hasNextPage) return
    const controller = new AbortController()
    pending.current = { controller, id, base }
    const owns = (m: typeof more) => m.id === id && m.base === base
    setMore((m) =>
      owns(m)
        ? { ...m, loading: true, failed: false }
        : { id, base, pages: [], loading: true, failed: false }
    )
    fetchRef.current(items.length, controller.signal).then(
      (page) => {
        if (controller.signal.aborted) return
        setMore((m) =>
          owns(m) ? { ...m, pages: [...m.pages, page.items], loading: false, failed: false } : m
        )
      },
      (e) => {
        if (controller.signal.aborted || (e as { name?: string } | null)?.name === 'AbortError')
          return
        setMore((m) => (owns(m) ? { ...m, loading: false, failed: true } : m))
      }
    )
  }, [id, base, loading, hasNextPage, items.length])

  return {
    items,
    total,
    meta: first.isPlaceholder ? undefined : first.data?.meta,
    isLoading: first.isLoading && !first.isPlaceholder,
    isPlaceholder: first.isPlaceholder,
    error: first.error,
    hasNextPage,
    isFetchingNextPage: loading,
    isFetchNextPageError: failed,
    fetchNextPage,
    refetch: first.refetch
  }
}
