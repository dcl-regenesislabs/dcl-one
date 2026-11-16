// A tween that changes: replaced, mutated, deleted and made again, by the scene in one of its
// systems, by the scene between ticks, and by the engine. The SDK's record of a tween is its
// bytes, so what counts as a change is a change of those. The engine's half is in
// `tests/tween.rs`.
//
// Every entity has the same tween from the second tick unless it says otherwise.
//
// 512 a  replaced by another while active
// 513 b  replaced by another in the tick it completes, before the scene asks: told all the same
// 514 c  replaced in that tick after the scene asked
// 515 d  replaced in that tick by a system that runs last
// 516 e  replaced by another after it completed
// 517 f  replaced after it completed by one of the same bytes: its next completion is not told
// 518 g  mutated in a tick, and asked about straight after: "yes", though nothing completed
// 519 h  taken as mutable and left as it was
// 520 i  mutated and put back as it was in one tick
// 521 j  deleted while active; its state completes; made again the same: "yes" at once
// 522 k  deleted and made again the same in one tick
// 523 l  deleted and made again as another in one tick
// 524 m  deleted in one tick and made again as another in the next
// 525 n  replaced by another between ticks
// 526 o  mutated between ticks
// 527 p  completed by the scene between ticks
// 528 q  deleted between ticks, and made again the same two ticks on
// 529 r  the engine puts another tween in its place
// 530 s  has no tween until the engine puts one
// 531 t  the engine puts the very tween it has
// 532 u  the engine deletes its tween, and the scene makes it again
// 533 v  deleted without a word to the engine, and made again
// 534 w  mutated by a system that runs last, and asked about straight after
//
// 535 to 557 are the same twenty-three over again, with the same done to each and the same
// said of each by the engine, and nothing asked about any of them before the seventh tick. The
// SDK says yes of a tween that has changed since it last looked, so asking is itself a way of
// seeing a change; these are the changes nobody asked about when they were made.
import { Entity, Tween, TweenState, TweenStateStatus, engine, tweenSystem } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { AFTER_ASKING, BEFORE_ASKING, LAST, asks, betweenTicks, entities, move } from '../tween'

export function tweenChanged() {
  const asked = entities(23)
  const unasked = entities(23)
  changes(asked, true)
  changes(unasked, false)
  asks(asked)
  asks(unasked, tweenSystem, ', asked from 7,', 7)
}

function changes(made: Entity[], ask: boolean) {
  const [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, _r, s, _t, u, v, w] = made
  const says = (what: string, entity: Entity) => {
    if (ask) console.log(`t${clock.t} ${what} ${entity} ${tweenSystem.tweenCompleted(entity)}`)
  }

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        for (const entity of made) {
          if (entity !== s) Tween.create(entity, move(1))
        }
        break
      case 4:
        Tween.createOrReplace(a, move(2))
        Tween.getMutable(g).duration = 2000
        says('mutated', g)
        Tween.getMutable(h)
        says('taken as mutable', h)
        Tween.getMutable(i).duration = 2000
        Tween.getMutable(i).duration = 1000
        says('mutated and put back', i)
        Tween.deleteFrom(j)
        Tween.deleteFrom(k)
        Tween.create(k, move(1))
        Tween.deleteFrom(l)
        Tween.create(l, move(2))
        Tween.deleteFrom(m)
        // the second argument is not in the typings: the component is not to be marked as changed
        ;(Tween.deleteFrom as (entity: Entity, markAsDirty: boolean) => unknown)(v, false)
        betweenTicks(() => {
          Tween.createOrReplace(n, move(2))
          Tween.getMutable(o).duration = 2000
          TweenState.createOrReplace(p, { state: TweenStateStatus.TS_COMPLETED, currentTime: 1 })
          Tween.deleteFrom(q)
        })
        break
      case 5:
        Tween.create(m, move(2))
        break
      case 6:
        Tween.createOrReplace(b, move(2))
        Tween.create(q, move(1))
        Tween.create(v, move(1))
        break
      case 8:
        Tween.create(j, move(1))
        says('made again', j)
        Tween.create(u, move(1))
        break
      case 9:
        Tween.createOrReplace(e, move(2))
        Tween.createOrReplace(f, move(1))
        break
    }
  }, BEFORE_ASKING)

  // after the ordinary systems that ask have: those were added before this one
  engine.addSystem(() => {
    if (clock.t === 6) Tween.createOrReplace(c, move(2))
  }, AFTER_ASKING)

  engine.addSystem(() => {
    if (clock.t === 6) Tween.createOrReplace(d, move(2))
    if (clock.t === 4) {
      Tween.getMutable(w).duration = 2000
      says('mutated last', w)
    }
  }, LAST)
}
