// What the tween cases share. Their engine is the one in the tests (`tests/tween.rs`), which
// says a tween's state (`TweenState`) at ticks of its choosing; a case makes and changes tweens
// and sequences, asks `tweenSystem.tweenCompleted` about every one of its entities every tick,
// and logs each "yes" with the tick it was given in. What the SDK's sequences write is in what
// each tick sends the engine, which the tests compare as well.
import { EasingFunction, Entity, PBTween, Tween, TweenSequence, TweenSystem, engine, tweenSystem } from '@dcl/sdk/ecs'
import { clock } from './clock'

/**
 * A priority for a system that has to run before the ones that ask: those have the priority of
 * an ordinary system.
 */
export const BEFORE_ASKING = 150e3

/**
 * A priority for a system that has to run after the ordinary ones, whenever it was added, and
 * before the SDK's two tween systems.
 */
export const AFTER_ASKING = 50e3

/**
 * The priority the SDK's two tween systems have. They were added before any of a scene's, so a
 * scene's system of this priority runs after both, and an ordinary one before.
 */
export const LAST = Number.NEGATIVE_INFINITY

/** A tween that moves to `x`: two with the same `x` and duration are the same bytes. */
export function move(x: number, duration: number = 1000): PBTween {
  return {
    mode: Tween.Mode.Move({ start: { x: 0, y: 0, z: 0 }, end: { x, y: 0, z: 0 } }),
    duration,
    easingFunction: EasingFunction.EF_LINEAR
  }
}

/**
 * Ask about every entity twice before the SDK's tween systems run, and once after: a "yes"
 * is logged with what both of the first two answers were. With `from`, nothing is asked
 * before that tick.
 *
 * To ask is not only to hear. The SDK says yes of a tween that has changed since it last
 * looked, and with a native core what it says yes of is looked at again: so an entity that is
 * asked about every tick can hide a change the core failed to name. The cases leave some of
 * their entities unasked for that.
 */
export function asks(who: Entity[], system: TweenSystem = tweenSystem, of: string = '', from: number = 0) {
  engine.addSystem(() => {
    if (clock.t < from) return
    for (const entity of who) {
      const first = system.tweenCompleted(entity)
      const second = system.tweenCompleted(entity)
      if (first || second) console.log(`t${clock.t} completed${of} ${entity} ${first} ${second}`)
    }
  })
  engine.addSystem(() => {
    if (clock.t < from) return
    for (const entity of who) {
      if (system.tweenCompleted(entity)) console.log(`t${clock.t} completed${of}, asked last, ${entity}`)
    }
  }, LAST)
}

/** A tween in a few words: where it moves to (or its mode) and how long it takes. */
export function words(tween: PBTween | undefined): string {
  if (!tween) return 'gone'
  const mode = tween.mode as { $case: string; [key: string]: any } | undefined
  const part = mode && mode[mode.$case]
  const to = part && part.end ? JSON.stringify(part.end) : ''
  return `${mode ? mode.$case : 'no mode'} ${to} in ${tween.duration}`
}

/**
 * Log each entity's tween and sequence as they are sent or heard: the SDK calls these as it
 * writes a tick's messages, one by one, so the lines are in the order the messages are in.
 */
export function logsWhatIsSent(who: Entity[]) {
  for (const entity of who) {
    Tween.onChange(entity, (tween) => {
      console.log(`t${clock.t} tween of ${entity}: ${words(tween)}`)
    })
    TweenSequence.onChange(entity, (sequence) => {
      const steps = sequence ? `${sequence.sequence.map(words).join(', ')} loop ${sequence.loop}` : 'gone'
      console.log(`t${clock.t} sequence of ${entity}: ${steps}`)
    })
  }
}

/** Entities numbered from 512, in the order the tests name them. */
export function entities(count: number): Entity[] {
  const made: Entity[] = []
  for (let index = 0; index < count; index++) made.push(engine.addEntity())
  return made
}

/** Once this tick's systems have run and its messages are written, and before the next tick. */
export function betweenTicks(then: () => void) {
  void Promise.resolve().then(then)
}
