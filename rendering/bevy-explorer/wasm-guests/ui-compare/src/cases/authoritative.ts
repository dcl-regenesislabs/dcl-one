// What the SDK for scenes with an authoritative server has that the SDK in this repository
// has not, or does otherwise. Written to run on that SDK (the scratch copy of this scene that
// `tests/retrofit.rs` plays is built with it): the original bundle in V8 against the same
// bundle rewritten to run on the cooperative engine, which has to do as that SDK does.
//
// - an authoritative put (a message of type 8) sets a component's value and timestamp
//   whatever the timestamp here is, and leaves what was last sent as it was;
// - a value that arrives is not kept as what was last sent, so the same value set afterwards
//   is sent;
// - messages that name an entity as peers do (types 5 to 7) are passed over;
// - a message for an entity the renderer reserves is taken only from a transport that may
//   change those (which the cooperative engine does for a bundle of any SDK);
// - what applying a message throws is logged, and the messages after it are applied;
// - a transport of any kind is sent one array of bytes a tick;
// - components keep callbacks that say whether a change is to be let through
//   (`validateBeforeChange`), say what a message would do without doing it
//   (`__dry_run_updateFromCrdt`), and say what they would send of an entity (`getCrdtState`).
//
// A case that needs something to arrive has a transport of its own beside the engine's and
// hands it messages written out here; what the scene's engine says is in `tests/retrofit.rs`.
// A message handed over in one tick is applied as the next begins.
import { Billboard, Entity, PointerEventsResult, SyncComponents, NetworkEntity, TextShape, Transform, engine } from '@dcl/sdk/ecs'
import { syncFilter } from '@dcl/sdk/network/filter'
import * as EngineApi from '~system/EngineApi'
import { clock } from '../clock'
import { whileSending } from '../peers'
import { Any, Flag, Num, Other, Own, Str, attempt, changed, dumped, entities, say, text } from '../stores'

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

/** A message: its kind, the numbers after it, and a value's bytes when it has one. */
function message(kind: number, numbers: number[], data?: Uint8Array): Uint8Array {
  const bytes = new Uint8Array(8 + 4 * numbers.length + (data ? 4 + data.byteLength : 0))
  const view = new DataView(bytes.buffer)
  const all = [bytes.byteLength, kind, ...numbers, ...(data ? [data.byteLength] : [])]
  all.forEach((number, at) => view.setUint32(4 * at, number, true))
  if (data) bytes.set(data, 4 * all.length)
  return bytes
}

function joined(...messages: Uint8Array[]): Uint8Array {
  const bytes = new Uint8Array(messages.reduce((length, message) => length + message.byteLength, 0))
  let at = 0
  for (const message of messages) {
    bytes.set(message, at)
    at += message.byteLength
  }
  return bytes
}

const put = (entity: number, component: number, timestamp: number, data: Uint8Array) => message(1, [entity, component, timestamp], data)
const taken = (entity: number, component: number, timestamp: number) => message(2, [entity, component, timestamp])
const removed = (entity: number) => message(3, [entity])
const peersPut = (entity: number, component: number, timestamp: number, peer: number, data: Uint8Array) =>
  message(5, [entity, component, timestamp, peer], data)
const peersTaken = (entity: number, component: number, timestamp: number, peer: number) => message(6, [entity, component, timestamp, peer])
const peersRemoved = (entity: number, peer: number) => message(7, [entity, peer])
const forced = (entity: number, component: number, timestamp: number, data: Uint8Array) => message(8, [entity, component, timestamp], data)

// values as bytes: the scene's own `{ n }`, a Billboard's mode, and where a Transform is
function own(n: number): Uint8Array {
  const bytes = new Uint8Array(4)
  new DataView(bytes.buffer).setInt32(0, n, true)
  return bytes
}
const mode = (n: number) => new Uint8Array([0x08, n])
function at(x: number): Uint8Array {
  const bytes = new Uint8Array(44)
  const view = new DataView(bytes.buffer)
  ;[x, 0, 0, 0, 0, 0, 1, 1, 1, 1].forEach((float, index) => view.setFloat32(4 * index, float, true))
  return bytes
}

/** What a component has for an entity, in a word. */
function has(component: Any, entity: Entity): string {
  const value = component.getOrNull(entity)
  if (value === null) return '-'
  if (component === Transform) return `${value.position.x}`
  if (component === Billboard) return `${value.billboardMode}`
  if (component === TextShape) return `${value.text.length} letters`
  return `${value.n}`
}

/** The methods the SDK for an authoritative server gives every component. */
function server(component: unknown) {
  return component as {
    validateBeforeChange(...given: unknown[]): void
    __run_validateBeforeChange(entity: Entity, newValue: unknown, senderAddress: string, createdBy: string): boolean
    getCrdtState(entity: Entity): { data: Uint8Array; timestamp: number } | null
    __dry_run_updateFromCrdt(body: unknown): number
    __forceUpdateFromCrdt(body: unknown): [null, unknown]
  }
}

type Beside = { onmessage?(message: Uint8Array): void }

/**
 * A transport beside the engine's, which logs what it is sent and how: the SDK in this
 * repository sends a transport for peers a list of arrays, and that one an array.
 *
 * Not what it is sent before the scene's first tick, which is `addedWhileSending`'s to say.
 */
function beside(name: string, more: { type?: string; allowReservedEntities?: boolean; filter?: (message: any) => boolean }): Beside {
  const transport = {
    filter: () => true,
    ...more,
    send: async (sent: Uint8Array | Uint8Array[]) => {
      if (clock.t === 0) return
      const how = Array.isArray(sent) ? `a list of ${sent.length}` : `one array of ${sent.byteLength}`
      const bytes = [sent].flat().map(hex).join(' + ')
      if (bytes.length > 400) say(`to ${name}: ${how}, beginning ${bytes.slice(0, 96)}`)
      else if (bytes) say(`to ${name}: ${how}: ${bytes}`)
      else say(`to ${name}: ${how}`)
    }
  }
  engine.addTransport(transport as never)
  // (the engine gives it the function to hand what arrives to)
  return transport as unknown as Beside
}

const three: [string, Any, (n: number) => unknown, (n: number) => Uint8Array][] = [
  ['own', Own, (n) => ({ n }), own],
  ['billboard', Billboard, (n) => ({ billboardMode: n }), mode],
  ['transform', Transform, (n) => ({ position: { x: n, y: 0, z: 0 } }), at]
]

function set(component: Any, entity: Entity, n: number) {
  const value = component.getMutable(entity)
  if (component === Transform) value.position.x = n
  else if (component === Billboard) value.billboardMode = n
  else value.n = n
}

// a to e are 512 to 516.
// a  has the three components, changed twice, so each is at its third timestamp when an
//    authoritative put with the first arrives: it is taken all the same. Then each is set to
//    what was last sent before that, which is not sent, and to something new, which is sent
//    with the timestamp after the put's
// b  has callbacks waiting, which hear of an authoritative put
// c  has none of the three when one arrives for it
// d  is removed before one arrives for it, which is not taken
// e  hears an ordinary put from the other transport, and is then set to the value it brought
// 600 is no entity of the scene's until an authoritative put names it
function authoritativePut() {
  const other = beside('the other', {})
  const [a, b, c, d, e] = entities(5)
  const stranger = 600 as Entity
  const heard: string[] = []
  for (const [kind, component] of three) component.onChange(b, (now) => heard.push(`${kind}${text(now)}`))

  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) {
      for (const [, component, value] of three) for (const entity of [a, b, d, e]) component.create(entity, value(1))
    }
    if (t === 2) {
      for (const [, component] of three) set(component, a, 2)
      engine.removeEntity(d)
    }
    if (t === 3) for (const [, component] of three) set(component, a, 3)
    if (t === 4) {
      const all: Uint8Array[] = []
      for (const [, component, , bytes] of three) {
        const id = component.componentId
        // an older timestamp than a's, one for an entity with no value, one for an entity that
        // is gone, one for an entity nobody has made
        all.push(forced(a, id, 1, bytes(40)), forced(b, id, 9, bytes(41)), forced(c, id, 7, bytes(42)))
        all.push(forced(d, id, 99, bytes(43)), forced(stranger, id, 9, bytes(44)))
        all.push(put(e, id, 20, bytes(45)))
      }
      // for a component the engine has not got, and for one that only gathers values
      all.push(forced(a, 2999, 5, own(1)), forced(a, PointerEventsResult.componentId, 5, new Uint8Array([0x08, 1])))
      other.onmessage!(joined(...all))
    }
    // what was last sent before the put, and what the ordinary put brought
    if (t === 6) {
      for (const [, component] of three) {
        set(component, a, 3)
        set(component, e, 45)
      }
    }
    if (t === 7) for (const [, component] of three) set(component, a, 7)
    // a newer authoritative put, an ordinary put older than it, and a change here after both
    if (t === 8) {
      for (const [, component, , bytes] of three) {
        other.onmessage!(joined(forced(a, component.componentId, 50, bytes(50)), put(a, component.componentId, 10, bytes(10))))
      }
    }
    if (t === 10) for (const [, component] of three) set(component, a, 11)
    for (const [kind, component] of three) {
      const values = [a, b, c, d, e, stranger].map((entity) => has(component, entity)).join(' ')
      say(`${kind}: ${values} | changed ${changed(component)}`)
      if (t === 5 || t === 9 || t === 11) say(`${kind} dumped: ${dumped(component)}`)
    }
    say(`heard ${heard.splice(0).join(' ')} | results ${PointerEventsResult.get(a).size}`)
  })
}

// Values the engine sends, each then set by the scene to the very value that arrived. The SDK
// for an authoritative server sends it, and the SDK in this repository does not. Twice for
// each entity: the first message for an entity is the SDK's to apply even with a native core
// that receives, and the later ones are the core's own. The engine's half is in
// `tests/retrofit.rs`.
//
// a, b and c are 512 to 514. a and b have the three components; c has none until the engine
// says so. The engine speaks of a twice and of b and c once.
function receivedThenSet() {
  const [a, b, c] = entities(3)
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) for (const [, component, value] of three) for (const entity of [a, b]) component.create(entity, value(1))
    // the values the engine sent, by then: 20 for a (its second), 30 for b and c
    if (t === 9) {
      for (const [, component] of three) {
        set(component, a, 20)
        set(component, b, 30)
        if (component.has(c)) set(component, c, 30)
      }
    }
    // and once more, which nobody sends
    if (t === 11) for (const [, component] of three) set(component, a, 20)
    // a component the engine took away, made again as it was
    if (t === 15) for (const [, component, value] of three) if (!component.has(b)) component.create(b, value(30))
    for (const [kind, component] of three) {
      say(`${kind}: ${[a, b, c].map((entity) => has(component, entity)).join(' ')} | changed ${changed(component)}`)
      if (t === 8 || t === 13 || t === 17) say(`${kind} dumped: ${dumped(component)}`)
    }
  })
}

// Messages that name an entity as peers do, which the SDK for an authoritative server leaves
// to its own code outside the engine: its engine passes over them. The SDK in this repository
// makes an entity for one that names an entity it has not heard of. Between them, in the same
// bytes, ordinary messages that are applied; and a message of no kind at all.
//
// The first line is the components the engine has before the scene's first tick, in the order
// they were defined in, which is the order they are sent in: that SDK's engine defines none of
// its own.
function peersMessages() {
  const other = beside('the other', {})
  const [a, b] = entities(2)
  say(`the engine's components begin ${Array.from(engine.componentsIter(), (component) => component.componentName).slice(0, 4).join(', ')}`)
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) for (const [, component, value] of three) for (const entity of [a, b]) component.create(entity, value(1))
    if (t === 2) {
      const [ownId, transformId] = [Own.componentId, Transform.componentId]
      other.onmessage!(
        joined(
          peersPut(900, transformId, 5, 77, at(9)),
          put(a, ownId, 9, own(9)),
          peersTaken(b, ownId, 60, 77),
          peersPut(b, transformId, 60, 0, at(60)),
          message(9, [a, ownId, 99], own(99)),
          put(a, transformId, 9, at(9)),
          peersRemoved(a, 77),
          peersRemoved(b, 0),
          put(b, Billboard.componentId, 9, mode(9))
        )
      )
    }
    for (const [kind, component] of three) say(`${kind}: ${has(component, a)} ${has(component, b)}`)
    if (t === 4) {
      const next = engine.addEntity()
      say(`the next entity is ${next}, and ${Array.from(engine.getEntitiesWith(Transform)).length} have a Transform`)
    }
  })
}

// The entities the renderer reserves (the player is 1, the camera 2, and the avatars' follow)
// are its own to change. The cooperative engine drops a message for one unless the transport
// it came by says it may change them, which the transport to the renderer does: for every
// bundle, whatever the SDK it was built with did. The SDK for an authoritative server does
// the same; the SDKs before it take such a message from anybody, so a bundle of one of those
// is NOT the same once rewritten, on purpose (`tests/retrofit.rs`). Here from a transport that
// may not change them, from one that may, and from the engine. a is 512, which anybody may
// change.
//
// The camera is spoken of with authoritative puts, which only that one SDK reads.
function reservedEntities() {
  const other = beside('the other', {})
  const trusted = beside('the trusted', { allowReservedEntities: true })
  const [a] = entities(1)
  const [player, camera, avatar] = [engine.PlayerEntity, engine.CameraEntity, 32 as Entity]
  engine.addSystem(() => {
    const t = clock.t
    const id = Transform.componentId
    if (t === 1) Transform.create(a, { position: { x: 1, y: 0, z: 0 } })
    if (t === 2) {
      other.onmessage!(joined(put(player, id, 99, at(9)), forced(camera, id, 99, at(9)), put(avatar, id, 50, at(5)), put(a, id, 99, at(9))))
    }
    if (t === 4) other.onmessage!(joined(taken(player, id, 200), removed(player), removed(camera), taken(avatar, id, 70)))
    if (t === 6) trusted.onmessage!(joined(put(player, id, 120, at(12)), forced(camera, id, 5, at(13)), put(avatar, id, 60, at(6))))
    if (t === 8) trusted.onmessage!(joined(removed(camera), taken(player, id, 300)))
    say(`player ${has(Transform, player)} | camera ${has(Transform, camera)} | avatar ${has(Transform, avatar)} | a ${has(Transform, a)}`)
    if (t === 10) say(`dumped: ${dumped(Transform, (entity) => entity === player || entity === camera || entity === avatar)}`)
  })
}

// What the renderer itself says of the entities it reserves is never dropped, whatever stands
// between: here the engine says where the player and the camera are, three times over
// (`tests/retrofit.rs`), with no transport but its own. With a native core that receives, the
// first of each is the SDK's to apply and the later ones the core's own, which it takes only
// for an entity the SDK has told it of: and the SDK tells it of a reserved one because the
// engine's transport may change those.
function reservedFromTheEngine() {
  const [player, camera] = [engine.PlayerEntity, engine.CameraEntity]
  engine.addSystem(() => {
    say(`player ${has(Transform, player)} | camera ${has(Transform, camera)}`)
    if (clock.t === 9) say(`dumped: ${dumped(Transform)}`)
  })
}

// A message whose value cannot be read. The SDK for an authoritative server logs it and goes
// on to the next; the SDK in this repository throws out of the tick. From another transport,
// between messages that can be read.
//
// The timestamp of a message that could not be read is kept all the same, which the dump
// shows: it is set before the value is read.
function unreadable() {
  const other = beside('the other', {})
  const [a, b] = entities(2)
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) for (const [, component, value] of three) for (const entity of [a, b]) component.create(entity, value(1))
    if (t === 2) {
      other.onmessage!(
        joined(
          put(a, Own.componentId, 9, new Uint8Array([1, 2])),
          put(a, Billboard.componentId, 9, new Uint8Array([0x08])),
          put(a, Transform.componentId, 9, new Uint8Array(12)),
          forced(b, Own.componentId, 9, new Uint8Array([1])),
          forced(b, Billboard.componentId, 9, new Uint8Array([0x08])),
          put(b, Transform.componentId, 9, at(9))
        )
      )
    }
    // set to what it is: sent only if what was last sent was forgotten, which it was not
    if (t === 12) for (const [, component] of three) set(component, a, 1)
    for (const [kind, component] of three) say(`${kind}: ${has(component, a)} ${has(component, b)}`)
    if (t === 4 || t === 11 || t === 14) for (const [kind, component] of three) say(`${kind} dumped: ${dumped(component)}`)
  })
}

// The same from the engine alone (`tests/retrofit.rs`), with no other transport: a is spoken
// of once with a value that can be read, so that with a native core that receives the next
// message for it is the core's own, and then with values that cannot. The core hands such a
// message back for the SDK to fail on and log, and applies what comes after.
function unreadableFromTheEngine() {
  const [a, b] = entities(2)
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) for (const [, component, value] of three) for (const entity of [a, b]) component.create(entity, value(1))
    for (const [kind, component] of three) say(`${kind}: ${has(component, a)} ${has(component, b)}`)
    if (t === 8 || t === 12) for (const [kind, component] of three) say(`${kind} dumped: ${dumped(component)}`)
  })
}

// What a transport for peers is sent, and how: one array of bytes a tick from the SDK for an
// authoritative server, of any length and when there is nothing in it too, where the SDK in
// this repository sends a list of arrays of at most twelve thousand bytes and leaves out a
// message longer than that. Nothing is rewritten for peers either: a shared entity's messages
// are the ones the engine is sent. a is 512 and shared; b is 513 and not.
function sentToPeers() {
  // (that SDK's filter takes two lists the scene's own code keeps, which are left empty here)
  const filter = (syncFilter as unknown as (...given: unknown[]) => (message: any) => boolean)(engine, new Set(), new Set())
  beside('peers', { type: 'network', filter })
  const [a, b] = entities(2)
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) {
      for (const entity of [a, b]) {
        Transform.create(entity, { position: { x: 1, y: 0, z: 0 } })
        Own.create(entity, { n: 1 })
        TextShape.create(entity, { text: 'one' })
      }
      NetworkEntity.create(a, { entityId: 1 as Entity, networkId: 7 })
      SyncComponents.create(a, { componentIds: [Transform.componentId, Own.componentId, TextShape.componentId] })
    }
    if (t === 3) for (const entity of [a, b]) Transform.getMutable(entity).position.x = 3
    if (t === 4) for (const entity of [a, b]) Own.getMutable(entity).n = 4
    // longer than a message for peers may be
    if (t === 5) for (const entity of [a, b]) TextShape.getMutable(entity).text = 'long '.repeat(2600)
    if (t === 7) for (const entity of [a, b]) Other.create(entity, { m: 7 })
    if (t === 8) Own.deleteFrom(a)
    if (t === 9) engine.removeEntity(a)
    say(`a ${has(Transform, a)} ${has(TextShape, a)} | b ${has(Transform, b)} ${has(TextShape, b)}`)
  })
}

// The same for a transport of no kind, which is sent everything, and which keeps what it was
// sent to look at a tick later: the array it was handed is its own to keep.
function sentToAnother() {
  let last: Uint8Array | undefined
  const transport = {
    filter: () => true,
    send: async (sent: Uint8Array | Uint8Array[]) => {
      if (clock.t === 0) return
      const now = [sent].flat()[0]
      say(`sent ${Array.isArray(sent) ? 'a list' : 'one array'}, ${now ? hex(now).slice(0, 80) : 'empty'} | last tick's is now ${last ? hex(last).slice(0, 80) : '-'}`)
      last = now
    }
  }
  engine.addTransport(transport as never)
  const [a] = entities(1)
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) for (const [, component, value] of three) component.create(a, value(1))
    if (t === 2) set(Own, a, 2)
    if (t === 4) set(Billboard, a, 4)
    if (t === 5) set(Transform, a, 5)
  })
}

// A transport added while a tick's messages are being sent. Every case's is: the scene reads
// its case's name from a file before it starts one, and the answer comes while the engine's
// transport is waiting for the engine's own. The SDK for an authoritative server goes through
// its transports as they are by then, so the newcomer is sent that tick's messages too: what
// the engine said to begin with, and what the scene's modules wrote as they loaded. With a
// native core sending alone there is nothing left to send it, since the core wrote those
// messages itself: a known difference, held to in `tests/retrofit.rs`. (The SDK in this
// repository goes through the transports there were when it began, core or no core.)
function addedWhileSending() {
  const transport = {
    filter: () => true,
    send: async (sent: Uint8Array | Uint8Array[]) => {
      if (clock.t === 0) say(`sent as it was added: ${[sent].flat().map((bytes) => bytes.byteLength).join(' + ')} bytes`)
    }
  }
  engine.addTransport(transport as never)
}

// What a scene changes while a transport's send is being waited for. A tick's messages are
// worked out before any is sent, so such a change is the next tick's, whichever transport was
// being waited for. With a native core that is true only if the core writes its components'
// changes when the SDK works out its own, and not when its own transport's turn comes.
//
// Only a scene with a transport ahead of the engine's has anything waited for before the
// engine is sent its messages: one that imports that SDK's code for peers has that SDK's
// transport there. The scratch copy of this scene built with one there (`peers.ts`) is where
// this case does anything; in any other nothing calls the function and nothing changes.
//
// a is 512 and shared with peers, so its messages are written by the SDK; b is 513 and not,
// so with a core its Billboard and Transform are the core's to write.
function changedWhileSending() {
  const [a, b] = entities(2)
  whileSending.changes = () => {
    const t = clock.t
    if (t < 2 || t > 6) return
    for (const [, component, value] of three) {
      for (const entity of [a, b]) {
        if (component.has(entity)) set(component, entity, 10 + t)
        else component.create(entity, value(10 + t))
      }
    }
    if (t === 5) Billboard.deleteFrom(b)
  }
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) {
      for (const [, component, value] of three) component.create(a, value(1))
      NetworkEntity.create(a, { entityId: 1 as Entity, networkId: 7 })
      SyncComponents.create(a, { componentIds: three.map(([, component]) => component.componentId) })
    }
    for (const [kind, component] of three) {
      say(`${kind}: ${has(component, a)} ${has(component, b)} | changed ${changed(component)}`)
    }
  })
}

// Callbacks that say whether a change is to be let through. The engine never asks them: that
// SDK's own code for peers does (`__run_validateBeforeChange`), with the entity, the value
// that would be set, and two addresses. One for every entity is asked first, and the entity's
// own only if that one says yes. For a component of the scene's own, one the engine reads,
// and one that only gathers values. a to c are 512 to 514.
//
// The root entity cannot be asked about when the answer so far is yes: its number is 0, which
// is taken for there being no callback of its own and then called. That is that SDK's, and is
// kept.
function validated() {
  const [a, b, c] = entities(3)
  const kinds: [string, unknown][] = [
    ['own', Own],
    ['billboard', Billboard],
    ['results', PointerEventsResult]
  ]
  const asked: string[] = []
  const answers = { every: true, own: true }
  const ask = (kind: string, entity: Entity, value: unknown) =>
    `${kind} ${entity}: ${attempt(() => server(kinds.find(([name]) => name === kind)![1]).__run_validateBeforeChange(entity, value, '0xsender', '0xmaker'))}`

  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) {
      Own.create(a, { n: 1 })
      Billboard.create(a, { billboardMode: 1 })
      say(`with no callback: ${kinds.map(([kind]) => ask(kind, a, { n: 2 })).join(', ')}`)
    }
    if (t === 2) {
      for (const [kind, component] of kinds) {
        // for a alone, for nobody (no callback given), and for every entity
        server(component).validateBeforeChange(a, (value: unknown) => {
          asked.push(`${kind}'s own ${text(value)}`)
          return answers.own
        })
        server(component).validateBeforeChange(b, undefined)
        server(component).validateBeforeChange((value: unknown) => {
          asked.push(`${kind}'s for all ${text(value)}`)
          return answers.every
        })
      }
    }
    if (t >= 3 && t <= 6) {
      answers.every = t !== 4 && t !== 6
      answers.own = t !== 5 && t !== 6
      const said = kinds.flatMap(([kind]) => [a, b, c].map((entity) => ask(kind, entity, kind === 'own' ? { n: t } : undefined)))
      say(`every ${answers.every}, own ${answers.own}: ${said.join(', ')}`)
      for (const line of asked.splice(0)) say(`  asked ${line}`)
    }
    if (t === 7) {
      answers.every = true
      say(`the root: ${kinds.map(([kind]) => ask(kind, engine.RootEntity, undefined)).join(', ')}`)
      answers.every = false
      say(`the root, refused for all: ${kinds.map(([kind]) => ask(kind, engine.RootEntity, undefined)).join(', ')}`)
      asked.splice(0)
    }
    // a later callback takes the place of the earlier
    if (t === 8) {
      server(Own).validateBeforeChange(a, () => false)
      answers.every = true
      say(`replaced: ${ask('own', a, { n: 8 })}`)
    }
  })
}

// What a component would send of an entity (`getCrdtState`: its value's bytes and its
// timestamp, or nothing), and what it would make of a message without taking it
// (`__dry_run_updateFromCrdt`: 1 newer, 2 older, 3 no change, 4 the same age and losing to
// what is here, 5 the same age and winning). For a component of the scene's own and two the
// engine reads, which with a native core has their timestamps.
//
// a to d are 512 to 515:
// a  has a value, sent twice
// b  has a value from the second tick, asked about before it is first sent and after
// c  has none
// d  had one, taken away
//
// A value that JavaScript counts as false (0, false, '') has no state to give: that is that
// SDK's, and is kept.
function crdtState() {
  const other = beside('the other', {})
  const [a, b, c, d] = entities(4)
  const state = (component: unknown, entity: Entity) => {
    const state = server(component).getCrdtState(entity)
    return state ? `${hex(state.data)}@${state.timestamp}` : 'none'
  }
  // the same bytes but for the first that is not 0, which is one more or one less
  const greater = (bytes: Uint8Array, by: number) => {
    const changed = new Uint8Array(bytes)
    changed[changed.findIndex((byte) => byte !== 0)] += by
    return changed
  }
  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) {
      for (const [, component, value] of three) for (const entity of [a, d]) component.create(entity, value(1))
      Num.create(a, 0)
      Num.create(b, 5)
      Flag.create(a, false)
      Flag.create(b, true)
      Str.create(a, '')
      Str.create(b, 'x')
    }
    if (t === 2) {
      for (const [, component, value] of three) {
        set(component, a, 2)
        component.deleteFrom(d)
        component.create(b, value(2))
      }
    }
    // a value that arrives, and an authoritative one, for b
    if (t === 5) other.onmessage!(put(b, Billboard.componentId, 30, mode(6)))
    if (t === 7) other.onmessage!(forced(b, Billboard.componentId, 4, mode(7)))
    for (const [kind, component] of three) {
      say(`${kind} state: ${[a, b, c, d].map((entity) => state(component, entity)).join(' ')}`)
    }
    if (t === 3) {
      say(`a number ${state(Num, a)} ${state(Num, b)}, a flag ${state(Flag, a)} ${state(Flag, b)}, a string ${state(Str, a)} ${state(Str, b)}`)
      say(`results ${state(PointerEventsResult, a)}, the method is there: ${'getCrdtState' in Own} ${'getCrdtState' in PointerEventsResult}`)
    }
    if (t === 4) {
      for (const [kind, component] of three) {
        const id = component.componentId
        const run = (body: Record<string, unknown>) => attempt(() => server(component).__dry_run_updateFromCrdt({ componentId: id, ...body }))
        const mine = server(component).getCrdtState(a)!
        const [age, bytes] = [mine.timestamp, mine.data]
        const answers = [
          // against a's value
          run({ type: 1, entityId: a, timestamp: age + 1, data: bytes }),
          run({ type: 1, entityId: a, timestamp: age - 1, data: bytes }),
          run({ type: 1, entityId: a, timestamp: age, data: bytes }),
          run({ type: 1, entityId: a, timestamp: age, data: greater(bytes, 1) }),
          run({ type: 1, entityId: a, timestamp: age, data: greater(bytes, -1) }),
          run({ type: 1, entityId: a, timestamp: age, data: joined(bytes, new Uint8Array(1)) }),
          run({ type: 2, entityId: a, timestamp: age }),
          run({ type: 2, entityId: a, timestamp: age + 1 }),
          // a message that is no put and no delete
          run({ type: 3, entityId: a }),
          run({ type: 8, entityId: a, timestamp: age, data: bytes }),
          // against an entity with no value and no timestamp
          run({ type: 1, entityId: c, timestamp: 0, data: bytes }),
          run({ type: 2, entityId: c, timestamp: 0 }),
          // against an entity whose value was taken away, at the timestamp of that
          run({ type: 2, entityId: d, timestamp: age }),
          run({ type: 1, entityId: d, timestamp: age, data: bytes }),
          run({ type: 2, entityId: d, timestamp: age - 1 })
        ]
        say(`${kind} would: ${answers.join(' ')}`)
        say(`${kind} dumped after: ${dumped(component)}`)
      }
      say(`results would: ${server(PointerEventsResult).__dry_run_updateFromCrdt({ type: 4, entityId: a, componentId: PointerEventsResult.componentId, timestamp: 0, data: new Uint8Array() })}`)
    }
  })
}

// Not compared: a case with the native core saying, at one tick, how many of the engine's
// messages it dealt with itself and how many it gave back for failing to apply them, which V8
// has no core to say.
function counted(scene: () => void, at: number): () => void {
  return () => {
    scene()
    const receiving = (EngineApi as { ecs?: { receiving?: { counts(): number[] } } }).ecs?.receiving
    engine.addSystem(() => {
      if (clock.t !== at) return
      const counts = receiving?.counts()
      say(counts ? `the core dealt with ${counts[0]} and gave back ${counts[4]} it could not apply` : 'there is no core')
    })
  }
}

export const authoritative: Record<string, () => void> = {
  'authoritative-put': authoritativePut,
  'received-then-set': receivedThenSet,
  'peers-messages': peersMessages,
  'reserved-entities': reservedEntities,
  'reserved-from-the-engine': reservedFromTheEngine,
  unreadable,
  'unreadable-from-the-engine': unreadableFromTheEngine,
  // held to what they say in the guest, not compared
  'received-then-set-dealt': counted(receivedThenSet, 17),
  'unreadable-dealt': counted(unreadableFromTheEngine, 12),
  'reserved-from-the-engine-dealt': counted(reservedFromTheEngine, 10),
  'sent-to-peers': sentToPeers,
  'sent-to-another': sentToAnother,
  // a known difference: held to what it says, not compared
  'differs: added while sending': addedWhileSending,
  'changed-while-sending': changedWhileSending,
  validated,
  'crdt-state': crdtState
}
