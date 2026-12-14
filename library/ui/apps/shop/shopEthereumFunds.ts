// What an account needs to pay on Ethereum from its own address, as the checks dialog shows it: MANA on Ethereum for
// the price, and ETH for the network fee of every transaction the purchase sends. Each is ready, short, or not checked
// (a failed read is never shown as ready). Amounts are wei. A shown balance is cut, so it never reads above what the
// account holds; a shown price or fee is rounded up, so it never reads below what it can cost.
import { formatMana, formatManaPrice, formatUsd, manaUsdCentsCeil, type ManaUsdRate, type ManaWei } from '../../../shop/model/money'

export type ShopEthereumFunds = {
  /** The MANA the purchase takes, and the account's MANA on Ethereum: null when it couldn't be read. */
  mana: { needed: bigint; balance: bigint | null }
  /**
   * The network fee of every step together, about (`likelyFee`) and at most (`maxFee`), and the account's ETH: null
   * when it couldn't be read. Null as a whole when the fee couldn't be worked out.
   */
  eth: { likelyFee: bigint; maxFee: bigint; balance: bigint | null } | null
}

export type ShopEthereumCheckState = 'ready' | 'short' | 'unknown'

export type ShopEthereumCheck = { state: ShopEthereumCheckState; detail: string }

export type ShopEthereumCheckRows = { mana: ShopEthereumCheck; eth: ShopEthereumCheck; ready: boolean }

const WEI_PER_ETH = 10n ** 18n
const WEI_PER_CENT_MANA = 10n ** 16n
/** ETH is shown at four decimals (0.0001 ETH), MANA at two. */
const ETH_DECIMALS = 4
const MANA_DECIMALS = 2

/** The wei in one unit of the last of `decimals` decimals (0 to 18). */
function unitAt(decimals: number): bigint {
  return 10n ** BigInt(18 - decimals)
}

function floorAt(wei: bigint, decimals: number): bigint {
  return (wei / unitAt(decimals)) * unitAt(decimals)
}

function ceilAt(wei: bigint, decimals: number): bigint {
  const unit = unitAt(decimals)
  return ((wei + unit - 1n) / unit) * unit
}

/**
 * The fewest decimals, from `from` up to 18, at which `held` cut down still reads at least `need` rounded up. Called
 * only when `held >= need`, so there always is one: at 18 both are exact.
 */
function coveringDecimals(need: bigint, held: bigint, from: number): number {
  for (let decimals = from; decimals < 18; decimals++) if (floorAt(held, decimals) >= ceilAt(need, decimals)) return decimals
  return 18
}

/**
 * ETH at four decimals (or `decimals`, up to 18), grouped, trailing zeros dropped ("0.0012", "1,250.5"). `down` for a
 * balance, `up` for a fee to come. A balance under the last decimal is not zero, so it reads "< 0.0001". A fee already
 * paid is exact: `down` at 18.
 */
export function formatEth(wei: bigint, round: 'down' | 'up', decimals = ETH_DECIMALS): string {
  if (wei <= 0n) return '0'
  const shown = round === 'up' ? ceilAt(wei, decimals) : floorAt(wei, decimals)
  if (shown === 0n) return `< ${formatEth(unitAt(decimals), 'down', decimals)}`
  const whole = (shown / WEI_PER_ETH).toLocaleString('en-US')
  const fraction = (shown % WEI_PER_ETH).toString().padStart(18, '0').slice(0, decimals).replace(/0+$/, '')
  return fraction ? `${whole}.${fraction}` : whole
}

/**
 * A network fee, about and at most, beside the ETH held, as a row shows them: at four decimals, or at the few more it
 * takes for a balance that covers the most to read as covering it ("up to 0.00101 · you have 0.00105", not "up to
 * 0.0011 · you have 0.001"). Given `before`, a most already confirmed that this one replaces, it takes the few more it
 * takes for the two to read apart ("up to 0.00101" struck, then "up to 0.00104", not 0.0011 twice). More decimals keep
 * both readings: a cut balance only grows and a rounded-up most only shrinks. The about figure keeps four decimals
 * unless it would then read above the most. A balance below the most already reads below it at four: a cut figure
 * under a rounded-up one. `decimals` is the most's, the balance's and `before`'s.
 */
export function formatEthFee(
  fee: { likely: bigint; max: bigint },
  held: bigint,
  before?: bigint
): { likely: string; max: string; held: string; decimals: number } {
  let decimals = held >= fee.max ? coveringDecimals(fee.max, held, ETH_DECIMALS) : ETH_DECIMALS
  if (before !== undefined && before !== fee.max)
    while (decimals < 18 && ceilAt(before, decimals) === ceilAt(fee.max, decimals)) decimals++
  const likelyDecimals = ceilAt(fee.likely, ETH_DECIMALS) > ceilAt(fee.max, decimals) ? decimals : ETH_DECIMALS
  return {
    likely: formatEth(fee.likely, 'up', likelyDecimals),
    max: formatEth(fee.max, 'up', decimals),
    held: formatEth(held, 'down', decimals),
    decimals
  }
}

/**
 * USD per whole MANA or ETH (both have 18 decimals), scaled by 10^decimals: a price feed's answer, as the marketplace
 * contracts' MANA/USD and ETH/USD aggregators give it.
 */
export type ShopUsdRate = ManaUsdRate

/** The rates a purchase on Ethereum shows its amounts in USD with. Without one, its amounts show no USD. */
export type ShopEthereumUsd = { mana?: ShopUsdRate | null; eth?: ShopUsdRate | null }

/**
 * An amount in USD beside its MANA or ETH figure ("≈ $36.00"), rounded up to the cent like a price. Null without a
 * rate, for nothing, or when it can't be priced: no USD figure is shown that wasn't worked out from a rate.
 */
export function formatUsdAbout(wei: bigint, rate: ShopUsdRate | null | undefined): string | null {
  if (!rate || rate.rate <= 0n || wei <= 0n) return null
  const cents = manaUsdCentsCeil(wei as ManaWei, rate)
  return cents === null ? null : `≈ ${formatUsd(cents)}`
}

/** A MANA balance cut to two decimals; under a hundredth it reads "< 0.01". */
function manaBalance(wei: bigint): string {
  if (wei > 0n && wei < WEI_PER_CENT_MANA) return '< 0.01'
  return formatMana(wei as ManaWei, { group: true, decimals: 2 })
}

function manaCheck({ needed, balance }: ShopEthereumFunds['mana']): ShopEthereumCheck {
  if (balance === null) return { state: 'unknown', detail: "We couldn't check your MANA on Ethereum" }
  // Ready reads ready: past two decimals, as many as it takes ("1.001 needed · you have 1.005", not "1.01 · 1").
  const decimals = balance >= needed ? coveringDecimals(needed, balance, MANA_DECIMALS) : MANA_DECIMALS
  const need = decimals === MANA_DECIMALS ? formatManaPrice(needed as ManaWei) : formatMana(ceilAt(needed, decimals) as ManaWei, { group: true })
  const held = decimals === MANA_DECIMALS ? manaBalance(balance) : formatMana(balance as ManaWei, { group: true, decimals })
  return { state: balance >= needed ? 'ready' : 'short', detail: `${need} needed · you have ${held}` }
}

function ethCheck(eth: ShopEthereumFunds['eth']): ShopEthereumCheck {
  if (eth === null) return { state: 'unknown', detail: "We couldn't work out the network fee" }
  if (eth.balance === null) return { state: 'unknown', detail: "We couldn't check your ETH balance" }
  const shown = formatEthFee({ likely: eth.likelyFee, max: eth.maxFee }, eth.balance)
  return {
    // A node takes a transaction only when the balance covers its most, so that is the figure checked.
    state: eth.balance >= eth.maxFee ? 'ready' : 'short',
    detail: `About ${shown.likely} ETH (up to ${shown.max}) · you have ${shown.held}`
  }
}

/** The two rows of the checks dialog, and whether the purchase can go on. */
export function shopEthereumChecks(funds: ShopEthereumFunds): ShopEthereumCheckRows {
  const mana = manaCheck(funds.mana)
  const eth = ethCheck(funds.eth)
  return { mana, eth, ready: mana.state === 'ready' && eth.state === 'ready' }
}
