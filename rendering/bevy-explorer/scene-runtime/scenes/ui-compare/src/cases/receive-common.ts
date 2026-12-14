// What an engine sends of components it writes, tick after tick, for entities a scene made and
// for one it did not. The engine's half is in `tests/receive.rs`. With a native core that
// receives, the first message for an entity is the SDK's to deal with and the later ones are
// the core's own, so each entity here is spoken of more than once; and each thing that makes
// a message the SDK's again happens to one of them.
//
// 512 a  spoken of twice. Then the engine speaks of its number at the next version, which
//        removes this one and tells its components nothing; what it says of this one after
//        that is not heard
// 513 b  removed by the scene; what the engine says of it afterwards is not heard
// 514 c  given a callback part of the way through, which hears of what comes after
// 515 d  beside c, with no callback
// 516 e  removed by the engine, in an answer that also speaks of it, and spoken of again after
// 517 f  a Transform from the engine, replaced and then taken away
import { Billboard, Entity, Transform, engine } from '@dcl/sdk/ecs'
import * as EngineApi from '~system/EngineApi'
import { clock } from '../clock'
import { entities, say } from '../stores'

function receiveCommonScene() {
  const made = entities(6)
  const [a, b, c, _d, _e, f] = made
  const next = (a + (1 << 16)) as Entity

  engine.addSystem(() => {
    if (clock.t === 3) engine.removeEntity(b)
    if (clock.t === 6) Billboard.onChange(c, (value) => say(`c's changed to ${value?.billboardMode}`))
    const modes = [...made, next].map((entity) => Billboard.getOrNull(entity)?.billboardMode ?? '-')
    say(`modes ${modes.join(' ')}`)
    say(`f at ${Transform.getOrNull(f)?.position.x ?? '-'}`)
  })
}

export function receiveCommon() {
  receiveCommonScene()
}

// Not compared: the same, with the native core saying at the end how many messages it dealt
// with itself, which V8 has no core to say.
export function receiveDealt() {
  receiveCommonScene()
  const receiving = (EngineApi as { ecs?: { receiving?: { counts(): number[] } } }).ecs?.receiving
  engine.addSystem(() => {
    if (clock.t === 11) say(`the core dealt with ${receiving ? receiving.counts()[0] : 'nothing: it does not receive'}`)
  })
}
