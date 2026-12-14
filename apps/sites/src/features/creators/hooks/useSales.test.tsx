// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { describe, expect, it, vi } from 'vitest'
import { renderHook } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import type { Session } from '@/data/lib/creators/auth'
import type { Collection } from '@/data/lib/creators/collections'
import type { Item } from '@/data/lib/creators/items'

const sales = vi.hoisted(() => ({ updatePrice: vi.fn() }))
vi.mock('@/data/lib/creators/sales', async importOriginal => ({ ...(await importOriginal<object>()), ...sales }))
vi.mock('@/data/lib/creators/analytics', async importOriginal => ({ ...(await importOriginal<object>()), track: vi.fn() }))

const { useUpdatePrice } = await import('./useSales')

const ADDRESS = '0x00000000000000000000000000000000000000aa'
const collection = { id: 'c-1', contractAddress: '0x00000000000000000000000000000000000000c0' } as Collection
const item = { id: 'i-1', tokenId: '3' } as Item

function renderUpdate(session: Session) {
  const client = new QueryClient({ defaultOptions: { mutations: { retry: false } } })
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>
  return renderHook(() => useUpdatePrice(session), { wrapper })
}

describe('when a creator re-prices a listing', () => {
  it('should require the old order to be provably theirs only when the in-app wallet signs the new one', async () => {
    sales.updatePrice.mockResolvedValue({ itemId: '3', tradeId: 'trade-2' })
    const provider = { request: vi.fn() }
    for (const [kind, signsWithoutAsking] of [
      ['managed', true],
      ['web3', false]
    ] as const) {
      const { result } = renderUpdate({ address: ADDRESS, kind, provider })
      await result.current.mutateAsync({ collection, item, tradeId: 'trade-1', price: { kind: 'credits', credits: 80 } })
      expect(sales.updatePrice.mock.lastCall?.[1]).toMatchObject({ signsWithoutAsking })
    }
  })
})
