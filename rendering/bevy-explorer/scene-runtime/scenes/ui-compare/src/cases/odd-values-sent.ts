// KNOWN DIFFERENCES in what is sent, found by the tween cases and nothing to do with tweens:
// values a scene can give a component past the typings, which the native core writes as other
// bytes than the SDK's own code does. Not compared in the tests: for looking at in both engines
// (`DCL_LOOK_AT=<this folder> DCL_LOOK_CASE="differs: odd values sent" DCL_LOOK_SENT=1` with
// `look_at_a_scene`, and `DCL_LOOK_IN=v8`).
//
// - A number field that is left out (`undefined`). The SDK's generated encoder leaves a number
//   out only when it is 0, so it writes an absent whole number as 0 and an absent float as NaN.
//   The core takes absent for absent and writes nothing.
// - An entity that is not a whole number of thirty-two bits. The SDK writes it as JavaScript
//   converts it: -1 is the last entity there is, and one past thirty-two bits starts again
//   from 0. The core stops at the ends: -1 is entity 0, and anything too large is the last.
import { Entity, PBTweenState, Tween, TweenState, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { move } from '../tween'

export const oddValuesSent: Record<string, () => void> = {
  'differs: odd values sent': () => {
    const [a, b] = [engine.addEntity(), engine.addEntity()]
    engine.addSystem(() => {
      if (clock.t === 2) {
        TweenState.create(a, { currentTime: 1 } as PBTweenState)
        TweenState.create(b, { state: 1 } as PBTweenState)
      }
      if (clock.t === 4) {
        Tween.create(-1 as Entity, move(1))
        Tween.create((2 ** 32 + 600) as Entity, move(2))
      }
    })
  }
}
