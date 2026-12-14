import assert from 'node:assert/strict'
import { test } from 'node:test'
import { beginTick, tickAdvance } from '../src/clock'
import { PBAvatarLocomotionSettings } from '@dcl/sdk/ecs'
import { GRAVITY, GLIDE_FALL_SPEED, MAX_SPEED, VERTICAL_DAMP_TIME } from '../src/constants'
import { glidingFallingSpeed, initParameters } from '../src/parameters'
import { GlideProp, initialVState, verticalTick, VState } from '../src/vertical'
import { capSpeed } from '../src/index'
import { Vector3 } from '@dcl/sdk/math'

const G = -GRAVITY.y
const RATES = [30, 60, 144]

// The avatar's height as the engine moves it: each tick the scene takes the push the engine reported, runs the frame's
// step (verticalTick, as the scene's tick does), and the engine moves the avatar at the reply's vertical speed for the
// frame. The avatar starts in the air at
// rest, or with `landing` on the ground on the tick it lands at that speed; `push(t)` is the tick's push (an impulse, or
// a force over the mass times the frame).
function fly(
  fps: number, push: (t: number, dt: number) => number, seconds: number, glide = false, landing?: number, sink?: number,
) {
  initParameters(sink === undefined ? undefined : { glidingFallingSpeed: sink } as PBAvatarLocomotionSettings, undefined)
  const dt = 1 / fps
  const s: VState = initialVState()
  if (glide) {
    // gliding at the default sink speed, well past the jump that opened it
    Object.assign(s, { prop: GlideProp.GLIDING, propT: -10, consumedT: -10, glideClosedT: -10, jumpCount: 9, vy: -1, vg: -1 })
  }
  if (landing !== undefined) Object.assign(s, { vy: -landing, vg: -landing })
  let y = 0, top = 0, speed = 0
  for (let i = 0; i < Math.round(seconds * fps); i++) {
    const onGround = landing !== undefined && i === 0
    beginTick(dt, dt)
    const p = push(i * dt, dt)
    speed = verticalTick(s, p, onGround, onGround && p > G * dt, glide, false, false, dt, dt)
    y += speed * dt
    top = Math.max(top, y)
  }
  return { top, speed, y }
}

// The avatar's height as the engine moves it from standing, with the jump key pressed on the first tick and held: the
// jump leaves the ground on the second tick. `push(i)` is tick i's push. The avatar stands until the model launches.
function jump(fps: number, push: (i: number, dt: number) => number, seconds: number) {
  initParameters(undefined, undefined)
  const dt = 1 / fps
  const s: VState = initialVState()
  let y = 0, top = 0, ground = true
  for (let i = 0; i < Math.round(seconds * fps); i++) {
    beginTick(dt, dt)
    s.launched = false
    const p = push(i, dt)
    const speed = verticalTick(s, p, ground, ground && p > G * dt, i >= 1, false, false, dt, dt)
    if (s.launched) ground = false
    // the scene's tick makes a new press due on the next step
    if (i === 0) s.triggerT = s.t
    y += speed * dt
    if (y < 0) { y = 0; ground = true }
    top = Math.max(top, y)
  }
  return { top, y }
}

// v' = a - v / tau from v0, while v stays positive: the height at the top
function closedFormTop(v0: number, tau: number): number {
  const vInf = -G * tau
  const t = tau * Math.log(1 + v0 / (G * tau))
  return vInf * t + tau * (v0 - vInf) * (1 - Math.exp(-t / tau))
}

const close = (actual: number, expected: number, tolerance: number, what: string) =>
  assert.ok(Math.abs(actual - expected) <= tolerance * Math.abs(expected), `${what}: ${actual} against ${expected}`)

test('an upward impulse peaks at the closed-form height at every frame rate', () => {
  for (const v0 of [10, 25]) {
    const expected = closedFormTop(v0, VERTICAL_DAMP_TIME)
    for (const fps of RATES) {
      close(fly(fps, (t) => (t === 0 ? v0 : 0), 3).top, expected, 0.005, `${v0} m/s at ${fps} fps`)
    }
  }
})

test('a pad that launches the avatar on the tick it lands sends it as high whatever speed it landed at', () => {
  for (const fps of RATES) {
    const still = fly(fps, (t) => (t === 0 ? 15 : 0), 3, false, 0).top
    for (const landing of [5, 15, 30]) {
      close(fly(fps, (t) => (t === 0 ? 15 : 0), 3, false, landing).top, still, 0.005, `landing at ${landing} m/s, ${fps} fps`)
    }
  }
})

test('a steady upward force up to g takes its share of gravity exactly at every frame rate', () => {
  for (const fps of RATES) {
    const hold = fly(fps, (_, dt) => G * dt, 20)
    assert.ok(Math.abs(hold.y) < 1e-6 && Math.abs(hold.speed) < 1e-6, `${G} m/s² at ${fps} fps: ${hold.y} m, ${hold.speed} m/s`)
    close(fly(fps, (_, dt) => 8 * dt, 3).y, -0.5 * (G - 8) * 3 * 3, 0.001, `8 m/s² at ${fps} fps`)
  }
})

test('a force that balances gravity holds the avatar when the frames alternate in length', () => {
  // The engine reports a force as force * its previous frame; the reply moves the avatar over the current frame.
  initParameters(undefined, undefined)
  const s: VState = initialVState()
  const frames = [1 / 40, 1 / 90]
  let y = 0, speed = 0
  for (let i = 1; i <= 10 * 65; i++) {
    const prev = frames[(i - 1) % 2], frame = frames[i % 2]
    beginTick(prev, frame)
    speed = verticalTick(s, G * prev, false, false, false, false, false, tickAdvance, prev)
    y += speed * frame
  }
  assert.ok(Math.abs(y) < 1e-6 && Math.abs(speed) < 1e-6, `${y} m, ${speed} m/s`)
})

test('a steady upward force climbs at (F - g) * tau at every frame rate', () => {
  for (const fps of RATES) {
    close(fly(fps, (_, dt) => 20 * dt, 4).speed, (20 - G) * VERTICAL_DAMP_TIME, 0.005, `20 m/s² at ${fps} fps`)
  }
})

test('a steady upward force while gliding climbs at (F - g) * sink / g at every frame rate', () => {
  for (const fps of RATES) {
    close(fly(fps, (_, dt) => 20 * dt, 3, true).speed, (20 - G) * (1 / G), 0.005, `20 m/s² gliding at ${fps} fps`)
  }
})

test('a sink speed a scene sets that is not finite or is too large keeps the glide finite', () => {
  for (const [sink, kept] of [[Infinity, GLIDE_FALL_SPEED], [NaN, GLIDE_FALL_SPEED], [1e9, MAX_SPEED], [-5, 0]]) {
    const { y } = fly(60, () => 0, 1, true, undefined, sink)
    assert.equal(glidingFallingSpeed, kept, `sink ${sink}`)
    assert.ok(Number.isFinite(y) && y <= 0, `sink ${sink}: the glider moved ${y} m`)
  }
})

test('a push weaker than gravity leaves a standing avatar on the ground', () => {
  for (const fps of RATES) {
    const dt = 1 / fps
    initParameters(undefined, undefined)
    const s: VState = initialVState()
    for (let i = 0; i < fps; i++) {
      beginTick(dt, dt)
      assert.equal(verticalTick(s, 8 * dt, true, false, false, false, false, dt, dt), 0, `8 m/s² at ${fps} fps, tick ${i}`)
    }
  }
})

test('a push on the tick a jump leaves the ground lifts about as high at every frame rate', () => {
  // a pad launches through the push (it goes in before the steps), a weak push goes in after them
  for (const pad of [15, 0.1]) {
    const reference = jump(144, (i) => (i === 1 ? pad : 0), 4).top
    for (const fps of [30, 60]) {
      close(jump(fps, (i) => (i === 1 ? pad : 0), 4).top, reference, 0.01, `a ${pad} m/s push with the jump at ${fps} fps`)
    }
  }
})

test('a long fall stops speeding up at the speed the reply is capped at, and the model falls as far as the avatar', () => {
  for (const across of [0, 10, 50]) {
    for (const fps of RATES) {
      initParameters(undefined, undefined)
      const dt = 1 / fps
      const s: VState = initialVState()
      let y = 0, speed = 0
      for (let i = 0; i < 10 * fps; i++) {
        beginTick(dt, dt)
        // the scene caps the speed it sends (src/index.ts), here while moving sideways at `across`
        const v = Vector3.create(across, verticalTick(s, 0, false, false, false, false, false, dt, dt), 0)
        capSpeed(v)
        speed = v.y
        y += speed * dt
      }
      const reach = MAX_SPEED / G
      close(y, -(0.5 * G * reach * reach + MAX_SPEED * (10 - reach)), 1e-6, `${across} m/s sideways, the avatar at ${fps} fps`)
      close(s.y, y, 1e-6, `${across} m/s sideways, the model at ${fps} fps`)
      close(speed, -MAX_SPEED, 1e-9, `${across} m/s sideways, the speed at ${fps} fps`)
    }
  }
})

test('a fall at the cap holds the capped speed under a steady upward force, at every frame rate', () => {
  // a force of g that starts once the fall is at the cap, and half of g from rest
  for (const [force, start, seconds] of [[G, 6, 12], [G / 2, 0, 14]]) {
    for (const fps of RATES) {
      initParameters(undefined, undefined)
      const dt = 1 / fps
      const s: VState = initialVState()
      let y = 0, speed = 0
      for (let i = 0; i < seconds * fps; i++) {
        beginTick(dt, dt)
        speed = Math.max(-MAX_SPEED, verticalTick(s, i * dt >= start - 1e-9 ? force * dt : 0, false, false, false, false, false, dt, dt))
        y += speed * dt
      }
      // the fall speeds up at g - force from the force's start, and at g before it
      const a = start > 0 ? G : G - force
      const reach = MAX_SPEED / a
      close(y, -(0.5 * a * reach * reach + MAX_SPEED * (seconds - reach)), 1e-6, `${force} m/s² from ${start} s, the avatar at ${fps} fps`)
      close(s.y, y, 1e-6, `${force} m/s² from ${start} s, the model at ${fps} fps`)
      close(speed, -MAX_SPEED, 1e-9, `${force} m/s² from ${start} s, the speed at ${fps} fps`)
    }
  }
})

test('the speed sent is capped horizontally and vertically apart', () => {
  const v = Vector3.create(60, -70, 80)
  capSpeed(v)
  close(v.x, 30, 1e-12, 'x')
  close(v.y, -MAX_SPEED, 1e-12, 'y')
  close(v.z, 40, 1e-12, 'z')
  const slow = Vector3.create(3, 20, -4)
  capSpeed(slow)
  assert.deepEqual([slow.x, slow.y, slow.z], [3, 20, -4])
})
