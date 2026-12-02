import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Animator } from '../src/animator'
import { CHARACTER_ANIMATOR as C } from '../src/character-animator'

test('the animator accepts the table: every state can be timed and leads to states of the table', () => {
  assert.doesNotThrow(() => new Animator(C))
})

test('every state of the table can be left', () => {
  for (const [name, st] of Object.entries(C.states)) assert.ok(st.transitions.length > 0, `${name} has no transition out`)
})
