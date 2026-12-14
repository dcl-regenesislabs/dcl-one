// One tween at a time, and when `tweenSystem.tweenCompleted` says yes about it. The ticks here
// are half of it; the other half is the states the engine says, in `tests/tween.rs` beside each
// entity below.
//
// The SDK answers from two things: the entity's `TweenState` as it is at that moment, and a
// record of its own, brought up to date once a tick by a system that runs after a scene's
// ordinary ones. So an ordinary system hears "yes" in the tick the completed state arrives, and
// a system that runs last never does: by then the record says it has been told.
//
// 512 a  an ordinary tween: active, then completed
// 513 b  a second tween made while the first one's completed state still stands: the SDK takes
//        that state for the second's, silently, and its real completion is never told
// 514 c  the same, with an engine that says "active" the tick after: told
// 515 d  completed by the scene's own hand, written before it asks
// 516 e  its completed state arrives before it has a tween
// 517 f  never has a tween, and has a state all the same
// 518 g  replaced after it completed by a tween of the same bytes: never told again
// 519 h  made by a system that runs last
// 520 i  completes in the tick after it was made: never told
// 521 j  completed by the scene's own hand after the ordinary systems asked: never told
// 522 k  paused, then active, then completed
// 523 l to 527 p  completed states as an engine could write them and none does: the number in
//        two bytes; the fields in the other order; `state` twice, of which the second counts
//        (active then completed for n, completed then paused for o, which is not told); and a
//        field there is none of after it
// 528 q  an empty sequence and no loop, the only sequence there is here: its tween completes,
//        is deleted three ticks on, and made again
import { Entity, TweenSequence, TweenState, TweenStateStatus, Tween, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, LAST, asks, entities, move } from '../tween'

export function tweenOne() {
  const made = entities(17)
  const [a, b, c, d, e, _f, g, h, i, j, k, l, m, n, o, p, q] = made
  const completed = (entity: Entity) => {
    TweenState.createOrReplace(entity, { state: TweenStateStatus.TS_COMPLETED, currentTime: 1 })
  }

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        for (const entity of [a, b, c, d, g, j, k, l, m, n, o, p, q]) Tween.create(entity, move(1))
        TweenSequence.create(q, { sequence: [] })
        break
      case 4:
        Tween.create(i, move(1))
        break
      case 5:
        completed(d)
        break
      case 6:
        Tween.create(e, move(1))
        break
      case 8:
        Tween.createOrReplace(b, move(2))
        Tween.createOrReplace(c, move(2))
        Tween.createOrReplace(g, move(1))
        break
      case 9:
        Tween.deleteFrom(q)
        break
      case 11:
        Tween.create(q, move(1))
        break
    }
  }, BEFORE_ASKING)

  asks(made)

  // after the ordinary systems have asked, and before the SDK's own
  engine.addSystem(() => {
    if (clock.t === 7) completed(j)
  })

  engine.addSystem(() => {
    if (clock.t === 3) Tween.create(h, move(1))
  }, LAST)
}
