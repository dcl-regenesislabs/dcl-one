// Three hundred tweens, of which the engine completes a few every tick for sixty ticks, while
// it goes on saying "active" of the others, as an engine does of a tween that is moving. Some
// have sequences: which tween completes when, and what the engine says in between, is in
// `tests/tween.rs`.
//
// The entities are 512 to 811, and entity 512 + n:
//   n % 6 is 0    one more step, restarting
//   n % 6 is 3    two more steps, no loop
//   n % 10 is 1   no steps, back and forth
//   n % 25 is 7   no steps, restarting
//   otherwise     no sequence
// At 30 the scene replaces every tenth tween, and removes every fiftieth entity. It asks about
// the even-numbered ones only.
import { Tween, TweenLoop, TweenSequence, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, asks, entities, logsWhatIsSent, move } from '../tween'

export function tweenMany() {
  const made = entities(300)
  logsWhatIsSent(made)

  engine.addSystem(() => {
    if (clock.t === 2) {
      made.forEach((entity, n) => {
        Tween.create(entity, move(n + 1))
        if (n % 6 === 0) {
          TweenSequence.create(entity, { sequence: [move(1000 + n)], loop: TweenLoop.TL_RESTART })
        } else if (n % 6 === 3) {
          TweenSequence.create(entity, { sequence: [move(2000 + n), move(3000 + n)] })
        } else if (n % 10 === 1) {
          TweenSequence.create(entity, { sequence: [], loop: TweenLoop.TL_YOYO })
        } else if (n % 25 === 7) {
          TweenSequence.create(entity, { sequence: [], loop: TweenLoop.TL_RESTART })
        }
      })
    }
    if (clock.t === 30) {
      made.forEach((entity, n) => {
        if (n % 50 === 49) {
          engine.removeEntity(entity)
        } else if (n % 10 === 9) {
          Tween.createOrReplace(entity, move(5000 + n))
        }
      })
    }
  }, BEFORE_ASKING)

  // every other one is never asked about
  asks(made.filter((_, n) => n % 2 === 0))
}
