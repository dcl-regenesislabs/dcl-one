import assert from 'node:assert/strict'
import { test } from 'node:test'
import { JUMP_COYOTE_TIME } from '../src/constants'
import { initialVState } from '../src/vertical'
import { DT, on, Player } from './player'

const NEVER = initialVState().airLaunchT

// A player sliding down the face past the coyote time, the ground cast finding the face under the feet each tick and
// the ray from the centre finding the floor at `floor` (-Infinity: none in reach).
function sliding(floor: number) {
  const p = new Player()
  p.ticks(30, true)
  const tick = () => {
    p.s.ground = p.s.y
    p.s.rayGround = floor
    p.tick(false, 1, on(85))
  }
  for (let i = 0; i < Math.ceil(JUMP_COYOTE_TIME / DT) + 10; i++) tick()
  return { p, tick }
}

test('at the foot of a steep face, a press on the step that reaches the floor is no air jump, as over the ground', () => {
  // where the next step goes: the floor halfway down it
  const probe = sliding(-Infinity)
  const y = probe.p.s.y
  probe.tick()
  const floorY = (y + probe.p.s.y) / 2

  const { p, tick } = sliding(floorY)
  assert.equal(p.s.y, y)
  assert.equal(p.s.jumpCount, 1, 'sliding past the coyote time is in the air')
  p.press()
  tick()
  assert.equal(p.s.airLaunchT, NEVER, 'an air jump on the step that reaches the floor')
  // as the same press does falling onto the ground: the landing spends it
  const fall = new Player()
  fall.ticks(30, true)
  for (let i = 0; i < Math.ceil(JUMP_COYOTE_TIME / DT) + 10; i++) fall.tick(false)
  const step = new Player()
  Object.assign(step.s, fall.s)
  step.tick(false)
  fall.s.ground = (fall.s.y + step.s.y) / 2
  fall.press()
  fall.tick(false)
  assert.equal(fall.s.airLaunchT, NEVER)
  assert.deepEqual([p.s.jumpCount, p.s.triggerT, p.s.airPressT], [fall.s.jumpCount, fall.s.triggerT, fall.s.airPressT])
  p.tick(true)
  fall.tick(true)
  for (const s of [p.s, fall.s]) assert.ok(!s.launched && !s.airLaunched && s.jumpCount === 0, 'a jump on the landing')

  // the floor the step does not reach: the air jump, as over the ground
  const { p: q, tick: qtick } = sliding(probe.p.s.y - 1)
  q.press()
  qtick()
  assert.ok(q.s.airLaunchT > q.s.t, 'the floor out of the step\'s reach, a press is an air jump')
  assert.equal(q.s.jumpCount, 2)
})
