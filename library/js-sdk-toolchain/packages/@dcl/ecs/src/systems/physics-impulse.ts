import * as components from '../components'
import type { IEngine } from '../engine'
import type { Vector3Type } from '../schemas'
import { Vector3 } from '../runtime/helpers'

/**
 * @public
 * Falloff mode for knockback force over distance.
 */
export enum KnockbackFalloff {
  /** Same force at any distance within radius */
  CONSTANT = 0,
  /** Smooth linear decrease to 0 at radius edge: F = magnitude * (1 - distance / radius) */
  LINEAR = 1,
  /** Sharp drop-off, physically realistic: F = magnitude / (distance^2 + 1) */
  INVERSE_SQUARE = 2
}

/**
 * @public
 * How a push on the player acts.
 */
export interface PushOptions {
  /**
   * Under the legacy push rules (the default), the ones deployed scenes rely on: an impulse adds to a push velocity
   * of its own that fades over time, and a force's vertical part acts against gravity. `false`: a push that changes
   * the player's velocity as a physical one would, alongside gravity. An explorer that does not read the physics
   * pushes applies only legacy ones.
   */
  legacy?: boolean
}

/** @internal */
export type PushField = 'vector' | 'physicsVector'

/** @internal */
export function pushField(options?: PushOptions): PushField {
  return options?.legacy === false ? 'physicsVector' : 'vector'
}

/** @internal the magnitude and options of a call whose magnitude may be left out */
export function magnitudeAndOptions(
  magnitudeOrOptions?: number | PushOptions,
  options?: PushOptions
): [number | undefined, PushOptions | undefined] {
  return typeof magnitudeOrOptions === 'number'
    ? [magnitudeOrOptions, options]
    : [undefined, magnitudeOrOptions ?? options]
}

/**
 * @internal
 */
export interface PhysicsImpulseHelper {
  applyImpulseToPlayer(vector: Vector3Type, magnitudeOrOptions?: number | PushOptions, options?: PushOptions): void
  applyKnockbackToPlayer(
    fromPosition: Vector3Type,
    magnitude: number,
    radius?: number,
    falloff?: KnockbackFalloff
  ): void
}

/** @internal */
export function createPhysicsImpulseHelper(engine: IEngine): PhysicsImpulseHelper {
  const PhysicsCombinedImpulse = components.PhysicsCombinedImpulse(engine)
  const Transform = components.Transform(engine)
  const EngineInfo = components.EngineInfo(engine)

  let impulseEventId = 0
  let lastWrittenEventId = 0
  let lastWrittenTick = -1

  function applyImpulseToPlayer(
    vector: Vector3Type,
    magnitudeOrOptions?: number | PushOptions,
    pushOptions?: PushOptions
  ): void {
    const [magnitude, options] = magnitudeAndOptions(magnitudeOrOptions, pushOptions)
    const field = pushField(options)
    let finalVector: Vector3Type

    if (typeof magnitude === 'number') {
      if (Vector3.equalsToFloats(vector, 0, 0, 0)) return
      finalVector = Vector3.scale(Vector3.normalize(vector), magnitude)
    } else {
      if (Vector3.equalsToFloats(vector, 0, 0, 0)) return
      finalVector = vector
    }

    const currentTick = EngineInfo.getOrNull(engine.RootEntity)?.tickNumber ?? 0
    const existing = PhysicsCombinedImpulse.getOrNull(engine.PlayerEntity)

    if (existing && existing.eventId !== lastWrittenEventId && lastWrittenEventId !== 0) {
      throw new Error(
        'PBPhysicsCombinedImpulse was modified outside Physics helper. ' +
          'Do not mix direct component access with Physics.applyImpulseToPlayer().'
      )
    }

    // the impulses of one tick add up, each style apart
    const tickSoFar = lastWrittenTick === currentTick ? existing : null
    if (tickSoFar) {
      finalVector = Vector3.add(tickSoFar[field] ?? { x: 0, y: 0, z: 0 }, finalVector)
    } else {
      lastWrittenEventId = ++impulseEventId
    }

    lastWrittenTick = currentTick

    const value = { vector: tickSoFar?.vector, physicsVector: tickSoFar?.physicsVector, eventId: lastWrittenEventId }
    value[field] = finalVector
    PhysicsCombinedImpulse.createOrReplace(engine.PlayerEntity, value)
  }

  function applyKnockbackToPlayer(
    fromPosition: Vector3Type,
    magnitude: number,
    radius: number = Infinity,
    falloff: KnockbackFalloff = KnockbackFalloff.CONSTANT
  ): void {
    const diff = Vector3.subtract(Transform.get(engine.PlayerEntity).position, fromPosition)

    if (Vector3.equalsToFloats(diff, 0, 0, 0)) {
      applyImpulseToPlayer({ x: 0, y: magnitude, z: 0 })
      return
    }

    // Fast path: default params — no need to compute distance
    if (radius === Infinity && falloff === KnockbackFalloff.CONSTANT) {
      applyImpulseToPlayer(Vector3.scale(Vector3.normalize(diff), magnitude))
      return
    }

    const distance = Vector3.length(diff)
    if (distance > radius) return

    let effectiveMagnitude: number
    switch (falloff) {
      case KnockbackFalloff.LINEAR:
        effectiveMagnitude = magnitude * (1 - distance / radius)
        break
      case KnockbackFalloff.INVERSE_SQUARE:
        effectiveMagnitude = magnitude / (distance * distance + 1)
        break
      case KnockbackFalloff.CONSTANT:
      default:
        effectiveMagnitude = magnitude
        break
    }

    // normalize(diff) * effectiveMagnitude in one step
    applyImpulseToPlayer(Vector3.scale(diff, effectiveMagnitude / distance))
  }

  return { applyImpulseToPlayer, applyKnockbackToPlayer }
}
