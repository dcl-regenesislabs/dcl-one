import { describe, expect, it } from 'vitest'
import type { FeatureFlag } from '../engine/generated'
import { LOBBY_BACKGROUNDS_FLAG, offeredStagePresets } from '../engine/lobbyStage'

const ALL = ['game-world', 'halloween-2026', 'holidays-2026']

function served(value: string, variant = 'config', enabled = true, type = 'json'): FeatureFlag {
  return { name: LOBBY_BACKGROUNDS_FLAG, on: true, variant: { name: variant, enabled, payload: { type, value } } }
}

const config = (fields: { default?: unknown; available?: unknown }): FeatureFlag => served(JSON.stringify(fields))

describe('the lobby looks a session offers', () => {
  it('offers every look in order without a config', () => {
    expect(offeredStagePresets(undefined)).toEqual(ALL)
    expect(offeredStagePresets({ name: LOBBY_BACKGROUNDS_FLAG, on: false, variant: null })).toEqual(ALL)
    expect(offeredStagePresets(served('{}'))).toEqual(ALL)
    expect(offeredStagePresets(config({ default: null, available: null }))).toEqual(ALL)
  })

  it('offers the served payload: Holidays first, Halloween hidden', () => {
    expect(offeredStagePresets(served('{"default": "Holidays 2026", "available": ["Holidays 2026", "Game World"]}'))).toEqual(['holidays-2026', 'game-world'])
  })

  it('keeps only the available looks, in their own order', () => {
    expect(offeredStagePresets(config({ available: ['Holidays 2026', 'Game World'] }))).toEqual(['game-world', 'holidays-2026'])
  })

  it('skips available names that are not looks', () => {
    expect(offeredStagePresets(config({ available: ['Halloween 2026', 'Unknown'] }))).toEqual(['halloween-2026'])
  })

  it('offers every look when no available name is a look, or none is named', () => {
    expect(offeredStagePresets(config({ available: ['Unknown'] }))).toEqual(ALL)
    expect(offeredStagePresets(config({ available: [] }))).toEqual(ALL)
    expect(offeredStagePresets(config({ available: [null] }))).toEqual(ALL)
  })

  it('moves the default first and keeps the order of the rest', () => {
    expect(offeredStagePresets(config({ default: 'Holidays 2026' }))).toEqual(['holidays-2026', 'game-world', 'halloween-2026'])
    expect(offeredStagePresets(config({ default: 'Holidays 2026', available: ['Halloween 2026', 'Holidays 2026'] }))).toEqual(['holidays-2026', 'halloween-2026'])
  })

  it('keeps the order when the default is not on offer', () => {
    expect(offeredStagePresets(config({ default: 'Game World', available: ['Halloween 2026', 'Holidays 2026'] }))).toEqual(['halloween-2026', 'holidays-2026'])
    expect(offeredStagePresets(config({ default: '', available: ['Halloween 2026', 'Holidays 2026'] }))).toEqual(['halloween-2026', 'holidays-2026'])
  })

  it('matches names exactly', () => {
    expect(offeredStagePresets(config({ default: 'holidays 2026', available: ['Halloween 2026 ', 'Holidays 2026'] }))).toEqual(['holidays-2026'])
  })

  it('finds the payload keys whatever their case, and reads a number or boolean as a name', () => {
    expect(offeredStagePresets(served('{"Default":"Holidays 2026","AVAILABLE":["Game World",null,7,true,"Holidays 2026"]}'))).toEqual(['holidays-2026', 'game-world'])
    expect(offeredStagePresets(served('{"default":"Halloween 2026","Default":"Holidays 2026"}'))).toEqual(['halloween-2026', 'game-world', 'holidays-2026'])
  })

  it('takes a payload of another shape as no config', () => {
    for (const value of ['null', '[]', '"Holidays 2026"', '{"available":"Holidays 2026"}', '{"available":[["Holidays 2026"]]}', '{"default":{"name":"Holidays 2026"}}', '{']) {
      expect(offeredStagePresets(served(value)), value).toEqual(ALL)
    }
  })

  it('reads only the enabled config variant with a JSON payload', () => {
    const value = '{"available":["Holidays 2026"]}'
    expect(offeredStagePresets(served(value))).toEqual(['holidays-2026'])
    expect(offeredStagePresets(served(value, 'config', true, 'JSON'))).toEqual(['holidays-2026'])
    expect(offeredStagePresets(served(value, 'config', false))).toEqual(ALL)
    expect(offeredStagePresets(served(value, 'disabled', false))).toEqual(ALL)
    expect(offeredStagePresets(served(value, 'Config'))).toEqual(ALL)
    expect(offeredStagePresets(served(value, 'config', true, 'string'))).toEqual(ALL)
    expect(offeredStagePresets({ name: LOBBY_BACKGROUNDS_FLAG, on: true, variant: { name: 'config', enabled: true, payload: null } })).toEqual(ALL)
  })
})
