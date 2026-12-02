// The prefetch cache's ordering: an answer only lands while its read is still current.

import { act, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'

import { prefetchShopQuery, useShopQuery } from './useShopQuery'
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
  const { result, rerender } = renderHook(({ id }) => useShopQuery([id], async () => {
    reads.push(id)
    return id
  }), { initialProps: { id: 'A' } })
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
    const { result } = renderHook(() => useShopQuery(['fresh'], async () => 'again', { staleMs: 60_000 }))
    expect(result.current).toMatchObject({ data: 'kept', isFetching: false })
  })
})
