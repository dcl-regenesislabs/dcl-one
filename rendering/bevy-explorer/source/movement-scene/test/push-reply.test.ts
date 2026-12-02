import assert from 'node:assert/strict'
import { test } from 'node:test'
import { beginTick } from '../src/clock'
import { GRAVITY, VERTICAL_DAMP_TIME } from '../src/constants'
import { initParameters } from '../src/parameters'
import { GlideProp, initialVState, replyVerticalSpeed, takePush, vadvance, VState } from '../src/vertical'

const G = -GRAVITY.y
const RATES = [30, 60, 144]

// The avatar's height as the engine moves it: each tick the scene takes the push the engine reported, runs the frame's
// step, and the engine moves the avatar at the reply's vertical speed for the frame. The avatar starts in the air at
// rest, or with `landing` on the ground on the tick it lands at that speed; `push(t)` is the tick's push (an impulse, or
// a force times the frame).
function fly(fps: number, push: (t: number, dt: number) => number, seconds: number, glide = false, landing?: number) {
  initParameters(undefined, undefined)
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
    takePush(s, push(i * dt, dt), onGround)
    vadvance(s, glide, false, onGround, false, dt)
    speed = replyVerticalSpeed(s)
    y += speed * dt
    top = Math.max(top, y)
  }
  return { top, speed }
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

test('a steady upward force climbs at (F - g) * tau at every frame rate', () => {
  for (const fps of RATES) {
    close(fly(fps, (_, dt) => 20 * dt, 4).speed, (20 - G) * VERTICAL_DAMP_TIME, 0.005, `20 N at ${fps} fps`)
  }
})

test('a steady upward force while gliding climbs at (F - g) * sink / g at every frame rate', () => {
  for (const fps of RATES) {
    close(fly(fps, (_, dt) => 20 * dt, 3, true).speed, (20 - G) * (1 / G), 0.005, `20 N gliding at ${fps} fps`)
  }
})
