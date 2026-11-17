// A KNOWN DIFFERENCE, not compared as equal: `tests/tween.rs` holds each engine to what is
// written here.
//
// A tween changed through a reference the scene kept, with nothing said to the component: the
// very object it made the tween from, the object `getMutable` handed it in an earlier tick, or
// the parts of what `get` returns, which are the component's own under a frozen top. The
// engine is never sent such a change, with or without a native core. The SDK's tween system
// notices it all the same, because once a tick it writes every tween out as bytes and compares
// them with the bytes it kept. With a native core it looks only at the tweens and states that
// were marked as changed (or that arrived), so it does not notice, until the scene asks
// `tweenCompleted` about the entity: that still compares the bytes, and what it finds puts the
// entity among those to look at.
//
// Every entity has the same tween from the second tick, and the engine says each is active.
//
// 512 a  changed at 5 and asked about every tick: the same with a core and without. "Yes" at 5
//        (the SDK's answer for a tween changed since its last look), and after that not until
//        it completes at 10.
// 513 b  changed at 5, through what `getMutable` handed the scene at 3, and not asked about
//        until 7. Without a core the change was seen at 5 and the answer at 7 is no. With one,
//        7 is the first the tween system hears of it: yes.
// 514 c  the same, changed through what `get` returned.
// 515 d  one more step in its sequence, and a state of the scene's own making, set completed
//        at 6 through the object it was made from. Without a core the step is taken at 6.
//        With one it is not, until the scene asks at 9: yes, and the step is taken then.
import { Entity, PBTween, Tween, TweenSequence, TweenState, TweenStateStatus, engine, tweenSystem } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, entities, logsWhatIsSent, move } from '../tween'

export function tweenStaleReference() {
  const made = entities(4)
  const [a, b, c, d] = made
  logsWhatIsSent(made)
  const kept: PBTween[] = made.map(() => move(1))
  let mutable: PBTween | undefined
  const state = { state: TweenStateStatus.TS_ACTIVE, currentTime: 0 }

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        made.forEach((entity, index) => Tween.create(entity, kept[index]))
        TweenSequence.create(d, { sequence: [move(2)] })
        TweenState.create(d, state)
        break
      case 3:
        // marked as changed in this tick, and the same bytes: nothing is sent for it
        mutable = Tween.getMutable(b)
        break
      case 5:
        kept[0].duration = 2000
        mutable!.duration = 2000
        ;(Tween.get(c).mode as any).move.end.x = 7
        break
      case 6:
        state.state = TweenStateStatus.TS_COMPLETED
        break
    }
  }, BEFORE_ASKING)

  engine.addSystem(() => {
    const ask = (entity: Entity) => {
      if (tweenSystem.tweenCompleted(entity)) console.log(`t${clock.t} completed ${entity}`)
    }
    ask(a)
    if (clock.t >= 7) {
      ask(b)
      ask(c)
    }
    if (clock.t === 9) ask(d)
  })
}
