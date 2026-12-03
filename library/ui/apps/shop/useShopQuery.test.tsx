// The prefetch cache's ordering: an answer only lands while its read is still current.

import { act, render, renderHook, screen, waitFor } from '@testing-library/react'
import { createElement, useLayoutEffect } from 'react'
import { afterEach, describe, expect, it } from 'vitest'

import { prefetchShopQuery, useInfiniteShopQuery, useShopQuery } from './useShopQuery'
import {
  invalidateShopQueries,
  peekShopQuery,
  primeShopQuery
} from '../../../shop/discovery/queryCache'

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

const settle = () => new Promise<void>((r) => setTimeout(r, 0))

afterEach(() => invalidateShopQueries())

describe('prefetchShopQuery', () => {
  it('stores the answer of a read that is still current', async () => {
    const a = deferred<string>()
    prefetchShopQuery(['rail'], () => a.promise)
    a.resolve('A')
    await settle()
    expect(peekShopQuery(['rail'])).toBe('A')
  })

  it("never lets a read invalidated meanwhile replace a later read's answer", async () => {
    const a = deferred<string>()
    const b = deferred<string>()
    prefetchShopQuery(['rail'], () => a.promise)
    invalidateShopQueries()
    prefetchShopQuery(['rail'], () => b.promise)
    b.resolve('B')
    await settle()
    expect(peekShopQuery(['rail'])).toBe('B')
    a.resolve('A')
    await settle()
    expect(peekShopQuery(['rail'])).toBe('B')
  })

  it("never lets the read a page joined replace the page's later read once invalidated", async () => {
    const a = deferred<string>()
    const b = deferred<string>()
    prefetchShopQuery(['rail'], () => a.promise)
    const { result, unmount } = renderHook(() => useShopQuery(['rail'], () => b.promise))
    act(() => invalidateShopQueries())
    await act(async () => {
      b.resolve('B')
      await settle()
    })
    expect(peekShopQuery(['rail'])).toBe('B')
    await act(async () => {
      a.resolve('A')
      await settle()
    })
    expect(peekShopQuery(['rail'])).toBe('B')
    expect(result.current.data).toBe('B')
    unmount()
  })
})

it('reuses fresh entries after refetching a different key', async () => {
  const reads: string[] = []
  primeShopQuery(['B'], 'cached B')
  const { result, rerender } = renderHook(
    ({ id }) =>
      useShopQuery([id], async () => {
        reads.push(id)
        return id
      }),
    { initialProps: { id: 'A' } }
  )
  await act(settle)
  act(() => result.current.refetch())
  await act(settle)
  rerender({ id: 'B' })
  expect(result.current.data).toBe('cached B')
  expect(reads).toEqual(['A', 'A'])
})

describe("useShopQuery's fetching state", () => {
  it('a cached answer the mount reads again is fetching from the first render, until this read answers', async () => {
    prefetchShopQuery(['token'], async () => null)
    await settle()
    expect(peekShopQuery(['token'])).toBeNull()
    const next = deferred<string | null>()
    const seen: boolean[] = []
    const { result } = renderHook(() => {
      const q = useShopQuery(['token'], () => next.promise, { staleMs: 0 })
      seen.push(q.isFetching)
      return q
    })
    expect(seen[0]).toBe(true)
    expect(result.current.data).toBeNull()
    await act(async () => {
      next.resolve('found')
      await settle()
    })
    expect(result.current).toMatchObject({ data: 'found', isFetching: false })
  })

  it('a cached answer still fresh is not read again, and not fetching', async () => {
    prefetchShopQuery(['fresh'], async () => 'kept')
    await settle()
    const { result } = renderHook(() =>
      useShopQuery(['fresh'], async () => 'again', { staleMs: 60_000 })
    )
    expect(result.current).toMatchObject({ data: 'kept', isFetching: false })
  })
})

describe("useInfiniteShopQuery's later pages", () => {
  it("keeps a page asked for as the first page lands, before the commit's effects run", async () => {
    // a layout effect runs at the first page's commit, before its passive effects: the gap a click can land in
    function Grid() {
      const grid = useInfiniteShopQuery<string>(['grid'], async (skip) => ({
        items: [`item ${skip + 1}`],
        total: 2
      }))
      const { hasNextPage, fetchNextPage } = grid
      useLayoutEffect(() => {
        if (hasNextPage && grid.items.length === 1) fetchNextPage()
      }, [hasNextPage, fetchNextPage, grid.items.length])
      return createElement('p', { 'data-testid': 'items' }, grid.items.join(','))
    }
    render(createElement(Grid))
    await waitFor(() => expect(screen.getByTestId('items')).toHaveTextContent('item 1,item 2'))
  })

  it('never stays loading when it comes back to a key whose page was abandoned in flight', async () => {
    const stalled = deferred<{ items: string[]; total: number }>()
    let stall = true
    const { result, rerender } = renderHook(
      ({ grid }: { grid: string }) =>
        useInfiniteShopQuery<string>([grid], async (skip) => {
          if (skip > 0 && stall) return stalled.promise
          return { items: [`${grid} ${skip + 1}`], total: 2 }
        }),
      { initialProps: { grid: 'grid left' } }
    )
    await waitFor(() => expect(result.current.hasNextPage).toBe(true))
    act(() => result.current.fetchNextPage())
    expect(result.current.isFetchingNextPage).toBe(true)
    rerender({ grid: 'grid right' })
    await waitFor(() => expect(result.current.items).toEqual(['grid right 1']))
    rerender({ grid: 'grid left' })
    expect(result.current.items).toEqual(['grid left 1'])
    expect(result.current.isFetchingNextPage).toBe(false)
    stall = false
    act(() => result.current.fetchNextPage())
    await waitFor(() => expect(result.current.items).toEqual(['grid left 1', 'grid left 2']))
  })

  it('starts from the first page again when it comes back to a key', async () => {
    const { result, rerender } = renderHook(
      ({ grid }: { grid: string }) =>
        useInfiniteShopQuery<string>([grid], async (skip) => ({
          items: [`${grid} ${skip + 1}`],
          total: 2
        })),
      { initialProps: { grid: 'grid back' } }
    )
    await waitFor(() => expect(result.current.hasNextPage).toBe(true))
    act(() => result.current.fetchNextPage())
    await waitFor(() => expect(result.current.items).toEqual(['grid back 1', 'grid back 2']))
    rerender({ grid: 'grid away' })
    await waitFor(() => expect(result.current.items).toEqual(['grid away 1']))
    rerender({ grid: 'grid back' })
    await waitFor(() => expect(result.current.items).toEqual(['grid back 1']))
    expect(result.current.hasNextPage).toBe(true)
  })

  it('drops the later pages when the first page is read again', async () => {
    let reads = 0
    const { result } = renderHook(() =>
      useInfiniteShopQuery<string>(['grid read again'], async (skip) => {
        if (skip === 0) reads++
        return { items: [`item ${skip + 1} (read ${reads})`], total: 2 }
      })
    )
    await waitFor(() => expect(result.current.hasNextPage).toBe(true))
    act(() => result.current.fetchNextPage())
    await waitFor(() =>
      expect(result.current.items).toEqual(['item 1 (read 1)', 'item 2 (read 1)'])
    )
    act(() => result.current.refetch())
    await waitFor(() => expect(result.current.items).toEqual(['item 1 (read 2)']))
    expect(result.current.hasNextPage).toBe(true)
  })
})
