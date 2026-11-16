// A component changed while it is being gone through, by `iterator`, by `dirtyIterator` and by
// `engine.getEntitiesWith`: what is added is reached, what is deleted before it is reached is
// not, what is deleted and made again is reached again at the end, and a value replaced is
// read as it is when it is reached. Loops inside loops over one component, loops left early,
// and iterators stepped by hand, kept from one tick to the next, and asked again once they are
// over.
//
// Twice over: for a component of the scene's own and for one the engine reads (`Billboard`).
// Each has the ten entities from 512 (0 to 9 below) and then whatever a tick adds.
import { Billboard, Entity, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, Own, attempt, changed, entities, inner, say, text } from '../stores'

export function storeLoops() {
  const made = entities(10)
  const short = (entity: Entity) => `${(entity as number) - (made[0] as number)}`

  const kinds: [string, Any, (n: number) => unknown, (value: any) => number][] = [
    ['own', Own, (n) => ({ n }), (value) => value.n],
    ['billboard', Billboard, (n) => ({ billboardMode: n }), (value) => value.billboardMode]
  ]

  for (const [kind, component, value, read] of kinds) {
    // the two ways of going through one component's values
    const ways: [string, () => Iterable<[Entity, any]>][] = [
      ['iterator', () => inner(component).iterator()],
      ['getEntitiesWith', () => engine.getEntitiesWith(component) as Iterable<[Entity, any]>]
    ]
    const all = () => Array.from(inner(component).iterator(), ([entity, stored]) => `${short(entity)}=${read(stored)}`).join(' ')
    const fresh = (count: number) => entities(count).map((entity, at) => (component.create(entity, value(100 + at)), entity))
    let later: Iterator<[Entity, any]>[] = []
    let laterChanged: Iterator<Entity> | undefined

    engine.addSystem(() => {
      const [e0, e1, e2, e3, e4, e5, e6, e7] = made
      switch (clock.t) {
        case 1:
          for (const [at, entity] of made.entries()) component.create(entity, value(at))
          break

        // changed as it is gone through
        case 2:
        case 3: {
          const [way, go] = ways[clock.t - 2]
          const seen: string[] = []
          let again = true
          for (const [entity, stored] of go()) {
            seen.push(`${short(entity)}=${read(stored)}`)
            if (entity === e1) {
              component.deleteFrom(e3)
              component.deleteFrom(e0)
            }
            if (entity === e2 && again) {
              again = false
              component.deleteFrom(e2)
              component.create(e2, value(20 + clock.t))
            }
            if (entity === e4) {
              fresh(2)
              component.createOrReplace(e6, value(60 + clock.t))
              component.getMutable(e7)
            }
            if (entity === e5) component.create(e3, value(30 + clock.t))
          }
          say(`${kind} ${way}, changed on the way: ${seen.join(' ')}`)
          say(`${kind} then has ${all()} | changed ${changed(component)}`)
          // every one of the ten is there again for the next, the first of them now last
          component.deleteFrom(e0)
          component.create(e0, value(0))
          break
        }

        // a loop inside a loop over the same component, the inner one taking entities away
        case 4:
        case 5: {
          const [way, go] = ways[clock.t - 4]
          const pairs: string[] = []
          const [x, y] = fresh(2)
          for (const [outer] of go()) {
            let inner = 0
            for (const [entity] of go()) {
              inner += 1
              if (outer === e1 && entity === e2) component.deleteFrom(x)
              if (outer === e4 && entity === e4) component.deleteFrom(e5)
            }
            pairs.push(`${short(outer)}x${inner}`)
          }
          say(`${kind} ${way}, nested: ${pairs.join(' ')}`)
          component.deleteFrom(y)
          component.create(e5, value(5))
          break
        }

        // left early, and stepped by hand
        case 6:
        case 7: {
          const [way, go] = ways[clock.t - 6]
          const seen: string[] = []
          for (const [entity] of go()) {
            if (seen.length === 3) break
            seen.push(short(entity))
          }
          say(`${kind} ${way}, left after three: ${seen.join(' ')}, and again: ${Array.from(go()).length}`)

          const step = (result: IteratorResult<[Entity, any]>) =>
            `${Object.keys(result).join('+')} ${result.done ? `done ${text(result.value)}` : `${short(result.value[0])}=${read(result.value[1])}`}`
          const iterable = go()
          const byHand = iterable[Symbol.iterator]()
          say(`${kind} ${way}, by hand: itself ${(byHand as unknown) === iterable} ${(byHand as unknown as Iterable<unknown>)[Symbol.iterator]() === byHand}`)
          const first = byHand.next()
          say(`${kind} ${way}, by hand: ${step(first)}, ${step(byHand.next())}`)
          // the one it would come to next is taken away, and the one after replaced
          const rest = Array.from(inner(component).iterator(), ([entity]) => entity)
          component.deleteFrom(rest[2])
          component.createOrReplace(rest[3], value(77))
          say(`${kind} ${way}, by hand: ${step(byHand.next())}`)
          say(`${kind} ${way}, by hand: returned ${step(byHand.return!('over' as never))}, ${step(byHand.next())}, ${step(byHand.next())}`)
          say(`${kind} ${way}, by hand: returned again ${step(byHand.return!(undefined as never))}`)
          component.create(rest[2], value(2))

          const thrown = go()[Symbol.iterator]()
          thrown.next()
          say(`${kind} ${way}, by hand: ${attempt(() => thrown.throw!(new Error('enough')))}, then ${step(thrown.next())}`)
          const unstarted = go()[Symbol.iterator]()
          say(`${kind} ${way}, by hand: ${attempt(() => unstarted.throw!(new Error('not begun')))}, then ${step(unstarted.next())}`)
          const returned = go()[Symbol.iterator]()
          say(`${kind} ${way}, by hand: returned unbegun ${step(returned.return!('early' as never))}, then ${step(returned.next())}`)

          // gone through to the end, and asked again when there is more
          const ended = go()[Symbol.iterator]()
          let count = 0
          while (!ended.next().done) count += 1
          const [more] = fresh(1)
          say(`${kind} ${way}, by hand: ${count} to the end, then ${step(ended.next())} with one more, ${step(ended.next())}`)
          component.deleteFrom(more)

          // the first of a pair is the entity, and each step's pair is its own
          const pairs = go()[Symbol.iterator]()
          const [one, two] = [pairs.next().value, pairs.next().value]
          say(`${kind} ${way}, by hand: ${one !== two} ${Array.isArray(one)} ${one.length} ${typeof one[0]} ${Object.isFrozen(one)}`)
          break
        }

        // kept from one tick to the next
        case 8: {
          later = ways.map(([, go]) => go()[Symbol.iterator]())
          const first = later.map((iterator) => short(iterator.next().value[0]))
          say(`${kind} kept: ${first.join(' ')}`)
          const rest = Array.from(inner(component).iterator(), ([entity]) => entity)
          component.deleteFrom(rest[1])
          fresh(1)
          // and one through the changed entities, which are none once the tick's messages
          // are written: it goes on to those changed after that
          laterChanged = inner(component).dirtyIterator()[Symbol.iterator]()
          say(`${kind} changed, kept: ${short(laterChanged.next().value)}`)
          break
        }
        case 9: {
          const before = Array.from(inner(component).dirtyIterator()).length
          component.getMutable(made[9])
          component.getMutable(made[8])
          const changedSince: string[] = []
          for (let step = laterChanged!.next(); !step.done; step = laterChanged!.next()) changedSince.push(short(step.value))
          say(`${kind} changed, kept, the tick after: ${before} left, then ${changedSince.join(' ')}`)
          const rest = later.map((iterator) => {
            const seen: string[] = []
            for (let step = iterator.next(); !step.done; step = iterator.next()) seen.push(short(step.value[0]))
            return seen.join(' ')
          })
          say(`${kind} kept, the tick after: ${rest.join(' | ')}`)
          break
        }

        // many taken away while something is part of the way through
        case 10:
        case 11: {
          const [way, go] = ways[clock.t - 10]
          const crowd = fresh(120)
          const through = go()[Symbol.iterator]()
          const seen: string[] = []
          const take = (count: number) => {
            for (let taken = 0; taken < count; taken++) {
              const step = through.next()
              if (step.done) return
              seen.push(`${short(step.value[0])}=${read(step.value[1])}`)
            }
          }
          take(30)
          // every one of the crowd but each tenth, before and after where it has got to
          for (const [at, entity] of crowd.entries()) if (at % 10 !== 3) component.deleteFrom(entity)
          take(4)
          const [late] = fresh(1)
          for (const entity of made.slice(0, 6)) component.deleteFrom(entity)
          take(1000)
          say(`${kind} ${way}, a crowd thinned: ${seen.slice(26).join(' ')}`)
          say(`${kind} ${way}, a crowd thinned: has ${all()}`)
          for (const [at, entity] of crowd.entries()) if (at % 10 === 3) component.deleteFrom(entity)
          component.deleteFrom(late)
          for (const [at, entity] of made.slice(0, 6).entries()) component.create(entity, value(at))
          say(`${kind} ${way}, and put back: has ${all()}`)
          break
        }

        // the changed entities, changed as they are gone through
        case 12: {
          const seen: string[] = []
          component.getMutable(made[8])
          component.getMutable(made[9])
          for (const entity of inner(component).dirtyIterator()) {
            seen.push(short(entity))
            if (entity === made[8]) component.getMutable(made[7])
            if (entity === made[9]) component.getMutable(made[8])
            if (entity === made[7]) component.createOrReplace(made[6], value(6))
          }
          say(`${kind} changed, changed on the way: ${seen.join(' ')}`)
          const changes = inner(component).dirtyIterator()[Symbol.iterator]()
          const first = changes.next()
          say(`${kind} changed, by hand: ${short(first.value)} ${text(changes.return!('over'))} ${text(changes.next())}`)
          break
        }
        case 13:
          say(`${kind} at the end: has ${all()} | changed ${changed(component)}`)
          break
      }
    })
  }
}
