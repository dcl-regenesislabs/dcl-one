// from: shop@94584a5c:app/src/hooks/useUrlFilters.ts, app/src/hooks/useScrollTopOnChange.ts

import { useCallback, useEffect, useMemo, useRef } from "react";
import { useSearchParams } from "react-router";
import { readUrlFilters, type FilterValue } from "@shop/discovery/lib/urlFilters";

function encode(value: FilterValue | undefined): string | null {
  if (value === null || value === undefined || value === false || value === "") return null;
  if (Array.isArray(value)) return value.length ? value.join(",") : null;
  if (value === true) return "true";
  return String(value);
}

export function useUrlFilters<T extends Record<string, FilterValue>>(defaults: T): [T, (patch: Partial<T>) => void] {
  const [searchParams, setSearchParams] = useSearchParams();
  const pending = useRef({ observed: searchParams, value: searchParams });
  if (pending.current.observed !== searchParams) pending.current = { observed: searchParams, value: searchParams };
  const values = useMemo(() => readUrlFilters(searchParams, defaults), [searchParams, defaults]);
  const setFilters = useCallback(
    (patch: Partial<T>) => {
      const next = new URLSearchParams(pending.current.value);
      for (const [key, value] of Object.entries(patch) as [string, FilterValue][]) {
        const encoded = encode(value);
        if (encoded === null || encoded === encode(defaults[key])) next.delete(key);
        else next.set(key, encoded);
      }
      pending.current.value = next;
      setSearchParams(next, { replace: true });
    },
    [setSearchParams, defaults],
  );
  return [values, setFilters];
}

export function useScrollTopOnChange(key: string): void {
  const first = useRef(true);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    if (typeof window !== "undefined" && typeof window.scrollTo === "function") {
      try {
        window.scrollTo({ top: 0 });
      } catch {
      }
    }
  }, [key]);
}
