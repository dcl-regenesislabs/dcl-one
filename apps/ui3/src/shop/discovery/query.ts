// from: shop@94584a5c:app/src/hooks/useInfiniteGrid.ts (the paged grid's states), app/src/main.tsx (the query defaults)

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

type Entry = { data: unknown; at: number };

const cache = new Map<string, Entry>();
type Flight = { promise: Promise<unknown>; controller: AbortController; refs: number };
const inflight = new Map<string, Flight>();
let generation = 0;
const listeners = new Set<() => void>();

function notify() {
  generation++;
  for (const l of listeners) l();
}

export function invalidateShopQueries(prefix?: string): void {
  for (const key of [...cache.keys()]) if (prefix === undefined || key.startsWith(prefix)) cache.delete(key);
  for (const [key, flight] of [...inflight]) {
    if (prefix !== undefined && !key.startsWith(prefix)) continue;
    inflight.delete(key);
    flight.controller.abort();
  }
  notify();
}

/**
 * Stores a read's answer only while that read is still current: one invalidated (or left by every reader) meanwhile
 * may still resolve, as a request already answered does, and must not replace what a later read stored.
 */
function store(id: string, signal: AbortSignal, data: unknown): void {
  if (!signal.aborted) cache.set(id, { data, at: Date.now() });
}

function join<T>(id: string, fetcher: (signal: AbortSignal) => Promise<T>): { promise: Promise<T>; signal: AbortSignal; leave(): void } {
  let flight = inflight.get(id);
  if (!flight) {
    const controller = new AbortController();
    const promise = fetcher(controller.signal);
    const created: Flight = { promise, controller, refs: 0 };
    const clear = () => {
      if (inflight.get(id) === created) inflight.delete(id);
    };
    promise.then(clear, clear);
    inflight.set(id, created);
    flight = created;
  }
  const joined = flight;
  joined.refs++;
  return {
    promise: joined.promise as Promise<T>,
    signal: joined.controller.signal,
    leave() {
      joined.refs--;
      if (joined.refs <= 0 && inflight.get(id) === joined) {
        inflight.delete(id);
        joined.controller.abort();
      }
    },
  };
}

export function resetShopQueries(): void {
  cache.clear();
  for (const flight of inflight.values()) flight.controller.abort();
  inflight.clear();
}

export function primeShopQuery(key: readonly unknown[], data: unknown, at: number = Date.now()): void {
  cache.set(keyOf(key), { data, at });
  notify();
}

/** Starts the read under `key` before a page asks for it, unless it holds an answer younger than `staleMs` or is already being read. */
export function prefetchShopQuery<T>(key: readonly unknown[], fetcher: (signal: AbortSignal) => Promise<T>, staleMs: number = DEFAULT_STALE_MS): void {
  const id = keyOf(key);
  const cached = cache.get(id);
  if ((cached && Date.now() - cached.at < staleMs) || inflight.has(id)) return;
  // Held until it lands, so a page that mounts meanwhile joins it rather than asking again.
  const flight = join(id, fetcher);
  flight.promise.then((data) => store(id, flight.signal, data), () => {}).finally(flight.leave);
}

export function peekShopQuery<T>(key: readonly unknown[], staleMs: number = DEFAULT_STALE_MS): T | undefined {
  const entry = cache.get(keyOf(key));
  return entry && Date.now() - entry.at < staleMs ? (entry.data as T) : undefined;
}

export function keyOf(key: readonly unknown[]): string {
  return JSON.stringify(key);
}

function useGeneration(): number {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => generation,
    () => generation,
  );
}

export type QueryResult<T> = {
  data: T | undefined;
  error: unknown;
  isLoading: boolean;
  isPlaceholder: boolean;
  isFetching: boolean;
  refetch(): void;
};

export type QueryOptions = {
  enabled?: boolean;
  staleMs?: number;
  keepPrevious?: boolean;
};

const DEFAULT_STALE_MS = 30_000;

export function useShopQuery<T>(
  key: readonly unknown[] | null,
  fetcher: (signal: AbortSignal) => Promise<T>,
  { enabled = true, staleMs = DEFAULT_STALE_MS, keepPrevious = false }: QueryOptions = {},
): QueryResult<T> {
  const id = key && enabled ? keyOf(key) : null;
  const gen = useGeneration();
  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  // Fetching from the first render when the effect below will read again: a cached answer it is about to replace is
  // never this mount's own settled one.
  const [state, setState] = useState<{ id: string | null; error: unknown; fetching: boolean }>(() => {
    const cached = id ? cache.get(id) : undefined;
    return { id, error: null, fetching: !!id && !(cached && Date.now() - cached.at < staleMs) };
  });
  const [tick, setTick] = useState(0);
  const previous = useRef<{ data: T | undefined }>({ data: undefined });

  const entry = id ? cache.get(id) : undefined;

  useEffect(() => {
    if (!id) return;
    const cached = cache.get(id);
    if (cached && Date.now() - cached.at < staleMs && tick === 0) {
      setState({ id, error: null, fetching: false });
      return;
    }
    let live = true;
    setState({ id, error: null, fetching: true });
    const flight = join(id, (signal) => fetcherRef.current(signal));
    flight.promise.then(
      (data) => {
        store(id, flight.signal, data);
        if (live) setState({ id, error: null, fetching: false });
      },
      (error) => {
        if (live && (error as { name?: string } | null)?.name !== "AbortError") setState({ id, error, fetching: false });
      },
    );
    return () => {
      live = false;
      flight.leave();
    };
  }, [id, gen, tick, staleMs]);

  const data = entry?.data as T | undefined;
  if (data !== undefined) previous.current = { data };
  const sameKey = state.id === id;
  const error = sameKey ? state.error : null;
  const isLoading = !!id && data === undefined && !error;
  const isPlaceholder = isLoading && keepPrevious && previous.current.data !== undefined;

  const refetch = useCallback(() => {
    if (id) cache.delete(id);
    setTick((n) => n + 1);
  }, [id]);

  return {
    data: data !== undefined ? data : isPlaceholder ? previous.current.data : undefined,
    error,
    isLoading,
    isPlaceholder,
    isFetching: sameKey ? state.fetching : !!id,
    refetch,
  };
}

export type Page<T> = { items: T[]; total: number };

export type InfiniteResult<T, M> = {
  items: T[];
  total: number;
  meta: M | undefined;
  isLoading: boolean;
  isPlaceholder: boolean;
  error: unknown;
  hasNextPage: boolean;
  isFetchingNextPage: boolean;
  isFetchNextPageError: boolean;
  fetchNextPage(): void;
  refetch(): void;
};

export function useInfiniteShopQuery<T, M = undefined>(
  key: readonly unknown[] | null,
  fetchPage: (skip: number, signal: AbortSignal) => Promise<Page<T> & { meta?: M }>,
  { enabled = true, staleMs = DEFAULT_STALE_MS }: Omit<QueryOptions, "keepPrevious"> = {},
): InfiniteResult<T, M> {
  const first = useShopQuery<Page<T> & { meta?: M }>(key, (signal) => fetchPage(0, signal), { enabled, staleMs, keepPrevious: true });
  const id = key && enabled ? keyOf(key) : null;
  // The later pages belong to the first page they extend: a new first page (another key, or a fresh read of this one)
  // drops them. Derived during render rather than reset by an effect, so a page asked for between the first page's
  // commit and that effect is not cancelled.
  const base = first.isPlaceholder ? undefined : first.data;
  const [more, setMore] = useState<{ id: string | null; base: unknown; pages: T[][]; loading: boolean; failed: boolean }>({
    id,
    base,
    pages: [],
    loading: false,
    failed: false,
  });
  const fetchRef = useRef(fetchPage);
  fetchRef.current = fetchPage;
  const pending = useRef<{ controller: AbortController; id: string; base: unknown } | null>(null);

  // On a new key or first page: abort a read made for an older one, and drop state that is not the current page's, so
  // coming back to a key starts from its first page again, never with old pages or an aborted read's loading flag.
  // State made for the current page (a page asked for before this effect ran) is kept.
  useEffect(() => {
    const p = pending.current;
    if (p && (p.id !== id || p.base !== base)) {
      p.controller.abort();
      pending.current = null;
    }
    setMore((m) => (m.id === id && m.base === base ? m : { id, base, pages: [], loading: false, failed: false }));
  }, [id, base]);
  useEffect(() => () => pending.current?.controller.abort(), []);

  const current = more.id === id && more.base === base;
  const firstItems = first.isPlaceholder ? [] : (first.data?.items ?? []);
  const extra = current ? more.pages.flat() : [];
  const items = useMemo(() => [...firstItems, ...extra], [firstItems, extra]);
  const total = first.data?.total ?? 0;
  const loading = current && more.loading;
  const failed = current && more.failed;
  const hasNextPage = !first.isLoading && !first.error && items.length < total && ((current ? more.pages.at(-1)?.length : undefined) ?? 1) > 0;

  const fetchNextPage = useCallback(() => {
    if (!id || loading || !hasNextPage) return;
    const controller = new AbortController();
    pending.current = { controller, id, base };
    const owns = (m: typeof more) => m.id === id && m.base === base;
    setMore((m) => (owns(m) ? { ...m, loading: true, failed: false } : { id, base, pages: [], loading: true, failed: false }));
    fetchRef.current(items.length, controller.signal).then(
      (page) => {
        if (controller.signal.aborted) return;
        setMore((m) => (owns(m) ? { ...m, pages: [...m.pages, page.items], loading: false, failed: false } : m));
      },
      (e) => {
        if (controller.signal.aborted || (e as { name?: string } | null)?.name === "AbortError") return;
        setMore((m) => (owns(m) ? { ...m, loading: false, failed: true } : m));
      },
    );
  }, [id, base, loading, hasNextPage, items.length]);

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
    refetch: first.refetch,
  };
}
