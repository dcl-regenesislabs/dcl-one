import type { FeatureFlag } from './generated'

/** A flag's parsed JSON payload, read as the engine reads one (`FeatureFlags::payload`): only from
 *  the enabled variant of that name. Null without a JSON payload that parses. */
export function flagJsonPayload(flag: FeatureFlag | undefined, variant: string): unknown {
  const served = flag?.variant
  const payload = served?.enabled === true && served.name === variant ? served.payload : null
  if (payload == null || payload.type.toLowerCase() !== 'json' || payload.value === '') return null
  try {
    return JSON.parse(payload.value) as unknown
  } catch {
    return null
  }
}
