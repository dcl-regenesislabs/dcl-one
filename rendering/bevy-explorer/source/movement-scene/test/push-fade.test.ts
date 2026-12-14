import assert from 'node:assert/strict'
import { test } from 'node:test'
import { engine, Transform } from '@dcl/sdk/ecs'
import { Vector3 } from '@dcl/sdk/math'
import { beginTick } from '../src/clock'
import { EXTERNAL_ENV_DRAG, EXTERNAL_GROUND_FRICTION } from '../src/constants'
import { setGrounded } from '../src/ground'
import { horizontalResyncMove, updateHorizontalVelocity } from '../src/horizontal'
import { prevExternalVelocity, velocity } from '../src/index'
import { initStepCasts, updateVerticalVelocity } from '../src/vertical'
import { initWalkSystem } from '../src/walk'
import { DT } from './player'

// what one step leaves of a push's sideways speed in the air and on the ground
const AIR = Math.exp(-EXTERNAL_ENV_DRAG * DT)
const GROUND = Math.exp(-(EXTERNAL_ENV_DRAG + EXTERNAL_GROUND_FRICTION) * DT)
const PUSH = 35.4
const NO_PUSH = Vector3.Zero()

// One tick of the scene's models in the order its tick runs them (src/index.ts, applyMovement): the ground casts find
// the ground or not (`onGround`), the engine reports the push `push`, and the vertical model runs before the horizontal
// one. Returns the reply's velocity.
function tick(onGround: boolean, push: Vector3 = NO_PUSH): Vector3 {
  setGrounded(onGround)
  Vector3.copyFrom(push, prevExternalVelocity)
  beginTick(DT, DT)
  updateVerticalVelocity()
  updateHorizontalVelocity()
  return velocity
}

// The avatar standing still on the ground with no push left, whatever the test before left the models in.
async function stand() {
  if (!started) {
    // The models read the camera, the walk's drop cast and the step casts, which the engine's first update registers.
    initWalkSystem()
    initStepCasts()
    await engine.update(0)
    Transform.createOrReplace(engine.CameraEntity, {})
    started = true
  }
  // long enough for a push that launched the avatar to end, and for the avatar to land
  for (let i = 0; i < 240; i++) tick(true)
  horizontalResyncMove(Vector3.Zero())
}
var started = false

const is = (actual: number, expected: number, what: string) =>
  assert.ok(Math.abs(actual - expected) < 1e-9, `${what}: ${actual} m/s, not ${expected}`)

test('a push that launches a standing avatar fades sideways as in the air from the tick it arrives', async () => {
  await stand()
  const launch = tick(true, Vector3.create(PUSH, PUSH, 0))
  assert.ok(launch.y > 0, `the push lifts the avatar: ${launch.y} m/s`)
  is(launch.x, PUSH * AIR, 'the tick of the push')
  is(tick(false).x, PUSH * AIR * AIR, 'the tick after')
})

test('a sideways push fades as on the ground while the avatar stands, and as in the air from the tick it is off its support', async () => {
  await stand()
  // the avatar stands on its support on the tick of the push
  is(tick(true, Vector3.create(PUSH, 0, 0)).x, PUSH * GROUND, 'the tick of the push')
  // the push carried it past the support's edge within that step: the casts find no ground and it falls
  const off = tick(false)
  assert.ok(off.y < 0, `the avatar falls: ${off.y} m/s`)
  is(off.x, PUSH * GROUND * AIR, 'the tick off the support')
  is(tick(false).x, PUSH * GROUND * AIR * AIR, 'the tick after')
})

test('a sideways push on an avatar that stays on the ground fades as on the ground', async () => {
  await stand()
  let expected = PUSH
  for (let i = 0; i < 5; i++) {
    expected *= GROUND
    is(tick(true, i === 0 ? Vector3.create(PUSH, 0, 0) : NO_PUSH).x, expected, `tick ${i}`)
  }
})
