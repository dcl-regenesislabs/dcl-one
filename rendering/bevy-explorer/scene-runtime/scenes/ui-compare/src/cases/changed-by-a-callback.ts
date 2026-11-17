// What an `onChange` callback changes, and the tick it is sent in.
//
// An SDK calls a component's callbacks as it writes that component's changes for the tick,
// component by component in the order the components were defined. What a callback changes of
// a component written already is the next tick's to send, and of one still to be written is
// this tick's. A scene's own components are defined after the SDK's. With a native core the
// core writes some components and the SDK the others, and the callbacks have to be called
// between the same two components all the same.
//
// Each callback here changes components other than its own. What one changes of its own
// component, on another entity, an SDK sends that tick or never, by where that entity comes
// among the changed: that is not held to.
//
// a to h are 512 to 519. a, c, e and g are listened to; b, d, f and h are what is written.
import { Billboard, BillboardMode, TextShape, Transform, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Other, Own, entities, say } from '../stores'

export function changedByACallback() {
  const [a, b, c, d, e, f, g, h] = entities(8)
  // how many callbacks have been called: what each writes says where it came among them
  let calls = 0

  // one of the scene's own is heard, and two of the SDK's are written
  Own.onChange(a, (value) => {
    calls += 1
    say(`a's own is ${value?.n}, call ${calls}`)
    Transform.createOrReplace(b, { position: { x: calls, y: 0, z: 0 } })
    TextShape.createOrReplace(b, { text: `b ${calls}` })
  })
  // the first of the SDK's is heard, and a later one of the SDK's and one of the scene's own
  // are written
  Transform.onChange(c, (value) => {
    calls += 1
    say(`c's transform is at ${value?.position.x}, call ${calls}`)
    TextShape.createOrReplace(d, { text: `d ${calls}` })
    Other.createOrReplace(d, { m: calls })
  })
  // two of the SDK's, each heard and each writing the other: one of the two is the earlier
  TextShape.onChange(e, (value) => {
    calls += 1
    say(`e's text is ${value?.text}, call ${calls}`)
    Billboard.createOrReplace(f, { billboardMode: calls % 2 ? BillboardMode.BM_X : BillboardMode.BM_Y })
    Transform.createOrReplace(f, { position: { x: calls, y: 1, z: 0 } })
  })
  Billboard.onChange(g, (value) => {
    calls += 1
    say(`g's billboard is ${value?.billboardMode}, call ${calls}`)
    TextShape.createOrReplace(h, { text: `h ${calls}` })
  })

  engine.addSystem(() => {
    const t = clock.t
    // one at a time
    if (t === 2) Own.create(a, { n: 1 })
    if (t === 4) Transform.create(c, { position: { x: 1, y: 2, z: 3 } })
    if (t === 6) TextShape.create(e, { text: 'one' })
    if (t === 8) Billboard.create(g, { billboardMode: BillboardMode.BM_ALL })
    // all four in one tick, twice
    if (t === 11 || t === 14) {
      Own.getMutable(a).n = t
      Transform.getMutable(c).position.x = t
      TextShape.getMutable(e).text = `e ${t}`
      Billboard.getMutable(g).billboardMode = t === 11 ? BillboardMode.BM_X : BillboardMode.BM_Y
    }
    // a removal is heard as well
    if (t === 17) {
      Own.deleteFrom(a)
      Transform.deleteFrom(c)
    }
  })
}
