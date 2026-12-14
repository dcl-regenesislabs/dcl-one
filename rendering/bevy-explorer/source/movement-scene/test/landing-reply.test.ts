import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Vector3 } from '@dcl/sdk/math'
import { GROUNDED_ANGLE, PLAYER_COLLIDER_RADIUS } from '../src/constants'
import { GroundHit } from '../src/ground'
import { landingReply } from '../src/vertical'

const STEP = 1 / 60
const cosOf = (degrees: number) => Math.cos(degrees * Math.PI / 180)
const CANOPY = cosOf(22) // a parasol's canopy

// The capsule cast's hit on a face whose normal has y `normalY`, `gap` m under the capsule. The face falls toward +x.
const hitAt = (gap: number, normalY = CANOPY): GroundHit =>
  ({ length: PLAYER_COLLIDER_RADIUS + gap, normal: Vector3.create(Math.sqrt(1 - normalY * normalY), normalY, 0) })

test('a fall that would pass the walkable ground under the avatar in the next step reaches it and goes no further', () => {
  // 10 m/s down, 5 cm above the face
  const vy = landingReply(-10, 0, 0, hitAt(0.05), 0, STEP)
  assert.ok(Math.abs(vy * STEP + 0.05) < 1e-9, `${vy}`)
})

test('a fall moving down the face reaches the face where the step ends', () => {
  // 10 m/s down and 8 m/s across, down a 25 degree face, 5 cm above it: the face falls 8 / 60 * tan 25 under the step
  const vy = landingReply(-10, 8, 0, hitAt(0.05, cosOf(25)), 0, STEP)
  const drop = 0.05 + 8 * STEP * Math.tan(25 * Math.PI / 180)
  assert.ok(drop > 0.1, `${drop}: more than the grounded band past the first gap`)
  assert.ok(Math.abs(vy * STEP + drop) < 1e-9, `${vy}`)
})

test('a fall moving up the face reaches the face where the step ends, and never rises', () => {
  // 2 m/s up a 25 degree face: it rises less than the gap under the step
  const rise = 2 * STEP * Math.tan(25 * Math.PI / 180)
  const vy = landingReply(-10, -2, 0, hitAt(0.05, cosOf(25)), 0, STEP)
  assert.ok(Math.abs(vy * STEP + 0.05 - rise) < 1e-9, `${vy}`)
  // 8 m/s up it: it rises more than the gap, so the fall stops and the move meets the face
  assert.equal(landingReply(-10, -8, 0, hitAt(0.05, cosOf(25)), 0, STEP), 0)
})

test('a fall that does not reach the ground in the next step goes out whole', () => {
  assert.equal(landingReply(-10, 0, 0, hitAt(0.5), 0, STEP), -10)
})

test('a fall onto ground just walkable is cut, onto a face too steep to stand on it goes out whole', () => {
  assert.ok(landingReply(-10, 0, 0, hitAt(0.05, cosOf(GROUNDED_ANGLE - 0.5)), 0, STEP) > -10)
  assert.equal(landingReply(-10, 0, 0, hitAt(0.05, cosOf(GROUNDED_ANGLE + 0.5)), 0, STEP), -10)
})

test('on a steep face the slide down it goes out whole', () => {
  assert.equal(landingReply(-10, 0, 0, hitAt(0.05), 60, STEP), -10)
})

test('a rise, and a fall with no ground under it, go out whole', () => {
  assert.equal(landingReply(5, 0, 0, hitAt(0.05), 0, STEP), 5)
  assert.equal(landingReply(-10, 0, 0, undefined, 0, STEP), -10)
})

test('on or in the ground the fall stops', () => {
  assert.ok(landingReply(-10, 0, 0, hitAt(0, 1), 0, STEP) === 0)
  assert.ok(landingReply(-10, 0, 0, hitAt(-0.01, 1), 0, STEP) === 0)
})
