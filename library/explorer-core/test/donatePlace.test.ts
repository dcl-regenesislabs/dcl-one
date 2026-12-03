// The place Donate names for where the player stands (features/donate/place).
import { describe, expect, it } from 'vitest'
import { donatePlaceOf, donatePlaceOfListing, donateSceneKey } from '../features/donate/place'

describe('the place Donate names', () => {
  it('is the parcel in Genesis City, and the World by its name and the parcel stood on elsewhere', () => {
    expect(donatePlaceOf({ genesis: true, parcel: { x: -9, y: 4 }, realm: 'main' })).toEqual({ parcel: { x: -9, y: 4 } })
    expect(donatePlaceOf({ realm: 'Lorux0r.dcl.eth', parcel: { x: 0, y: 0 } })).toEqual({ world: 'lorux0r.dcl.eth', parcel: { x: 0, y: 0 } })
    expect(donatePlaceOf({ realm: 'https://worlds.example.org/world/boedo.dcl.eth/', parcel: { x: 3, y: -2 } })).toEqual({ world: 'boedo.dcl.eth', parcel: { x: 3, y: -2 } })
    expect(donatePlaceOf({ realm: 'boedo.dcl.eth' })).toEqual({ world: 'boedo.dcl.eth' })
  })

  it('is none in a preview, a local realm, or Genesis City between scenes', () => {
    expect(donatePlaceOf({ genesis: true, preview: true, parcel: { x: 0, y: 0 } })).toBeNull()
    expect(donatePlaceOf({ realm: 'http://127.0.0.1:8000', parcel: { x: 0, y: 0 } })).toBeNull()
    expect(donatePlaceOf({ genesis: true })).toBeNull()
  })

  it('is a place picked on the map by its World name alone, or else by the parcel it is based at', () => {
    expect(donatePlaceOfListing({ world_name: 'Mansion.dcl.eth', base_position: '0,0' })).toEqual({ world: 'mansion.dcl.eth' })
    expect(donatePlaceOfListing({ world_name: '', base_position: '-20,60' })).toEqual({ parcel: { x: -20, y: 60 } })
    expect(donatePlaceOfListing({ base_position: '-20,60' })).toEqual({ parcel: { x: -20, y: 60 } })
    expect(donatePlaceOfListing({ world_name: null, base_position: 'nowhere' })).toBeNull()
    expect(donatePlaceOfListing({})).toBeNull()
  })

  it('changes with the scene, not with each parcel crossed inside it, and is none where no scene is', () => {
    const at = (x: number, scene?: string) => donateSceneKey({ genesis: true, parcel: { x, y: 0 }, realm: 'main', scene })
    expect(at(0, 'bafyplaza')).toBe(at(1, 'bafyplaza'))
    expect(at(2, 'bafyother')).not.toBe(at(1, 'bafyplaza'))
    expect(at(3)).toBeNull()
    expect(donateSceneKey({ genesis: true, preview: true, parcel: { x: 0, y: 0 }, scene: 'bafypreview' })).toBeNull()
  })
})
