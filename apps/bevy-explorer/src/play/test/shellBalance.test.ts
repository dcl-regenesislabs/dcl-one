// The shell's Credits balance read without the Shop's purchase code (shell/shop/balance): who it reads for, and as whom.
import { describe, expect, it, vi } from 'vitest'
import type { ShopClient } from '@shop/api/shop'
import type { ShopSigner } from '@shop/api/signer'
import type { UsdCents } from '@shop/model/money'
import type { StoredLogin } from '@explorer-core/features/auth/sso'
import { readShellBalance, signedInBuyer } from '../shell/shop/balance'

const BUYER = '0x' + 'Aa'.repeat(20)
const OTHER = '0x' + 'bb'.repeat(20)
const login = (account: string, over: Partial<StoredLogin> = {}, expiration = new Date(Date.now() + 3_600_000).toISOString()): StoredLogin =>
  ({
    address: account,
    identity: {
      ephemeralIdentity: { address: '0x' + '1'.repeat(40), publicKey: '0x04', privateKey: '0x' + 'ab'.repeat(32) },
      expiration,
      authChain: [
        { type: 'SIGNER', payload: account, signature: '' },
        { type: 'ECDSA_EPHEMERAL', payload: 'Decentraland Login', signature: '0x' }
      ]
    },
    ...over
  }) as StoredLogin
const keyless = (): StoredLogin => {
  const l = login(BUYER)
  return { ...l, identity: { ...l.identity, ephemeralIdentity: { ...l.identity.ephemeralIdentity, privateKey: '' } } } as StoredLogin
}

function reads(credits = 123) {
  const signers: Array<() => ShopSigner | null> = []
  const client = {} as ShopClient
  const balance = vi.fn(async () => ({ balanceCents: (credits * 10) as UsdCents, credits, cardPurchases: 'open' as const }))
  return { signers, balance, client, svc: { client: (signer: () => ShopSigner | null) => (signers.push(signer), client), balance } }
}

describe('the shell’s Credits balance', () => {
  it('is the account’s whole Credits, asked for its lowercased address', async () => {
    const r = reads()
    expect(await readShellBalance(() => login(BUYER), r.svc)).toEqual({ v: 1, credits: 123 })
    expect(r.balance).toHaveBeenCalledWith(BUYER.toLowerCase(), r.client)
  })

  it.each([
    ['nobody', null],
    ['a guest', login(BUYER, { guest: true })],
    ['an expired login', login(BUYER, {}, new Date(Date.now() - 1000).toISOString())],
    ['a login without its key', keyless()]
  ])('is none for %s, and asks the node nothing', async (_who, stored) => {
    const r = reads()
    expect(signedInBuyer(stored)).toBeNull()
    expect(await readShellBalance(() => stored, r.svc)).toBeNull()
    expect(r.balance).not.toHaveBeenCalled()
  })

  it('signs as the login only while it is still that account’s', async () => {
    const r = reads()
    let current: StoredLogin | null = login(BUYER)
    await readShellBalance(() => current, r.svc)
    expect(r.signers[0]!()).not.toBeNull()
    current = login(OTHER)
    expect(r.signers[0]!()).toBeNull()
    current = null
    expect(r.signers[0]!()).toBeNull()
  })
})
