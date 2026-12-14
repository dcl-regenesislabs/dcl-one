// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ReactNode } from 'react'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { TranslationProvider } from '@/data/lib/creators/intl'
import { fetchCreditsBalance } from '@/data/lib/creators/credits'
import type { Session } from '@/data/lib/creators/auth'
import type { Collection } from '@/data/lib/creators/collections'
import { ItemType, type Item, BODY_SHAPE_MALE } from '@/data/lib/creators/items'
import { PaymentStep } from './PaymentStep'

const { rarities } = vi.hoisted(() => ({
  rarities: [
    {
      id: 'common',
      name: 'common',
      price: '5000000000000000000',
      maxSupply: '100000',
      prices: { USD: '5000000000000000000', MANA: '500000000000000000000' }
    }
  ]
}))

vi.mock('@/data/lib/creators/analytics', () => ({ track: vi.fn(), errorCode: () => 'error' }))
vi.mock('@/data/lib/creators/credits', async importOriginal => ({
  ...(await importOriginal<typeof import('@/data/lib/creators/credits')>()),
  fetchCreditsBalance: vi.fn(async () => ({ credits: 500, balanceCents: 5000, cardPurchases: 'open' as const }))
}))
vi.mock('@/data/lib/creators/mana', async importOriginal => ({
  ...(await importOriginal<typeof import('@/data/lib/creators/mana')>()),
  fetchManaBalance: vi.fn(async () => 1_000n * 10n ** 18n)
}))
vi.mock('@/data/lib/creators/featureFlags', async importOriginal => ({
  ...(await importOriginal<typeof import('@/data/lib/creators/featureFlags')>()),
  getIsFeatureEnabled: vi.fn(async () => true)
}))
vi.mock('../../../hooks/usePublishCollection', () => ({
  useRarities: () => ({ data: rarities, isError: false, refetch: vi.fn() }),
  useApproveMana: () => ({ mutateAsync: vi.fn() }),
  usePublishCollection: () => ({ mutate: vi.fn() })
}))

const ADDRESS = '0x00000000000000000000000000000000000000aa'
const session = { address: ADDRESS } as Session

const collection = {
  id: 'col-1',
  name: 'Pirate Hats',
  owner: ADDRESS,
  urn: 'urn:decentraland:amoy:collections-v2:0xc0ffee',
  isPublished: false,
  isApproved: false,
  itemCount: 1,
  minters: [],
  managers: [],
  createdAt: 1,
  updatedAt: 1
} as Collection

const items = [
  {
    id: 'a',
    name: 'Pirate Hat',
    description: '',
    thumbnail: 'thumbnail.png',
    owner: ADDRESS,
    collectionId: 'col-1',
    rarity: 'common',
    isPublished: false,
    isApproved: false,
    inCatalyst: false,
    type: ItemType.WEARABLE,
    data: {
      category: 'upper_body',
      representations: [{ bodyShapes: [BODY_SHAPE_MALE], mainFile: 'm.glb', contents: ['m.glb'] }]
    },
    contents: { 'm.glb': 'Qmmodel', 'thumbnail.png': 'Qmthumb' },
    createdAt: 1,
    updatedAt: 1
  }
] as Item[]

const location = Object.getOwnPropertyDescriptor(window, 'location')!

function onHost(host: string) {
  Object.defineProperty(window, 'location', { configurable: true, value: new URL(`https://${host}/create`) })
}

function renderStep(creditsUnavailable = false) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>
      <TranslationProvider>{children}</TranslationProvider>
    </QueryClientProvider>
  )
  render(
    <PaymentStep
      collection={collection}
      items={items}
      session={session}
      paymentMethod={null}
      onPaymentMethodChange={vi.fn()}
      creditsUnavailable={creditsUnavailable}
      email="creator@example.com"
      accepted={false}
      onAcceptedChange={vi.fn()}
      onBusyChange={vi.fn()}
      onBack={vi.fn()}
      onPublished={vi.fn()}
      onFailed={vi.fn()}
    />,
    { wrapper }
  )
}

beforeEach(() => {
  vi.mocked(fetchCreditsBalance).mockClear()
})

afterEach(() => {
  Object.defineProperty(window, 'location', location)
})

describe('PaymentStep', () => {
  describe('when the node that serves the page also holds the draft it would co-sign for', () => {
    it('should offer credits beside MANA and read the wallet’s credit balance', async () => {
      renderStep()
      expect(await screen.findByTestId('payment-method-credits')).toBeInTheDocument()
      expect(screen.getByTestId('payment-method-mana')).toBeInTheDocument()
      await waitFor(() => expect(fetchCreditsBalance).toHaveBeenCalledWith(ADDRESS))
    })
  })

  describe('when the creator is short of Credits', () => {
    it("should offer to buy them only while the node's card switch is on", async () => {
      for (const card of ['open', 'paused'] as const) {
        vi.mocked(fetchCreditsBalance).mockResolvedValueOnce({ credits: 0, balanceCents: 0, cardPurchases: card })
        renderStep()
        const credits = await screen.findByTestId('payment-method-credits')
        await waitFor(() => expect(credits).toHaveAttribute('data-disabled'))
        if (card === 'open') expect(await screen.findByTestId('payment-method-credits-buy')).toBeInTheDocument()
        else expect(screen.queryByTestId('payment-method-credits-buy')).not.toBeInTheDocument()
        expect(screen.getByTestId('payment-method-mana')).toBeInTheDocument()
        cleanup()
      }
    })
  })

  describe('when the node already refused to issue a credit for this fee', () => {
    it('should leave the fee to MANA and ask that node for no balance', async () => {
      renderStep(true)
      expect(await screen.findByTestId('payment-method-mana')).toBeInTheDocument()
      expect(screen.queryByTestId('payment-method-credits')).not.toBeInTheDocument()
      expect(fetchCreditsBalance).not.toHaveBeenCalled()
    })
  })

  describe('when the page is on a Decentraland host, whose drafts live in the environment’s builder', () => {
    it('should leave the fee to MANA and ask that node for no balance', async () => {
      onHost('decentraland.org')
      renderStep()
      expect(await screen.findByTestId('payment-method-mana')).toBeInTheDocument()
      expect(screen.queryByTestId('payment-method-credits')).not.toBeInTheDocument()
      expect(fetchCreditsBalance).not.toHaveBeenCalled()
    })
  })
})
