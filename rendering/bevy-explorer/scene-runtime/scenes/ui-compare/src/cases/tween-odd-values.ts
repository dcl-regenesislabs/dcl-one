// Tweens, states and questions that are not what the typings allow and JavaScript does. The
// SDK makes something of each, and whatever that is, a host's native core must not change it.
// Most of the states here are the scene's own, written before it asks; the engine's are in
// `tests/tween.rs`.
//
// Every entity from a to e and l has the same tween from the second tick.
//
// 512 a  a state that is the string "1": sent as 1, and no completion to the SDK
// 513 b  a state that is `true`: the same
// 514 c  a state of 1.5: the same
// 515 d  a state of NaN
// 516 e  a state of 1, then of 2, then of 1 again: told once
// 517 f  a tween with no mode
// 518 g  a tween that is all defaults
// 519 h  a tween whose mode is none there is
// 520 i  a tween with a string for its duration, then the number, which is the same bytes
// 521 j  a frozen tween
// 522 k  no tween; asked about under names that are not entities
// 523 l  its tween deleted without a word to the engine, by the function the engine's own
//        removal of an entity calls, then made again
//
// `tweenOddEntities` is entities that are not entity numbers, each given a tween and a
// completed state under that name: the string "512" (the SDK keeps it apart from the number
// and sends both as 512) and 513.5 (sent as 513). 514 is an ordinary one beside them. The one
// that is a string has a sequence too, of one more step and restarting.
//
// `tweenOddFraction` is the fraction by itself, 512.5 beside an ordinary 513: with the string
// there, every tween is looked at whenever either of the two changes.
import {
  Entity,
  PBTween,
  PBTweenState,
  Tween,
  TweenLoop,
  TweenSequence,
  TweenState,
  TweenStateStatus,
  engine,
  tweenSystem
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, asks, entities, move } from '../tween'

const state = (entity: Entity, value: unknown) => {
  TweenState.createOrReplace(entity, value as PBTweenState)
}

export function tweenOddValues() {
  const made = entities(12)
  const [a, b, c, d, e, f, g, h, i, j, k, l] = made

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        for (const entity of [a, b, c, d, e, l]) Tween.create(entity, move(1))
        Tween.create(f, { duration: 1000, easingFunction: 0 } as PBTween)
        Tween.create(g)
        Tween.create(h, { ...move(1), mode: { $case: 'sideways', sideways: {} } } as unknown as PBTween)
        Tween.create(i, { ...move(1), duration: '1000' } as unknown as PBTween)
        Tween.create(j, Object.freeze(move(1)))
        break
      case 4:
        state(a, { state: '1', currentTime: 1 })
        state(b, { state: true, currentTime: 1 })
        state(c, { state: 1.5, currentTime: 1 })
        state(d, { state: NaN, currentTime: 1 })
        state(e, { state: 1, currentTime: 1 })
        Tween.createOrReplace(i, move(1))
        Tween.entityDeleted(l, false)
        break
      case 5:
        state(e, { state: TweenStateStatus.TS_PAUSED, currentTime: 1 })
        break
      case 6:
        state(e, { state: 1, currentTime: 1 })
        Tween.create(l, move(1))
        break
    }
  }, BEFORE_ASKING)

  asks(made)

  engine.addSystem(() => {
    const names = [undefined, null, NaN, `${k}`, k + 0.5, -k, {}, 'tween'] as unknown as Entity[]
    for (const name of names) {
      if (tweenSystem.tweenCompleted(name)) console.log(`t${clock.t} completed, asked as ${String(name)}`)
    }
  })
}

export function tweenOddEntities() {
  const [a, b, c] = entities(3)
  const odd = [`${a}`, b + 0.5] as unknown as Entity[]
  // (no `onChange` here: with a native core, one on an entity that is no number throws as the
  // tick's messages are written, which is the core's and nothing to do with tweens)

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        Tween.create(c, move(1))
        break
      case 3:
        for (const entity of odd) Tween.createOrReplace(entity, move(2))
        TweenSequence.create(odd[0], { sequence: [move(4)], loop: TweenLoop.TL_RESTART })
        break
      case 5:
        for (const entity of odd) state(entity, { state: 1, currentTime: 1 })
        break
      case 7:
        for (const entity of odd) Tween.createOrReplace(entity, move(3))
        break
      case 9:
        for (const entity of odd) state(entity, { state: 0, currentTime: 0 })
        break
      case 11:
        for (const entity of odd) state(entity, { state: 1, currentTime: 1 })
        break
      case 13:
        for (const entity of odd) Tween.deleteFrom(entity)
        break
    }
  }, BEFORE_ASKING)

  asks([a, b, c, ...odd])
}

export function tweenOddFraction() {
  const [a, b] = entities(2)
  const odd = (a + 0.5) as Entity

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        Tween.create(b, move(1))
        break
      case 3:
        Tween.createOrReplace(odd, move(2))
        break
      case 5:
        state(odd, { state: 1, currentTime: 1 })
        break
      case 7:
        Tween.createOrReplace(odd, move(3))
        break
      case 9:
        state(odd, { state: 0, currentTime: 0 })
        break
      case 11:
        state(odd, { state: 1, currentTime: 1 })
        break
      case 13:
        Tween.deleteFrom(odd)
        break
    }
  }, BEFORE_ASKING)

  asks([a, b, odd])
}
