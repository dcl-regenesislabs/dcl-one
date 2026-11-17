// A component taken to be changed, and not changed.
//
// An SDK from before 7.22.3 sends every component a scene takes with `getMutable`, with a
// newer timestamp each time, whatever became of it. One since compares what it would send
// with what it last sent, and sends nothing when they are the same. An engine applies a
// value with a newer timestamp whether or not it is the value it has, so the two are not
// the same scene to it. Compared for a bundle of either kind, and for a bundle of the first
// kind given the engine of the second (`tests/retrofit.rs`).
//
// a and b are 512 and 513. a has two components the core writes, b one of the scene's own.
import { TextShape, Transform, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Own, entities, say } from '../stores'

export const touched: Record<string, () => void> = {
  touched: () => {
    const [a, b] = entities(2)
    engine.addSystem(() => {
      if (clock.t === 1) {
        TextShape.create(a, { text: 'one' })
        Transform.create(a, { position: { x: 1, y: 2, z: 3 } })
        Own.create(b, { n: 1 })
      }
      if (clock.t < 1) return
      // taken and left as it is, every tick from the third
      if (clock.t >= 3) {
        TextShape.getMutable(a)
        Own.getMutable(b)
      }
      // set to what it already is
      if (clock.t === 5) Transform.getMutable(a).position.x = 1
      if (clock.t === 6) TextShape.getMutableOrNull(a)!.text = 'one'
      // changed
      if (clock.t === 8) TextShape.getMutable(a).text = 'two'
      if (clock.t === 9) Own.getOrCreateMutable(b).n = 2
      // taken the third way, and left as it is
      if (clock.t === 11) Transform.getOrCreateMutable(a)
      say(`a ${TextShape.get(a).text}, b ${Own.get(b).n}`)
    })
  }
}
