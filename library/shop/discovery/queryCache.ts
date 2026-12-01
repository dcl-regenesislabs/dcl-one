// from: shop@94584a5c:app/src/hooks/useInfiniteGrid.ts (the paged grid's states), app/src/main.tsx (the query defaults)

export const DEFAULT_STALE_MS = 30_000;

type Entry = { data: unknown; at: number };

const cache = new Map<string, Entry>();
type RequestController = { signal: AbortSignal; abort(): void };
type Flight = { promise: Promise<unknown>; controller: RequestController; refs: number };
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
export function storeShopQuery(id: string, signal: AbortSignal, data: unknown): void {
  if (!signal.aborted) cache.set(id, { data, at: Date.now() });
}

export function joinShopQuery<T>(createController: () => RequestController, id: string, fetcher: (signal: AbortSignal) => Promise<T>): { promise: Promise<T>; signal: AbortSignal; leave(): void } {
  let flight = inflight.get(id);
  if (!flight) {
    const controller = createController();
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
export function prefetchShopQuery<T>(createController: () => RequestController, key: readonly unknown[], fetcher: (signal: AbortSignal) => Promise<T>, staleMs: number = DEFAULT_STALE_MS): void {
  const id = keyOf(key);
  const cached = cache.get(id);
  if ((cached && Date.now() - cached.at < staleMs) || inflight.has(id)) return;
  // Held until it lands, so a page that mounts meanwhile joins it rather than asking again.
  const flight = joinShopQuery(createController, id, fetcher);
  flight.promise.then((data) => storeShopQuery(id, flight.signal, data), () => {}).finally(flight.leave);
}

export function peekShopQuery<T>(key: readonly unknown[], staleMs: number = DEFAULT_STALE_MS): T | undefined {
  const entry = cache.get(keyOf(key));
  return entry && Date.now() - entry.at < staleMs ? (entry.data as T) : undefined;
}

export function keyOf(key: readonly unknown[]): string {
  return JSON.stringify(key);
}


export function subscribeShopQueries(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function shopQueryGeneration(): number {
  return generation;
}

export function shopQueryEntry(id: string): Entry | undefined {
  return cache.get(id);
}

export function forgetShopQuery(id: string): void {
  cache.delete(id);
}
