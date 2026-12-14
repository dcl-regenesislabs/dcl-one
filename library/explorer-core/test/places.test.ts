import { describe, it, expect } from 'vitest'
import { placeCardClicked, placeJumpedIn } from '../features/lobby/lobbyAnalytics'
import { placeAnalytics } from '../features/places/placesAnalytics'
import { pending } from '../lib/analytics'
import {
  placeCoords,
  placeCreator,
  placePlayers,
  placeRating,
  placeTeleport,
  type DiscoverPlace
} from '../features/places/placesApi'

// A genesis-city parcel place (base_position set, votes present).
const parcelPlace: DiscoverPlace = {
  id: 'p1',
  title: 'Genesis Plaza',
  description: 'The heart of Decentraland',
  image: 'https://img/genesis.png',
  positions: ['-3,-2', '-3,-1'],
  base_position: '-3,-2',
  owner: '0xabc',
  contact_name: 'DCL Foundation',
  categories: ['poi', 'social'],
  likes: 90,
  dislikes: 10,
  user_count: 142,
  user_name: 'DCL'
}

// A world (off-atlas realm).
const worldPlace: DiscoverPlace = {
  id: 'w1',
  title: 'Bloom Garden',
  description: 'A world',
  image: '',
  positions: ['0,0'],
  owner: null,
  world: true,
  world_name: 'limmagarden.dcl.eth'
}

describe('place analytics', () => {
  it.each([null, undefined])('tracks a public place whose title is %s', (title) => {
    // The Places transport may return a missing title despite the declared response type.
    const place = { ...parcelPlace, title } as unknown as DiscoverPlace
    expect(placeAnalytics(place)).toMatchObject({ place_id: 'p1', place_name: '' })
    const before = pending().length
    placeCardClicked(place, 'recent')
    placeJumpedIn(place, 'recent')
    expect(pending().slice(before)).toMatchObject([
      { event: 'place_card_clicked', properties: { place_id: 'p1', place_name: '', source: 'lobby' } },
      { event: 'place_jumped_in', properties: { place_id: 'p1', place_name: '', source: 'lobby' } }
    ])
  })

  it('limits public titles everywhere, including a multibyte character at the boundary', () => {
    const boundedTitle = 'a'.repeat(99) + '🪐'
    const place = { ...parcelPlace, title: boundedTitle + 'b'.repeat(1_000) }
    expect(placeAnalytics(place)).toMatchObject({ place_id: 'p1', place_name: boundedTitle, place_coords: '-3,-2' })
    expect(placeAnalytics(parcelPlace).place_name).toBe(parcelPlace.title)
    const before = pending().length
    placeCardClicked(place, 'recent')
    placeJumpedIn(place, 'recent')
    expect(pending().slice(before)).toMatchObject([
      { event: 'place_card_clicked', properties: { place_id: 'p1', place_name: boundedTitle, source: 'lobby' } },
      { event: 'place_jumped_in', properties: { place_id: 'p1', place_name: boundedTitle, source: 'lobby' } }
    ])
  })
})

describe('placeCoords', () => {
  it('returns the base_position for a parcel place', () => {
    expect(placeCoords(parcelPlace)).toBe('-3,-2')
  })
  it('falls back to the first position when base_position is absent', () => {
    expect(placeCoords({ ...parcelPlace, base_position: undefined })).toBe('-3,-2')
  })
  it('returns the world_name for a world', () => {
    expect(placeCoords(worldPlace)).toBe('limmagarden.dcl.eth')
  })
})

describe('placeRating', () => {
  it('shows the catalogue share, not likes over all votes', () => {
    // Genesis Plaza on the catalogue: 410 likes and 18 dislikes, of which the qualifying votes give 0.9818182.
    expect(placeRating({ ...parcelPlace, likes: 410, dislikes: 18, like_rate: 0.9818182 })).toBe(98)
  })
  it('omits the rating when the catalogue has no share, whatever the raw counts', () => {
    expect(placeRating(parcelPlace)).toBeUndefined()
    expect(placeRating({ ...parcelPlace, like_rate: null })).toBeUndefined()
  })
  it.each([['0.25', 25], [0, 0], [1, 100], ['NaN', undefined], [1.01, undefined], [-0.1, undefined], [' ', undefined]] as const)('reads the catalogue share %j as %j', (like_rate, expected) => {
    expect(placeRating({ ...worldPlace, like_rate })).toBe(expected)
  })
})

describe('placePlayers', () => {
  it('returns user_count', () => {
    expect(placePlayers(parcelPlace)).toBe(142)
  })
  it('defaults to 0 when absent', () => {
    expect(placePlayers(worldPlace)).toBe(0)
  })
})

describe('placeCreator', () => {
  it('prefers user_name, then contact_name, then owner', () => {
    expect(placeCreator(parcelPlace)).toBe('DCL')
    expect(placeCreator({ ...parcelPlace, user_name: undefined })).toBe('DCL Foundation')
    expect(placeCreator({ ...parcelPlace, user_name: undefined, contact_name: undefined })).toBe('0xabc')
  })
  it('returns empty string when nothing is set', () => {
    expect(placeCreator(worldPlace)).toBe('')
  })
})

describe('placeTeleport', () => {
  it('returns a parcel target parsed from base_position', () => {
    expect(placeTeleport(parcelPlace)).toEqual({ kind: 'parcel', x: -3, y: -2 })
  })
  it('returns a world target for a world', () => {
    expect(placeTeleport(worldPlace)).toEqual({ kind: 'world', realm: 'limmagarden.dcl.eth' })
  })
  it('returns null for a world without a name', () => {
    expect(placeTeleport({ ...worldPlace, world_name: undefined })).toBeNull()
  })
  it('returns null when no coordinate is parseable', () => {
    expect(placeTeleport({ ...parcelPlace, base_position: 'not-a-coord', positions: [] })).toBeNull()
    expect(placeTeleport({ ...parcelPlace, base_position: undefined, positions: [] })).toBeNull()
  })
})
