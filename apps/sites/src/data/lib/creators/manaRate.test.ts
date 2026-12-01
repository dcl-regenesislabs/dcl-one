// @vitest-environment jsdom
import './test/setup'
import { describe, expect, it, vi } from 'vitest'
import { ContractName, getContract } from './chain/contracts'
import { checkManaUsdRound, fetchManaUsdRate, type ReadContract, type RoundData } from './manaRate'

const CHAIN_ID = 80002
const AGGREGATOR = '0x00000000000000000000000000000000000000dd'
const NOW = 1_700_000_000_000

function makeRead(
  round: Partial<Record<'roundId' | 'answer' | 'updatedAt' | 'answeredInRound', number>>,
  decimals = 8
) {
  // roundId, answer, startedAt, updatedAt, answeredInRound
  const data = [
    BigInt(round.roundId ?? 10),
    BigInt(round.answer ?? 30_000_000),
    0n,
    BigInt(round.updatedAt ?? NOW / 1000 - 60),
    BigInt(round.answeredInRound ?? 10)
  ]
  return vi.fn(async (contract, method) => {
    if (method === 'manaUsdAggregator') return AGGREGATOR
    if (method === 'decimals') return decimals
    if (method === 'latestRoundData') return data
    throw new Error(`unexpected ${method} on ${contract.address}`)
  }) as unknown as ReadContract & { mock: { calls: [{ address: string }, string][] } }
}

describe('fetchManaUsdRate', () => {
  it('reads the aggregator the marketplace settles with and scales its answer to USD wei per MANA', async () => {
    const read = makeRead({ answer: 30_000_000 })
    await expect(fetchManaUsdRate(CHAIN_ID, read, NOW)).resolves.toBe(300_000_000_000_000_000n)
    expect(read.mock.calls[0][0].address).toBe(getContract(ContractName.OffChainMarketplaceV3, CHAIN_ID).address)
    expect(read.mock.calls[1][0].address).toBe(AGGREGATOR)
  })

  it('refuses an empty, incomplete or stale round rather than showing a bad rate', async () => {
    await expect(fetchManaUsdRate(CHAIN_ID, makeRead({ answer: 0 }), NOW)).rejects.toThrow(/unavailable/)
    await expect(fetchManaUsdRate(CHAIN_ID, makeRead({ roundId: 11, answeredInRound: 10 }), NOW)).rejects.toThrow(
      /incomplete/
    )
    await expect(fetchManaUsdRate(CHAIN_ID, makeRead({ updatedAt: NOW / 1000 - 100_000 }), NOW)).rejects.toThrow(
      /stale/
    )
    // A round far ahead of the local clock is not trusted either; a little skew is fine.
    await expect(fetchManaUsdRate(CHAIN_ID, makeRead({ updatedAt: NOW / 1000 + 3_600 }), NOW)).rejects.toThrow(/stale/)
    await expect(fetchManaUsdRate(CHAIN_ID, makeRead({ updatedAt: NOW / 1000 + 60 }), NOW)).resolves.toBeTypeOf(
      'bigint'
    )
  })

  it('refuses an aggregator with more than 18 decimals', async () => {
    await expect(fetchManaUsdRate(CHAIN_ID, makeRead({}, 19), NOW)).rejects.toThrow(/decimals/)
  })
})

describe('checkManaUsdRound', () => {
  const round = (overrides: Partial<Record<'roundId' | 'answer' | 'updatedAt' | 'answeredInRound', bigint>> = {}): RoundData => [
    overrides.roundId ?? 10n,
    overrides.answer ?? 30_000_000n,
    0n,
    overrides.updatedAt ?? BigInt(NOW / 1000 - 60),
    overrides.answeredInRound ?? 10n
  ]

  it('says why a round can\'t be used', () => {
    expect(checkManaUsdRound(round(), NOW, 3_600).verdict).toBe('fresh')
    expect(checkManaUsdRound(round({ answer: 0n }), NOW, 3_600).verdict).toBe('not_positive')
    expect(checkManaUsdRound(round({ answeredInRound: 9n }), NOW, 3_600).verdict).toBe('incomplete')
    expect(checkManaUsdRound(round({ updatedAt: 0n }), NOW, 3_600).verdict).toBe('stale')
    expect(checkManaUsdRound(round({ updatedAt: BigInt(NOW / 1000 + 600) }), NOW, 3_600).verdict).toBe('future')
  })

  it('gives the age it judged the round by', () => {
    expect(checkManaUsdRound(round(), NOW, 3_600)).toEqual({ verdict: 'fresh', ageSeconds: 60 })
    expect(checkManaUsdRound(round({ updatedAt: BigInt(NOW / 1000 + 600) }), NOW, 3_600)).toEqual({
      verdict: 'future',
      ageSeconds: -600
    })
  })

  it('holds each reader to its own staleness limit', () => {
    const dayAndHalfHourOld = round({ updatedAt: BigInt(NOW / 1000 - 88_200) })
    expect(checkManaUsdRound(dayAndHalfHourOld, NOW, 86_400).verdict).toBe('stale')
    expect(checkManaUsdRound(dayAndHalfHourOld, NOW, 90_000).verdict).toBe('fresh')
  })
})
