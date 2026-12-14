import * as components from '../components'
import type { PBTween } from '../components'
import { TweenLoop, TweenStateStatus } from '../components'
import type { DeepReadonly, Entity, IEngine } from '../engine'
import { ReadWriteByteBuffer } from '../serialization/ByteBuffer'
import type { NativeTween } from './crdt/types'
import { dataCompare } from './crdt/utils'
import { getGlobal } from '../runtime/globals'
export type TweenSystem = {
  tweenCompleted(entity: Entity): boolean
}
/**
 * Avoid creating multiple tween systems
 */
const cacheTween: Map<number, TweenSystem> = new Map()
/**
 * @public
 * @returns tween helper to be used on the scene
 */
export function createTweenSystem(engine: IEngine): TweenSystem {
  if (cacheTween.has(engine._id)) {
    return cacheTween.get(engine._id)!
  }
  const Tween = components.Tween(engine)
  const TweenState = components.TweenState(engine)
  const TweenSequence = components.TweenSequence(engine)
  const cache = new Map<
    Entity,
    {
      // Used to detect new tweens for the same entity
      tween: Uint8Array
      // Trigger the isCompleted only once per tween
      completed: boolean
      // Tween has changed on this frame
      changed: boolean
    }
  >()

  // With a host's native core (`NativeTween`) the two systems below do not go through every
  // entity with a tween every tick. What each does with an entity depends on its tween, its
  // state, its sequence and the record above, and for nearly every entity in nearly every tick
  // none of those has changed and it does what it did the tick before, which by then is nothing.
  // The core, which writes and receives the three components, says which entities' tweens and
  // states can have changed, and which completed ones have a sequence; the loops below are
  // given those entities and no others, and do with each exactly what they do without a core.
  let native: NativeTween | undefined
  // this tween system's number with the core
  let asker = 0
  function nativeTween() {
    if (native) return native
    const core = Tween.__nativeCore?.()
    // it has to have all three components to know what has changed in them
    if (!core?.tween || TweenState.__nativeCore?.() !== core || TweenSequence.__nativeCore?.() !== core) {
      return undefined
    }
    const number = core.tween.asks(Tween.componentId, TweenState.componentId, TweenSequence.componentId)
    if (number === undefined) return undefined
    asker = number
    native = core.tween
    return native
  }
  // The entities to look at whatever the core says: those whose record says "changed", which
  // is for the next look to take back, and those `tweenCompleted` has just said yes about.
  const again = new Set<Entity>()
  // the entities whose record says "completed", as the core was last told
  const told = new Set<Entity>()
  // every tween is to be looked at, and has not been yet
  let lookAtAll = false

  // An entity has been looked at by one of the two systems, which may have changed its record.
  function looked(tween: NativeTween, entity: Entity) {
    const record = cache.get(entity)
    if (record?.changed) again.add(entity)
    const completed = !!record?.completed
    if (completed !== told.has(entity)) {
      if (completed) told.add(entity)
      else told.delete(entity)
      tween.completed(asker, entity, completed)
    }
  }

  // What the first system below is to look at: every tween the first time and whenever the core
  // cannot say, and otherwise the entities that have a tween among those the core names and
  // those of `again`. Its loop does nothing to one entity that depends on another, so the order
  // they come in is nothing to it.
  function* tweensToLookAt(tween: NativeTween): Iterable<[Entity, DeepReadonly<PBTween>]> {
    const touched = tween.look(asker)
    if (touched === true) lookAtAll = true
    if (lookAtAll) {
      again.clear()
      for (const each of engine.getEntitiesWith(Tween)) {
        try {
          yield each
        } finally {
          looked(tween, each[0])
        }
      }
      // not reached if looking at one throws: they are all looked at again the next time
      lookAtAll = false
      return
    }
    if (typeof touched !== 'boolean') {
      for (const entity of touched) again.add(entity as Entity)
    }
    if (again.size === 0) return
    const these = Array.from(again)
    again.clear()
    let at = 0
    try {
      for (; at < these.length; at++) {
        const entity = these[at]
        if (Tween.has(entity)) {
          yield [entity, Tween.get(entity)]
          looked(tween, entity)
        }
      }
    } finally {
      // looking at one threw: it and the rest are still to be looked at
      for (; at < these.length; at++) again.add(these[at])
    }
  }

  function isCompleted(entity: Entity) {
    // With a native core, the answers the record gives by itself are given from it alone: with
    // no record, or one that says "completed" or "changed", everything below comes to no.
    if (native) {
      const record = cache.get(entity)
      if (!record || record.completed || record.changed) return false
    }
    const tweenState = TweenState.getOrNull(entity)
    const tween = Tween.getOrNull(entity)
    const tweenCache = cache.get(entity)
    if (!tweenState || !tween || !tweenCache) return false
    /* istanbul ignore next */
    if (
      // Renderer notified that the tween is completed
      // Only consider it completed if the tween hasn't changed this frame (to avoid false positives after YOYO/sequence processing)
      ((tweenState.state === TweenStateStatus.TS_COMPLETED && !tweenCache.changed) ||
        (tweenChanged(entity) && !tweenCache.changed)) &&
      // Avoid sending isCompleted multiple times
      !tweenCache.completed
    ) {
      return true
    }
    return false
  }
  function tweenChanged(entity: Entity) {
    const currentTween = Tween.getOrNull(entity)
    const prevTween = cache.get(entity)?.tween
    /* istanbul ignore next */
    if ((currentTween && !prevTween) || (!currentTween && prevTween)) {
      return true
    }
    if (!currentTween || !prevTween) return false
    // a native core writes the value and compares it without either being done here
    const core = Tween.__nativeCore?.()
    if (core) return core.differs(Tween.componentId, entity, prevTween)
    const currentBuff = new ReadWriteByteBuffer()
    Tween.schema.serialize(currentTween, currentBuff)
    const compareResult = dataCompare(currentBuff.toBinary(), prevTween)
    return compareResult !== 0
  }

  // System to manage cache (needed for tweenSystem.tweenCompleted() to work)
  engine.addSystem(() => {
    const core = native ?? nativeTween()
    for (const [entity, tween] of core ? tweensToLookAt(core) : engine.getEntitiesWith(Tween)) {
      if (tweenChanged(entity)) {
        let written = Tween.__nativeCore?.()?.bytes(Tween.componentId, entity)
        if (!written) {
          const buffer = new ReadWriteByteBuffer()
          Tween.schema.serialize(tween, buffer)
          written = buffer.toBinary()
        }
        cache.set(entity, {
          tween: written,
          completed: false,
          changed: true
        })
        continue
      }
      const tweenCache = cache.get(entity)
      if (tweenCache) {
        tweenCache.changed = false
        if (isCompleted(entity)) {
          // set the tween completed to avoid calling this again for the same tween
          tweenCache.completed = true
        }
      }
    }
  }, Number.NEGATIVE_INFINITY)

  function initializeTweenSequenceSystem() {
    const restartTweens: (() => void)[] = []
    function backwardsTween(tween: PBTween): PBTween {
      if (tween.mode?.$case === 'move' && tween.mode.move) {
        return { ...tween, mode: { ...tween.mode, move: { start: tween.mode.move.end, end: tween.mode.move.start } } }
      }
      if (tween.mode?.$case === 'rotate' && tween.mode.rotate) {
        return {
          ...tween,
          mode: { ...tween.mode, rotate: { start: tween.mode.rotate.end, end: tween.mode.rotate.start } }
        }
      }
      if (tween.mode?.$case === 'scale' && tween.mode.scale) {
        return {
          ...tween,
          mode: { ...tween.mode, scale: { start: tween.mode.scale.end, end: tween.mode.scale.start } }
        }
      }
      if (tween.mode?.$case === 'textureMove' && tween.mode.textureMove) {
        return {
          ...tween,
          mode: { ...tween.mode, textureMove: { start: tween.mode.textureMove.end, end: tween.mode.textureMove.start } }
        }
      }
      /* istanbul ignore next */
      throw new Error('Invalid tween')
    }

    // What the system below is to look at, with a native core: of the entities with a tween,
    // those whose record says "completed" that have a sequence, which are the only ones it
    // does anything with. What it does is written to the tween component an entity at a time,
    // and sent in that order, so they come in the order the SDK goes through them all in.
    function* completedToLookAt(core: NativeTween): Iterable<[Entity, DeepReadonly<PBTween>]> {
      const acting = core.sequences(asker)
      if (acting === false) return
      if (acting === true) {
        // the core cannot say: all of them, as without it
        for (const each of engine.getEntitiesWith(Tween)) {
          try {
            yield each
          } finally {
            looked(core, each[0])
          }
        }
        return
      }
      if (acting.length === 1) {
        const entity = acting[0] as Entity
        if (Tween.has(entity)) {
          try {
            yield [entity, Tween.get(entity)]
          } finally {
            looked(core, entity)
          }
        }
        return
      }
      const these = new Set(acting)
      for (const [entity] of Tween.iterator()) {
        if (!these.has(entity)) continue
        try {
          yield [entity, Tween.get(entity)]
        } finally {
          looked(core, entity)
        }
      }
    }

    // Logic for sequence tweens
    engine.addSystem(() => {
      for (const restart of restartTweens) {
        restart()
      }
      restartTweens.length = 0
      const core = native ?? nativeTween()
      for (const [entity, tween] of core ? completedToLookAt(core) : engine.getEntitiesWith(Tween)) {
        const tweenCache = cache.get(entity)
        if (!tweenCache) continue

        // Only process tween sequences if the tween is completed
        if (tweenCache.completed) {
          const tweenSequence = TweenSequence.getOrNull(entity)
          if (!tweenSequence) continue
          const { sequence } = tweenSequence
          if (sequence && sequence.length) {
            const [nextTweenSequence, ...otherTweens] = sequence
            Tween.createOrReplace(entity, nextTweenSequence)
            const mutableTweenHelper = TweenSequence.getMutable(entity)
            mutableTweenHelper.sequence = otherTweens
            if (tweenSequence.loop === TweenLoop.TL_RESTART) {
              mutableTweenHelper.sequence.push(tween)
            }
            // Reset completed flag for the next tween in sequence
            // Mark as changed so the cache system will detect the change and reset the cache properly
            tweenCache.completed = false
            tweenCache.changed = true
          } else if (tweenSequence.loop === TweenLoop.TL_YOYO) {
            Tween.createOrReplace(entity, backwardsTween(tween))
            // Reset completed flag for the backwards tween
            // Mark as changed so the cache system will detect the change and reset the cache properly
            tweenCache.completed = false
            tweenCache.changed = true
          } else if (tweenSequence.loop === TweenLoop.TL_RESTART) {
            Tween.deleteFrom(entity)
            cache.delete(entity)
            restartTweens.push(() => {
              Tween.createOrReplace(entity, tween)
            })
          }
        }
      }
    }, Number.NEGATIVE_INFINITY)
  }

  // Some Explorers may not inject the flag and TweenSequence logic must be enabled in that case
  const enableTweenSequenceLogic = getGlobal<boolean>('ENABLE_SDK_TWEEN_SEQUENCE')
  if (enableTweenSequenceLogic !== false) initializeTweenSequenceSystem()

  const tweenSystem: TweenSystem = {
    // This event is fired only once per tween
    tweenCompleted(entity: Entity) {
      const completed = isCompleted(entity)
      // With a native core, what is said yes about is looked at when the record is next brought
      // up to date, whatever the core says. A tween or a state changed through a reference the
      // scene kept is not known to the core; this still sees it, and so the record follows.
      if (completed && native) again.add(entity)
      return completed
    }
  }
  cacheTween.set(engine._id, tweenSystem)
  return tweenSystem
}
