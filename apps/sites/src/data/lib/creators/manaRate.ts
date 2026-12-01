// The MANA/USD rate the off-chain marketplace settles USD-pegged trades with, read from the same
// Chainlink aggregator the contract uses, so the USD hint next to a MANA price matches what a sale converts at.
import { AGGREGATOR_ABI } from '@shop/checkout/chain/abi'
import { readContract, type ContractData } from './auth'
import { getOffchainMarketplaceContract } from './trades'

// Aggregator heartbeat (~24h) plus a buffer: an older round is treated as stale rather than shown.
const MAX_STALENESS_SECONDS = 90_000
// A round "from the future" means the local clock is off; a few minutes of skew is tolerated, more is not trusted.
const MAX_CLOCK_SKEW_SECONDS = 300

export type RoundData = readonly [
  roundId: bigint,
  answer: bigint,
  startedAt: bigint,
  updatedAt: bigint,
  answeredInRound: bigint
]

/** What a MANA/USD round says of its answer: usable (`fresh`), or why not. */
export type ManaUsdRoundVerdict = 'fresh' | 'not_positive' | 'incomplete' | 'stale' | 'future'

/** The round's verdict, and its age in seconds at `now` (negative for a round dated after it), as it was judged. */
export type ManaUsdRoundCheck = { verdict: ManaUsdRoundVerdict; ageSeconds: number }

/**
 * Whether a round's answer can be used: positive, answered in its own round, and dated no more than
 * `maxStalenessSeconds` before `now` nor more than a few minutes of clock skew after it. Each reader of the
 * feed keeps its own staleness limit.
 */
export function checkManaUsdRound(
  [roundId, answer, , updatedAt, answeredInRound]: RoundData,
  now: number,
  maxStalenessSeconds: number
): ManaUsdRoundCheck {
  const ageSeconds = Math.floor(now / 1000) - Number(updatedAt)
  const verdict = ((): ManaUsdRoundVerdict => {
    if (answer <= 0n) return 'not_positive'
    // An answer carried over from an earlier round is not fresh data for this one.
    if (answeredInRound < roundId) return 'incomplete'
    if (updatedAt <= 0n || ageSeconds > maxStalenessSeconds) return 'stale'
    if (ageSeconds < -MAX_CLOCK_SKEW_SECONDS) return 'future'
    return 'fresh'
  })()
  return { verdict, ageSeconds }
}

export type ReadContract = <T>(contract: ContractData, method: string, args?: unknown[]) => Promise<T>

export class ManaRateError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'ManaRateError'
  }
}

/**
 * USD wei per whole MANA (1e18 = $1). Throws on an unreachable, incomplete or stale round so the
 * caller hides the hint instead of showing a bad rate.
 */
export async function fetchManaUsdRate(
  chainId: number,
  read: ReadContract = readContract,
  now = Date.now()
): Promise<bigint> {
  const marketplace = getOffchainMarketplaceContract(chainId)
  const address = await read<string>(marketplace, 'manaUsdAggregator')
  const aggregator: ContractData = { ...marketplace, name: 'ManaUsdAggregator', address, abi: AGGREGATOR_ABI }
  const [decimals, round] = await Promise.all([
    read<number>(aggregator, 'decimals'),
    read<RoundData>(aggregator, 'latestRoundData')
  ])
  const { verdict } = checkManaUsdRound(round, now, MAX_STALENESS_SECONDS)
  if (verdict === 'not_positive') throw new ManaRateError('MANA rate unavailable')
  if (verdict === 'incomplete') throw new ManaRateError('MANA rate incomplete')
  if (verdict !== 'fresh') throw new ManaRateError('MANA rate stale')
  const answer = round[1]
  if (Number(decimals) > 18) throw new ManaRateError(`Unexpected oracle decimals: ${String(decimals)}`)
  return answer * 10n ** BigInt(18 - Number(decimals))
}
