// A component of the scene's own that is defined after the engine has its transport, and so,
// in the guest, after the native core has arrived: importing `@dcl/sdk` is what gives the
// engine its transport, and this file is loaded after it for importing it. (Every other
// component of the cases is defined before: a bundle loads a scene's modules first.) A library
// that defines its components when the SDK starts it, as the Creator Hub's asset packs do, is
// in the same place.
//
// So `main.ts` imports the case that uses this after every other.
import '@dcl/sdk'
import { Schemas, engine } from '@dcl/sdk/ecs'
import * as EngineApi from '~system/EngineApi'

/** `{ n }`: 2296. */
export const Late = engine.defineComponent('stores::vfnob', { n: Schemas.Int })

/**
 * Whether the core answered a query of it from the moment it was defined (`store-which.ts`).
 * A component is also offered to the core as a tick's messages are written, but not in every
 * scene: not in one that has another transport beside the engine's.
 */
export const lateAtOnce = (EngineApi as { ecs?: { store?: { query(components: unknown[]): unknown } } }).ecs?.store?.query([Late]) !== undefined
