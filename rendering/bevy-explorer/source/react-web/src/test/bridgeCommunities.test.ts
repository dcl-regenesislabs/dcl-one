// The bridge's communities: the form's place picker (the user's own places, the community's linked
// ones and the ids the places service did not return), the card's places with the user's own marked,
// the card's place delete, the member menu's actions, the browse grid's pages and the announcements.
import { describe, it, expect, vi, beforeEach, afterEach, type MockInstance } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { CommunityDetailMessage, CommunityMembersMessage, CommunityPlaceOptionsMessage, PageToScene, SceneToPage } from '@explorer-core/engine/protocol'

let player: { userId: string; isGuest: boolean } | null = null
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/players/index.js', () => ({ getPlayer: () => player }))
const { signed, getCompactProfiles, serviceBase, setCommunityChannels } = vi.hoisted(() => ({
  signed: vi.fn(),
  setCommunityChannels: vi.fn(),
  getCompactProfiles: vi.fn(),
  serviceBase: vi.fn(async (name: string) => `https://${name}.example`)
}))
vi.mock('../../bridge-scene/src/http', () => ({
  serviceBase,
  signed,
  getJson: vi.fn(async () => undefined),
  signedForm: vi.fn(),
  dataUrlBytes: vi.fn(),
  HttpError: class extends Error {}
}))
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: { getCompactProfiles, social: { setCommunityChannels } } }))
vi.mock('../../bridge-scene/src/system-helpers', () => ({ relay: vi.fn() }))
vi.mock('../../bridge-scene/src/domains/profile', () => ({
  fetchIdentities: async () => (address: string) => ({ name: address, hasClaimedName: false, ...(address === '0xcolour' ? { nameColor: { r: 0.25, g: 0.92, b: 1 } } : {}) })
}))

const { registerCommunities } = await import('../../bridge-scene/src/domains/communities')

const DESTINATIONS = 'https://places.example/api/destinations'
const LINKED = 'https://socialApi.example/v1/communities/c1/places?limit=100&offset=0'
const land = { id: 'land-1', title: 'Plaza', base_position: '1,2', owner: '0xME' }
const world = { id: 'world-1', title: 'Mansion', world_name: 'me.dcl.eth', base_position: '0,0', owner: '0xother' }

function fakeCtx(): { sent: SceneToPage[]; req: (msg: PageToScene) => Promise<void> } {
  const sent: SceneToPage[] = []
  const handlers = new Map<string, Array<(m: PageToScene) => unknown>>()
  const ctx: Ctx = {
    send: (m) => sent.push(m),
    on: (kind, h) => handlers.set(kind, [...(handlers.get(kind) ?? []), h as (m: PageToScene) => unknown]),
    push: () => undefined
  }
  registerCommunities(ctx)
  return {
    sent,
    req: async (msg) => {
      await Promise.all((handlers.get(msg.kind) ?? []).map((h) => h(msg)))
    }
  }
}

/** Answer `signed` by url and method; anything else is undefined (an empty answer). */
function serve(routes: Record<string, unknown>): void {
  signed.mockImplementation(async (url: string, method = 'GET') => {
    const answer = routes[`${method} ${url}`]
    if (answer instanceof Error) throw answer
    return answer
  })
}

const options = (sent: SceneToPage[]): CommunityPlaceOptionsMessage => {
  const m = sent.find((s) => s.kind === 'communityPlaceOptions')
  if (m?.kind !== 'communityPlaceOptions') throw new Error('no place options sent')
  return m
}
const detail = (sent: SceneToPage[]): CommunityDetailMessage | undefined => {
  const m = sent.filter((s) => s.kind === 'communityDetail').at(-1)
  return m?.kind === 'communityDetail' ? m : undefined
}

// The lines the domain logged with console.error since the last call. A test reads the lines it
// expects; a line left unread fails it.
let errors: MockInstance<typeof console.error>
const logged = (): string[] => {
  const lines = errors.mock.calls.map(([line]) => String(line))
  errors.mockClear()
  return lines
}
const none = { results: [], total: 0 }

beforeEach(() => {
  errors = vi.spyOn(console, 'error').mockImplementation(() => undefined)
  signed.mockReset()
  getCompactProfiles.mockReset()
  getCompactProfiles.mockResolvedValue([{ pointer: '0xme', name: 'Me' }, { pointer: '0xother', name: 'Other' }])
  player = { userId: '0xme', isGuest: false }
})

afterEach(() => {
  const unread = logged()
  errors.mockRestore()
  expect(unread).toEqual([])
})

describe('bridge community place options', () => {
  it("lists the user's places by owner, labelled as unity-explorer's", async () => {
    serve({ [`GET ${DESTINATIONS}?owner=0xme`]: [land, world] })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPlaceOptions' })
    expect(options(h.sent)).toEqual({
      kind: 'communityPlaceOptions',
      communityId: undefined,
      owned: [
        { id: 'land-1', isWorld: false, label: 'Plaza (1,2)', ownerName: 'Me' },
        { id: 'world-1', isWorld: true, label: 'Mansion (me.dcl.eth)', ownerName: 'Other' }
      ],
      linked: [],
      hiddenLinkedIds: [],
      linkedFailed: false,
      errors: []
    })
  })

  // An empty owner is no filter at all to the places service: every place would be offered.
  it('never reads places without a signed-in user', async () => {
    player = null
    serve({})
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPlaceOptions' })
    expect(signed).not.toHaveBeenCalled()
    expect(options(h.sent).errors).toEqual(['There was an error getting places. Please try again.'])
    expect(logged()).toEqual(['[communities] owned places failed'])
  })

  it("says so when no owner's name could be read, and lists the places without names", async () => {
    getCompactProfiles.mockResolvedValue([])
    serve({ [`GET ${DESTINATIONS}?owner=0xme`]: [land] })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPlaceOptions' })
    expect(options(h.sent).owned[0].ownerName).toBe('')
    expect(options(h.sent).errors).toEqual(['There was an error getting owners names. Please try again.'])
  })

  it('keeps the linked places the places service did not return, to be sent on every save', async () => {
    const h = fakeCtx()
    serve({
      [`GET ${DESTINATIONS}?owner=0xme`]: [land],
      [`GET ${LINKED}`]: { results: [{ id: 'land-1' }, { id: 'disabled-1' }], total: 2 },
      [`POST ${DESTINATIONS}`]: [land]
    })
    await h.req({ kind: 'getCommunityPlaceOptions', communityId: 'c1' })
    const m = options(h.sent)
    expect(m.linked.map((p) => p.id)).toEqual(['land-1'])
    expect(m.hiddenLinkedIds).toEqual(['disabled-1'])
    expect(m.linkedFailed).toBe(false)
    expect(signed).toHaveBeenCalledWith(DESTINATIONS, 'POST', ['land-1', 'disabled-1'])
  })

  it('reads every page of linked places', async () => {
    const page = (from: number, n: number) => ({ results: Array.from({ length: n }, (_, i) => ({ id: `p${from + i}` })), total: 150 })
    serve({
      [`GET ${DESTINATIONS}?owner=0xme`]: [],
      [`GET ${LINKED}`]: page(0, 100),
      ['GET https://socialApi.example/v1/communities/c1/places?limit=100&offset=100']: page(100, 50),
      [`POST ${DESTINATIONS}`]: []
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPlaceOptions', communityId: 'c1' })
    expect(options(h.sent).hiddenLinkedIds).toHaveLength(150)
  })

  it('marks the linked places unreadable when the read fails, so the form keeps them as they are', async () => {
    serve({ [`GET ${DESTINATIONS}?owner=0xme`]: [], [`GET ${LINKED}`]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPlaceOptions', communityId: 'c1' })
    expect(options(h.sent).linkedFailed).toBe(true)
    expect(options(h.sent).errors).toEqual(['There was an error getting the community places. Please try again.'])
    expect(logged()).toEqual(['[communities] community places failed'])
  })
})

describe('bridge community card places', () => {
  const cardPlaces = 'https://socialApi.example/v1/communities/c1/places'

  it("reads each place from the places service, marks the user's own and names a World", async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }, { id: 'world-1' }] }, [`POST ${DESTINATIONS}`]: [world, land] })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    expect(detail(h.sent)?.places).toEqual([
      { id: 'land-1', title: 'Plaza', thumbnail: undefined, positions: '1,2', likeRate: undefined, isMine: true, detail: expect.objectContaining({ id: 'land-1', world: false, positions: ['1,2'] }) },
      { id: 'world-1', title: 'Mansion', thumbnail: undefined, positions: 'me.dcl.eth', likeRate: undefined, isMine: false, detail: expect.objectContaining({ id: 'world-1', world: true, world_name: 'me.dcl.eth' }) }
    ])
  })

  // The card's JUMP IN and Place Detail read `world` and `positions`; a row without them still reads right.
  it('reads a World from its name and the parcels from the base position when the row leaves them out', async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }, { id: 'world-1' }] }, [`POST ${DESTINATIONS}`]: [land, world] })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    const [plaza, mansion] = detail(h.sent)?.places.map((p) => p.detail) ?? []
    expect(plaza).toMatchObject({ world: false, positions: ['1,2'], image: '', description: '' })
    expect(mansion).toMatchObject({ world: true, world_name: 'me.dcl.eth' })
  })

  // The Photos tab: the public photos taken at the community's places, a page at a time.
  const photosUrl = (limit: number, offset: number): string => `https://cameraReel.example/api/places/images?limit=${limit}&offset=${offset}`
  const photosOf = (sent: SceneToPage[]) => sent.find((m) => m.kind === 'communityPhotos')

  it('carries no photos in the detail, and reads none with it', async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }] }, [`POST ${DESTINATIONS}`]: [land] })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    expect(signed.mock.calls.some(([url]) => String(url).includes('cameraReel'))).toBe(false)
    expect(detail(h.sent)).not.toHaveProperty('photos')
  })

  it("reads a page of the photos taken in the places the card's detail listed", async () => {
    serve({
      [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }, { id: 'world-1' }] },
      [`POST ${DESTINATIONS}`]: [land, world],
      [`POST ${photosUrl(15, 30)}`]: {
        images: [{ id: 'ph1', url: 'https://img/1.png', thumbnailUrl: 'https://img/1-t.png', dateTime: '1700000000', isPublic: true, placeId: 'land-1' }, { id: 'ph2' }],
        maxImages: 47
      }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    await h.req({ kind: 'getCommunityPhotos', id: 'c1', offset: 30, limit: 15 })
    expect(signed).toHaveBeenCalledWith(photosUrl(15, 30), 'POST', { placesIds: ['land-1', 'world-1'] })
    // the places were read once, with the detail
    expect(signed.mock.calls.filter(([url]) => String(url).startsWith(cardPlaces))).toHaveLength(1)
    // as the gallery lists a photo, the one without a url left out; the count is the answer's
    expect(photosOf(h.sent)).toEqual({
      kind: 'communityPhotos',
      id: 'c1',
      offset: 30,
      photos: [{ id: 'ph1', url: 'https://img/1.png', thumbnailUrl: 'https://img/1-t.png', dateTime: '1700000000', isPublic: true }],
      total: 47
    })
  })

  it("reads the community's place ids itself when another community's card was read last", async () => {
    const otherPlaces = 'https://socialApi.example/v1/communities/c2/places'
    serve({
      [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }] },
      [`POST ${DESTINATIONS}`]: [land],
      [`GET ${otherPlaces}?limit=100&offset=0`]: { results: [{ id: 'world-9' }], total: 1 },
      [`POST ${photosUrl(15, 0)}`]: { images: [], maxImages: 0 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    await h.req({ kind: 'getCommunityPhotos', id: 'c2', offset: 0, limit: 15 })
    expect(signed).toHaveBeenCalledWith(photosUrl(15, 0), 'POST', { placesIds: ['world-9'] })
    expect(photosOf(h.sent)).toEqual({ kind: 'communityPhotos', id: 'c2', offset: 0, photos: [], total: 0 })
  })

  it('asks the camera reel for nothing when the community has no places', async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [] } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    await h.req({ kind: 'getCommunityPhotos', id: 'c1', offset: 0, limit: 15 })
    expect(signed.mock.calls.some(([url]) => String(url).includes('cameraReel'))).toBe(false)
    expect(photosOf(h.sent)).toEqual({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: [], total: 0 })
  })

  it('asks for at most 100 photos, the most the camera reel answers', async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }] }, [`POST ${DESTINATIONS}`]: [land], [`POST ${photosUrl(100, 0)}`]: { images: [], maxImages: 0 } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    await h.req({ kind: 'getCommunityPhotos', id: 'c1', offset: 0, limit: 500 })
    expect(signed).toHaveBeenCalledWith(photosUrl(100, 0), 'POST', { placesIds: ['land-1'] })
  })

  it('answers a failed photos read as failed, not as no photos', async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [{ id: 'land-1' }] }, [`POST ${DESTINATIONS}`]: [land] })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    await h.req({ kind: 'getCommunityPhotos', id: 'c1', offset: 0, limit: 15 })
    expect(photosOf(h.sent)).toEqual({ kind: 'communityPhotos', id: 'c1', offset: 0, photos: [], total: 0, failed: true })
    expect(logged()).toEqual(['[communities] photos failed'])
  })

  it("falls back to the social service's rows when the places service fails", async () => {
    serve({ [`GET ${cardPlaces}`]: { results: [{ id: 'land-1', title: 'Plaza (social)' }] }, [`POST ${DESTINATIONS}`]: new Error('HTTP 503') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    expect(detail(h.sent)?.places.map((p) => p.title)).toEqual(['Plaza (social)'])
    expect(logged()).toEqual(['[communities] places details failed'])
  })

  // A places read that failed is named, so the card offers to read again instead of showing none.
  describe('places that could not be read', () => {
    it('says nothing failed when they were read, none too', async () => {
      serve({ [`GET ${cardPlaces}`]: { results: [] } })
      const h = fakeCtx()
      await h.req({ kind: 'getCommunityDetail', id: 'c1' })
      expect(detail(h.sent)).toEqual({ kind: 'communityDetail', id: 'c1', places: [] })
    })

    it('answers failed when the places cannot be read', async () => {
      serve({ [`GET ${cardPlaces}`]: new Error('HTTP 500') })
      const h = fakeCtx()
      await h.req({ kind: 'getCommunityDetail', id: 'c1' })
      expect(detail(h.sent)).toEqual({ kind: 'communityDetail', id: 'c1', places: [], failed: true })
      expect(logged()).toEqual(['[communities] places failed'])
    })

    it('answers failed when the read fails as a whole', async () => {
      serviceBase.mockRejectedValueOnce(new Error('no realm'))
      const h = fakeCtx()
      await h.req({ kind: 'getCommunityDetail', id: 'c1' })
      expect(detail(h.sent)).toEqual({ kind: 'communityDetail', id: 'c1', places: [], failed: true })
      expect(logged()).toEqual(['[communities] places failed'])
    })
  })

  it('deletes a place, then sends the card its places again', async () => {
    serve({ ['DELETE https://socialApi.example/v1/communities/c1/places/land-1']: undefined, [`GET ${cardPlaces}`]: { results: [] } })
    const h = fakeCtx()
    await h.req({ kind: 'removeCommunityPlace', id: 'c1', placeId: 'land-1' })
    expect(signed).toHaveBeenCalledWith('https://socialApi.example/v1/communities/c1/places/land-1', 'DELETE')
    expect(detail(h.sent)?.id).toBe('c1')
    expect(h.sent.some((s) => s.kind === 'communityActionFailed')).toBe(false)
  })

  it('names a failed read after a delete, so the card offers to read again', async () => {
    serve({ ['DELETE https://socialApi.example/v1/communities/c1/places/land-1']: undefined, [`GET ${cardPlaces}`]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'removeCommunityPlace', id: 'c1', placeId: 'land-1' })
    expect(detail(h.sent)).toEqual({ kind: 'communityDetail', id: 'c1', places: [], failed: true })
    expect(h.sent.some((s) => s.kind === 'communityActionFailed')).toBe(false)
    expect(logged()).toEqual(['[communities] detail after remove place failed'])
  })

  it('names a failed read after an update that set the places', async () => {
    serve({ [`GET ${cardPlaces}`]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'updateCommunity', id: 'c1', placeIds: ['land-1'] })
    expect(h.sent).toContainEqual({ kind: 'communitySaveResult', mode: 'update', id: 'c1' })
    expect(detail(h.sent)).toEqual({ kind: 'communityDetail', id: 'c1', places: [], failed: true })
    expect(logged()).toContain('[communities] detail after update failed')
  })

  it('says on the card when the delete fails', async () => {
    serve({ ['DELETE https://socialApi.example/v1/communities/c1/places/land-1']: new Error('HTTP 403') })
    const h = fakeCtx()
    await h.req({ kind: 'removeCommunityPlace', id: 'c1', placeId: 'land-1' })
    expect(h.sent).toContainEqual({ kind: 'communityActionFailed', id: 'c1', action: 'removePlace', message: 'HTTP 403' })
    expect(detail(h.sent)).toBeUndefined()
    expect(logged()).toEqual(['[communities] remove place failed'])
  })
})

// The card's member menu, as unity-explorer's MembersListController: the role PATCH (moderator,
// member, owner), the member DELETE and the ban POST, then the card's members read again.
describe('bridge community member actions', () => {
  const member = 'https://socialApi.example/v1/communities/c1/members/0xm'
  const members = 'https://socialApi.example/v2/communities/c1/members?offset=0&limit=20'
  const memberOf = 'GET https://socialApi.example/v2/communities?onlyMemberOf=true&limit=100&offset=0'
  const banned = 'GET https://socialApi.example/v2/communities/c1/bans?limit=20&offset=0'
  const membersOf = (sent: SceneToPage[]): CommunityMembersMessage | undefined => {
    const m = sent.filter((x) => x.kind === 'communityMembers').at(-1)
    return m?.kind === 'communityMembers' ? m : undefined
  }

  it.each([
    ['promote', 'PATCH', member, { role: 'moderator' }],
    ['demote', 'PATCH', member, { role: 'member' }],
    ['transfer', 'PATCH', member, { role: 'owner' }],
    ['kick', 'DELETE', member, undefined],
    ['ban', 'POST', `${member}/bans`, undefined]
  ] as const)('%s sends %s and reads the members again', async (action, method, url, body) => {
    serve({ [`GET ${members}`]: { results: [{ memberAddress: '0xm', role: 'moderator' }], total: 1 }, [banned]: none, [memberOf]: none })
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action })
    expect(signed).toHaveBeenCalledWith(url, method, ...(body != null ? [body] : []))
    expect(membersOf(h.sent)).toEqual({
      kind: 'communityMembers',
      id: 'c1',
      page: 1,
      members: [{ address: '0xm', name: '0xm', role: 'moderator', picture: undefined, hasClaimedName: false }],
      total: 1,
      whole: true
    })
    // the card's places, events and photos are not read for a member's change
    expect(h.sent.some((s) => s.kind === 'communityDetail')).toBe(false)
    expect(h.sent.some((s) => s.kind === 'communityActionFailed')).toBe(false)
  })

  const rawRows = (from: number, count: number): Array<{ memberAddress: string; role: string }> => Array.from({ length: count }, (_, i) => ({ memberAddress: `0x${from + i}`, role: 'member' }))
  const v2members = 'https://socialApi.example/v2/communities/c1/members'

  it('reads the members a page of 20 at a time, with the total', async () => {
    serve({
      [`GET ${v2members}?offset=0&limit=20`]: { results: rawRows(1, 20), total: 45 },
      [`GET ${v2members}?offset=40&limit=20`]: { results: rawRows(41, 5), total: 45 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityMembers', id: 'c1', page: 1 })
    expect(membersOf(h.sent)).toMatchObject({ id: 'c1', page: 1, total: 45 })
    expect(membersOf(h.sent)?.members).toHaveLength(20)
    expect(membersOf(h.sent)?.whole).toBeUndefined()
    await h.req({ kind: 'getCommunityMembers', id: 'c1', page: 3 })
    expect(membersOf(h.sent)).toMatchObject({ page: 3, total: 45 })
    expect(membersOf(h.sent)?.members.map((m) => m.address)).toEqual(['0x41', '0x42', '0x43', '0x44', '0x45'])
  })

  it("keeps each row's friendship and the colour chosen for a claimed name", async () => {
    serve({
      [`GET ${v2members}?offset=0&limit=20`]: {
        results: [
          { memberAddress: '0xsent', role: 'member', friendshipStatus: 0 },
          { memberAddress: '0xreceived', role: 'member', friendshipStatus: 1 },
          { memberAddress: '0xcanceled', role: 'member', friendshipStatus: 2 },
          { memberAddress: '0xfriend', role: 'member', friendshipStatus: 3 },
          { memberAddress: '0xrejected', role: 'member', friendshipStatus: 4 },
          { memberAddress: '0xdeleted', role: 'member', friendshipStatus: 5 },
          { memberAddress: '0xblocked', role: 'member', friendshipStatus: 6 },
          { memberAddress: '0xnone', role: 'member', friendshipStatus: 7 },
          { memberAddress: '0xblockedby', role: 'member', friendshipStatus: 8 },
          { memberAddress: '0xcolour', role: 'member' }
        ],
        total: 10
      }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityMembers', id: 'c1', page: 1 })
    const rows = membersOf(h.sent)?.members ?? []
    expect(rows.map((m) => m.friendship)).toEqual(['requested', 'incoming', 'none', 'friend', 'none', 'none', 'blocked', 'none', 'none', undefined])
    expect(rows.at(-1)?.nameColor).toEqual({ r: 0.25, g: 0.92, b: 1 })
    expect(rows[0]).not.toHaveProperty('nameColor')
  })

  it('says a page of members could not be read', async () => {
    serve({ [`GET ${v2members}?offset=20&limit=20`]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityMembers', id: 'c1', page: 2 })
    expect(membersOf(h.sent)).toEqual({ kind: 'communityMembers', id: 'c1', page: 2, members: [], total: 0, failed: true })
    expect(logged()).toEqual(['[communities] members read failed'])
  })

  it('after a change reads again every page the card has, 100 rows a read', async () => {
    serve({
      [`GET ${v2members}?offset=100&limit=20`]: { results: rawRows(101, 20), total: 300 },
      [`GET ${v2members}?offset=0&limit=100`]: { results: rawRows(1, 100), total: 300 }
    })
    const h = fakeCtx()
    // the card is on its sixth page: 120 rows
    await h.req({ kind: 'getCommunityMembers', id: 'c1', page: 6 })
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0x5', action: 'promote' })
    expect(signed).toHaveBeenCalledWith(`${v2members}?offset=0&limit=100`)
    expect(membersOf(h.sent)).toMatchObject({ page: 6, total: 300, whole: true })
    expect(membersOf(h.sent)?.members).toHaveLength(120)
  })

  it('reads the community again after a transfer, since the user is no longer its owner', async () => {
    serve({ [`GET https://socialApi.example/v2/communities/c1`]: { id: 'c1', name: 'Builders', description: '', membersCount: 2, role: 'moderator' }, [`GET ${members}`]: none, [memberOf]: none })
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action: 'transfer' })
    const card = h.sent.find((s) => s.kind === 'community')
    expect(card?.kind === 'community' ? card.community.role : undefined).toBe('moderator')
  })

  it.each(['kick', 'ban'] as const)('reads the community again after a %s, for its member count', async (action) => {
    serve({
      [`GET https://socialApi.example/v2/communities/c1`]: { id: 'c1', name: 'Builders', description: '', membersCount: 1, role: 'owner' },
      [`GET ${members}`]: none,
      [banned]: none,
      [memberOf]: none
    })
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action })
    const card = h.sent.find((s) => s.kind === 'community')
    expect(card?.kind === 'community' ? card.community.membersCount : undefined).toBe(1)
    expect(h.sent.some((s) => s.kind === 'communities')).toBe(true)
  })

  it('does not read the community again after a promote', async () => {
    serve({ [`GET ${members}`]: none })
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action: 'promote' })
    expect(h.sent.some((s) => s.kind === 'community')).toBe(false)
  })

  it('says on the card when the service cannot be located', async () => {
    serviceBase.mockRejectedValueOnce(new Error('no socialApi service'))
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action: 'kick' })
    expect(h.sent).toContainEqual({ kind: 'communityActionFailed', id: 'c1', action: 'kick', message: 'no socialApi service' })
    expect(logged()).toEqual(['[communities] kick failed'])
  })

  it('says on the card when the action fails, and reads nothing', async () => {
    serve({ [`POST ${member}/bans`]: new Error('HTTP 401') })
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c1', address: '0xm', action: 'ban' })
    expect(h.sent).toContainEqual({ kind: 'communityActionFailed', id: 'c1', action: 'ban', message: 'HTTP 401' })
    expect(detail(h.sent)).toBeUndefined()
    expect(logged()).toEqual(['[communities] ban failed'])
  })
})

describe('bridge community browse', () => {
  const v2 = 'https://socialApi.example/v2/communities'
  const memberOf = `GET ${v2}?onlyMemberOf=true&limit=100&offset=0`
  const requests = 'GET https://socialApi.example/v2/members/0xme/requests?type=request_to_join'
  const invites = 'GET https://socialApi.example/v2/members/0xme/requests?type=invite'
  const raw = (id: string, over: Record<string, unknown> = {}): Record<string, unknown> => ({ id, name: id, description: '', membersCount: 1, role: 'none', ...over })
  const browsed = (sent: SceneToPage[]): Extract<SceneToPage, { kind: 'communityBrowse' }> => {
    const m = sent.find((s) => s.kind === 'communityBrowse')
    if (m?.kind !== 'communityBrowse') throw new Error('no browse page sent')
    return m
  }

  it('reads a page of 20, the search on the server', async () => {
    serve({ [`GET ${v2}?search=pix%20el&onlyMemberOf=false&offset=20&limit=20`]: { results: [raw('b1')], total: 21 } })
    const h = fakeCtx()
    await h.req({ kind: 'browseCommunities', search: 'pix el', page: 2 })
    expect(browsed(h.sent)).toMatchObject({ search: 'pix el', page: 2, total: 21, communities: [{ id: 'b1' }] })
    expect(browsed(h.sent).failed).toBeUndefined()
  })

  it("names the first three of the user's friends in each community", async () => {
    serve({ [`GET ${v2}?search=&onlyMemberOf=false&offset=0&limit=20`]: { results: [raw('b1', { friends: ['0xa', '0xb', '0xc', '0xd'] }), raw('b2')], total: 2 }, [requests]: none, [invites]: none })
    const h = fakeCtx()
    await h.req({ kind: 'browseCommunities', search: '', page: 1 })
    const [b1, b2] = browsed(h.sent).communities
    expect(b1.friends).toEqual(['0xa', '0xb', '0xc'].map((a) => ({ address: a, name: a, hasClaimedName: false })))
    expect(b2.friends).toBeUndefined()
  })

  it('answers a failed read as failed, so the grid stops loading', async () => {
    serve({ [`GET ${v2}?search=&onlyMemberOf=false&offset=0&limit=20`]: new Error('HTTP 500'), [requests]: none, [invites]: none })
    const h = fakeCtx()
    await h.req({ kind: 'browseCommunities', search: '', page: 1 })
    expect(browsed(h.sent)).toEqual({ kind: 'communityBrowse', search: '', page: 1, communities: [], total: 0, failed: true })
    expect(logged()).toEqual(['[communities] browse failed'])
  })

  it('takes an answer without a results list for a failed read', async () => {
    serve({ [`GET ${v2}?search=&onlyMemberOf=false&offset=0&limit=20`]: { total: 3 }, [requests]: none, [invites]: none })
    const h = fakeCtx()
    await h.req({ kind: 'browseCommunities', search: '', page: 1 })
    expect(browsed(h.sent).failed).toBe(true)
    expect(logged()).toEqual(['[communities] browse failed'])
  })

  it("tells the engine a listened community's new name, and nothing when no name changed", async () => {
    const h = fakeCtx()
    serve({ [memberOf]: { results: [raw('r1', { name: 'Old', role: 'member' })], total: 1 } })
    await h.req({ kind: 'getCommunities' })
    setCommunityChannels.mockClear()
    await h.req({ kind: 'setCommunityChannels', ids: ['R1'] })
    expect(setCommunityChannels.mock.calls).toEqual([[[{ id: 'R1', name: 'Old' }]]])
    await h.req({ kind: 'getCommunities' })
    expect(setCommunityChannels).toHaveBeenCalledTimes(1)
    serve({ [memberOf]: { results: [raw('r1', { name: 'New', role: 'member' }), raw('r2', { role: 'member' })], total: 2 } })
    await h.req({ kind: 'getCommunities' })
    expect(setCommunityChannels.mock.calls.slice(1)).toEqual([[[{ id: 'R1', name: 'New' }]]])
  })

  it('My Communities is every membership, not a browse page', async () => {
    serve({ [memberOf]: { results: [raw('m1', { role: 'member' })], total: 1 } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunities' })
    expect(h.sent).toEqual([expect.objectContaining({ kind: 'communities', communities: [expect.objectContaining({ id: 'm1' })] })])
    expect(signed.mock.calls.map((c) => c[0] as string).some((u) => u.includes('onlyMemberOf=false'))).toBe(false)
  })

  it('a join sends the community it changed, then My Communities and the channels from one read', async () => {
    serve({
      [`GET ${v2}/c1`]: raw('c1', { role: 'member', membersCount: 2 }),
      [memberOf]: { results: [raw('c1', { role: 'member' })], total: 1 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'joinCommunity', id: 'c1' })
    expect(signed).toHaveBeenCalledWith('https://socialApi.example/v1/communities/c1/members', 'POST')
    expect(h.sent.map((s) => s.kind)).toEqual(['community', 'communities', 'communityChannels'])
    expect(signed.mock.calls.filter((c) => c[0] === memberOf.slice(4))).toHaveLength(1)
  })

  const sentCommunity = (sent: SceneToPage[]): Extract<SceneToPage, { kind: 'community' }>['community'] | undefined => {
    const m = sent.filter((s) => s.kind === 'community').at(-1)
    return m?.kind === 'community' ? m.community : undefined
  }

  it("marks the communities the user asked to join, from the user's own join requests", async () => {
    serve({
      [`GET ${v2}?search=&onlyMemberOf=false&offset=0&limit=20`]: { results: [raw('b1', { privacy: 'private' }), raw('b2', { privacy: 'private' })], total: 2 },
      [requests]: { results: [{ id: 'r1', communityId: 'B1', type: 'request_to_join', status: 'pending' }], total: 1 },
      [invites]: none
    })
    const h = fakeCtx()
    await h.req({ kind: 'browseCommunities', search: '', page: 1 })
    const [b1, b2] = browsed(h.sent).communities
    expect(b1.pendingRequestId).toBe('r1')
    expect(b2.pendingRequestId).toBeUndefined()
  })

  it("keeps the request POST's id so the card can cancel it, and forgets it on cancel", async () => {
    serve({
      [`POST https://socialApi.example/v1/communities/p1/requests`]: { id: 'r9' },
      [`PATCH https://socialApi.example/v1/communities/p1/requests/r9`]: {},
      [`GET ${v2}/p1`]: raw('p1', { privacy: 'private' }),
      [memberOf]: { results: [], total: 0 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'requestToJoinCommunity', id: 'p1' })
    // told first, before the community is read again
    expect(h.sent[0]).toEqual({ kind: 'communityJoinRequest', id: 'p1', requestId: 'r9' })
    expect(sentCommunity(h.sent)?.pendingRequestId).toBe('r9')
    await h.req({ kind: 'cancelJoinRequest', id: 'p1', requestId: 'r9' })
    expect(signed).toHaveBeenCalledWith('https://socialApi.example/v1/communities/p1/requests/r9', 'PATCH', { intention: 'cancelled' })
    expect(h.sent).toContainEqual({ kind: 'communityJoinRequest', id: 'p1' })
    expect(sentCommunity(h.sent)?.pendingRequestId).toBeUndefined()
  })

  it("reads the user's join requests when a closed community's card opens", async () => {
    serve({
      [`GET ${v2}/p2`]: raw('p2', { privacy: 'private' }),
      [requests]: { results: [{ id: 'r2', communityId: 'p2' }], total: 1 },
      [invites]: none
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunity', id: 'p2' })
    expect(sentCommunity(h.sent)?.pendingRequestId).toBe('r2')
  })

  it('a re-read without the friends list leaves the card its friends', async () => {
    serve({ [`GET ${v2}/c1`]: raw('c1', { role: 'member' }), [memberOf]: { results: [], total: 0 } })
    const h = fakeCtx()
    await h.req({ kind: 'joinCommunity', id: 'c1' })
    expect(sentCommunity(h.sent)).not.toHaveProperty('friends', [])
    expect(sentCommunity(h.sent)?.friends).toBeUndefined()
  })

  it('a failed member-of read after a write sends neither list', async () => {
    serve({ [`GET ${v2}/c1`]: raw('c1', { role: 'member' }), [memberOf]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'joinCommunity', id: 'c1' })
    expect(h.sent.map((s) => s.kind)).toEqual(['community'])
    expect(logged()).toEqual(['[communities] member-of list failed'])
  })
})

describe('bridge community invites and requests', () => {
  const s = 'https://socialApi.example'
  const v2 = `${s}/v2/communities`
  const memberOf = `GET ${v2}?onlyMemberOf=true&limit=100&offset=0`
  const invitesRead = `GET ${s}/v2/members/0xme/requests?type=invite`
  const requestsRead = `GET ${s}/v2/members/0xme/requests?type=request_to_join`
  const raw = (id: string, over: Record<string, unknown> = {}): Record<string, unknown> => ({ id, name: id, description: '', membersCount: 1, role: 'none', ...over })
  const last = <K extends SceneToPage['kind']>(sent: SceneToPage[], kind: K): Extract<SceneToPage, { kind: K }> | undefined =>
    sent.filter((m): m is Extract<SceneToPage, { kind: K }> => m.kind === kind).at(-1)

  it("reads the section: the user's invites, the requests their communities received and their own requests", async () => {
    serve({
      [invitesRead]: { results: [{ id: 'inv1', communityId: 'c3', name: 'VTATV', description: '', membersCount: 4, role: 'none', privacy: 'public' }] },
      [requestsRead]: { results: [{ id: 'rq1', communityId: 'c2', name: 'Chiri', description: '', membersCount: 9, role: 'none', privacy: 'private' }] },
      [memberOf]: { results: [raw('c8', { role: 'owner', privacy: 'private' }), raw('c9', { role: 'moderator', privacy: 'private' }), raw('c1', { role: 'member' })], total: 3 },
      [`GET ${v2}/c8/requests?type=request_to_join&limit=100&offset=0`]: { results: [{ id: 'r-a', memberAddress: '0xa' }, { id: 'r-b', memberAddress: '0xb' }], total: 2 },
      [`GET ${v2}/c9/requests?type=request_to_join&limit=100&offset=0`]: { results: [], total: 0 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityInvites' })
    const m = last(h.sent, 'communityInvites')
    expect(m?.failed).toEqual([])
    expect(m?.invites).toMatchObject([{ id: 'c3', name: 'VTATV', pendingInviteId: 'inv1' }])
    expect(m?.requestsSent).toMatchObject([{ id: 'c2', pendingRequestId: 'rq1' }])
    // only the communities with requests, and a plain member's community is never read
    expect(m?.requestsReceived).toHaveLength(1)
    expect(m?.requestsReceived[0]).toMatchObject({ community: { id: 'c8' }, total: 2, requests: [{ address: '0xa', requestId: 'r-a' }, { address: '0xb', requestId: 'r-b' }] })
    expect(signed.mock.calls.some((c) => String(c[0]).includes('/c1/requests'))).toBe(false)
  })

  it("counts the sidebar's invites and requests received from each read's total", async () => {
    serve({
      [`${invitesRead}&limit=1`]: { results: [{ id: 'i' }], total: 2 },
      [memberOf]: { results: [raw('c8', { role: 'owner', privacy: 'private' }), raw('c9', { role: 'owner', privacy: 'public' }), raw('c1', { role: 'member', privacy: 'private' })], total: 3 },
      [`GET ${v2}/c8/requests?type=request_to_join&limit=1&offset=0`]: { results: [{ id: 'r' }], total: 5 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityInvitesCount' })
    // each managed community's own total too, for its My Communities row
    expect(h.sent).toEqual([{ kind: 'communityInvitesCount', count: 7, received: { c8: 5 } }])
    // neither a plain member's community nor a public one (which takes no join requests) is read
    expect(signed.mock.calls.some((c) => /\/(c1|c9)\/requests/.test(String(c[0])))).toBe(false)
  })

  it("keeps the communities whose requests were read when another's read fails", async () => {
    serve({
      [invitesRead]: { results: [] },
      [requestsRead]: { results: [] },
      [memberOf]: { results: [raw('c8', { role: 'owner', privacy: 'private' }), raw('c7', { role: 'moderator', privacy: 'private' })], total: 2 },
      [`GET ${v2}/c8/requests?type=request_to_join&limit=100&offset=0`]: { results: [{ id: 'r-a', memberAddress: '0xa' }], total: 1 },
      [`GET ${v2}/c7/requests?type=request_to_join&limit=100&offset=0`]: new Error('HTTP 403')
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityInvites' })
    expect(last(h.sent, 'communityInvites')).toMatchObject({ failed: [], requestsReceived: [{ community: { id: 'c8' }, total: 1 }] })
  })

  it('answers even when the whole read throws, so the section stops loading', async () => {
    serve({ [invitesRead]: { results: [{ id: 'i1', communityId: 'c3' }] }, [requestsRead]: { results: [] }, [memberOf]: { results: [], total: 0 } })
    // the invited community's picture cannot be located, so building its card throws
    serviceBase.mockImplementation(async (name: string) => {
      if (name === 'assetsCdn') throw new Error('no assets service')
      return `https://${name}.example`
    })
    const h = fakeCtx()
    try {
      await h.req({ kind: 'getCommunityInvites' })
    } finally {
      serviceBase.mockImplementation(async (name: string) => `https://${name}.example`)
    }
    expect(last(h.sent, 'communityInvites')).toMatchObject({ invites: [], failed: ['invites', 'requestsReceived', 'requestsSent'] })
    expect(logged()).toEqual(['[communities] invites and requests failed'])
  })

  it('names the lists it could not read', async () => {
    serve({ [invitesRead]: new Error('HTTP 500'), [requestsRead]: { results: [] }, [memberOf]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityInvites' })
    expect(last(h.sent, 'communityInvites')).toMatchObject({ invites: [], requestsReceived: [], requestsSent: [], failed: expect.arrayContaining(['invites', 'requestsReceived']) })
    // the two reads run together
    expect(logged().sort()).toEqual(['[communities] invite read failed', '[communities] requests received read failed'])
  })

  it("marks a card the user is invited to, read when it opens", async () => {
    serve({ [`GET ${v2}/c3`]: raw('c3'), [invitesRead]: { results: [{ id: 'inv1', communityId: 'c3' }] } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunity', id: 'c3' })
    expect(last(h.sent, 'community')?.community.pendingInviteId).toBe('inv1')
  })

  it("accepts the user's own invite, then sends the community, the lists and the section again", async () => {
    serve({
      [`PATCH ${s}/v1/communities/c3/requests/inv1`]: {},
      [`GET ${v2}/c3`]: raw('c3', { role: 'member' }),
      [memberOf]: { results: [raw('c3', { role: 'member' })], total: 1 },
      [invitesRead]: { results: [] },
      [requestsRead]: { results: [] }
    })
    const h = fakeCtx()
    await h.req({ kind: 'manageCommunityRequest', id: 'c3', requestId: 'inv1', intention: 'accepted' })
    expect(signed).toHaveBeenCalledWith(`${s}/v1/communities/c3/requests/inv1`, 'PATCH', { intention: 'accepted' })
    // the section was never read here: only its counter, then the request's release
    expect(h.sent.map((m) => m.kind)).toEqual(['community', 'communities', 'communityChannels', 'communityInvitesCount', 'communityRequestSettled'])
    expect(h.sent.at(-1)).toEqual({ kind: 'communityRequestSettled', id: 'c3', requestId: 'inv1' })
  })

  it("answers a member's request, then reads the card's requests and invites again", async () => {
    serve({
      [`PATCH ${s}/v1/communities/c8/requests/r-a`]: {},
      [`GET ${v2}/c8/requests?type=request_to_join&limit=20&offset=0`]: { results: [{ id: 'r-b', memberAddress: '0xb' }], total: 1 },
      [`GET ${v2}/c8/requests?type=invite&limit=20&offset=0`]: { results: [], total: 0 },
      [invitesRead]: { results: [] },
      [requestsRead]: { results: [] },
      [memberOf]: { results: [], total: 0 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'manageCommunityRequest', id: 'c8', requestId: 'r-a', intention: 'rejected', address: '0xa' })
    const sections = h.sent.filter((m) => m.kind === 'communityMemberSection')
    expect(sections).toMatchObject([
      { section: 'requests', total: 1, members: [{ address: '0xb', requestId: 'r-b' }] },
      { section: 'invites', total: 0, members: [] }
    ])
    // a reject changes no member: the card's members are not read
    expect(h.sent.some((m) => m.kind === 'communityMembers')).toBe(false)
  })

  it("accepting a member's request reads the card's members and the community again", async () => {
    serve({
      [`PATCH ${s}/v1/communities/c8/requests/r-a`]: {},
      [`GET ${v2}/c8/requests?type=request_to_join&limit=20&offset=0`]: { results: [], total: 0 },
      [`GET ${v2}/c8/requests?type=invite&limit=20&offset=0`]: { results: [], total: 0 },
      [`GET ${v2}/c8/members?offset=0&limit=20`]: { results: [{ memberAddress: '0xa', role: 'member' }], total: 1 },
      [`GET ${v2}/c8`]: raw('c8', { role: 'owner', membersCount: 2 }),
      [invitesRead]: { results: [] },
      [requestsRead]: { results: [] },
      [memberOf]: { results: [], total: 0 }
    })
    const h = fakeCtx()
    // the user opened Invites & Requests, so an answer reads it again
    await h.req({ kind: 'getCommunityInvites' })
    await h.req({ kind: 'manageCommunityRequest', id: 'c8', requestId: 'r-a', intention: 'accepted', address: '0xa' })
    // the section has been read, so it is read again
    expect(h.sent.map((m) => m.kind)).toEqual(['communityInvites', 'communityMemberSection', 'communityMemberSection', 'communityMembers', 'community', 'communityInvites', 'communityRequestSettled'])
    expect(last(h.sent, 'communityMembers')).toMatchObject({ whole: true, members: [{ address: '0xa' }] })
    expect(last(h.sent, 'community')?.community.membersCount).toBe(2)
  })

  it('a ban sends the Banned section again', async () => {
    serve({
      [`POST ${s}/v1/communities/c8/members/0xbad/bans`]: {},
      [`GET ${v2}/c8/bans?limit=20&offset=0`]: { results: [{ memberAddress: '0xbad' }], total: 1 },
      [`GET ${v2}/c8/members?offset=0&limit=20`]: none,
      [`GET ${v2}/c8`]: raw('c8', { role: 'owner' }),
      [memberOf]: { results: [], total: 0 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'communityMemberAction', id: 'c8', address: '0xbad', action: 'ban' })
    expect(last(h.sent, 'communityMemberSection')).toMatchObject({ section: 'banned', members: [{ address: '0xbad' }] })
  })

  it('says which answer failed, and reads nothing after it', async () => {
    serve({
      [`PATCH ${s}/v1/communities/c3/requests/inv1`]: new Error('HTTP 500'),
      [`PATCH ${s}/v1/communities/c8/requests/r`]: new Error('HTTP 500'),
      [`GET ${v2}/c8/requests?type=request_to_join&limit=20&offset=0`]: none,
      [`GET ${v2}/c8/requests?type=invite&limit=20&offset=0`]: none
    })
    const h = fakeCtx()
    await h.req({ kind: 'manageCommunityRequest', id: 'c3', requestId: 'inv1', intention: 'rejected' })
    expect(h.sent).toEqual([expect.objectContaining({ kind: 'communityActionFailed', id: 'c3', action: 'rejectInvite' }), { kind: 'communityRequestSettled', id: 'c3', requestId: 'inv1' }])
    expect(logged()).toEqual(['[communities] rejectInvite failed'])
    await h.req({ kind: 'manageCommunityRequest', id: 'c8', requestId: 'r', intention: 'cancelled', address: '0xa' })
    // a member's row is read again, which releases it
    expect(h.sent.slice(2).map((m) => m.kind)).toEqual(['communityActionFailed', 'communityMemberSection', 'communityMemberSection', 'communityInvitesCount', 'communityRequestSettled'])
    expect(h.sent[2]).toMatchObject({ kind: 'communityActionFailed', action: 'manageRequest' })
    expect(logged()).toEqual(['[communities] manageRequest failed'])
  })

  it("reads the card's banned members, and unbans one", async () => {
    serve({
      [`GET ${v2}/c8/bans?limit=20&offset=0`]: { results: [{ communityId: 'c8', memberAddress: '0xbad' }], total: 1 },
      [`DELETE ${s}/v1/communities/c8/members/0xbad/bans`]: {}
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityMemberSection', id: 'c8', section: 'banned', page: 1 })
    expect(last(h.sent, 'communityMemberSection')).toMatchObject({ section: 'banned', page: 1, total: 1, members: [{ address: '0xbad', requestId: '' }] })
    expect(last(h.sent, 'communityMemberSection')?.whole).toBeUndefined()
    await h.req({ kind: 'unbanCommunityMember', id: 'c8', address: '0xbad' })
    expect(signed).toHaveBeenCalledWith(`${s}/v1/communities/c8/members/0xbad/bans`, 'DELETE')
    expect(h.sent.at(-1)).toMatchObject({ kind: 'communityMemberSection', section: 'banned', whole: true })
  })

  it('reads a further page of a section, and after a change every page the card has', async () => {
    const banned = (from: number, count: number): Array<{ memberAddress: string }> => Array.from({ length: count }, (_, i) => ({ memberAddress: `0x${from + i}` }))
    serve({
      [`GET ${v2}/c8/bans?limit=20&offset=20`]: { results: banned(21, 20), total: 45 },
      [`GET ${v2}/c8/bans?limit=40&offset=0`]: { results: banned(2, 40), total: 44 },
      [`DELETE ${s}/v1/communities/c8/members/0x1/bans`]: {}
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityMemberSection', id: 'c8', section: 'banned', page: 2 })
    expect(last(h.sent, 'communityMemberSection')).toMatchObject({ page: 2, total: 45 })
    expect(last(h.sent, 'communityMemberSection')?.members.map((m) => m.address).slice(0, 2)).toEqual(['0x21', '0x22'])
    await h.req({ kind: 'unbanCommunityMember', id: 'c8', address: '0x1' })
    expect(last(h.sent, 'communityMemberSection')).toMatchObject({ page: 2, total: 44, whole: true })
    expect(last(h.sent, 'communityMemberSection')?.members).toHaveLength(40)
  })

  it('a section that cannot be read says so', async () => {
    serve({ [`GET ${v2}/c8/requests?type=invite&limit=20&offset=0`]: new Error('HTTP 403') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityMemberSection', id: 'c8', section: 'invites', page: 1 })
    expect(last(h.sent, 'communityMemberSection')).toEqual({ kind: 'communityMemberSection', id: 'c8', section: 'invites', page: 1, members: [], total: 0, failed: true })
    expect(logged()).toEqual(['[communities] invites read failed'])
  })

  it('lists the communities the user may invite someone to, and invites them', async () => {
    serve({
      [`GET ${s}/v1/members/0xfriend/invites`]: [{ id: 'c8', name: 'Builders' }],
      [`POST ${s}/v1/communities/c8/requests`]: { id: 'new' }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getInvitableCommunities', address: '0xfriend' })
    expect(last(h.sent, 'invitableCommunities')).toEqual({ kind: 'invitableCommunities', address: '0xfriend', communities: [{ id: 'c8', name: 'Builders' }] })
    await h.req({ kind: 'inviteToCommunity', id: 'c8', address: '0xfriend' })
    expect(signed).toHaveBeenCalledWith(`${s}/v1/communities/c8/requests`, 'POST', { targetedAddress: '0xfriend', type: 'invite' })
    expect(last(h.sent, 'communityInviteSent')).toEqual({ kind: 'communityInviteSent', id: 'c8', address: '0xfriend', ok: true })
    // the list is read again after the invite, so the community just used is no longer offered
    expect(h.sent.at(-1)).toMatchObject({ kind: 'invitableCommunities', address: '0xfriend' })
  })

  it('a cancelled join request leaves the Invites & Requests section', async () => {
    serve({
      [`PATCH ${s}/v1/communities/c2/requests/rq1`]: {},
      [`GET ${v2}/c2`]: raw('c2', { privacy: 'private' }),
      [memberOf]: { results: [], total: 0 },
      [invitesRead]: { results: [] },
      [requestsRead]: { results: [] }
    })
    const h = fakeCtx()
    await h.req({ kind: 'cancelJoinRequest', id: 'c2', requestId: 'rq1' })
    // before the section is read, only its counter; once read, the section itself
    expect(h.sent.map((m) => m.kind)).toEqual(['communityJoinRequest', 'community', 'communities', 'communityChannels', 'communityInvitesCount'])
    await h.req({ kind: 'getCommunityInvites' })
    h.sent.length = 0
    serve({
      [`PATCH ${s}/v1/communities/c2/requests/rq2`]: {},
      [`GET ${v2}/c2`]: raw('c2', { privacy: 'private' }),
      [memberOf]: { results: [], total: 0 },
      [invitesRead]: { results: [] },
      [requestsRead]: { results: [] }
    })
    await h.req({ kind: 'cancelJoinRequest', id: 'c2', requestId: 'rq2' })
    expect(last(h.sent, 'communityInvites')?.requestsSent).toEqual([])
  })

  it('a read that was already on its way does not bring back an invite just answered', async () => {
    serve({ [`PATCH ${s}/v1/communities/c3/requests/inv1`]: {}, [`GET ${v2}/c3`]: raw('c3'), [memberOf]: { results: [], total: 0 }, [invitesRead]: { results: [{ id: 'inv1', communityId: 'c3' }] } })
    const h = fakeCtx()
    await h.req({ kind: 'manageCommunityRequest', id: 'c3', requestId: 'inv1', intention: 'rejected' })
    // the service still lists it (a stale read): the card shows no invite
    await h.req({ kind: 'getCommunity', id: 'c3' })
    expect(last(h.sent, 'community')?.community.pendingInviteId).toBeUndefined()
    // nor does the Invites list show it
    serve({ [invitesRead]: { results: [{ id: 'inv1', communityId: 'c3', name: 'c3', description: '', membersCount: 1, role: 'none' }] }, [requestsRead]: { results: [] }, [memberOf]: { results: [], total: 0 } })
    await h.req({ kind: 'getCommunityInvites' })
    expect(last(h.sent, 'communityInvites')?.invites).toEqual([])
  })

  it("does not read the user's invites when a member opens the card", async () => {
    serve({ [`GET ${v2}/c1`]: raw('c1', { role: 'member' }) })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunity', id: 'c1' })
    expect(signed.mock.calls.some((c) => String(c[0]).includes('/requests'))).toBe(false)
  })

  it('counts what it could read when some count reads fail', async () => {
    serve({
      [`${invitesRead}&limit=1`]: new Error('HTTP 500'),
      [memberOf]: { results: [raw('c8', { role: 'owner', privacy: 'private' })], total: 1 },
      [`GET ${v2}/c8/requests?type=request_to_join&limit=1&offset=0`]: { results: [], total: 3 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityInvitesCount' })
    expect(h.sent).toEqual([{ kind: 'communityInvitesCount', count: 3, received: { c8: 3 } }])
    expect(logged()).toEqual(['[communities] count read failed'])
  })

  it("leaves a community whose requests read fails out of the rows' counts", async () => {
    serve({
      [`${invitesRead}&limit=1`]: { results: [], total: 0 },
      [memberOf]: { results: [raw('c8', { role: 'owner', privacy: 'private' }), raw('c9', { role: 'moderator', privacy: 'private' })], total: 2 },
      [`GET ${v2}/c8/requests?type=request_to_join&limit=1&offset=0`]: new Error('HTTP 500'),
      [`GET ${v2}/c9/requests?type=request_to_join&limit=1&offset=0`]: { results: [], total: 1 }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityInvitesCount' })
    expect(h.sent).toEqual([{ kind: 'communityInvitesCount', count: 1, received: { c9: 1 } }])
    expect(logged()).toEqual(['[communities] count read failed'])
  })

  it('a failed unban is reported, and the Banned section is read again', async () => {
    serve({ [`DELETE ${s}/v1/communities/c8/members/0xbad/bans`]: new Error('HTTP 500'), [`GET ${v2}/c8/bans?limit=20&offset=0`]: { results: [{ memberAddress: '0xbad' }], total: 1 } })
    const h = fakeCtx()
    await h.req({ kind: 'unbanCommunityMember', id: 'c8', address: '0xbad' })
    expect(h.sent.map((m) => m.kind)).toEqual(['communityActionFailed', 'communityMemberSection'])
    expect(h.sent[0]).toMatchObject({ action: 'unban' })
    expect(logged()).toEqual(['[communities] unban failed'])
  })

  it('reports a failed invitable read and a failed invite', async () => {
    serve({ [`GET ${s}/v1/members/0xfriend/invites`]: new Error('HTTP 500'), [`POST ${s}/v1/communities/c8/requests`]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'getInvitableCommunities', address: '0xfriend' })
    expect(last(h.sent, 'invitableCommunities')).toMatchObject({ communities: [], failed: true })
    expect(logged()).toEqual(['[communities] invitable communities failed'])
    await h.req({ kind: 'inviteToCommunity', id: 'c8', address: '0xfriend' })
    expect(last(h.sent, 'communityInviteSent')?.ok).toBe(false)
    expect(logged()).toEqual(['[communities] invite failed'])
  })
})

describe('bridge community announcements', () => {
  const v1 = 'https://socialApi.example/v1/communities'
  const v2 = 'https://socialApi.example/v2/communities'
  const page = (n: number): string => `GET ${v2}/c1/posts?offset=${(n - 1) * 10}&limit=10`
  const row = { id: 'p1', authorAddress: '0xOFFICIAL', content: 'Hello', createdAt: '2026-11-01T10:00:00Z', likesCount: 3, isLikedByUser: true, isOfficial: true }

  it('reads a page of 10 with the authors, the service’s official mark and the likes', async () => {
    serve({ [page(2)]: { posts: [row, { id: 'p2', authorAddress: '0xother', likesCount: 0 }], total: 12 } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPosts', id: 'c1', page: 2 })
    expect(h.sent).toEqual([
      {
        kind: 'communityPosts',
        id: 'c1',
        page: 2,
        total: 12,
        posts: [
          { id: 'p1', author: '0xOFFICIAL', authorAddress: '0xOFFICIAL', authorPicture: undefined, hasClaimedName: false, official: true, text: 'Hello', timestamp: Date.parse('2026-11-01T10:00:00Z'), likes: 3, likedByMe: true },
          { id: 'p2', author: '0xother', authorAddress: '0xother', authorPicture: undefined, hasClaimedName: false, official: false, text: '', timestamp: 0, likes: 0, likedByMe: false }
        ]
      }
    ])
  })

  it('reports a failed read', async () => {
    serve({ [page(1)]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityPosts', id: 'c1', page: 1 })
    expect(h.sent).toEqual([{ kind: 'communityActionFailed', id: 'c1', action: 'fetchPosts', message: 'posts read failed' }])
    expect(logged()).toEqual(['[communities] posts read failed'])
  })

  it('posts the content, then reads the first page again', async () => {
    serve({ [`POST ${v1}/c1/posts`]: {}, [page(1)]: { posts: [row], total: 1 } })
    const h = fakeCtx()
    await h.req({ kind: 'createCommunityPost', id: 'c1', content: 'Hello' })
    expect(signed).toHaveBeenCalledWith(`${v1}/c1/posts`, 'POST', { content: 'Hello' })
    expect(h.sent.map((m) => m.kind)).toEqual(['communityPostCreated', 'communityPosts'])
    expect(h.sent[0]).toEqual({ kind: 'communityPostCreated', id: 'c1', ok: true })
  })

  it('a refused post reads nothing', async () => {
    serve({ [`POST ${v1}/c1/posts`]: new Error('HTTP 401') })
    const h = fakeCtx()
    await h.req({ kind: 'createCommunityPost', id: 'c1', content: 'Hello' })
    expect(h.sent).toEqual([{ kind: 'communityPostCreated', id: 'c1', ok: false }])
    expect(logged()).toEqual(['[communities] post failed'])
  })

  it('deletes, then reads the first page again; a failed delete is reported', async () => {
    serve({ [`DELETE ${v1}/c1/posts/p1`]: {}, [page(1)]: { posts: [], total: 0 } })
    const h = fakeCtx()
    await h.req({ kind: 'deleteCommunityPost', id: 'c1', postId: 'p1' })
    expect(h.sent).toEqual([{ kind: 'communityPosts', id: 'c1', page: 1, posts: [], total: 0 }])
    serve({ [`DELETE ${v1}/c1/posts/p1`]: new Error('HTTP 403') })
    const f = fakeCtx()
    await f.req({ kind: 'deleteCommunityPost', id: 'c1', postId: 'p1' })
    expect(f.sent).toEqual([{ kind: 'communityActionFailed', id: 'c1', action: 'deletePost', postId: 'p1', message: 'HTTP 403' }])
    expect(logged()).toEqual(['[communities] post delete failed'])
  })

  it('likes with a POST and unlikes with a DELETE, and says how it went', async () => {
    serve({ [`POST ${v1}/c1/posts/p1/like`]: {}, [`DELETE ${v1}/c1/posts/p1/like`]: new Error('HTTP 500') })
    const h = fakeCtx()
    await h.req({ kind: 'likeCommunityPost', id: 'c1', postId: 'p1', like: true })
    await h.req({ kind: 'likeCommunityPost', id: 'c1', postId: 'p1', like: false })
    expect(h.sent).toEqual([
      { kind: 'communityPostLiked', id: 'c1', postId: 'p1', liked: true, ok: true },
      { kind: 'communityPostLiked', id: 'c1', postId: 'p1', liked: false, ok: false }
    ])
    expect(logged()).toEqual(['[communities] post like failed'])
  })
})

// The card's Notifications toggle: the user's opt-out for one community, on the notifications service.
describe('bridge community notifications', () => {
  const optOuts = 'https://notifications.example/subscription/opt-outs'

  it('reads whether the user receives them, and counts a failed read as receiving them', async () => {
    serve({ [`GET ${optOuts}/community/c1`]: { scope: 'community', scopeId: 'c1', optedOut: true }, [`GET ${optOuts}/community/c2`]: { optedOut: false } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityNotifications', id: 'c1' })
    await h.req({ kind: 'getCommunityNotifications', id: 'c2' })
    expect(h.sent).toEqual([
      { kind: 'communityNotifications', id: 'c1', subscribed: false },
      { kind: 'communityNotifications', id: 'c2', subscribed: true }
    ])
    serve({ [`GET ${optOuts}/community/c1`]: new Error('HTTP 500') })
    const f = fakeCtx()
    await f.req({ kind: 'getCommunityNotifications', id: 'c1' })
    expect(f.sent).toEqual([
      { kind: 'communityActionFailed', id: 'c1', action: 'checkNotifications', message: 'HTTP 500' },
      { kind: 'communityNotifications', id: 'c1', subscribed: true }
    ])
    expect(logged()).toEqual(['[communities] notifications check failed'])
  })

  it('turns them off with a POST of the opt-out and on with its DELETE', async () => {
    serve({ [`POST ${optOuts}`]: { optedOut: true }, [`DELETE ${optOuts}/community/c1`]: undefined })
    const h = fakeCtx()
    await h.req({ kind: 'setCommunityNotifications', id: 'c1', subscribed: false })
    expect(signed).toHaveBeenLastCalledWith(optOuts, 'POST', { scope: 'community', scopeId: 'c1' })
    await h.req({ kind: 'setCommunityNotifications', id: 'c1', subscribed: true })
    expect(signed).toHaveBeenLastCalledWith(`${optOuts}/community/c1`, 'DELETE')
    expect(h.sent).toEqual([
      { kind: 'communityNotifications', id: 'c1', subscribed: false },
      { kind: 'communityNotifications', id: 'c1', subscribed: true }
    ])
  })

  it('a switch that fails is reported and keeps the value it had', async () => {
    serve({ [`POST ${optOuts}`]: new Error('HTTP 500'), [`DELETE ${optOuts}/community/c1`]: new Error('HTTP 502') })
    const h = fakeCtx()
    await h.req({ kind: 'setCommunityNotifications', id: 'c1', subscribed: false })
    await h.req({ kind: 'setCommunityNotifications', id: 'c1', subscribed: true })
    expect(h.sent).toEqual([
      { kind: 'communityActionFailed', id: 'c1', action: 'unsubscribeNotifications', message: 'HTTP 500' },
      { kind: 'communityNotifications', id: 'c1', subscribed: true },
      { kind: 'communityActionFailed', id: 'c1', action: 'subscribeNotifications', message: 'HTTP 502' },
      { kind: 'communityNotifications', id: 'c1', subscribed: false }
    ])
    expect(logged()).toEqual(['[communities] unsubscribeNotifications failed', '[communities] subscribeNotifications failed'])
  })
})

describe('bridge community events', () => {
  const read = (offset: number): string => `GET https://events.example/api/events?community_id=c1&limit=20&offset=${offset}&with_connected_users=true`
  const events = (sent: SceneToPage[]) => sent.filter((m): m is Extract<SceneToPage, { kind: 'communityEvents' }> => m.kind === 'communityEvents').at(-1)

  it('reads a page signed, with who is there, and sends each event whole with the count', async () => {
    serve({
      [read(0)]: {
        events: [{ id: 'e1', name: 'Open Mic', live: true, attending: true, total_attendees: 4, x: 5, y: 6, connected_addresses: ['0xa'], community_id: 'c1', place_id: 'p1', next_start_at: '2026-01-01T10:00:00.000Z' }, { id: 'e2' }],
        total: 23
      }
    })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityEvents', id: 'c1', page: 1 })
    expect(events(h.sent)).toMatchObject({ id: 'c1', page: 1, total: 23 })
    expect(events(h.sent)?.failed).toBeUndefined()
    expect(events(h.sent)?.events[0]).toMatchObject({ id: 'e1', name: 'Open Mic', live: true, attending: true, total_attendees: 4, x: 5, y: 6, connected_addresses: ['0xa'], community_id: 'c1', place_id: 'p1', next_start_at: '2026-01-01T10:00:00.000Z' })
    expect(events(h.sent)?.events[1]).toMatchObject({ id: 'e2', name: '', live: false, attending: false, connected_addresses: [], recurrent_dates: [] })
  })

  it('reads a later page from its offset', async () => {
    serve({ [read(20)]: { events: [{ id: 'e21' }], total: 21 } })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityEvents', id: 'c1', page: 2 })
    expect(events(h.sent)).toMatchObject({ page: 2, total: 21, events: [{ id: 'e21' }] })
  })

  it('keeps the community id to one query value', async () => {
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityEvents', id: 'a&b/c', page: 1 })
    expect(signed).toHaveBeenCalledWith('https://events.example/api/events?community_id=a%26b%2Fc&limit=20&offset=0&with_connected_users=true')
    // the stub answers nothing, which is a failed read
    expect(logged()).toEqual(['[communities] events failed'])
  })

  it('answers a failed read, or one with no list, as failed', async () => {
    serve({ [read(0)]: new Error('HTTP 502') })
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityEvents', id: 'c1', page: 1 })
    expect(events(h.sent)).toEqual({ kind: 'communityEvents', id: 'c1', page: 1, events: [], total: 0, failed: true })
    serve({ [read(0)]: [] })
    await h.req({ kind: 'getCommunityEvents', id: 'c1', page: 1 })
    expect(h.sent.filter((m) => m.kind === 'communityEvents')).toHaveLength(2)
    expect(events(h.sent)?.failed).toBe(true)
    expect(logged()).toEqual(['[communities] events failed', '[communities] events failed'])
  })

  it('reads no events with the rest of the card', async () => {
    const h = fakeCtx()
    await h.req({ kind: 'getCommunityDetail', id: 'c1' })
    expect(signed.mock.calls.some(([url]) => String(url).includes('events.example'))).toBe(false)
  })
})
