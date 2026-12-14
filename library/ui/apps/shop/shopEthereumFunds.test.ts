import { describe, expect, it } from 'vitest'
import { formatEth, formatEthFee, formatUsdAbout, shopEthereumChecks, type ShopEthereumFunds } from './shopEthereumFunds'

const MANA = 10n ** 18n
const ETH = 10n ** 18n
const milli = (n: number) => (BigInt(Math.round(n * 1e6)) * ETH) / 1_000_000n

describe('formatEth', () => {
  it('should cut a balance and round a fee up, at four decimals', () => {
    expect(formatEth(milli(0.02109), 'down')).toBe('0.021')
    expect(formatEth(milli(0.00111), 'up')).toBe('0.0012')
    expect(formatEth(milli(0.0012), 'up')).toBe('0.0012')
    expect(formatEth(1n, 'up')).toBe('0.0001')
  })

  it('should never read a small balance as zero', () => {
    expect(formatEth(1n, 'down')).toBe('< 0.0001')
    expect(formatEth(0n, 'down')).toBe('0')
  })

  it('should group whole ETH', () => {
    expect(formatEth(1250n * ETH + ETH / 2n, 'down')).toBe('1,250.5')
    expect(formatEth(3n * ETH, 'down')).toBe('3')
  })

  it('should carry a fee rounded up into the whole', () => {
    expect(formatEth(milli(0.99995), 'up')).toBe('1')
    expect(formatEth(ETH - 1n, 'up')).toBe('1')
    expect(formatEth(ETH - 1n, 'down')).toBe('0.9999')
  })

  it('should show more decimals when asked', () => {
    expect(formatEth(milli(0.00101), 'up', 5)).toBe('0.00101')
    expect(formatEth(milli(0.001059), 'down', 5)).toBe('0.00105')
    expect(formatEth(1n, 'down', 5)).toBe('< 0.00001')
  })
})

describe('formatEthFee', () => {
  describe('when it replaces a most already confirmed', () => {
    it('should take the decimals that tell the two apart, for both', () => {
      // 0.00101 then 0.00104: both read "0.0011" at four decimals.
      const shown = formatEthFee({ likely: milli(0.001), max: milli(0.00104) }, milli(0.021), milli(0.00101))
      expect(shown).toEqual({ likely: '0.001', max: '0.00104', held: '0.021', decimals: 5 })
      expect(formatEth(milli(0.00101), 'up', shown.decimals)).toBe('0.00101')
    })

    it('should keep a covering balance reading as covering, and the about figure at or below the most', () => {
      const shown = formatEthFee({ likely: milli(0.00103), max: milli(0.00104) }, milli(0.001045), milli(0.00101))
      expect(shown.max).toBe('0.00104')
      expect(Number(shown.held)).toBeGreaterThanOrEqual(Number(shown.max))
      expect(Number(shown.likely)).toBeLessThanOrEqual(Number(shown.max))
    })

    it('should keep four decimals when they already tell the two apart', () => {
      expect(formatEthFee({ likely: milli(0.0016), max: milli(0.0051) }, milli(0.021), milli(0.0038)).decimals).toBe(4)
    })
  })

  it('should keep four decimals when they already read right', () => {
    expect(formatEthFee({ likely: milli(0.0012), max: milli(0.0038) }, milli(0.021))).toEqual({
      likely: '0.0012',
      max: '0.0038',
      held: '0.021',
      decimals: 4
    })
  })

  it('should add decimals until a balance that covers the most reads as covering it', () => {
    expect(formatEthFee({ likely: milli(0.0009), max: milli(0.00101) }, milli(0.00105))).toEqual({
      likely: '0.0009',
      max: '0.00101',
      held: '0.00105',
      decimals: 5
    })
    // Covering by one wei: every decimal it takes.
    expect(formatEthFee({ likely: 1n, max: ETH / 3n }, ETH / 3n)).toMatchObject({ max: '0.333333333333333333', held: '0.333333333333333333' })
  })

  it('should not read the about figure above the most', () => {
    expect(formatEthFee({ likely: milli(0.00101), max: milli(0.00101) }, milli(0.00105))).toMatchObject({ likely: '0.00101', max: '0.00101' })
  })

  it('should keep four decimals for a balance below the most, which reads below it there', () => {
    expect(formatEthFee({ likely: milli(0.0009), max: milli(0.00101) }, milli(0.00100))).toMatchObject({ max: '0.0011', held: '0.001', decimals: 4 })
  })
})

describe('formatUsdAbout', () => {
  // $0.30 a MANA and $3,400.12345678 an ETH, at a price feed's eight decimals.
  const mana = { rate: 30_000_000n, decimals: 8 }
  const eth = { rate: 340_012_345_678n, decimals: 8 }

  it('should show an amount in USD, rounded up to the cent', () => {
    expect(formatUsdAbout(120n * MANA, mana)).toBe('≈ $36.00')
    expect(formatUsdAbout((16n * ETH) / 10_000n, eth)).toBe('≈ $5.45')
    expect(formatUsdAbout(4000n * MANA, mana)).toBe('≈ $1,200.00')
  })

  it('should show no USD without a rate or an amount', () => {
    expect(formatUsdAbout(120n * MANA, null)).toBeNull()
    expect(formatUsdAbout(120n * MANA, undefined)).toBeNull()
    expect(formatUsdAbout(0n, mana)).toBeNull()
  })

  it('should show no USD for a rate of zero or below, never "$0.00"', () => {
    expect(formatUsdAbout(ETH, { rate: 0n, decimals: 8 })).toBeNull()
    expect(formatUsdAbout(ETH, { rate: -1n, decimals: 8 })).toBeNull()
  })

  it('should round a single wei up to a cent', () => {
    expect(formatUsdAbout(1n, eth)).toBe('≈ $0.01')
  })
})

describe('shopEthereumChecks', () => {
  const funds = (over: Partial<ShopEthereumFunds> = {}): ShopEthereumFunds => ({
    mana: { needed: 120n * MANA, balance: 150n * MANA },
    eth: { likelyFee: milli(0.0012), maxFee: milli(0.0038), balance: milli(0.021) },
    ...over
  })

  it('should be ready when the account holds the price and the most the fee can be', () => {
    expect(shopEthereumChecks(funds())).toEqual({
      mana: { state: 'ready', detail: '120 needed · you have 150' },
      eth: { state: 'ready', detail: 'About 0.0012 ETH (up to 0.0038) · you have 0.021' },
      ready: true
    })
  })

  it('should be short on ETH below the most the fee can be, even above its likely figure', () => {
    const checks = shopEthereumChecks(funds({ eth: { likelyFee: milli(0.0012), maxFee: milli(0.0038), balance: milli(0.002) } }))
    expect(checks.eth).toEqual({ state: 'short', detail: 'About 0.0012 ETH (up to 0.0038) · you have 0.002' })
    expect(checks.ready).toBe(false)
  })

  it('should be ready with exactly the price and exactly the most the fee can be', () => {
    const checks = shopEthereumChecks(
      funds({ mana: { needed: 120n * MANA, balance: 120n * MANA }, eth: { likelyFee: 1n, maxFee: 5n, balance: 5n } })
    )
    expect(checks.ready).toBe(true)
  })

  it('should be short on MANA one wei below the price', () => {
    const checks = shopEthereumChecks(funds({ mana: { needed: 120n * MANA, balance: 120n * MANA - 1n } }))
    expect(checks.mana).toEqual({ state: 'short', detail: '120 needed · you have 119.99' })
    expect(checks.ready).toBe(false)
  })

  it('should show a failed read as not checked, never as ready', () => {
    const checks = shopEthereumChecks(
      funds({ mana: { needed: 120n * MANA, balance: null }, eth: { likelyFee: 1n, maxFee: 2n, balance: null } })
    )
    expect(checks.mana).toEqual({ state: 'unknown', detail: "We couldn't check your MANA on Ethereum" })
    expect(checks.eth).toEqual({ state: 'unknown', detail: "We couldn't check your ETH balance" })
    expect(checks.ready).toBe(false)
  })

  it("should show a fee it couldn't work out as not checked", () => {
    const checks = shopEthereumChecks(funds({ eth: null }))
    expect(checks.eth).toEqual({ state: 'unknown', detail: "We couldn't work out the network fee" })
    expect(checks.ready).toBe(false)
  })

  it('should read a ready row as ready where the figures would round past each other', () => {
    const checks = shopEthereumChecks(
      funds({
        mana: { needed: milli(1.001), balance: milli(1.005) },
        eth: { likelyFee: milli(0.0009), maxFee: milli(0.00101), balance: milli(0.00105) }
      })
    )
    expect(checks.mana).toEqual({ state: 'ready', detail: '1.001 needed · you have 1.005' })
    expect(checks.eth).toEqual({ state: 'ready', detail: 'About 0.0009 ETH (up to 0.00101) · you have 0.00105' })
    expect(checks.ready).toBe(true)
  })

  it('should keep a short row short at its usual decimals', () => {
    const checks = shopEthereumChecks(funds({ mana: { needed: milli(1.005), balance: milli(1.001) } }))
    expect(checks.mana).toEqual({ state: 'short', detail: '1.01 needed · you have 1' })
  })

  it('should be not ready with one row ready and the other not checked', () => {
    const manaUnknown = shopEthereumChecks(funds({ mana: { needed: 120n * MANA, balance: null } }))
    expect([manaUnknown.mana.state, manaUnknown.eth.state, manaUnknown.ready]).toEqual(['unknown', 'ready', false])
    const feeUnknown = shopEthereumChecks(funds({ eth: null }))
    expect([feeUnknown.mana.state, feeUnknown.eth.state, feeUnknown.ready]).toEqual(['ready', 'unknown', false])
  })

  it('should round a price up and cut a balance', () => {
    const checks = shopEthereumChecks(funds({ mana: { needed: 120n * MANA + 1n, balance: MANA / 1000n } }))
    expect(checks.mana.detail).toBe('120.01 needed · you have < 0.01')
  })
})
