// What the store cases share. Each makes, changes and reads components through every accessor
// a component has and logs what it is answered, with the tick; what it sends is compared as
// well. In V8 a component's values are a `Map` of the SDK's and its accessors are JavaScript.
// In the guest the values are tables of the native core's and the accessors a scene calls most
// are the core's own functions (`NativeStore` in `@dcl/ecs`, `js-guest/src/store.rs`), which
// have to answer as the SDK does to the letter.
import { Entity, ISchema, LastWriteWinElementSetComponentDefinition, Schemas, engine } from '@dcl/sdk/ecs'
import { clock } from './clock'

/**
 * Names for components of a scene's own whose numbers are among those the tests' engine has
 * as components (below 3000: 2505, 2441, 2624, 2621, 2541, 2377, 2056, 2844, 2809, 2140 and
 * 2296), so that it can be made to send a scene values of them (`store-received.ts`).
 *
 * Nothing a scene writes of its own components is sent to the engine: the SDK's transport
 * leaves out every component the engine does not read. It is written all the same, and the
 * callbacks waiting on it (`onChange`) are called as it is, in the order it is written in.
 */
const KNOWN = [
  'stores::op24',
  'stores::3cxpk',
  'stores::5x8c8',
  'stores::9lvoo',
  'stores::iokfv',
  'stores::jgilc',
  'stores::jh4oj',
  'stores::l2r8p',
  'stores::szq0x',
  'stores::unlew',
  'stores::vfnob'
]

/** A priority for a system that has to run before the ordinary ones. */
export const FIRST = 150e3

export type Any = LastWriteWinElementSetComponentDefinition<any>

/**
 * What a component has that its typings leave out: the SDK's own way through its values and
 * through its changed entities. The SDK's systems use both, and nothing stops a scene.
 */
export function inner(component: unknown) {
  return component as { iterator(): Iterable<[Entity, any]>; dirtyIterator(): Iterable<Entity> }
}

export function say(line: string) {
  console.log(`t${clock.t} ${line}`)
}

/** A key, so that a string is told from a number and -0 from 0. */
export function named(key: unknown): string {
  if (typeof key === 'string') return `'${key}'`
  if (typeof key === 'bigint') return `${key}n`
  if (typeof key === 'symbol') return 'a symbol'
  if (typeof key === 'object' && key !== null) return Array.isArray(key) ? `[${key}]` : 'an object'
  return Object.is(key, -0) ? '-0' : String(key)
}

/** A value in full. */
export function text(value: unknown): string {
  if (value === undefined) return 'undefined'
  return JSON.stringify(value, (_, part) => (part === undefined ? 'undefined' : typeof part === 'bigint' ? `${part}n` : part))
}

/**
 * What a call answers with, or what it throws. An error of the SDK's is told by its words,
 * which have to be the same; one of the interpreter's own by its kind, since no two word theirs
 * alike.
 */
export function attempt(call: () => unknown): string {
  try {
    return text(call())
  } catch (error) {
    if (error instanceof TypeError) return 'threw a TypeError'
    if (error instanceof RangeError) return 'threw a RangeError'
    if (error instanceof Error && error.constructor === Error) return `threw "${error.message}"`
    return `threw ${text(error)}`
  }
}

/** The entities a component has a value for, in the order it has them. */
export function keys(component: Any): string {
  return Array.from(inner(component).iterator(), ([entity]) => named(entity)).join(' ')
}

/** The entities a component has as changed, in the order they will be sent. */
export function changed(component: Any): string {
  return Array.from(inner(component).dirtyIterator(), named).join(' ')
}

/** The entities and values a query answers with. */
export function rows(query: Iterable<[Entity, ...unknown[]]>): string {
  return Array.from(query, ([entity, ...values]) => `${named(entity)}:${values.map(text).join('+')}`).join(' ')
}

/** Entities numbered from 512, in the order the tests name them. */
export function entities(count: number): Entity[] {
  const made: Entity[] = []
  for (let index = 0; index < count; index++) made.push(engine.addEntity())
  return made
}

/**
 * A schema that keeps the object it is given: the SDK's own for a scene's component
 * (`Schemas.Map`) copies what it is handed, and with it a getter is gone. Its value is
 * `{ n }`, written as one number.
 */
export const kept: ISchema<{ n: number }> = {
  serialize(value, builder) {
    builder.writeInt32(value.n)
  },
  deserialize(reader) {
    return { n: reader.readInt32() }
  },
  create() {
    return { n: 0 }
  },
  jsonSchema: { type: 'object', properties: {}, serializationType: 'unknown' }
}

/**
 * A component's whole state as the SDK dumps it (`dumpCrdtStateToBuffer`): a message for every
 * entity it has ever sent or been sent, in the order each first was, with its timestamp. Of
 * every entity, or of those `only` says yes to. In hexadecimal, a message to a word.
 */
export function dumped(component: Any, only?: (entity: Entity) => boolean): string {
  // as much of the SDK's buffer as a dump writes with
  const bytes: number[] = []
  const starts: number[] = []
  const buffer = {
    incrementWriteOffset(amount: number) {
      const at = bytes.length
      starts.push(at)
      for (let more = 0; more < amount; more++) bytes.push(0)
      return at
    },
    currentWriteOffset: () => bytes.length,
    writeBuffer(data: Uint8Array) {
      for (const byte of data) bytes.push(byte)
    },
    setUint32(at: number, value: number) {
      for (let byte = 0; byte < 4; byte++) bytes[at + byte] = (value >>> (8 * byte)) & 0xff
    }
  }
  component.dumpCrdtStateToBuffer(buffer as never, only)
  const hex = (from: number, to: number) => bytes.slice(from, to).map((byte) => byte.toString(16).padStart(2, '0')).join('')
  return starts.map((start, at) => hex(start, starts[at + 1] ?? bytes.length)).join(' ')
}

// The scene's own components, for every case: a scene defines its components as its modules
// load, and cannot once its `main` has been called. These are loaded before the SDK gives the
// engine its transport, and so before a native core arrives: the core takes each of them, with
// nothing in it, as it arrives.

/** `{ n }`, and `{ m }` beside it: 2505 and 2441. */
export const Own = engine.defineComponent(KNOWN[0], { n: Schemas.Int })
export const Other = engine.defineComponent(KNOWN[1], { m: Schemas.Int })
/** A value with a value inside it: 2624. */
export const Nested = engine.defineComponent(KNOWN[2], { n: Schemas.Int, inner: Schemas.Map({ deep: Schemas.Int }) })
/** Values that are not objects: a number, a string, a boolean. 2621, 2541, 2377. */
export const Num = engine.defineComponentFromSchema(KNOWN[3], Schemas.Int)
export const Str = engine.defineComponentFromSchema(KNOWN[4], Schemas.String)
export const Flag = engine.defineComponentFromSchema(KNOWN[5], Schemas.Boolean)
/** A value that is a list, and one that may be `undefined`: 2056 and 2844. */
export const List = engine.defineComponentFromSchema(KNOWN[6], Schemas.Array(Schemas.Int))
export const Maybe = engine.defineComponentFromSchema(KNOWN[7], Schemas.Optional(Schemas.Int))
/** `{ n }` as the object it was given: 2809. */
export const Kept = engine.defineComponentFromSchema(KNOWN[8], kept)
/** `{ n }`, which has values from before the core arrives (`store-before-core.ts`): 2140. */
export const Early = engine.defineComponent(KNOWN[9], { n: Schemas.Int })
