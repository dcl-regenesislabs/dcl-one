// Sequences of tweens. The engine has no part in a sequence: when the SDK finds a tween
// completed on an entity with a `TweenSequence`, it puts the next step in the tween's place
// itself, and what it writes is in what the tick sends. The completions are the engine's to
// say, in `tests/tween.rs`: every four ticks from the sixth for most entities here, with
// "active" the tick after each, as an engine that has taken the new tween says.
//
// Every entity starts at the second tick with a tween that moves to 1.
//
// 512 a  two more steps and no loop: afterwards its sequence is empty and its tween stays
// 513 b  two more steps, restarting: each tween that completes goes to the end of the sequence
// 514 c  one more step, then back and forth over the last
// 515 d  three more steps and an engine that says "completed" once and nothing after it: the
//        SDK takes that state for every step in turn and runs through them two ticks apart
// 516 e  no steps, back and forth: a move
// 517 f  a rotation
// 518 g  a scale
// 519 h  a texture move
// 520 i  no steps, restarting: the tween is deleted, and made again in the next tick
// 521 j  no steps and no loop: nothing
// 522 k  given its sequence three ticks after the tween completed: it steps at once
// 523 l  its sequence replaced by another after the first step
// 524 m  its sequence deleted after the first step
// 525 n  restarting with no steps, and the scene makes another tween in the tick between the
//        delete and the remake: the remake replaces it
// 526 o  a loop that is none of the two
// 527 p  its tween replaced by the scene while a step is active
// 528 q  back and forth over a move that faces its direction
// 529 r  one more step; then its tween is deleted, and made again the same two ticks on with a
//        new step to take: it takes it at once, on the strength of the completion before
// 530 s  restarting with one step that is the tween it starts with: the same bytes every time
// 531 t  no sequence when it completes; at 9 the scene replaces its tween and gives it a
//        sequence in the one tick: no step is due until the new tween completes
// 532 u  one more step, and completed at 12 by the scene's own hand, with nobody asking about
//        it: the step is taken in that tick
// 533 v to 537 z  one more step each, nobody asking, and completed at 6 by states as an engine
//        could write them and none does: the number in two bytes; the fields in the other
//        order; `state` twice, of which the second counts (active then completed for x,
//        completed then paused for y, which takes no step); and a field there is none of
//        after it
import {
  EasingFunction,
  Entity,
  PBTween,
  Tween,
  TweenLoop,
  TweenSequence,
  TweenState,
  TweenStateStatus,
  engine
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, asks, entities, logsWhatIsSent, move } from '../tween'

const linear = { duration: 1000, easingFunction: EasingFunction.EF_LINEAR }

export function tweenSequences() {
  const made = entities(26)
  const [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, r, s, t, u, v, w, x, y, z] = made
  logsWhatIsSent(made)
  const sequence = (entity: Entity, steps: PBTween[], loop?: TweenLoop) => {
    TweenSequence.create(entity, { sequence: steps, loop })
  }

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        for (const entity of made) {
          if (![f, g, h, q].includes(entity)) Tween.create(entity, move(1))
        }
        Tween.create(f, {
          ...linear,
          mode: Tween.Mode.Rotate({ start: { x: 0, y: 0, z: 0, w: 1 }, end: { x: 0, y: 1, z: 0, w: 0 } })
        })
        Tween.create(g, {
          ...linear,
          mode: Tween.Mode.Scale({ start: { x: 1, y: 1, z: 1 }, end: { x: 2, y: 2, z: 2 } })
        })
        Tween.create(h, {
          ...linear,
          mode: Tween.Mode.TextureMove({ start: { x: 0, y: 0 }, end: { x: 1, y: 0.5 } })
        })
        Tween.create(q, {
          ...linear,
          mode: Tween.Mode.Move({ start: { x: 0, y: 0, z: 0 }, end: { x: 4, y: 0, z: 0 }, faceDirection: true })
        })
        sequence(a, [move(2), move(3)])
        sequence(b, [move(2), move(3)], TweenLoop.TL_RESTART)
        sequence(c, [move(2)], TweenLoop.TL_YOYO)
        sequence(d, [move(2), move(3), move(4)])
        for (const entity of [e, f, g, h, q]) sequence(entity, [], TweenLoop.TL_YOYO)
        sequence(i, [], TweenLoop.TL_RESTART)
        sequence(j, [])
        sequence(l, [move(2), move(3), move(4)])
        sequence(m, [move(2), move(3)])
        sequence(n, [], TweenLoop.TL_RESTART)
        sequence(o, [], 2 as TweenLoop)
        sequence(p, [move(2), move(3)])
        sequence(r, [move(2)])
        sequence(s, [move(1)], TweenLoop.TL_RESTART)
        for (const entity of [u, v, w, x, y, z]) sequence(entity, [move(2)])
        break
      case 8:
        TweenSequence.createOrReplace(l, { sequence: [move(7)], loop: TweenLoop.TL_YOYO })
        TweenSequence.deleteFrom(m)
        Tween.createOrReplace(p, move(9))
        break
      case 7:
      case 15:
        // the SDK deleted n's tween in the tick before, and is about to make it again
        Tween.create(n, move(5))
        break
      case 9:
        sequence(k, [move(2)])
        Tween.createOrReplace(t, move(8))
        sequence(t, [move(9)])
        break
      case 12:
        TweenState.createOrReplace(u, { state: TweenStateStatus.TS_COMPLETED, currentTime: 1 })
        break
      case 11:
        Tween.deleteFrom(r)
        break
      case 13:
        Tween.create(r, move(2))
        TweenSequence.createOrReplace(r, { sequence: [move(3)] })
        break
    }
  }, BEFORE_ASKING)

  // every other one is never asked about, and none from u on: their steps are taken on the
  // engine's word alone
  asks(made.filter((_, index) => index % 2 === 1 && index < 20))
}
