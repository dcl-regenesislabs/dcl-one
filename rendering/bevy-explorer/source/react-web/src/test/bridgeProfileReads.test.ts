import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import { expectConsoleOutput } from '@explorer-core/test/console'
import type { GetUserProfileRequest, SceneToPage } from '@explorer-core/engine/protocol'

const api = vi.hoisted(() => ({
  getPlayer: vi.fn(),
  resolveEquippedSet: vi.fn().mockResolvedValue([]),
  resolveEquippedEmotes: vi.fn().mockResolvedValue([]),
  getUserProfile: vi.fn<(address: string) => Promise<unknown>>(),
  getCompactProfiles: vi.fn<(addresses: string[]) => Promise<unknown[]>>(),
  getOfficialWallets: undefined as (() => Promise<string[]>) | undefined,
  getJson: vi.fn<(url: string) => Promise<unknown>>()
}))

vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: api }))
vi.mock('../../bridge-scene/src/http', () => ({ serviceBase: async () => 'https://badges.test', getJson: api.getJson }))
vi.mock('../../bridge-scene/src/domains/wearables', () => ({ resolveWearables: async () => [], resolveEquippedSet: api.resolveEquippedSet }))
vi.mock('../../bridge-scene/src/domains/emotes', () => ({ resolveEquippedEmotes: api.resolveEquippedEmotes }))
vi.mock('../../bridge-scene/src/domains/avatarDraft', () => ({}))
vi.mock('../../bridge-scene/src/system-helpers', () => ({ relay: () => {} }))
vi.mock('../../bridge-scene/src/identity', () => ({ identity: { onChange: () => {} } }))
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer: api.getPlayer }))

vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ({ engine: {} }))
const { startBridge } = await import('../../bridge-scene/src/bridge')
const { registerProfile, fetchIdentities } = await import('../../bridge-scene/src/domains/profile')

async function read(request: GetUserProfileRequest): Promise<SceneToPage[]> {
  const sent: SceneToPage[] = []
  const handlers = new Map<string, (msg: GetUserProfileRequest) => Promise<void>>()
  registerProfile({
    on: (kind: string, handler: (msg: GetUserProfileRequest) => Promise<void>) => handlers.set(kind, handler),
    send: (message: SceneToPage) => sent.push(message),
    push: () => {}
  } as unknown as Ctx)
  await handlers.get(request.kind)?.(request)
  return sent
}

beforeEach(() => {
  api.getUserProfile.mockReset().mockResolvedValue({ name: 'Tester', version: 3 })
  api.getJson.mockReset()
  api.getPlayer.mockReset().mockReturnValue(null)
  api.getOfficialWallets = undefined
})

describe('bridge list identities', () => {
  it("keeps the colour chosen for a claimed name, so a list row shows the name as its owner set it", async () => {
    api.getCompactProfiles.mockResolvedValue([
      { pointer: '0xaaa', name: 'Chosen', hasClaimedName: true, nameColor: { r: 0.25, g: 0.92, b: 1 }, thumbnailUrl: 'https://cdn.test/face.png' },
      { pointer: '0xbbb', name: 'Plain', hasClaimedName: true, nameColor: null, thumbnailUrl: '' }
    ])
    const identity = await fetchIdentities(['0xAAA', '0xbbb', '0xccc'])
    expect(identity('0xAAA')).toEqual({ name: 'Chosen', picture: 'https://cdn.test/face.png', hasClaimedName: true, nameColor: { r: 0.25, g: 0.92, b: 1 } })
    expect(identity('0xbbb')).toEqual({ name: 'Plain', picture: undefined, hasClaimedName: true })
    // an address with no profile: its own text, and no colour
    expect(identity('0xccc')).toEqual({ name: '0xccc', picture: undefined, hasClaimedName: false })
  })
})

describe('bridge profile reads', () => {
  it('uses committed own equipment even while the live player previews an undeployed look', async () => {
    api.getPlayer.mockReturnValue({ userId: '0xABC', wearables: ['optimistic-hat'], emotes: ['optimistic-emote'] })
    api.getUserProfile.mockResolvedValue({ name: 'Tester', avatar: {
      wearables: ['committed-shirt'], emotes: [{ urn: 'committed-emote', slot: 5 }]
    } })
    await read({ kind: 'getUserProfile', address: '0xabc', requestId: 19, extras: true })
    expect(api.resolveEquippedSet).toHaveBeenLastCalledWith(['committed-shirt'], { shopUrls: true, dropFailed: true })
    expect(api.resolveEquippedEmotes).toHaveBeenLastCalledWith([{ urn: 'committed-emote', slot: 5 }])
  })

  it('echoes the request ID on the passport and the badge tiers that follow it', async () => {
    api.getJson
      .mockResolvedValueOnce({ data: { achieved: [{ id: 'badge', name: 'Badge', isTier: true }] } })
      .mockResolvedValueOnce({ data: { tiers: [{ tierId: 'tier', tierName: 'Tier' }] } })
    const replied = await read({ kind: 'getUserProfile', address: '0xabc', requestId: 17, extras: true })
    expect(replied).toMatchObject([
      { kind: 'userProfile', address: '0xabc', requestId: 17, profile: { badges: [{ id: 'badge' }] } },
      { kind: 'userProfile', address: '0xabc', requestId: 17, profile: { badges: [{ id: 'badge', tiers: [{ id: 'tier' }] }] } }
    ])
  })

  it("lists the badges with their category in the service's order, the earned ones before the locked", async () => {
    api.getJson.mockResolvedValueOnce({
      data: {
        achieved: [
          { id: 'old', name: 'Old', category: 'Collector', completedAt: '1000' },
          { id: 'new', name: 'New', category: 'Explorer', completedAt: '9000' }
        ],
        notAchieved: [
          { id: 'locked', name: 'Locked', category: ' Builder ' },
          { id: 'bare', name: 'Bare' },
          { id: 'empty', name: 'Empty', category: '' },
          { id: 'blank', name: 'Blank', category: '  ' }
        ]
      }
    })
    const [reply] = await read({ kind: 'getUserProfile', address: '0xabc', requestId: 23, extras: true })
    expect(reply).toMatchObject({
      profile: {
        badges: [
          { id: 'old', category: 'Collector', unlockedAt: 1000 },
          { id: 'new', category: 'Explorer', unlockedAt: 9000 },
          { id: 'locked', category: 'Builder', locked: true },
          { id: 'bare', locked: true },
          { id: 'empty', locked: true },
          { id: 'blank', locked: true }
        ]
      }
    })
    const sent = (reply as { profile: { badges: Array<{ category?: string }> } }).profile.badges
    // no category, an empty one and a blank one are all none
    expect(sent.slice(3).map((b) => b.category)).toEqual([undefined, undefined, undefined])
  })

  it("passes the badge's 3D textures, for an untiered badge only when all three are there", async () => {
    const three = (name: string) => ({ basecolor: `https://cdn/${name}/basecolor.png`, normal: `https://cdn/${name}/normal.png`, hrm: `https://cdn/${name}/hrm.png` })
    api.getJson
      .mockResolvedValueOnce({ data: { achieved: [
        { id: 'whole', name: 'Whole', assets: { '3d': three('whole') } },
        { id: 'partial', name: 'Partial', assets: { '3d': { normal: 'https://cdn/partial/normal.png' } } },
        { id: 'tiered', name: 'Tiered', isTier: true, assets: { '3d': three('tiered') } }
      ] } })
      .mockResolvedValueOnce({ data: { tiers: [{ tierId: 'gold', tierName: 'Gold', assets: { '3d': three('gold') } }] } })
    const [first, second] = await read({ kind: 'getUserProfile', address: '0xabc', requestId: 3, extras: true })
    const badges = (first as { profile: { badges: Array<{ textures3d?: unknown }> } }).profile.badges
    expect(badges.map((b) => b.textures3d)).toEqual([
      { baseColor: 'https://cdn/whole/basecolor.png', normal: 'https://cdn/whole/normal.png', hrm: 'https://cdn/whole/hrm.png' },
      undefined,
      undefined
    ])
    expect(second).toMatchObject({ profile: { badges: [{}, {}, { tiers: [{ textures3d: { baseColor: 'https://cdn/gold/basecolor.png' } }] }] } })
  })

  it("marks a tiered badge's tiers as on their way until they come, or fail to", async () => {
    const pending = (message: SceneToPage | undefined) =>
      (message as { profile: { badges: Array<{ tiersPending?: boolean }> } }).profile.badges.map((b) => b.tiersPending)
    const list = { data: { achieved: [{ id: 'plain', name: 'Plain' }, { id: 'pending', name: 'Pending', isTier: true }] } }
    api.getJson.mockResolvedValueOnce(list).mockResolvedValueOnce({ data: { tiers: [{ tierId: 'gold', tierName: 'Gold' }] } })
    const [first, second] = await read({ kind: 'getUserProfile', address: '0xabc', requestId: 4, extras: true })
    expect(pending(first)).toEqual([undefined, true])
    expect(pending(second)).toEqual([undefined, undefined])
    api.getJson.mockResolvedValueOnce({ data: { achieved: [{ id: 'failing', name: 'Failing', isTier: true }] } }).mockRejectedValueOnce(new Error('down'))
    const [, failed] = await read({ kind: 'getUserProfile', address: '0xabc', requestId: 5, extras: true })
    expect(pending(failed)).toEqual([undefined])
  })

  it("marks an official wallet on the passport's profile, and none on an engine without the read", async () => {
    const passport = async (): Promise<unknown> =>
      (await read({ kind: 'getUserProfile', address: '0xABC', requestId: 5, extras: true }))[0]
    expect(await passport()).toMatchObject({ profile: { official: false } })
    api.getOfficialWallets = vi.fn(async () => ['0xabc'])
    expect(await passport()).toMatchObject({ profile: { official: true } })
    api.getOfficialWallets = vi.fn(async () => ['0xdef'])
    expect(await passport()).toMatchObject({ profile: { official: false } })
  })

  it('echoes the request ID even if a profile is unavailable', async () => {
    api.getUserProfile.mockRejectedValueOnce(new Error('missing'))
    expect(await read({ kind: 'getUserProfile', address: '0xabc', requestId: 42 })).toEqual([
      { kind: 'userProfile', address: '0xabc', requestId: 42, profile: null }
    ])
  })

  it('reports a thrown profile read with its address and request ID', () => {
    const failure = new Error('profile read failed')
    expectConsoleOutput('error', [['[bridge] getUserProfile failed', failure]])
    const channel = {
      postMessage: vi.fn(),
      onmessage: undefined as ((event: { data: unknown }) => void) | undefined
    }
    vi.stubGlobal('BroadcastChannel', function () { return channel })
    try {
      startBridge((ctx) => ctx.on('getUserProfile', () => { throw failure }))
      channel.onmessage?.({ data: { to: 'scene', msg: { kind: 'getUserProfile', address: '0xabc', requestId: 17 } } })
      expect(channel.postMessage).toHaveBeenCalledWith({
        to: 'page',
        msg: {
          kind: 'requestFailed', request: 'getUserProfile', error: String(failure),
          profileRead: { address: '0xabc', requestId: 17 }
        }
      })
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('still answers a read from a HUD that sends no request ID', async () => {
    expect(await read({ kind: 'getUserProfile', address: '0xabc' })).toMatchObject([
      { kind: 'userProfile', address: '0xabc', profile: { version: 3 } }
    ])
  })
})
