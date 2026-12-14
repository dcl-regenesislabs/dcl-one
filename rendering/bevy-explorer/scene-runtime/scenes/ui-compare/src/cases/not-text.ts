// A KNOWN DIFFERENCE in what is sent, held to what each engine does and not compared
// (`text_that_is_not_text_is_not_sent` in `tests/stores.rs`): text that is not text.
//
// Half of a surrogate pair on its own is a string to JavaScript and has no UTF-8: a scene
// gets one by cutting a string in the middle of an emoji. The SDK's writer sends it as three
// bytes that are not UTF-8 either. An engine cannot read those, fails to read the whole value
// and leaves the component as it was. The native core does not send such a value at all: the
// entity's value in the scene is what the scene gave it, and nothing is said of it until it
// is one that can be written. So an engine ends with the same components either way, and
// what it was last sent is what the core holds as last sent: a value put back to that is not
// sent again, where the SDK sends it.
//
// a, b and c are 512 to 514. a has a TextShape, b a Material with a texture, whose text is
// three messages deep, and c is given a TextShape that is not text as its first. d, 515, is
// a bystander.
import { Material, PBMaterial, TextShape, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { entities, say } from '../stores'

const WHOLE = 'whole 😀'

function material(src: string): PBMaterial {
  return { material: { $case: 'unlit', unlit: { texture: { tex: { $case: 'texture', texture: { src } } } } } }
}

export const notText: Record<string, () => void> = {
  'differs: not text': () => {
    const [a, b, c, d] = entities(4)
    engine.addSystem(() => {
      if (clock.t === 1) {
        TextShape.create(a, { text: 'one' })
        Material.create(b, material('b.png'))
      }
      // the first half of a pair, and the next tick marked as changed again as it is
      if (clock.t === 2) TextShape.getMutable(a).text = 'half \ud83d'
      if (clock.t === 3) TextShape.getMutable(a)
      if (clock.t === 4) TextShape.getMutable(a).text = WHOLE
      // the second half, inside other text and inside other messages
      if (clock.t === 5) Material.createOrReplace(b, material('b\udc00.png'))
      if (clock.t === 6) Material.createOrReplace(b, material('c.png'))
      // a first value that is not text, and then no value
      if (clock.t === 7) TextShape.create(c, { text: '\ud800' })
      if (clock.t === 8) TextShape.deleteFrom(c)
      // not text, and then what it was before
      if (clock.t === 9) TextShape.getMutable(a).text = 'x\udfff'
      if (clock.t === 10) TextShape.getMutable(a).text = WHOLE
      if (clock.t === 11) TextShape.getMutable(a).text = 'last'
      // a bystander, changed every tick after the others: what else a tick has to say is
      // said in that tick, whatever was not text in it
      TextShape.createOrReplace(d, { text: `t${clock.t}` })
      const units = (text: string | undefined) => (text === undefined ? '-' : String(text.length))
      say(`a ${units(TextShape.getOrNull(a)?.text)} units, c ${units(TextShape.getOrNull(c)?.text)}`)
    })
  },
  // Held to what it says in the guest, not compared (in V8 the timestamps are not these): an
  // engine's message of the same age as what an entity has, while the entity's value is not
  // text. Between equals the longer value wins and then the greater bytes, and the entity's
  // bytes are then what it was last sent, 'one'. a and b, 512 and 513: the engine says 'two'
  // of a at 4, which is greater, and 'an' of b, which is shorter.
  'not-text-tie': () => {
    const [a, b] = entities(2)
    engine.addSystem(() => {
      if (clock.t === 1) for (const entity of [a, b]) TextShape.create(entity, { text: 'one' })
      if (clock.t === 3) for (const entity of [a, b]) TextShape.getMutable(entity).text = '\ud800'
      say(`a ${TextShape.get(a).text.length} units, b ${TextShape.get(b).text.length}`)
    })
  }
}
