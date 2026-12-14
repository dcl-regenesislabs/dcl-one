// Several tweens completing in one tick, and the order of what is sent for them. The SDK goes
// through the entities with a tween in the order they were given one, and each step of a
// sequence it takes is a tween written, so the order of a tick's messages is that order. An
// entity whose tween was deleted and made again is at the end of it.
//
// The tweens are made in the order d, a, g, b, h, c, f, e, i, j, and then a's is deleted and
// made again, so that the order is neither the entities' own nor the one they complete in.
//
// 512 a  one more step, restarting           517 f  no steps, back and forth
// 513 b  one more step, restarting           518 g  no steps, restarting
// 514 c  one more step, restarting           519 h  no sequence
// 515 d  no sequence                         520 i, 521 j  one sequence between them: the very
// 516 e  two more steps, no loop                    same value, so a step either takes is gone
//                                                   for the other
//
// The engine completes all of them at 6; b alone at 10; a and c at 14; e, i and j at 18 (when
// the scene has also touched h's tween and c's sequence before the SDK gets to them); and at 22
// every one again.
import { Tween, TweenLoop, TweenSequence, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, asks, entities, logsWhatIsSent, move } from '../tween'

export function tweenOrder() {
  const made = entities(10)
  const [a, b, c, d, e, f, g, h, i, j] = made
  logsWhatIsSent(made)

  engine.addSystem(() => {
    switch (clock.t) {
      case 2: {
        for (const entity of [d, a, g, b, h, c, f, e, i, j]) Tween.create(entity, move(1 + (entity % 16)))
        for (const entity of [c, a, b]) {
          TweenSequence.create(entity, { sequence: [move(20 + (entity % 16))], loop: TweenLoop.TL_RESTART })
        }
        TweenSequence.create(e, { sequence: [move(30), move(31)] })
        TweenSequence.create(f, { sequence: [], loop: TweenLoop.TL_YOYO })
        TweenSequence.create(g, { sequence: [], loop: TweenLoop.TL_RESTART })
        const shared = { sequence: [move(40), move(41), move(42), move(43), move(44)] }
        TweenSequence.create(j, shared)
        TweenSequence.create(i, shared)
        break
      }
      case 3:
        Tween.deleteFrom(a)
        Tween.create(a, move(1))
        break
      case 18:
        Tween.getMutable(h).duration = 1500
        TweenSequence.getMutable(c)
        break
    }
  }, BEFORE_ASKING)

  // only about the two with no sequence: the rest step on the engine's word alone
  asks([d, h])
}
