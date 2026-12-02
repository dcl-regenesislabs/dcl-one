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

export function prefetchShopQuery<T>(key: readonly unknown[], fetcher: (signal: AbortSignal) => Promise<T>, staleMs = DEFAULT_STALE_MS) {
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
  const [state, setState] = useState<{ id: string | null; error: unknown; fetching: boolean }>(() => {
    const cached = id ? shopQueryEntry(id) : undefined
    return { id, error: null, fetching: !!id && !(cached && Date.now() - cached.at < staleMs) }
  })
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
  const [more, setMore] = useState<{
    id: string | null
    pages: T[][]
    loading: boolean
    failed: boolean
  }>({
    id,
    pages: [],
    loading: false,
    failed: false
  })
  const fetchRef = useRef(fetchPage)
  fetchRef.current = fetchPage
  const pending = useRef<AbortController | null>(null)

  useEffect(() => {
    pending.current?.abort()
    setMore({ id, pages: [], loading: false, failed: false })
  }, [id, first.data])

  const firstItems = first.isPlaceholder ? [] : (first.data?.items ?? [])
  const extra = more.id === id ? more.pages.flat() : []
  const items = useMemo(() => [...firstItems, ...extra], [firstItems, extra])
  const total = first.data?.total ?? 0
  const hasNextPage =
    !first.isLoading && !first.error && items.length < total && (more.pages.at(-1)?.length ?? 1) > 0

  const fetchNextPage = useCallback(() => {
    if (!id || more.loading || !hasNextPage) return
    const controller = new AbortController()
    pending.current = controller
    setMore((m) => ({ ...m, loading: true, failed: false }))
    fetchRef.current(items.length, controller.signal).then(
      (page) => {
        if (controller.signal.aborted) return
        setMore((m) =>
          m.id === id ? { id, pages: [...m.pages, page.items], loading: false, failed: false } : m
        )
      },
      (e) => {
        if (controller.signal.aborted || (e as { name?: string } | null)?.name === 'AbortError')
          return
        setMore((m) => ({ ...m, loading: false, failed: true }))
      }
    )
  }, [id, more.loading, hasNextPage, items.length])

  return {
    items,
    total,
    meta: first.isPlaceholder ? undefined : first.data?.meta,
    isLoading: first.isLoading && !first.isPlaceholder,
    isPlaceholder: first.isPlaceholder,
    error: first.error,
    hasNextPage,
    isFetchingNextPage: more.loading,
    isFetchNextPageError: more.failed,
    fetchNextPage,
    refetch: first.refetch
  }
}
