// The in-world Shop's favourites: the buyer's saved items, the web Shop's default favourites list (its picks,
// shop/market/lib/favorites), so a heart here is the same one on the web Shop. Both the list and the hearts go through
// the host's client for the HUD's login (accountShopClient): each request is signed as exactly that account, or isn't
// sent, so nobody else's list is read or changed under the buyer's name, and no unsigned read stands in for theirs.
// The saved ids, newest first, say which items carry a heart; only the page of them on screen is read from the
// catalogue, with the sales their creators run, so a long list is never read whole. A heart turns at once, turns back if
// the server refuses it, and takes no second press until the first is answered.

import {
  keepPreviousData,
  queryOptions,
  useMutation,
  useQuery,
  useQueryClient
} from '@tanstack/react-query'
import { useState } from 'react'
import { fetchCatalogByIdsWithSales } from '@shop/discovery/api'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import { favoriteKey, fetchFavoriteIds, setFavorite } from '@shop/market/lib/favorites'
import { accountShopClient, shopReads } from '@shop-host'
import { SHOP_PAGE_SIZE } from './catalogueQuery'

export const FAVORITES_KEY = ['shop', 'favorites'] as const
/** The key every heart's press runs under. */
const TOGGLE_KEY = [...FAVORITES_KEY, 'toggle'] as const

export const favoriteQueries = {
  /** Every saved item id (`<contract>-<itemId>`) of the account, newest first. */
  ids: (account: string) =>
    queryOptions({
      queryKey: [...FAVORITES_KEY, account, 'ids'] as const,
      queryFn: (): Promise<string[]> => fetchFavoriteIds(accountShopClient(account)),
      staleTime: 60_000
    }),
  /**
   * These saved items as the catalogue lists them, in this order, with their creators' running sales (while
   * `creatorSales` is on, which keys the page); an id the catalogue no longer knows is left out.
   */
  items: (account: string, ids: readonly string[], creatorSales: boolean) =>
    queryOptions({
      queryKey: [...FAVORITES_KEY, account, 'items', ids, { creatorSales }] as const,
      queryFn: ({ signal }): Promise<CatalogItem[]> =>
        fetchCatalogByIdsWithSales([...ids], shopReads(signal)),
      staleTime: 60_000
    })
}

/** The account's saved ids, read while `enabled`: what every heart reads. */
export function useFavoriteIds(account: string | null, enabled: boolean) {
  return useQuery({ ...favoriteQueries.ids(account ?? ''), enabled: enabled && account != null })
}

/** Whether an item is among the saved ids (by its catalogue item id, whichever listing shows it). */
export const isSaved = (ids: readonly string[] | undefined, item: CatalogItem): boolean => {
  const key = favoriteKey(item)
  return key != null && ids != null && ids.includes(key)
}

/**
 * A page of the account's saved items, read while `enabled`. Changing page, or saving and removing items, keeps the
 * last page on screen until the next answers, without the items no longer saved.
 */
export function useFavoritePage(
  account: string | null,
  ids: readonly string[] | undefined,
  page: number,
  creatorSales: boolean,
  enabled: boolean
) {
  const slice = ids?.slice(page * SHOP_PAGE_SIZE, (page + 1) * SHOP_PAGE_SIZE) ?? []
  const query = useQuery({
    ...favoriteQueries.items(account ?? '', slice, creatorSales),
    enabled: enabled && account != null && ids != null && slice.length > 0,
    placeholderData: keepPreviousData
  })
  const saved = new Set(ids)
  const items =
    slice.length === 0
      ? []
      : (query.data ?? []).filter((item) => saved.has(favoriteKey(item) ?? ''))
  return { ...query, items }
}

/**
 * Saves or removes an item for the account. The heart turns at once and turns back if the server refuses; while a press
 * is out, that heart takes no other (so two refusals can't leave it turned the wrong way). `onFailed` hears each refusal.
 */
export function useToggleFavorite(account: string | null, onFailed: () => void) {
  const queryClient = useQueryClient()
  // The hearts whose press is still out, by account and item.
  const [pending, setPending] = useState<ReadonlySet<string>>(() => new Set())
  const mutation = useMutation({
    mutationKey: TOGGLE_KEY,
    mutationFn: ({ owner, key, save }: { owner: string; key: string; save: boolean }) =>
      setFavorite(accountShopClient(owner), key, save),
    onMutate: ({ owner, key, save }) => {
      const queryKey = favoriteQueries.ids(owner).queryKey
      void queryClient.cancelQueries({ queryKey })
      // Where a removed item stood: after this neighbour (null when it was first), at this index.
      const ids = queryClient.getQueryData<string[]>(queryKey) ?? []
      const at = ids.indexOf(key)
      const place = { before: at > 0 ? ids[at - 1]! : null, at: Math.max(0, at) }
      queryClient.setQueryData<string[]>(queryKey, (current = []) =>
        save ? [key, ...current.filter((id) => id !== key)] : current.filter((id) => id !== key)
      )
      return place
    },
    onError: (_error, { owner, key, save }, place) => {
      queryClient.setQueryData<string[]>(favoriteQueries.ids(owner).queryKey, (current = []) => {
        const rest = current.filter((id) => id !== key)
        if (save) return rest
        // A refused removal puts the item back where it stood among the ones still there.
        const after = place?.before == null ? 0 : rest.indexOf(place.before) + 1
        const index = place?.before != null && after === 0 ? Math.min(place.at, rest.length) : after
        return [...rest.slice(0, index), key, ...rest.slice(index)]
      })
      onFailed()
    },
    onSettled: (_data, _error, { owner, key }) => {
      setPending((current) => {
        const next = new Set(current)
        next.delete(`${owner}:${key}`)
        return next
      })
      // After any press, once the account has no heart out any more (in this Shop or any other on the same client), its
      // list is read again: the server's answer wins over a read that landed while a press was out (and undid it) and over
      // rollbacks that overlapped. A list no Shop shows now is marked stale, read again when its account is back. Looked at
      // once this press has settled (it still counts as running here).
      setTimeout(() => {
        const out = queryClient.isMutating({
          mutationKey: TOGGLE_KEY,
          predicate: (m) => (m.state.variables as { owner?: string } | undefined)?.owner === owner
        })
        if (out === 0) void queryClient.invalidateQueries({ queryKey: favoriteQueries.ids(owner).queryKey })
      }, 0)
    }
  })
  /** The press that saves the item (or removes it when `saved`); none while it can't be saved or a press is out. */
  return (item: CatalogItem, saved: boolean): (() => void) | undefined => {
    const key = favoriteKey(item)
    if (key == null || account == null || pending.has(`${account}:${key}`)) return undefined
    const owner = account
    return () => {
      setPending((current) => new Set(current).add(`${owner}:${key}`))
      mutation.mutate({ owner, key, save: !saved })
    }
  }
}
