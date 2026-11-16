// A tween the SDK cannot turn round. Going back and forth swaps the start and end of a move, a
// rotation, a scale or a texture move, and for any other tween the SDK throws ("Invalid
// tween") from its own system, in the tick the tween completes and in every tick after it.
// A tick that throws there sends nothing, so the scene is ended by its host for saying nothing
// ten ticks running.
//
// 512 a  an ordinary tween, completed at 4
// 513 b  a continuous move with a duration, back and forth, completed at 6
// 514 c  an ordinary tween that would complete at 6 too
import { EasingFunction, Tween, TweenLoop, TweenSequence, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, asks, entities, logsWhatIsSent, move } from '../tween'

export function tweenYoyoThrows() {
  const made = entities(3)
  const [a, b, c] = made
  logsWhatIsSent(made)

  engine.addSystem(() => {
    if (clock.t === 2) {
      Tween.create(a, move(1))
      Tween.create(c, move(3))
      Tween.create(b, {
        mode: Tween.Mode.MoveContinuous({ direction: { x: 1, y: 0, z: 0 }, speed: 2 }),
        duration: 1000,
        easingFunction: EasingFunction.EF_LINEAR
      })
      TweenSequence.create(b, { sequence: [], loop: TweenLoop.TL_YOYO })
    }
    console.log(`t${clock.t} began`)
  }, BEFORE_ASKING)

  asks(made)
}
