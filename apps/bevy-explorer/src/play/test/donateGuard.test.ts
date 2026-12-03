// What may cross into the shell's Donate (lib/donateProtocol) and what a tip may ask of the wallet
// (shell/donate/guard). The typed data is built by the Shop's own meta-transaction sender, so the guard is
// tested against exactly what Donate will send.
import { reviewAttempt } from '@shop/model/review'
import { describe, expect, it, vi } from 'vitest'
import { encodeFunctionData, parseAbi, parseUnits } from 'viem'
import { MANA_TOKEN } from '@shop/market/lib/contracts'
import { metaTransactionTypedData } from '../../../../sites/src/features/shop/market/lib/metaTx'
import { signTypedData } from '../../../../sites/src/features/shop/market/lib/tx'
import type { Eip1193Provider } from '@web-core/auth/eip1193'
import { DONATE_PROTOCOL, isDonateEvent, parseDonateCapabilities, parseDonateRequest } from '../lib/donateProtocol'
import { guardedDonationProvider, type DonationIntent } from '../shell/donate/guard'

const FROM = '0x' + 'aa'.repeat(20)
const CREATOR = '0x' + 'bb'.repeat(20)
const OTHER = '0x' + 'cc'.repeat(20)
const CHAIN = 137
const TOKEN = MANA_TOKEN[CHAIN]!
const WEI = parseUnits('166', 18)
const TRANSFER = parseAbi(['function transfer(address to, uint256 amount) returns (bool)'])
const transfer = (to: string, wei: bigint): `0x${string}` => encodeFunctionData({ abi: TRANSFER, functionName: 'transfer', args: [to as `0x${string}`, wei] })

describe('the donate.open request', () => {
  it('admits a parcel or a World, with or without the parcel of its scene, and a display hint', () => {
    expect(parseDonateRequest({ v: 1, place: { parcel: { x: -10, y: 20 } } })).toEqual({ v: 1, place: { parcel: { x: -10, y: 20 } } })
    expect(parseDonateRequest({ v: 1, place: { world: 'A.dcl.eth', parcel: { x: 2, y: -3 } } })).toEqual({ v: 1, place: { world: 'a.dcl.eth', parcel: { x: 2, y: -3 } } })
    expect(parseDonateRequest({ v: 1, place: { world: 'Lorux0r.dcl.eth' }, input: 'keyboard' })).toEqual({ v: 1, place: { world: 'lorux0r.dcl.eth' }, input: 'keyboard' })
  })

  it.each([
    ['a recipient', { v: 1, place: { parcel: { x: 0, y: 0 } }, to: CREATOR }],
    ['an amount', { v: 1, place: { parcel: { x: 0, y: 0 } }, amount: 166 }],
    ['another version', { v: 2, place: { parcel: { x: 0, y: 0 } } }],
    ['a World with another field', { v: 1, place: { world: 'a.dcl.eth', creator: CREATOR } }],
    ['a World with a parcel off the map', { v: 1, place: { world: 'a.dcl.eth', parcel: { x: 0, y: 1001 } } }],
    ['a parcel off the map', { v: 1, place: { parcel: { x: 1001, y: 0 } } }],
    ['part of a parcel', { v: 1, place: { parcel: { x: 0.5, y: 0 } } }],
    ['a field in a parcel', { v: 1, place: { parcel: { x: 0, y: 0, z: 1 } } }],
    ['a World that is not a name', { v: 1, place: { world: 'https://evil.example' } }],
    ['another input', { v: 1, place: { parcel: { x: 0, y: 0 } }, input: 'touch' }]
  ])('refuses %s', (_, request) => {
    expect(() => parseDonateRequest(request)).toThrow()
  })

  it('reads anything but a valid capabilities answer as unavailable', () => {
    expect(parseDonateCapabilities({ v: DONATE_PROTOCOL, available: true }).available).toBe(true)
    expect(parseDonateCapabilities(undefined).available).toBe(false)
    expect(parseDonateCapabilities({ v: 2, available: true }).available).toBe(false)
    expect(isDonateEvent({ type: 'bevy-shell:donate', v: 1, state: 'sent' })).toBe(true)
    expect(isDonateEvent({ type: 'bevy-shell:donate', v: 1, state: 'other' })).toBe(false)
  })
})

function fakeWallet(account = FROM, chainId = CHAIN) {
  const calls: { method: string; params?: unknown }[] = []
  const provider: Eip1193Provider = {
    request: vi.fn(async ({ method, params }: { method: string; params?: unknown }) => {
      calls.push({ method, params })
      if (method === 'eth_accounts' || method === 'eth_requestAccounts') return [account]
      if (method === 'eth_chainId') return `0x${chainId.toString(16)}`
      if (method === 'eth_signTypedData_v4') return '0x' + '11'.repeat(65)
      if (method === 'eth_sendTransaction') return '0x' + '22'.repeat(32)
      return null
    }) as Eip1193Provider['request']
  }
  return { provider, calls, reached: (method: string) => calls.some((c) => c.method === method) }
}

const intent = (over: Partial<DonationIntent> = {}): DonationIntent => ({
  from: FROM,
  chainId: CHAIN,
  token: { address: TOKEN.address.toLowerCase(), name: TOKEN.name, version: TOKEN.version },
  to: CREATOR,
  wei: WEI,
  current: () => true,
  ...over
})

const typedFor = (functionData: `0x${string}`, contract = TOKEN, from = FROM) => metaTransactionTypedData(contract, 'collection', from, 7n, functionData)

describe('the tip wallet', () => {
  it('signs the token meta-transaction of exactly the confirmed transfer', async () => {
    const w = fakeWallet()
    await expect(signTypedData(guardedDonationProvider(w.provider, intent()), FROM, typedFor(transfer(CREATOR, WEI)), reviewAttempt())).resolves.toMatch(/^0x/)
    expect(w.reached('eth_signTypedData_v4')).toBe(true)
  })

  it.each([
    ['another recipient', () => typedFor(transfer(OTHER, WEI))],
    ['another amount', () => typedFor(transfer(CREATOR, WEI + 1n))],
    ['another call', () => typedFor(encodeFunctionData({ abi: parseAbi(['function approve(address,uint256)']), functionName: 'approve', args: [CREATOR as `0x${string}`, WEI] }))],
    ['trailing bytes', () => typedFor(`${transfer(CREATOR, WEI)}00` as `0x${string}`)],
    ['another token', () => typedFor(transfer(CREATOR, WEI), { ...TOKEN, address: OTHER as typeof TOKEN.address })],
    ['another chain', () => typedFor(transfer(CREATOR, WEI), { ...TOKEN, chainId: 80002 as typeof TOKEN.chainId })],
    ['another signer', () => typedFor(transfer(CREATOR, WEI), TOKEN, OTHER)]
  ])('refuses to sign %s', async (_, build) => {
    const w = fakeWallet()
    await expect(signTypedData(guardedDonationProvider(w.provider, intent()), FROM, build(), reviewAttempt())).rejects.toThrow()
    expect(w.reached('eth_signTypedData_v4')).toBe(false)
  })

  it('refuses to sign a tip to the tipper’s own account', async () => {
    const w = fakeWallet()
    await expect(signTypedData(guardedDonationProvider(w.provider, intent({ to: FROM })), FROM, typedFor(transfer(FROM, WEI)), reviewAttempt())).rejects.toThrow(/own account/)
    expect(w.reached('eth_signTypedData_v4')).toBe(false)
  })

  it('signs only the pinned nonce when a retry must replace a failed tip', async () => {
    const pinned = guardedDonationProvider(fakeWallet().provider, intent({ nonce: 7n }))
    await expect(signTypedData(pinned, FROM, typedFor(transfer(CREATOR, WEI)), reviewAttempt())).resolves.toMatch(/^0x/)
    const w = fakeWallet()
    await expect(signTypedData(guardedDonationProvider(w.provider, intent({ nonce: 6n })), FROM, typedFor(transfer(CREATOR, WEI)), reviewAttempt())).rejects.toThrow()
    expect(w.reached('eth_signTypedData_v4')).toBe(false)
  })

  it('never lets the wallet send a transaction itself: the tip is the relayed one only', async () => {
    const tx = { from: FROM, to: TOKEN.address, data: transfer(CREATOR, WEI) }
    const w = fakeWallet()
    await expect(guardedDonationProvider(w.provider, intent()).request({ method: 'eth_sendTransaction', params: [tx] })).rejects.toThrow()
    expect(w.reached('eth_sendTransaction')).toBe(false)
  })

  it('refuses once the sign-in or the wallet account changed', async () => {
    const moved = fakeWallet(OTHER)
    await expect(signTypedData(guardedDonationProvider(moved.provider, intent()), FROM, typedFor(transfer(CREATOR, WEI)), reviewAttempt())).rejects.toThrow()
    expect(moved.reached('eth_signTypedData_v4')).toBe(false)
    const stale = fakeWallet()
    await expect(signTypedData(guardedDonationProvider(stale.provider, intent({ current: () => false })), FROM, typedFor(transfer(CREATOR, WEI)), reviewAttempt())).rejects.toThrow(/sign-in changed/)
    expect(stale.reached('eth_signTypedData_v4')).toBe(false)
  })

  it('drops a signature that comes back once the sign-in changed, before anything relays it', async () => {
    let current = true
    const w = fakeWallet()
    const wallet: Eip1193Provider = {
      request: async (a) => {
        const r = await w.provider.request(a)
        if (a.method === 'eth_signTypedData_v4') current = false
        return r
      }
    }
    await expect(signTypedData(guardedDonationProvider(wallet, intent({ current: () => current })), FROM, typedFor(transfer(CREATOR, WEI)), reviewAttempt())).rejects.toThrow(/sign-in changed/)
  })

  it('refuses anything else', async () => {
    const w = fakeWallet()
    const p = guardedDonationProvider(w.provider, intent())
    await expect(p.request({ method: 'personal_sign', params: ['0x00', FROM] })).rejects.toThrow()
    await expect(p.request({ method: 'wallet_switchEthereumChain', params: [{ chainId: '0x89' }] })).rejects.toThrow()
    expect(w.calls.filter((c) => c.method !== 'eth_accounts')).toHaveLength(0)
  })
})
