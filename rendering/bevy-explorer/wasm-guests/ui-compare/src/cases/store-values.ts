// What each accessor hands back, and what it throws. `storeValues`: which object is which
// (`create` answers with the object it stored, `getMutable` with that same object, `get` with
// a new frozen copy of it every time, one level deep), for a component of the scene's own, for
// one the engine reads, which keeps the very object it is given, and for a Transform; values
// that are not objects (a number, a string, a boolean, which may be 0, '' and false, and
// `null`, and `undefined`) and values that are lists; a value with more to it than plain
// fields; and a value written through a reference kept from an earlier tick, which `get` has
// to read; and a copy made while the scene has its own function in the place of one the SDK
// makes a copy with. `storeErrors`: every error a component throws, word for word.
import { Billboard, Entity, Transform, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, Flag, List, Maybe, Nested, Num, Own, Str, attempt, changed, entities, keys, say, text } from '../stores'

export function storeValues() {
  const Own = Nested
  const [a, b, c, d] = entities(4)
  let keptOwn: any, keptBillboard: any, keptList: any, keptTransform: any

  // every answer a component gives about one entity
  const every = (component: Any, entity: Entity) =>
    [
      component.has(entity),
      text(component.getOrNull(entity)),
      attempt(() => component.get(entity)),
      text(component.getMutableOrNull(entity)),
      attempt(() => component.getMutable(entity)),
      attempt(() => component.getOrCreateMutable(entity)),
      attempt(() => component.create(entity))
    ].join(' ')

  engine.addSystem(() => {
    switch (clock.t) {
      // which object is which
      case 1: {
        const givenOwn = { n: 1, inner: { deep: 2 } }
        keptOwn = Own.create(a, givenOwn)
        say(`own: stored is given ${keptOwn === givenOwn}, is what getMutable has ${keptOwn === Own.getMutable(a)} ${keptOwn === Own.getMutableOrNull(a)} ${keptOwn === Own.getOrCreateMutable(a)}`)
        const [first, second] = [Own.get(a), Own.get(a)]
        say(`own: get is a copy ${first !== keptOwn} ${first !== second} ${first !== Own.getOrNull(a)}, frozen ${Object.isFrozen(first)} ${Object.isFrozen(Own.getOrNull(a))}, one level ${Object.isFrozen(first.inner)} ${first.inner === keptOwn.inner}`)
        givenOwn.n = 50
        keptOwn.inner.deep = 3
        say(`own: written through what was given ${text(Own.get(a))}`)
        keptOwn.n = 7
        say(`own: written through what was stored ${text(Own.get(a))} ${text(first)}`)

        const givenBillboard = { billboardMode: 1 }
        keptBillboard = Billboard.create(a, givenBillboard)
        say(`billboard: stored is given ${keptBillboard === givenBillboard}, is what getMutable has ${keptBillboard === Billboard.getMutable(a)} ${keptBillboard === Billboard.getOrCreateMutable(a)}`)
        const read = Billboard.get(a)
        say(`billboard: get is a copy ${read !== keptBillboard} ${read !== Billboard.get(a)}, frozen ${Object.isFrozen(read)} ${Object.isFrozen(keptBillboard)}`)
        givenBillboard.billboardMode = 2
        say(`billboard: written through what was given ${text(Billboard.get(a))} ${text(read)}`)
        const replaced = Billboard.createOrReplace(a, { billboardMode: 3 as number })
        say(`billboard: replaced ${replaced !== keptBillboard} ${replaced === Billboard.getMutable(a)} ${text(Billboard.get(a))} ${text(keptBillboard)}`)
        keptBillboard = replaced
        say(`billboard: made with nothing ${text(Billboard.create(b))} ${text(Billboard.createOrReplace(c))} ${text(Billboard.getOrCreateMutable(d))}`)

        keptTransform = Transform.create(a, { position: { x: 1, y: 2, z: 3 } })
        const transform = Transform.get(a)
        say(`transform: ${keptTransform === Transform.getMutable(a)} ${transform !== keptTransform} ${Object.isFrozen(transform)} ${Object.isFrozen(transform.position)} ${transform.position === keptTransform.position}`)
        break
      }

      // written through a reference kept from an earlier tick, with nothing said
      case 3:
        keptOwn.n = 30
        keptBillboard.billboardMode = 4
        keptTransform.position.x = 30
        say(`a tick later: ${text(Own.get(a))} ${text(Billboard.get(a))} ${text(Transform.get(a).position)} | changed ${changed(Own)}|${changed(Billboard)}|${changed(Transform)}`)
        break
      case 4:
        // and then said
        Own.getMutable(a)
        Billboard.getMutable(a)
        Transform.getMutable(a)
        break

      // values that are not objects
      case 5: {
        const falsy: [string, Any, unknown, unknown][] = [
          ['number', Num, 0, 5],
          ['string', Str, '', 'text'],
          ['boolean', Flag, false, true]
        ]
        for (const [kind, component, nothing, something] of falsy) {
          say(`${kind}: made ${text(component.create(a, nothing))} ${text(component.create(b, something))} ${text(component.create(c))}`)
          for (const entity of [a, b, c, d]) say(`${kind} of ${entity}: ${every(component, entity)}`)
          say(`${kind}: has ${keys(component)} | ${Array.from(engine.getEntitiesWith(component), ([entity, value]) => `${entity}=${text(value)}`).join(' ')}`)
          say(`${kind}: deleted ${text(component.deleteFrom(a))} ${text(component.deleteFrom(b))} ${text(component.deleteFrom(a))}, then ${text(component.createOrReplace(a, nothing))}`)
        }
        // a value that is nothing: `null`, where a schema keeps what it is given
        say(`null: made ${text(Num.createOrReplace(b, null as unknown as number))}`)
        say(`null of ${b}: ${every(Num, b)} | changed ${changed(Num)}`)
        say(`null: deleted ${text(Num.deleteFrom(b))} ${Num.has(b)}`)
        break
      }
      case 6: {
        // and `undefined`, which a schema of a value that may be absent stores
        say(`undefined: made ${text(Maybe.create(a))} ${text(Maybe.create(b, 0))} ${text(Maybe.createOrReplace(c, undefined))}`)
        for (const entity of [a, b, c, d]) say(`undefined of ${entity}: ${every(Maybe, entity)}`)
        say(`undefined: has ${keys(Maybe)} | changed ${changed(Maybe)}`)
        say(`undefined: ${Array.from(engine.getEntitiesWith(Maybe, Num), ([entity, maybe, num]) => `${entity}=${text(maybe)}+${text(num)}`).join(' ')}`)
        say(`undefined: deleted ${text(Maybe.deleteFrom(a))} ${text(Maybe.deleteFrom(a))} ${Maybe.has(a)}`)
        break
      }

      // lists
      case 7: {
        const given = [1, 2, 3]
        keptList = List.create(a, given)
        const read = List.get(a) as unknown as number[]
        say(`list: stored is given ${keptList === given} ${keptList === List.getMutable(a)}, get is a copy ${read !== keptList} ${read !== List.get(a)} ${Array.isArray(read)} ${Object.isFrozen(read)} ${text(read)}`)
        keptList.push(4)
        say(`list: written through what was stored ${text(List.get(a))} ${text(read)} ${attempt(() => read.push(5))}`)
        // a list with a gap, and with more to it than its entries
        const gappy = [1, , 3] as number[]
        ;(gappy as any).extra = 'field'
        List.create(b, gappy)
        const copy = List.get(b) as any
        say(`list: a gap ${copy.length} ${1 in copy} ${text(copy)} ${copy.extra}, made with nothing ${text(List.create(c))}`)
        List.deleteFrom(b)
        break
      }
      case 8:
        keptList.length = 1
        say(`list: a tick later ${text(List.get(a))} | changed ${changed(List)}`)
        break

      // values with more to them than plain fields: `get` copies what a spread copies
      case 9: {
        const mark = Symbol('mark')
        class Mode {
          billboardMode = 1
          get fromItsClass() {
            return 'inherited'
          }
        }
        const value: any = new Mode()
        value[mark] = 'kept'
        Object.defineProperty(value, 'hidden', { value: 'not counted', enumerable: false })
        Object.defineProperty(value, 'computed', { get: () => value.billboardMode * 10, enumerable: true })
        Billboard.createOrReplace(b, value)
        const read: any = Billboard.get(b)
        say(`more to it: ${text(read)} ${Object.keys(read).join('+')} ${read[mark]} ${'hidden' in read} ${read.fromItsClass} ${read instanceof Mode} ${Object.getOwnPropertyDescriptor(read, 'computed')?.value}`)
        say(`more to it, from a query: ${Array.from(engine.getEntitiesWith(Billboard), ([entity, each]) => `${entity}:${Object.keys(each).join('+')}`).join(' ')}`)

        // a proxy: what `get` asks of it, in order
        const asked: string[] = []
        let watching = false
        const proxy = new Proxy(
          { billboardMode: 2 },
          {
            ownKeys(target) {
              if (watching) asked.push('keys')
              return Reflect.ownKeys(target)
            },
            getOwnPropertyDescriptor(target, key) {
              if (watching) asked.push(`describe ${String(key)}`)
              return Reflect.getOwnPropertyDescriptor(target, key)
            },
            get(target, key, receiver) {
              if (watching) asked.push(`get ${String(key)}`)
              return Reflect.get(target, key, receiver)
            }
          }
        )
        Billboard.createOrReplace(c, proxy)
        watching = true
        const fromProxy = Billboard.get(c)
        const same = Billboard.getMutable(c) === proxy
        watching = false
        say(`a proxy: ${text(fromProxy)} ${same}, asked ${asked.join(', ')}`)
        Billboard.createOrReplace(c, { billboardMode: 2 })
        Billboard.createOrReplace(b, { billboardMode: 1 })
        break
      }

      // What the SDK makes a copy with, replaced by the scene: `Object.freeze`, `Array.isArray`,
      // and `Object` itself. The SDK's copy calls whatever is there when it is made.
      case 10: {
        const { freeze } = Object
        let frozen = 0
        Object.freeze = ((value: unknown) => {
          frozen += 1
          return value
        }) as typeof Object.freeze
        const thawed = Billboard.get(a)
        const rows = Array.from(engine.getEntitiesWith(Billboard, Transform), ([, billboard]) => Object.isFrozen(billboard))
        Object.freeze = freeze
        say(`freeze replaced: ${Object.isFrozen(thawed)} ${rows.join(' ')} called ${frozen} times ${text(thawed)}, and put back: ${Object.isFrozen(Billboard.get(a))}`)

        const { isArray } = Array
        Array.isArray = (() => true) as unknown as typeof Array.isArray
        const asList = attempt(() => Billboard.get(a))
        Array.isArray = isArray
        say(`isArray replaced: ${asList}, and put back: ${text(Billboard.get(a))}`)

        const everything = globalThis as unknown as { Object: unknown }
        const real = everything.Object
        everything.Object = { freeze: (value: unknown) => value }
        const unfrozen = Billboard.get(a)
        everything.Object = real
        say(`Object replaced: ${Object.isFrozen(unfrozen)}, and put back: ${Object.isFrozen(Billboard.get(a))}`)
        break
      }
    }
  })
}

export function storeErrors() {
  const [a, b] = entities(2)
  const kinds: [string, Any][] = [
    ['own', Own],
    ['number', Num],
    ['billboard', Billboard],
    ['transform', Transform]
  ]
  const names = [b, `${b}`, 513.5, undefined, null, NaN, {}, [1, 2], true, -1, 2 ** 40] as unknown as Entity[]

  engine.addSystem(() => {
    if (clock.t === 1) {
      for (const [, component] of kinds) component.create(a)
      return
    }
    if (clock.t === 2) {
      for (const [kind, component] of kinds) {
        say(`${kind}: made twice ${attempt(() => component.create(a))} ${attempt(() => component.create(a, component.getMutable(a)))}`)
        for (const name of names) {
          say(`${kind}: ${attempt(() => component.get(name))} | ${attempt(() => component.getMutable(name))}`)
          say(`${kind}: ${text(component.getOrNull(name))} ${text(component.getMutableOrNull(name))} ${text(component.deleteFrom(name))} ${component.has(name)}`)
        }
        // an accessor taken off its component: those that ask the component for another fail
        const { get, getOrNull, has, getMutable, getMutableOrNull, getOrCreateMutable } = component
        say(`${kind}, taken off: ${text(get(a))} ${text(getOrNull(a))} ${has(a)} ${text(getMutableOrNull(a))} ${attempt(() => getMutable(a))} ${attempt(() => getOrCreateMutable(b))} ${attempt(() => getOrCreateMutable(a))}`)
        say(`${kind}: nothing was made by any of that: ${keys(component)}`)
      }
      const error = (() => {
        try {
          Own.get(b)
        } catch (thrown) {
          return thrown as Error
        }
      })()
      say(`an error is an Error: ${error instanceof Error} ${error?.constructor === Error} ${error?.name} ${Object.keys(error ?? {}).join('+')}`)
    }
  })
}
