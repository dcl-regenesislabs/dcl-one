// @vitest-environment jsdom
import './test/setup'
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { generatePrivateKey } from 'viem/accounts'
import { createIdentityFromPrivateKey } from '../auth/identity'
import { clearIdentity, setIdentity } from '../auth/session'

const client = { connect: vi.fn(), disconnect: vi.fn(), getFriends: vi.fn() }
vi.mock('@dcl/social-rpc-client', () => ({ createSocialClientV2: vi.fn(() => client) }))

import { createSocialClientV2 } from '@dcl/social-rpc-client'
import { fetchFriends } from './friends'

let address: string

beforeAll(async () => {
  const identity = await createIdentityFromPrivateKey(generatePrivateKey())
  setIdentity(identity)
  address = identity.signer
})

afterAll(() => clearIdentity())

const friend = (address: string, name: string) => ({
  address,
  name,
  hasClaimedName: true,
  profilePictureUrl: `${name}.png`
})

afterEach(() => {
  client.connect.mockReset()
  client.disconnect.mockReset()
  client.getFriends.mockReset()
})

describe('fetchFriends', () => {
  it('connects to the social service, pages through every friend, sorts by name and disconnects', async () => {
    const page1 = Array.from({ length: 200 }, (_, i) =>
      friend(`0x${String(i).padStart(40, '0')}`, `Zed${String(i).padStart(3, '0')}`)
    )
    client.getFriends
      .mockResolvedValueOnce({ friends: page1 })
      .mockResolvedValueOnce({ friends: [friend('0xABC', 'Amy')] })

    const friends = await fetchFriends(address)

    expect(createSocialClientV2).toHaveBeenCalledWith(`${window.location.origin.replace(/^http/, 'ws')}/social-rpc`)
    expect(client.connect).toHaveBeenCalledWith(
      expect.objectContaining({ authChain: expect.arrayContaining([expect.objectContaining({ type: 'SIGNER', payload: address })]) })
    )
    expect(client.getFriends).toHaveBeenNthCalledWith(1, { limit: 200, offset: 0 })
    expect(client.getFriends).toHaveBeenNthCalledWith(2, { limit: 200, offset: 200 })
    expect(friends).toHaveLength(201)
    expect(friends[0]).toEqual({ address: '0xabc', name: 'Amy', hasClaimedName: true, avatarUrl: 'Amy.png' })
    expect(client.disconnect).toHaveBeenCalledTimes(1)
  })

  it('disconnects even when the read fails', async () => {
    client.getFriends.mockRejectedValue(new Error('offline'))
    await expect(fetchFriends(address)).rejects.toThrow('offline')
    expect(client.disconnect).toHaveBeenCalledTimes(1)
  })

  it('refuses to read the friends of an account that is not signed in', async () => {
    await expect(fetchFriends('0x0000000000000000000000000000000000000000')).rejects.toThrow('Not signed in')
    expect(client.connect).not.toHaveBeenCalled()
  })
})
