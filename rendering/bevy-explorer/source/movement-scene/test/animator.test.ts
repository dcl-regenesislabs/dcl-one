import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Animator, AnimatorController, Condition, State, Transition } from '../src/animator'

// Small state machines: every state plays its own looping clip of 1 s, so normalized time is seconds.
const on = (param: string): Condition[] => [[param, 'if']]
const go = (to: string, o: Partial<Transition> = {}): Transition => ({ to, duration: 0, fixed: true, ...o })
function machine(states: Record<string, Transition[]>, any: Transition[] = []): AnimatorController {
  const entries = Object.entries(states)
  return {
    entry: entries[0][0],
    any,
    states: Object.fromEntries(entries.map(([name, transitions]): [string, State] => [name, { motion: { clip: name }, transitions }])),
    clips: Object.fromEntries(entries.map(([name]) => [name, { length: 1, loop: true }])),
  }
}

test('an Any State transition is taken before the current state\'s own', () => {
  const a = new Animator(machine({ A: [go('B', { when: on('go') })], B: [], C: [] }, [go('C', { when: on('go') })]))
  assert.equal(a.update({ go: true }, 0.1).state, 'C')
})

test('an Any State transition that may not transition to itself is skipped in its own destination', () => {
  const a = new Animator(machine({ A: [go('B', { when: on('toB') })], B: [] }, [go('A', { when: on('toA'), noSelf: true })]))
  assert.equal(a.update({ toA: true }, 0.1).entered, false)
  assert.equal(a.update({ toB: true }, 0.1).state, 'B')
  assert.equal(a.update({ toA: true }, 0.1).state, 'A')
})

// A -> B with a cross-fade of 0.5 s; then B -> C, or A's other transition A -> D, during that cross-fade.
function crossFading(interruption?: 'source' | 'destination') {
  const a = new Animator(machine({
    A: [go('B', { when: on('toB'), duration: 0.5, interruption }), go('D', { when: on('toD') })],
    B: [go('C', { when: on('toC') })],
    C: [],
    D: [],
  }))
  a.update({ toB: true }, 0.1)
  return a
}

test('during a cross-fade with no interruption source no transition starts', () => {
  const a = crossFading()
  assert.equal(a.update({ toC: true, toD: true }, 0.1).state, 'B')
  assert.equal(a.update({}, 0.5).state, 'B')
  assert.equal(a.update({ toC: true }, 0.1).state, 'C')
})

test('a cross-fade that the destination interrupts lets the destination\'s transitions start', () => {
  const a = crossFading('destination')
  assert.equal(a.update({ toD: true }, 0.1).state, 'B')
  assert.equal(a.update({ toC: true }, 0.1).state, 'C')
})

test('a cross-fade that the source interrupts lets the source\'s other transitions start, not the destination\'s', () => {
  const a = crossFading('source')
  assert.equal(a.update({ toC: true }, 0.1).state, 'B')
  assert.equal(a.update({ toB: true }, 0.1).entered, false)
  assert.equal(a.update({ toD: true }, 0.1).state, 'D')
})

// A -> B with a cross-fade of `fade` s; B leaves to C at the exit time 0.5. Returns the update of `dt` s, counted from
// the one that starts B, that starts C.
function exitUpdate(fade: number, dt = 0.25): number {
  const a = new Animator(machine({ A: [go('B', { when: on('toB'), duration: fade })], B: [go('C', { exitTime: 0.5 })], C: [] }))
  a.update({ toB: true }, dt)
  for (let n = 1; n <= 12; n++) if (a.update({}, dt).state === 'C') return n
  return NaN
}

test('an exit time crossed inside the cross-fade waits for the next cycle', () => {
  // the crossing at 0.5 s falls inside a 0.6 s cross-fade; the next one is at 1.5 s
  assert.equal(exitUpdate(0.6), 6)
  // so does one inside the update that ends the cross-fade: that update ends at 0.75 s, the next at 1.5 s
  assert.equal(exitUpdate(0.6, 0.75), 2)
})

test('an exit time crossed after the cross-fade is taken on the update that ends the cross-fade', () => {
  // the update from 0.25 s to 0.5 s ends a 0.4 s cross-fade and then crosses 0.5 s
  assert.equal(exitUpdate(0.4), 2)
})

test('a trigger lasts the one update it is set in', () => {
  const a = new Animator(machine({ A: [go('B', { when: [['go', 'if'], ['ready', 'if']] })], B: [] }))
  assert.equal(a.update({ go: true, ready: false }, 0.1).state, 'A')
  assert.equal(a.update({ ready: true }, 0.1).state, 'A', 'the trigger of the update before no longer counts')
  assert.equal(a.update({ go: true, ready: true }, 0.1).state, 'B')
})

test('a state that starts on a clip variant is as long as the variant', () => {
  // B plays B2, twice as long as B, when it starts with `alt`; B leaves at the exit time 0.5
  const c = machine({ A: [go('B', { when: on('toB') })], B: [go('C', { exitTime: 0.5 })], C: [] })
  c.states.B.variant = { when: on('alt'), clips: { B: 'B2' } }
  c.clips.B2 = { length: 2, loop: true }
  const exit = (alt: boolean) => {
    const a = new Animator(c)
    assert.equal(a.update({ toB: true, alt }, 0.25).clip, alt ? 'B2' : 'B')
    for (let n = 1; n <= 12; n++) if (a.update({}, 0.25).state === 'C') return n * 0.25
    return NaN
  }
  assert.equal(exit(false), 0.5)
  assert.equal(exit(true), 1)
})

test('a state whose clip the caller picks times its exit by its tree', () => {
  // B's tree has one child, B2, twice as long as A; B leaves at the exit time 0.5, 1 s after it starts
  const c = machine({ A: [go('B', { when: on('toB') })], B: [go('C', { exitTime: 0.5 })], C: [] })
  c.states.B.motion = { scene: 'pose', tree: { param: 'x', children: [{ clip: 'B2', at: 0 }] } }
  c.clips.B2 = { length: 2, loop: true }
  const a = new Animator(c)
  assert.equal(a.update({ toB: true }, 0.25).scene, 'pose')
  let n = 1
  while (n <= 12 && a.update({}, 0.25).state !== 'C') n++
  assert.equal(n * 0.25, 1)
})

test('a table with a clip or a state that cannot be timed is refused', () => {
  const table = (edit: (c: AnimatorController) => void) => () => {
    const c = machine({ A: [go('B', { when: on('toB') })], B: [go('A', { exitTime: 1 })] })
    edit(c)
    return new Animator(c)
  }
  assert.doesNotThrow(table(() => {}))
  assert.throws(table((c) => { c.clips.B.length = 0 }), /B: B is 0 s long/)
  assert.throws(table((c) => { delete c.clips.B }), /B: B is not in the table's clips/)
  assert.throws(table((c) => { c.states.B.speed = 0 }), /B: speed 0/)
  assert.throws(table((c) => { c.states.B.motion = { param: 'x', children: [{ clip: 'B', at: 0, timeScale: -1 }] } }),
    /B: B at a time scale of -1/)
  assert.throws(table((c) => { c.states.B.motion = { scene: 'pose' } }), /B -> A needs a length B does not have/)
  assert.throws(table((c) => { c.states.A.transitions[0].to = 'D' }), /A -> D: no such state/)
  assert.throws(table((c) => { c.states.A.transitions[0].duration = -1 }), /A -> B: duration -1/)
})

test('a state that keeps the previous clip is left only by a fixed duration', () => {
  // B keeps A's clip, so its length is A's, not one of its own
  const table = (edit: (c: AnimatorController) => void) => () => {
    const c = machine({ A: [go('B', { when: on('toB') })], B: [go('A', { when: on('toA') })] })
    c.states.B.motion = 'previous'
    edit(c)
    return new Animator(c)
  }
  assert.doesNotThrow(table(() => {}))
  assert.throws(table((c) => { c.states.B.transitions[0].exitTime = 0.5 }), /B -> A needs a length B does not have/)
  assert.throws(table((c) => { c.states.B.transitions[0].fixed = false }), /B -> A needs a length B does not have/)
  // an Any State transition leaves every state, B included
  assert.throws(table((c) => { c.any.push(go('A', { when: on('any'), fixed: false, duration: 0.1 })) }),
    /Any State -> A needs a length B does not have/)
})
