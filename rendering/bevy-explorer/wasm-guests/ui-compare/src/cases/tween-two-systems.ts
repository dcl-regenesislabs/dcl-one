// More than one tween system. The SDK makes one for an engine and hands the same one to
// whoever asks again, which it tells by the engine's `_id`: so a second copy of `@dcl/ecs` in
// a bundle, with a list of its own, would make a second for the same engine. Here a second is
// made by asking under another `_id`, as the case starts, and a third between the sixth tick
// and the seventh. Each has its own record of every tween and its own two systems, and each
// steps a sequence when it finds a tween completed: an entity with a sequence takes as many
// steps as there are tween systems.
//
// And a second engine, with a tween system of its own and no transport: nothing of it is the
// host's, and its tweens are completed by this scene's hand. It is updated once a tick from a
// system of the first.
//
// 512 a  an ordinary tween                   515 d  no steps, restarting
// 513 b  three more steps, restarting        516 e  made at 8, when there are three systems
// 514 c  no steps, back and forth
// 517 f  no steps, restarting, and an engine that says "completed" once and nothing after it.
//        The first system deletes its tween at 5 and makes it again at 6, when the second,
//        which never saw it gone, finds the same tween with a completed state: completed, to
//        the second alone. The scene has taken the sequence away for that tick, and at 7 gives
//        it one of one step, which the second system takes, the first having only just met
//        the tween again.
import {
  Engine,
  Entity,
  PBTween,
  PBTweenState,
  Tween,
  TweenLoop,
  TweenSequence,
  TweenState,
  TweenStateStatus,
  TweenSystem,
  createTweenSystem,
  engine,
  tweenSystem
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, LAST, asks, betweenTicks, entities, logsWhatIsSent, move } from '../tween'

// An `_id` is the time its engine was made, to the millisecond: these are none any engine has.
let names = 0
function another(): TweenSystem {
  const named = engine as unknown as { _id: number }
  const id = named._id
  named._id = -++names
  const system = createTweenSystem(engine)
  named._id = id
  return system
}

export function tweenTwoSystems() {
  const made = entities(6)
  const [a, b, c, d, e, f] = made
  logsWhatIsSent(made)
  // asking again as the engine is: the one there is
  console.log(`the same again: ${createTweenSystem(engine) === tweenSystem}`)
  const second = another()
  let third: TweenSystem | undefined

  // the second engine: its entities have the same numbers, and are nothing to do with these
  const other = Engine()
  // made within a millisecond of the first, it would have the first's `_id` and be handed the
  // first's tween system, with no systems of its own: not here
  ;(other as unknown as { _id: number })._id = -1000
  const others = createTweenSystem(other)
  const OtherTween = other.getComponent(Tween.componentId) as unknown as typeof Tween
  const OtherState = other.getComponent(TweenState.componentId) as unknown as typeof TweenState
  const OtherSequence = other.getComponent(TweenSequence.componentId) as unknown as typeof TweenSequence
  const [x, y] = [other.addEntity(), other.addEntity()]
  let otherTick = 0
  other.addSystem(() => {
    otherTick += 1
    const completed = { state: TweenStateStatus.TS_COMPLETED, currentTime: 1 } as PBTweenState
    const active = { state: TweenStateStatus.TS_ACTIVE, currentTime: 0 } as PBTweenState
    switch (otherTick) {
      case 2:
        OtherTween.create(x, move(1))
        OtherTween.create(y, move(1))
        OtherSequence.create(y, { sequence: [move(2)], loop: TweenLoop.TL_YOYO })
        break
      case 5:
      case 11:
        OtherState.createOrReplace(x, completed)
        OtherState.createOrReplace(y, completed)
        break
      case 6:
      case 12:
        OtherState.createOrReplace(x, active)
        OtherState.createOrReplace(y, active)
        break
      case 8:
        OtherTween.createOrReplace(x, move(3))
        break
    }
    for (const entity of [x, y]) {
      const tween = OtherTween.getOrNull(entity) as PBTween | null
      const end = (tween?.mode as any)?.move?.end?.x
      if (others.tweenCompleted(entity)) console.log(`other t${otherTick} completed ${entity}`)
      console.log(`other t${otherTick} ${entity} moves to ${end}`)
    }
  })
  engine.addSystem(() => {
    void other.update(1)
  })

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        for (const entity of [a, b, c, d]) Tween.create(entity, move(1))
        TweenSequence.create(b, { sequence: [move(2), move(3), move(4)], loop: TweenLoop.TL_RESTART })
        TweenSequence.create(c, { sequence: [], loop: TweenLoop.TL_YOYO })
        TweenSequence.create(d, { sequence: [], loop: TweenLoop.TL_RESTART })
        Tween.create(f, move(1))
        TweenSequence.create(f, { sequence: [], loop: TweenLoop.TL_RESTART })
        break
      case 7:
        TweenSequence.create(f, { sequence: [move(9)] })
        break
      case 6:
        TweenSequence.deleteFrom(f)
        // a system added while the systems run moves them about
        betweenTicks(() => {
          third = another()
          asks(askedAbout, third, ', by the third')
        })
        break
      case 8:
        Tween.create(e, move(1))
        break
    }
  }, BEFORE_ASKING)

  // (nobody asks about c or f: each system steps them on the engine's word alone)
  const askedAbout = made.filter((entity) => entity !== c && entity !== f)
  asks(askedAbout)
  asks(askedAbout, second, ', by the second')

  engine.addSystem(() => {
    const ask = (entity: Entity) => {
      const answers = [tweenSystem, second, third].map((system) => (system ? system.tweenCompleted(entity) : '-'))
      if (answers.includes(true)) console.log(`t${clock.t} last of all ${entity}: ${answers.join(' ')}`)
    }
    askedAbout.forEach(ask)
  }, LAST)
}
