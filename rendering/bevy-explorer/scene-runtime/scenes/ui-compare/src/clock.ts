// The tick count: 1 in the first tick a case renders. Everything a case shows follows from it.
export const clock = { t: 0 }

/**
 * What `scene.json` asks for beside the case: how many values a decode case is sent, and
 * whether it is to leave them unwritten (`cases/decode.ts`).
 */
export const asked: { values?: number; readOnly?: boolean } = {}

/**
 * A priority for a system that has to run before the user interface is rendered. The SDK's own
 * UI system has the priority of an ordinary system and was added first, so a system added
 * without a priority runs after it.
 */
export const BEFORE_UI = 200e3

/** The entry of `values` whose turn it is, a new one every `every` ticks. */
export function turn<T>(values: T[], every: number = 1): T {
  return values[Math.floor(clock.t / every) % values.length]
}
