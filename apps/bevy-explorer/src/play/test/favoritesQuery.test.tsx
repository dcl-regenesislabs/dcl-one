// The in-world Shop's favourites hooks (library/ui/apps/shop/favoritesQuery): what a heart does to each account's saved
// ids when presses overlap, across a change of login.
import { describe, it, expect, vi } from 'vitest'
import { act, renderHook, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'

const A = '0x00000000000000000000000000000000000000aa'
const B = '0x00000000000000000000000000000000000000bb'
const CONTRACT = '0x1111111111111111111111111111111111111111'

/** Each account's list on the server, and the picks waiting for the test to answer them. */
const server = vi.hoisted(() => ({
  saved: new Map<string, string[]>(),
  waiting: [] as { owner: string; key: string; body: { pickedFor?: string[]; unpickedFrom?: string[] }; answer: (ok: boolean) => void }[]
}))
vi.mock('@shop-host', async (original) => ({
  ...(await original<typeof import('@shop-host')>()),
  accountShopClient: (owner: string) => ({
    lists: {
      picks: async () => {
        const ids = server.saved.get(owner) ?? []
        return { ok: true, data: { results: ids.map((itemId) => ({ itemId })), total: ids.length } }
      },
      pickUnpick: (key: string, body: { pickedFor?: string[]; unpickedFrom?: string[] }) =>
        new Promise((resolve, reject) =>
          server.waiting.push({
            owner,
            key,
            body,
            answer: (ok) => {
              if (!ok) return reject(new Error('refused'))
              const ids = server.saved.get(owner) ?? []
              server.saved.set(owner, body.pickedFor ? [key, ...ids.filter((id) => id !== key)] : ids.filter((id) => id !== key))
              resolve({ ok: true, data: { pickedByUser: !!body.pickedFor } })
            }
          })
        )
    }
  })
}))

import { favoriteQueries, useFavoriteIds, useToggleFavorite } from '@dcl/one-ui/apps/shop/favoritesQuery'

const item = (itemId: string): CatalogItem => ({ id: `${CONTRACT}-${itemId}`, contractAddress: CONTRACT, itemId }) as CatalogItem

describe('the favourites hearts', () => {
  it('reads again the list of an account whose overlapping removals were refused, after a change of login', async () => {
    server.saved.set(A, [`${CONTRACT}-1`, `${CONTRACT}-2`])
    server.saved.set(B, [])
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>
    const { result, rerender } = renderHook(
      ({ account }) => ({ ids: useFavoriteIds(account, true), aIds: useFavoriteIds(A, true), toggle: useToggleFavorite(account, () => undefined) }),
      { wrapper, initialProps: { account: A } }
    )
    await waitFor(() => expect(result.current.ids.data).toEqual([`${CONTRACT}-1`, `${CONTRACT}-2`]))
    // A removes both items; neither is answered yet.
    act(() => result.current.toggle(item('1'), true)!())
    act(() => result.current.toggle(item('2'), true)!())
    // The login changes to B, who saves an item, also held.
    rerender({ account: B })
    await waitFor(() => expect(result.current.ids.data).toEqual([]))
    act(() => result.current.toggle(item('3'), false)!())
    await waitFor(() => expect(server.waiting).toHaveLength(3))
    // A's removals are refused, in order; B's save lands last.
    await act(async () => server.waiting[0]!.answer(false))
    await act(async () => server.waiting[1]!.answer(false))
    await act(async () => server.waiting[2]!.answer(true))
    // A's list is read again: the server's order, not the overlapped rollbacks'.
    await waitFor(() => expect(client.getQueryData(favoriteQueries.ids(A).queryKey)).toEqual([`${CONTRACT}-1`, `${CONTRACT}-2`]))
    await waitFor(() => expect(result.current.ids.data).toEqual([`${CONTRACT}-3`]))
  })
})
