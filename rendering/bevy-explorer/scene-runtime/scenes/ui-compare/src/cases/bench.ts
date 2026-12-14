// Loads for timing, not for comparing: a tick in which things happen, where the scenes timed
// otherwise are ones the test engine sends nothing to. The engine's half of each, and the
// measurement that prints the time a tick takes, is `timing_of_tweens_as_they_complete` in
// `tests/tween.rs` and `timing_of_input_as_it_arrives` in `tests/input.rs`.
import {
  InputAction,
  MeshCollider,
  PointerEventType,
  Tween,
  TweenLoop,
  TweenSequence,
  engine,
  inputSystem,
  pointerEventsSystem,
  tweenSystem
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, entities, move } from '../tween'

/** How many entities each load has. */
const MANY = 300

/**
 * Which of the tweens the engine completes in a tick: the `n`th when `n * 7 + tick * 13` is a
 * multiple of 61, which is five of three hundred in every tick, and each one every 61 ticks.
 */
function completing(tick: number): number[] {
  const these: number[] = []
  // 35 is what 7 has to be multiplied by to make 1, in sixty-ones
  for (let n = (((61 - ((tick * 13) % 61)) % 61) * 35) % 61; n < MANY; n += 61) these.push(n)
  return these
}

// Three hundred tweens, all moving: the engine says how far each has got in every tick, and
// completes five of them. Every third has a sequence of one more step, restarting, which the
// SDK steps; the scene gives each of the others another tween the tick after it completes. It
// asks about the ten that complete in this tick and the last.
export function benchTweens() {
  const made = entities(MANY)
  let told = 0

  engine.addSystem(() => {
    if (clock.t === 2) {
      made.forEach((entity, n) => {
        Tween.create(entity, move(n + 1))
        if (n % 3 === 0) {
          TweenSequence.create(entity, { sequence: [move(1000 + n)], loop: TweenLoop.TL_RESTART })
        }
      })
    }
    // (the engine completes none before the fourth tick)
    if (clock.t < 5) return
    for (const n of completing(clock.t - 1)) {
      if (n % 3 !== 0) Tween.createOrReplace(made[n], move(clock.t))
    }
  }, BEFORE_ASKING)

  engine.addSystem(() => {
    if (clock.t < 5) return
    for (const n of completing(clock.t)) {
      if (tweenSystem.tweenCompleted(made[n])) told += 1
    }
    for (const n of completing(clock.t - 1)) {
      if (tweenSystem.tweenCompleted(made[n])) told += 1
    }
    if (clock.t % 100 === 0) console.log(`t${clock.t} told of ${told} tweens completed`)
  })
}

// Three hundred entities with a callback for a press, of which the engine reports a press on
// one and a release on another in every tick, and the pointer entering and leaving two more.
// The scene asks the input system about forty of them, as a scene that polls its objects does.
export function benchInput() {
  const made = entities(MANY)
  let heard = 0
  let asked = 0
  for (const entity of made) {
    // what a player can press has a collider, and the SDK says so of one that has not
    MeshCollider.setBox(entity)
    pointerEventsSystem.onPointerDown(
      { entity, opts: { button: InputAction.IA_POINTER, hoverText: 'press' } },
      () => {
        heard += 1
      }
    )
  }

  engine.addSystem(() => {
    for (let n = 0; n < 40; n++) {
      const entity = made[(clock.t * 7 + n) % MANY]
      if (inputSystem.isTriggered(InputAction.IA_POINTER, PointerEventType.PET_DOWN, entity)) asked += 1
    }
    if (clock.t % 100 === 0) console.log(`t${clock.t} heard ${heard} presses, and of ${asked} by asking`)
  })
}
