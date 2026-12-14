import { describe, expect, it } from 'vitest'
import { flagJsonPayload } from '../engine/featureFlags'
import type { FeatureFlag } from '../engine/generated'

function flag(variant: string, enabled: boolean, type: string, value: string): FeatureFlag {
  return { name: 'alfa-a', on: true, variant: { name: variant, enabled, payload: { type, value } } }
}

describe('flagJsonPayload', () => {
  it('parses the JSON payload of the enabled variant of that name', () => {
    expect(flagJsonPayload(flag('config', true, 'json', '{"a":[1]}'), 'config')).toEqual({ a: [1] })
    expect(flagJsonPayload(flag('config', true, 'JSON', '"text"'), 'config')).toBe('text')
  })

  it('reads nothing from another variant or a disabled one', () => {
    expect(flagJsonPayload(flag('other', true, 'json', '{}'), 'config')).toBeNull()
    expect(flagJsonPayload(flag('Config', true, 'json', '{}'), 'config')).toBeNull()
    expect(flagJsonPayload(flag('config', false, 'json', '{}'), 'config')).toBeNull()
  })

  it('reads nothing without a flag, a variant or a payload', () => {
    expect(flagJsonPayload(undefined, 'config')).toBeNull()
    expect(flagJsonPayload({ name: 'alfa-a', on: false, variant: null }, 'config')).toBeNull()
    expect(flagJsonPayload({ name: 'alfa-a', on: true, variant: { name: 'config', enabled: true, payload: null } }, 'config')).toBeNull()
  })

  it('reads nothing from a payload that is not JSON, is empty or does not parse', () => {
    expect(flagJsonPayload(flag('config', true, 'string', '{}'), 'config')).toBeNull()
    expect(flagJsonPayload(flag('config', true, 'json', ''), 'config')).toBeNull()
    expect(flagJsonPayload(flag('config', true, 'json', '{'), 'config')).toBeNull()
  })
})
