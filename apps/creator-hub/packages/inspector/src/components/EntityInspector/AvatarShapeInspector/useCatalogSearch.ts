import { useEffect, useRef, useState } from 'react';

const SEARCH_DEBOUNCE_MS = 300;

export type CatalogResults<T> = { items: T[]; loading: boolean; error?: string };

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * What `search` finds in the published catalog for `term`, after a pause in typing; nothing for
 * an empty `term`. A newer term, or a change of `key` (what else the search depends on), aborts
 * the request before it.
 */
export function useCatalogSearch<T>(
  term: string,
  search: (term: string, signal: AbortSignal) => Promise<T[]>,
  key = '',
): CatalogResults<T> {
  const [results, setResults] = useState<CatalogResults<T>>({ items: [], loading: false });
  const searchRef = useRef(search);
  searchRef.current = search;

  useEffect(() => {
    if (!term) {
      setResults({ items: [], loading: false });
      return;
    }
    const controller = new AbortController();
    setResults(previous => ({ ...previous, loading: true, error: undefined }));
    const timer = setTimeout(() => {
      searchRef
        .current(term, controller.signal)
        .then(items => setResults({ items, loading: false }))
        .catch(error => {
          if (controller.signal.aborted) return;
          setResults({ items: [], loading: false, error: errorMessage(error) });
        });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [term, key]);

  return results;
}
