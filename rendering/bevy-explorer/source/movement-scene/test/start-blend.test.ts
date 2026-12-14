import assert from 'node:assert/strict'
import { test } from 'node:test'
import { LOCOMOTION } from '../src/character-animator'
import { START_BLEND_SECONDS, StartBlend } from '../src/start-blend'
import { MovementAnimation } from '@dcl/sdk/ecs'

const DT = 1 / 60

const near = (a: number | undefined, b: number) => a !== undefined && Math.abs(a - b) < 1e-9

const clip = (src: string, o: Partial<MovementAnimation> = {}): MovementAnimation =>
  ({ src, idle: false, loop: true, speed: 1, transitionSeconds: 0.1, sounds: [], ...o })
const idleClip = () => clip(LOCOMOTION.idle, { idle: true })

// A blend that has seen the animation stand for a while.
function standing(): StartBlend {
  const blend = new StartBlend()
  for (let n = 0; n < 30; n++) blend.update(idleClip(), DT)
  return blend
}

// Updates the blend with `animation` and returns the transition it publishes.
function next(blend: StartBlend, animation: MovementAnimation): number | undefined {
  blend.update(animation, DT)
  return animation.transitionSeconds
}

test('the clip that turns the animation non-idle takes the pose out of standing over 0.25 s', () => {
  // the idle clip of a move the engine makes, then a walk
  assert.equal(next(standing(), clip(LOCOMOTION.idle)), START_BLEND_SECONDS)
  assert.equal(next(standing(), clip(LOCOMOTION.walk)), START_BLEND_SECONDS)
})

test('each looping clip started within the blend ends its transition at the 0.25 s mark', () => {
  const blend = standing()
  next(blend, clip(LOCOMOTION.idle))
  // the walk a frame later, then the gait changes at 0.1 s and 0.15 s
  assert.ok(near(next(blend, clip(LOCOMOTION.walk)), START_BLEND_SECONDS - DT))
  for (let n = 2; n < 6; n++) next(blend, clip(LOCOMOTION.walk))
  assert.ok(near(next(blend, clip(LOCOMOTION.jog)), START_BLEND_SECONDS - 6 * DT))
  for (let n = 7; n < 9; n++) next(blend, clip(LOCOMOTION.jog))
  assert.ok(near(next(blend, clip(LOCOMOTION.run)), START_BLEND_SECONDS - 9 * DT))
})

test('a clip whose own transition is longer than what is left of the 0.25 s keeps its own', () => {
  const blend = standing()
  for (let n = 0; n < 6; n++) next(blend, clip(LOCOMOTION.walk))
  assert.equal(next(blend, clip(LOCOMOTION.jog, { transitionSeconds: 0.3 })), 0.3)
})

test('after 0.25 s the clips blend as the animation says', () => {
  const blend = standing()
  const quick = { transitionSeconds: 0.05 }
  for (let n = 0; n < 12; n++) assert.ok(next(blend, clip(LOCOMOTION.walk, quick))! > 0.05, `tick ${n} is within the blend`)
  for (let n = 12; n < 16; n++) next(blend, clip(LOCOMOTION.walk, quick))
  assert.equal(next(blend, clip(LOCOMOTION.jog, quick)), 0.05)
  assert.equal(next(blend, clip(LOCOMOTION.run, quick)), 0.05)
})

test('a one-shot keeps its own transition and ends the blend', () => {
  // a jump's take-off on the frame the animation turns non-idle
  let blend = standing()
  assert.equal(next(blend, clip('jump-start', { loop: false, transitionSeconds: 0.125 })), 0.125)
  assert.equal(next(blend, clip('jump-loop')), 0.1)
  // and a few frames after the turn, with the walk that made it still within the blend
  blend = standing()
  next(blend, clip(LOCOMOTION.walk))
  for (let n = 1; n < 3; n++) assert.ok(near(next(blend, clip(LOCOMOTION.walk)), START_BLEND_SECONDS - n * DT))
  assert.equal(next(blend, clip('jump-start', { loop: false, transitionSeconds: 0.125 })), 0.125)
  assert.equal(next(blend, clip('jump-loop')), 0.1)
})

test('an idle the animation returns to before the 0.25 s mark ends its transition there', () => {
  const blend = standing()
  for (let n = 0; n < 6; n++) next(blend, clip(LOCOMOTION.walk))
  // the walk released at 0.1 s: the pose still leaves the start, into the idle
  assert.ok(near(next(blend, idleClip()), START_BLEND_SECONDS - 6 * DT))
  assert.ok(near(next(blend, idleClip()), START_BLEND_SECONDS - 7 * DT))
})

test('each turn to non-idle starts a new 0.25 s', () => {
  // again before the last blend ends
  let blend = standing()
  for (let n = 0; n < 3; n++) next(blend, clip(LOCOMOTION.walk))
  for (let n = 3; n < 6; n++) next(blend, idleClip())
  assert.equal(next(blend, clip(LOCOMOTION.walk)), START_BLEND_SECONDS)
  // and after it
  blend = standing()
  for (let n = 0; n < 20; n++) next(blend, clip(LOCOMOTION.walk))
  for (let n = 20; n < 40; n++) assert.equal(next(blend, idleClip()), 0.1, `tick ${n} is past the blend`)
  assert.equal(next(blend, clip(LOCOMOTION.walk)), START_BLEND_SECONDS)
  assert.ok(near(next(blend, clip(LOCOMOTION.walk)), START_BLEND_SECONDS - DT))
})
