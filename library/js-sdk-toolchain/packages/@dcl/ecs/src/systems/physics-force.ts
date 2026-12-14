import * as components from '../components'
import type { Entity, IEngine } from '../engine'
import type { Vector3Type } from '../schemas'
import { Vector3, createTimers } from '../runtime/helpers'
import { KnockbackFalloff, magnitudeAndOptions, pushField } from './physics-impulse'
import type { PushField, PushOptions } from './physics-impulse'

/**
 * @internal
 */
export interface PhysicsForceHelper {
  applyForceToPlayer(
    source: Entity,
    vector: Vector3Type,
    magnitudeOrOptions?: number | PushOptions,
    options?: PushOptions
  ): void
  removeForceFromPlayer(source: Entity): void
  applyForceToPlayerForDuration(
    source: Entity,
    duration: number,
    vector: Vector3Type,
    magnitudeOrOptions?: number | PushOptions,
    options?: PushOptions
  ): void
  applyRepulsionForceToPlayer(
    source: Entity,
    fromPosition: Vector3Type,
    magnitude: number,
    radius?: number,
    falloff?: KnockbackFalloff
  ): void
}

/** @internal */
export function createPhysicsForceHelper(engine: IEngine): PhysicsForceHelper {
  const PhysicsCombinedForce = components.PhysicsCombinedForce(engine)
  const Transform = components.Transform(engine)

  const timers = createTimers(engine)
  const durationTimers = new Map<Entity, number>()
  // Key = source entity producing the force (not the target); all forces target PlayerEntity.
  const forceSources = new Map<Entity, { vector: Vector3Type; field: PushField }>()
  const repulsionSources = new Map<
    Entity,
    { fromPosition: Vector3Type; magnitude: number; radius: number; falloff: KnockbackFalloff }
  >()
  let lastWritten: Record<PushField, Vector3Type> | null = null
  const ZERO: Vector3Type = { x: 0, y: 0, z: 0 }

  function recalcForce(): void {
    if (forceSources.size === 0) {
      if (PhysicsCombinedForce.has(engine.PlayerEntity)) {
        PhysicsCombinedForce.deleteFrom(engine.PlayerEntity)
      }
      lastWritten = null
      return
    }

    const current = PhysicsCombinedForce.getOrNull(engine.PlayerEntity)
    if (current && lastWritten) {
      const found = { vector: current.vector ?? ZERO, physicsVector: current.physicsVector ?? ZERO }
      if (
        !Vector3.equals(found.vector, lastWritten.vector) ||
        !Vector3.equals(found.physicsVector, lastWritten.physicsVector)
      ) {
        console.error(
          'PBPhysicsCombinedForce was modified externally.',
          'Expected:',
          lastWritten,
          'Found:',
          found,
          '-- overwriting with local state.'
        )
      }
    }

    // each style is summed apart, and written only when it has a source
    const sum: Record<PushField, Vector3Type> = { vector: ZERO, physicsVector: ZERO }
    const has: Record<PushField, boolean> = { vector: false, physicsVector: false }
    for (const { vector, field } of forceSources.values()) {
      sum[field] = Vector3.add(sum[field], vector)
      has[field] = true
    }

    PhysicsCombinedForce.createOrReplace(engine.PlayerEntity, {
      vector: has.vector ? sum.vector : undefined,
      physicsVector: has.physicsVector ? sum.physicsVector : undefined
    })
    lastWritten = sum
  }

  function applyForceToPlayer(
    source: Entity,
    vector: Vector3Type,
    magnitudeOrOptions?: number | PushOptions,
    pushOptions?: PushOptions
  ): void {
    const [magnitude, options] = magnitudeAndOptions(magnitudeOrOptions, pushOptions)
    let finalVector: Vector3Type
    if (Vector3.equalsToFloats(vector, 0, 0, 0)) return

    if (typeof magnitude === 'number') {
      finalVector = Vector3.scale(Vector3.normalize(vector), magnitude)
    } else {
      finalVector = vector
    }

    forceSources.set(source, { vector: finalVector, field: pushField(options) })
    recalcForce()
  }

  function removeForceFromPlayer(source: Entity): void {
    repulsionSources.delete(source)
    const timerId = durationTimers.get(source)
    if (timerId !== undefined) {
      timers.clearTimeout(timerId)
      durationTimers.delete(source)
    }
    if (!forceSources.has(source)) return
    forceSources.delete(source)
    recalcForce()
  }

  function scheduleForceDuration(source: Entity, seconds: number): void {
    const existing = durationTimers.get(source)
    if (existing !== undefined) {
      timers.clearTimeout(existing)
    }

    const timerId = timers.setTimeout(() => {
      durationTimers.delete(source)
      removeForceFromPlayer(source)
    }, seconds * 1000)
    durationTimers.set(source, timerId)
  }

  function applyForceToPlayerForDuration(
    source: Entity,
    duration: number,
    vector: Vector3Type,
    magnitudeOrOptions?: number | PushOptions,
    options?: PushOptions
  ): void {
    applyForceToPlayer(source, vector, magnitudeOrOptions, options)
    scheduleForceDuration(source, duration)
  }

  function computeRepulsionVector(
    fromPosition: Vector3Type,
    magnitude: number,
    radius: number,
    falloff: KnockbackFalloff
  ): Vector3Type | null {
    const diff = Vector3.subtract(Transform.get(engine.PlayerEntity).position, fromPosition)

    if (Vector3.equalsToFloats(diff, 0, 0, 0)) return { x: 0, y: magnitude, z: 0 }

    // Fast path: default params — no need to compute distance
    if (radius === Infinity && falloff === KnockbackFalloff.CONSTANT) {
      return Vector3.scale(Vector3.normalize(diff), magnitude)
    }

    const distance = Vector3.length(diff)
    if (distance > radius) return null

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

    if (effectiveMagnitude === 0) return null

    // normalize(diff) * effectiveMagnitude in one step
    return Vector3.scale(diff, effectiveMagnitude / distance)
  }

  function applyRepulsionForceToPlayer(
    source: Entity,
    fromPosition: Vector3Type,
    magnitude: number,
    radius: number = Infinity,
    falloff: KnockbackFalloff = KnockbackFalloff.CONSTANT
  ): void {
    repulsionSources.set(source, { fromPosition, magnitude, radius, falloff })

    const vector = computeRepulsionVector(fromPosition, magnitude, radius, falloff)
    if (vector) {
      forceSources.set(source, { vector, field: 'vector' })
    } else {
      forceSources.delete(source)
    }
    recalcForce()
  }

  // Background system: recalculate repulsion vectors and clean up stale forces every tick.
  // Stale forces can appear when CRDT sync from another client writes PhysicsCombinedForce
  // externally (entity-1 ambiguity: each client interprets entity 1 as its own player).
  engine.addSystem(() => {
    // Repulsion forces need per-tick direction recalculation as the player moves
    if (repulsionSources.size > 0) {
      for (const [source, { fromPosition, magnitude, radius, falloff }] of repulsionSources) {
        const vector = computeRepulsionVector(fromPosition, magnitude, radius, falloff)
        if (vector) {
          forceSources.set(source, { vector, field: 'vector' })
        } else {
          forceSources.delete(source)
        }
      }
      recalcForce()
      return
    }

    // No local sources — clean up any externally-created component (e.g. from CRDT sync)
    if (forceSources.size === 0 && PhysicsCombinedForce.has(engine.PlayerEntity)) {
      PhysicsCombinedForce.deleteFrom(engine.PlayerEntity)
      lastWritten = null
    }
  })

  return { applyForceToPlayer, removeForceFromPlayer, applyForceToPlayerForDuration, applyRepulsionForceToPlayer }
}
