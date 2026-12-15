import { describe, it, expect, vi, beforeEach } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { PageToScene, SceneToPage } from '@explorer-core/engine/protocol'

// The friends domain polls BevyApi.social and pushes a `friends` snapshot. These tests cover the
// blocked-by list: who has blocked the local user, read from the engine's blocking status.
const social = vi.hoisted(() => ({
  getSocialInitialized: vi.fn(async () => true),
  getOnlineFriends: vi.fn(async () => []),
  getReceivedFriendRequests: vi.fn(async () => []),
  getSentFriendRequests: vi.fn(async () => []),
  getBlockedUsers: vi.fn(async () => [] as unknown[]),
  getBlockingStatus: vi.fn(async () => ({ blockedUsers: [] as string[], blockedByUsers: [] as string[] })),
  getFriendshipEventStream: vi.fn(),
  getFriendConnectivityStream: vi.fn(),
  getBlockUpdateStream: vi.fn()
}))
const relays = vi.hoisted(() => new Map<string, () => void>())
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: { social } }))
vi.mock('../../bridge-scene/src/system-helpers', () => ({
  relay: (name: string, _open: unknown, onItem: () => void) => relays.set(name, onItem)
}))
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer: () => ({ isGuest: false }) }))
const http = vi.hoisted(() => ({
  serviceBase: vi.fn(async (_name: string) => 'https://social.example'),
  signed: vi.fn(async (_url: string): Promise<unknown> => undefined)
}))
vi.mock('../../bridge-scene/src/http', () => http)

const { registerFriends } = await import('../../bridge-scene/src/domains/friends')

const flush = async (): Promise<void> => {
  for (let i = 0; i < 20; i++) await Promise.resolve()
}

function start(): { sent: SceneToPage[]; poll: () => Promise<void>; ask: (msg: PageToScene) => Promise<void> } {
  const sent: SceneToPage[] = []
  const pushed: Array<(dt: number) => void> = []
  const handlers = new Map<string, (msg: PageToScene) => unknown>()
  const ctx: Ctx = {
    send: (m) => sent.push(m),
    on: (kind, handler) => void handlers.set(kind, handler as (msg: PageToScene) => unknown),
    push: (s) => pushed.push(s)
  }
  registerFriends(ctx)
  return {
    sent,
    ask: async (msg) => {
      await handlers.get(msg.kind)?.(msg)
      await flush()
    },
    poll: async () => {
      pushed.forEach((s) => s(1))
      await flush()
    }
  }
}

const lastFriends = (sent: SceneToPage[]): Extract<SceneToPage, { kind: 'friends' }> | undefined =>
  sent.filter((m): m is Extract<SceneToPage, { kind: 'friends' }> => m.kind === 'friends').at(-1)

beforeEach(() => {
  vi.clearAllMocks()
  relays.clear()
})

describe('bridge friends: blocked-by', () => {
  it('sends who blocked the local user, lowercased', async () => {
    social.getBlockingStatus.mockResolvedValueOnce({ blockedUsers: [], blockedByUsers: ['0xABC'] })
    const { sent, poll } = start()
    await poll()
    expect(lastFriends(sent)?.blockedBy).toEqual(['0xabc'])
  })

  it('refreshes it when the block update stream fires', async () => {
    const { sent, poll } = start()
    await poll()
    expect(lastFriends(sent)?.blockedBy).toEqual([])
    social.getBlockingStatus.mockResolvedValueOnce({ blockedUsers: [], blockedByUsers: ['0xdef'] })
    relays.get('blockUpdates')?.()
    await poll()
    expect(lastFriends(sent)?.blockedBy).toEqual(['0xdef'])
  })

  it('keeps the blocked list when the blocking status fails', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    social.getBlockedUsers.mockResolvedValueOnce([{ address: '0x1', name: 'Bob', profilePictureUrl: '', hasClaimedName: false }])
    social.getBlockingStatus.mockRejectedValueOnce(new Error('social down'))
    const { sent, poll } = start()
    await poll()
    expect(lastFriends(sent)?.blocked).toEqual(['0x1'])
    expect(lastFriends(sent)?.blockedBy).toEqual([])
    // The next poll retries the blocking status alone; the blocked list isn't fetched again.
    social.getBlockingStatus.mockResolvedValueOnce({ blockedUsers: [], blockedByUsers: ['0x2'] })
    await poll()
    expect(lastFriends(sent)?.blockedBy).toEqual(['0x2'])
    expect(social.getBlockedUsers).toHaveBeenCalledTimes(1)
  })
})

describe('bridge friends: friend count', () => {
  const ADDRESS = '0xAbC0000000000000000000000000000000000001'
  const counts = (sent: SceneToPage[]): SceneToPage[] => sent.filter((m) => m.kind === 'friendCount')

  it("asks the social service's friend-count route for the player and sends the total", async () => {
    http.signed.mockResolvedValueOnce({ total: 34 })
    const { sent, ask } = start()
    await ask({ kind: 'getFriendCount', address: ADDRESS })
    expect(http.serviceBase).toHaveBeenCalledWith('socialApi')
    expect(http.signed).toHaveBeenCalledWith(`https://social.example/v1/users/${ADDRESS}/friend-count`)
    expect(counts(sent)).toEqual([{ kind: 'friendCount', address: ADDRESS, total: 34 }])
  })

  it('sends a count of zero', async () => {
    http.signed.mockResolvedValueOnce({ total: 0 })
    const { sent, ask } = start()
    await ask({ kind: 'getFriendCount', address: ADDRESS })
    expect(counts(sent)).toEqual([{ kind: 'friendCount', address: ADDRESS, total: 0 }])
  })

  it('escapes the address in the path', async () => {
    http.signed.mockResolvedValueOnce({ total: 1 })
    const { ask } = start()
    await ask({ kind: 'getFriendCount', address: '0x1/../../v2/friends?x=' })
    expect(http.signed).toHaveBeenCalledWith('https://social.example/v1/users/0x1%2F..%2F..%2Fv2%2Ffriends%3Fx%3D/friend-count')
  })

  it.each([
    ['a service without the route', async () => Promise.reject(new Error('HTTP 404: Not found'))],
    ['an empty answer', async () => undefined],
    ['an answer without a total', async () => ({})],
    ['a total that is not a number', async () => ({ total: '34' })],
    ['a negative total', async () => ({ total: -1 })],
    ['a total that is not whole', async () => ({ total: 1.5 })]
  ])('sends nothing for %s', async (_name, answer) => {
    http.signed.mockImplementationOnce(answer)
    const { sent, ask } = start()
    await ask({ kind: 'getFriendCount', address: ADDRESS })
    expect(counts(sent)).toEqual([])
  })

  it('sends nothing when the engine reports no social service', async () => {
    http.serviceBase.mockRejectedValueOnce(new Error("the engine reports no 'socialApi' service"))
    const { sent, ask } = start()
    await ask({ kind: 'getFriendCount', address: ADDRESS })
    expect(http.signed).not.toHaveBeenCalled()
    expect(counts(sent)).toEqual([])
  })
})
