// A value written out so that two values a scene could tell apart are written differently.
// `JSON.stringify` is not that: it leaves out a field that is `undefined`, writes -0 as 0 and
// NaN as null, and says nothing of whether an object is frozen or shared.
//
// What is written, for the decode cases (`cases/decode.ts`), which hold the object the native
// core makes of a value's bytes to the one the SDK's decoder makes:
//
// - a number as JavaScript prints it, which is a different text for every number, but for -0,
//   written `-0`. (Which NaN a NaN is cannot be told without a typed array, and is not said.)
// - a string in quotes, a character that is not printable ASCII as its UTF-16 unit, `é`.
// - an object as `{key:value,...}` and a list as `[0:value,...,length<w-->:n]`: every key of
//   its own, names and symbols, in the object's order. A field that can be written, listed
//   and reconfigured is the key alone; a frozen object's field, which can only be listed, is
//   `key*`; any other has its three flags after it, `key<w-->`; a getter or a setter is said.
// - after it, `!x` when it is closed to new fields, and `^null` or `^other` when its prototype
//   is not `Object.prototype` (`Array.prototype` for a list).
// - a `Uint8Array` as `bytes(0a0b)`.
// - an object met a second time as `#n`, the nth object written: so two fields that are one
//   object are told from two that are equal, and so are two values described one after the
//   other by the same describer.

function number(value: number): string {
  return Object.is(value, -0) ? '-0' : String(value)
}

function quoted(value: string): string {
  let out = '"'
  for (let at = 0; at < value.length; at++) {
    const unit = value.charCodeAt(at)
    const plain = unit >= 0x20 && unit < 0x7f && unit !== 0x22 && unit !== 0x5c
    out += plain ? value[at] : `\\u${unit.toString(16).padStart(4, '0')}`
  }
  return out + '"'
}

function key(object: object, name: string | symbol, seen: Map<object, number>): string {
  const label = typeof name === 'symbol' ? `@@${String(name.description)}` : /^[A-Za-z0-9_$]+$/.test(name) ? name : quoted(name)
  const field = Object.getOwnPropertyDescriptor(object, name)!
  const flags = (field.writable ? 'w' : '-') + (field.enumerable ? 'e' : '-') + (field.configurable ? 'c' : '-')
  if (field.get || field.set) {
    return `${label}<${field.get ? 'get' : ''}${field.set ? 'set' : ''} ${flags.slice(1)}>`
  }
  const mark = flags === 'wec' ? '' : flags === '-e-' ? '*' : `<${flags}>`
  return `${label}${mark}:${one(field.value, seen)}`
}

function one(value: unknown, seen: Map<object, number>, whole = false): string {
  switch (typeof value) {
    case 'undefined':
      return 'undefined'
    case 'number':
      return number(value)
    case 'string':
      return quoted(value)
    case 'boolean':
      return String(value)
    case 'bigint':
      return `${value}n`
    case 'symbol':
      return 'a symbol'
    case 'function':
      return 'a function'
  }
  if (value === null) return 'null'
  const object = value as object
  const met = seen.get(object)
  if (met !== undefined && !whole) return `#${met}`
  if (met === undefined) seen.set(object, seen.size + 1)

  if (object instanceof Uint8Array) {
    return `bytes(${Array.from(object, (byte) => byte.toString(16).padStart(2, '0')).join('')})`
  }
  const list = Array.isArray(object)
  const fields = Reflect.ownKeys(object).map((name) => key(object, name, seen))
  const prototype = Object.getPrototypeOf(object)
  const usual = list ? Array.prototype : Object.prototype
  return (
    (list ? `[${fields.join(',')}]` : `{${fields.join(',')}}`) +
    (Object.isExtensible(object) ? '' : '!x') +
    (prototype === usual ? '' : prototype === null ? '^null' : '^other')
  )
}

/**
 * A function that describes values. An object it has described before it names by its number,
 * so the second of two reads of one value says what the two share. With `whole`, the value
 * itself is described again even where it has been described before, and only what is in it
 * is named by number.
 */
export function describer(): (value: unknown, whole?: boolean) => string {
  const seen = new Map<object, number>()
  return (value, whole) => one(value, seen, whole)
}
