// Entities that go while they have a tween: removed by the scene, by the engine, in the tick
// the tween completes, between the two halves of a restart, and by a later version of the
// entity's number taking its place. The engine's half is in `tests/tween.rs`.
//
// Every entity has the same tween from the second tick.
//
// 512 a  removed by the scene while active; the engine says it completed all the same
// 513 b  removed by the scene in the tick it completes, before the scene asks
// 514 c  removed by the scene in that tick after it asked
// 515 d  removed by the engine in the answer that says it completed
// 516 e  removed by the engine while active
// 517 f  the engine speaks of its number at the next version, which removes this one and tells
//        its components nothing: the tween stays, and is never completed. The scene then makes
//        a tween for the next version, which the engine completes
// 518 g  one more step, restarting: removed by the scene in the tick it completes
// 519 h  restarting with no steps: removed by the engine between the delete and the remake,
//        and remade all the same
// 520 i  restarting with no steps: removed by the scene between the two
// 521 j  removed by the scene, and its tween made again on the removed entity
// 522 k  removed with its children, as one of them
import { Entity, Transform, Tween, TweenLoop, TweenSequence, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_ASKING, asks, entities, logsWhatIsSent, move } from '../tween'

export function tweenRemoved() {
  const made = entities(12)
  const [a, b, c, _d, _e, f, g, h, i, j, k, parent] = made
  const next = (f + (1 << 16)) as Entity
  logsWhatIsSent([...made, next])

  engine.addSystem(() => {
    switch (clock.t) {
      case 2:
        for (const entity of made) Tween.create(entity, move(1))
        TweenSequence.create(g, { sequence: [move(2)], loop: TweenLoop.TL_RESTART })
        TweenSequence.create(h, { sequence: [], loop: TweenLoop.TL_RESTART })
        TweenSequence.create(i, { sequence: [], loop: TweenLoop.TL_RESTART })
        Transform.create(parent)
        Transform.create(k, { parent })
        break
      case 4:
        engine.removeEntity(a)
        engine.removeEntity(j)
        break
      case 5:
        Tween.create(j, move(1))
        break
      case 6:
        engine.removeEntity(b)
        engine.removeEntity(g)
        break
      case 7:
        engine.removeEntity(i)
        break
      case 8:
        Tween.create(next, move(3))
        engine.removeEntityWithChildren(parent)
        break
    }
  }, BEFORE_ASKING)

  // (not about i: its remake is on the engine's word alone)
  asks([...made, next].filter((entity) => entity !== i))

  engine.addSystem(() => {
    if (clock.t === 6) engine.removeEntity(c)
  })
}
