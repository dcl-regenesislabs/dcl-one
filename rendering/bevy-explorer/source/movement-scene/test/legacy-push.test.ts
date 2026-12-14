import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Vector3 } from '@dcl/sdk/math'
import {
  arriveLegacy, handOver, legacyHoldsGravity, legacyLaunches, legacyVerticalSpeed, resetLegacy, stepLegacy
} from '../src/legacy-push'
import { initParameters } from '../src/parameters'
import { beginTick } from '../src/clock'
import { initialVState, vadvance, VState } from '../src/vertical'

// the default locomotion: the glider sinks at 1 m/s
initParameters(undefined, undefined)

const up = (y: number) => Vector3.create(0, y, 0)

// Height the legacy pushes move the player over `seconds` in the air at `fps`, an impulse `impulse` on the first tick
// and a steady force `force` throughout, from a model at rest
function rise(fps: number, seconds: number, impulse: Vector3 | undefined, force: Vector3 | undefined, gliding = false): number {
  resetLegacy()
  const h = 1 / fps
  const model = { vy: 0, vg: 0, ve: 0, jumpCount: 2, y: 0 }
  let y = 0
  for (let i = 0; i < Math.round(seconds * fps); i++) {
    arriveLegacy(i === 0 ? impulse : undefined, force)
    legacyHoldsGravity(model, false)
    handOver(model, 10)
    y += stepLegacy(h, false, gliding).y * h
  }
  return y
}

test('a legacy impulse fades at 1.5/s, the same height at any frame rate', () => {
  // 25 * (1 - e^-1.5) / 1.5 over 1 s, gravity being the model's
  const exact = 25 * (1 - Math.exp(-1.5)) / 1.5
  for (const fps of [20, 30, 60, 144]) assert.ok(Math.abs(rise(fps, 1, up(25), undefined) - exact) < 1e-6, `${fps} fps`)
})

test('a legacy impulse is capped at 50 m/s as a whole vector', () => {
  resetLegacy()
  arriveLegacy(Vector3.create(60, 0, 80), undefined)
  const v = stepLegacy(1e-6, false, false)
  assert.ok(Math.abs(Math.hypot(v.x, v.z) - 50) < 1e-3)
  assert.ok(Math.abs(v.x / v.z - 0.75) < 1e-6)
})

test('a legacy force of 4g climbs at the speed of its first tick, 0.6 m/s, at any frame rate', () => {
  for (const fps of [30, 60, 144]) {
    const y = rise(fps, 2, undefined, up(40))
    assert.ok(Math.abs(y - 0.6 * 2) < 0.05, `${fps} fps: ${y}`)
  }
})

test('a legacy force between g and 4g holds the player, drifting as the fixed tick steps around 0, at any frame rate', () => {
  // 30 N climbs about 0.2 m/s, 11 N sinks about 0.29 m/s
  for (const fps of [30, 60, 144]) {
    assert.ok(Math.abs(rise(fps, 4, undefined, up(30)) / 4 - 0.2) < 0.03, `30 N at ${fps} fps`)
    assert.ok(Math.abs(rise(fps, 4, undefined, up(11)) / 4 + 0.29) < 0.03, `11 N at ${fps} fps`)
  }
})

test('a legacy force over 4g climbs at F - 4g, with no fade', () => {
  // 0.8 m/s at the first tick (F - g over a tick), then 0.2 m/s more at each tick (F - 4g): 99 ticks moved in 2 s
  const exact = 0.02 * (0.8 * 99 + 0.2 * 98 * 99 / 2)
  for (const fps of [30, 60, 144]) {
    const y = rise(fps, 2, undefined, up(50))
    assert.ok(Math.abs(y - exact) < 0.05, `${fps} fps: ${y}`)
  }
})

test('gliding, a legacy force is 1.5 times as strong and the fall stops at the sink speed', () => {
  // 8 N gliding = 12 N: held, drifting down slowly; with none the glide's sink speed (1 m/s)
  assert.ok(Math.abs(rise(60, 4, undefined, up(8), true) / 4 + 0.2) < 0.1)
  assert.ok(Math.abs(rise(60, 4, undefined, up(1e-6), true) / 4 + 1) < 0.1)
})

test('an upward legacy impulse stops the fall and gives the jumps back near the ground', () => {
  resetLegacy()
  const model = { vy: -12, vg: -12, ve: -1, jumpCount: 2, y: 0 }
  arriveLegacy(up(6), undefined)
  assert.ok(legacyLaunches(false))
  handOver(model, 0.5)
  assert.deepEqual(model, { vy: 0, vg: 0, ve: 0, jumpCount: 0, y: 0 })
  const high = { vy: -12, vg: -12, ve: 0, jumpCount: 2, y: 0 }
  arriveLegacy(up(6), undefined)
  handOver(high, 5)
  assert.equal(high.jumpCount, 2)
})

test('a legacy force takes the vertical speed from the model, and gives the fall back once it ends', () => {
  resetLegacy()
  const model = { vy: -5, vg: -5, ve: 1, jumpCount: 1, y: 0 }
  arriveLegacy(undefined, up(5))
  assert.ok(legacyHoldsGravity(model, false))
  handOver(model, 10)
  assert.deepEqual(model, { vy: 0, vg: 0, ve: 0, jumpCount: 1, y: 0 })
  stepLegacy(0.11, false, false)
  arriveLegacy(undefined, undefined)
  assert.ok(!legacyHoldsGravity(model, false))
  handOver(model, 10)
  // -4 m/s taken, and 5 fixed ticks of (5 - 10) m/s² in 0.11 s
  assert.ok(Math.abs(model.vy + 4.5) < 1e-6, `${model.vy}`)
  assert.equal(model.vg, model.vy)
})

// Travel of the legacy pushes over `seconds` on the ground at `fps`, an impulse `impulse` on the first tick and a steady
// force `force` throughout
function onGround(fps: number, seconds: number, impulse: Vector3 | undefined, force: Vector3 | undefined): Vector3 {
  resetLegacy()
  const h = 1 / fps
  const model = { vy: 0, vg: 0, ve: 0, jumpCount: 0, y: 0 }
  const travel = Vector3.Zero()
  for (let i = 0; i < Math.round(seconds * fps); i++) {
    arriveLegacy(i === 0 ? impulse : undefined, force)
    handOver(model, 0)
    Vector3.addToRef(travel, Vector3.scale(stepLegacy(h, true, false), h), travel)
  }
  return travel
}

test('on the ground a legacy impulse fades at 5.5/s and loses its vertical part, at any frame rate', () => {
  const exact = 10 * (1 - Math.exp(-5.5)) / 5.5
  for (const fps of [30, 60, 144]) {
    const travel = onGround(fps, 1, Vector3.create(10, 5, 0), undefined)
    assert.ok(Math.abs(travel.x - exact) < 1e-6, `${fps} fps: ${travel.x}`)
    assert.equal(travel.y, 0)
  }
})

test('on the ground a legacy force under g leaves the player standing', () => {
  for (const fps of [30, 60, 144]) assert.equal(onGround(fps, 1, undefined, up(5)).y, 0, `${fps} fps`)
})

test('a reset drops every legacy push and the fixed tick starts again', () => {
  // a force half a fixed tick in, an impulse, then a reset: nothing carries on, and a fresh force steps from a whole tick
  resetLegacy()
  const model = { vy: 0, vg: 0, ve: 0, jumpCount: 0, y: 0 }
  arriveLegacy(Vector3.create(5, 5, 5), up(50))
  handOver(model, 10)
  stepLegacy(0.01, false, false)
  resetLegacy()
  assert.ok(!legacyHoldsGravity(model, false))
  assert.ok(!legacyLaunches(false))
  assert.deepEqual(stepLegacy(0.1, false, false), Vector3.Zero())
  // the fixed tick starts again: after a force half a tick in and a reset, 50 N over five whole ticks moves what it
  // moves from a fresh start, F - g on the first tick and F - 4g on each after: 0.02 * (0 + 0.8 + 1.0 + 1.2 + 1.4)
  arriveLegacy(undefined, up(50))
  handOver(model, 10)
  stepLegacy(0.01, false, false)
  resetLegacy()
  let y = 0
  for (let i = 0; i < 5; i++) {
    arriveLegacy(undefined, up(50))
    legacyHoldsGravity(model, false)
    handOver(model, 10)
    y += stepLegacy(0.02, false, false).y * 0.02
  }
  assert.ok(Math.abs(y - 0.088) < 1e-9, `${y}`)
})

// Peak height of a jump from the ground under a steady legacy force `F` (none if undefined) at `fps`, the key held
// for `holdKey` s, run as the scene runs it: the legacy pushes arrive, decide the model's gravity and take their part of
// the speed, the vertical model steps, then the legacy pushes step. The key is pressed on the first tick and the jump
// leaves the ground on the second.
function jumpPeak(fps: number, F: number | undefined, holdKey: number): number {
  resetLegacy()
  const h = 1 / fps
  const s: VState = initialVState()
  let ground = true, top = 0
  for (let i = 0; i < Math.round(2 * fps); i++) {
    beginTick(h, h)
    s.launched = false
    s.airLaunched = false
    arriveLegacy(undefined, F === undefined ? undefined : up(F))
    const noGravity = legacyHoldsGravity(s, ground)
    handOver(s, ground ? 0 : 10)
    vadvance(s, i * h < holdKey, false, ground, noGravity, h)
    if (i === 0) s.triggerT = s.t
    if (s.launched) ground = false
    stepLegacy(h, ground, false)
    // the model's height carries the legacy travel
    top = Math.max(top, s.y)
  }
  return top
}

test('a jump under a near-zero legacy force peaks where the jump alone does, held or not, at any frame rate', () => {
  for (const fps of [30, 60, 144]) {
    for (const holdKey of [0, 1]) {
      const alone = jumpPeak(fps, undefined, holdKey)
      const pushed = jumpPeak(fps, 1e-6, holdKey)
      assert.ok(Math.abs(pushed - alone) < 1e-3, `${fps} fps, key held ${holdKey} s: ${pushed} against ${alone}`)
    }
  }
})

test('a jump under a legacy force rises against 4g - F, or 2g - F while the key holds the jump', () => {
  // under 5 N, less than g so the player stands until the jump: the 1 m jump launches at v0 = sqrt(2 * 1 * 4g); let go,
  // it peaks at v0² / (2 (4g - F)); held, it slows at 2g - F for the hold time, then at 4g - F. Held, it peaks about 3%
  // lower: once the model's jump stops rising, the force's speed slows at 4g without the held key's halving. The fixed
  // tick moves the peak by about 0.02 m, differently at each frame rate
  const F = 5, v0 = Math.sqrt(2 * 1 * 40), T = 0.52
  const v1 = v0 - (20 - F) * T
  const held = v0 * T - 0.5 * (20 - F) * T * T + v1 * v1 / (2 * (40 - F))
  for (const fps of [30, 60, 144]) {
    const free = jumpPeak(fps, F, 0)
    assert.ok(Math.abs(free - v0 * v0 / (2 * (40 - F))) < 0.03, `let go, ${fps} fps: ${free}`)
    const kept = jumpPeak(fps, F, 1)
    assert.ok(kept < held && kept > held - 0.15, `held, ${fps} fps: ${kept} against ${held}`)
  }
})

test('a legacy force over 4g builds no speed past the cap on the speed sent', () => {
  // 60 m/s² for 5 s would build about 100 m/s; capped at 50, the player stops rising about 1.25 s after the force ends
  resetLegacy()
  const h = 1 / 60
  const model = { vy: 0, vg: 0, ve: 0, jumpCount: 0, y: 0 }
  let rising = 0
  for (let i = 0; i < 20 * 60; i++) {
    arriveLegacy(undefined, i * h < 5 ? up(60) : undefined)
    legacyHoldsGravity(model, false)
    handOver(model, 10)
    const v = stepLegacy(h, false, false).y
    assert.ok(Math.abs(v) <= 50 + 1e-9, `${v} m/s`)
    if (i * h >= 5 && v > 0) rising += h
  }
  assert.ok(Math.abs(rising - 50 / 40) < 0.05, `rose ${rising} s after the force`)
})

test('a jump launched under a legacy force keeps that tick\'s force, and replaces the speed the force had built', () => {
  // in the air, a 30 N force builds 0.4 m/s on its first tick
  resetLegacy()
  const model = { vy: 0, vg: 0, ve: 0, jumpCount: 1, y: 0 }
  arriveLegacy(undefined, up(30))
  legacyHoldsGravity(model, false)
  handOver(model, 10)
  stepLegacy(0.02, false, false)
  assert.ok(Math.abs(legacyVerticalSpeed() - 0.4) < 1e-9)
  // the model's step launches an air jump: the jump replaces the 0.4 m/s, and the tick adds the force alone, the model's
  // jump slowing under its own gravity
  arriveLegacy(undefined, up(30))
  legacyHoldsGravity(model, false)
  handOver(model, 10)
  model.vy = 8
  stepLegacy(0.02, false, false)
  assert.ok(Math.abs(legacyVerticalSpeed() - 0.6) < 1e-9, `${legacyVerticalSpeed()}`)
  // the next tick finds the jump rising and leaves both speeds alone
  arriveLegacy(undefined, up(30))
  assert.ok(!legacyHoldsGravity(model, false))
  handOver(model, 10)
  assert.equal(model.vy, 8)
  assert.ok(Math.abs(legacyVerticalSpeed() - 0.6) < 1e-9)
})

test('a zero-length tick leaves no gravity decision behind for the next one', () => {
  // standing under 5 N the model keeps gravity; after a zero-length tick an engine-driven tick, which decides nothing,
  // steps the force against gravity in the air: (5 - 10) * 0.02
  resetLegacy()
  const model = { vy: 0, vg: 0, ve: 0, jumpCount: 0, y: 0 }
  arriveLegacy(undefined, up(5))
  assert.ok(!legacyHoldsGravity(model, true))
  handOver(model, 0)
  stepLegacy(0, true, false)
  arriveLegacy(undefined, up(5))
  handOver(model, 10)
  stepLegacy(0.02, false, false)
  assert.ok(Math.abs(legacyVerticalSpeed() + 0.1) < 1e-9, `${legacyVerticalSpeed()}`)
})

// Height a standing player rises over `seconds` under a steady legacy force `F` at `fps`, run as the scene runs it: a
// force that lifts the player ungrounds it before the legacy pushes step, and the ground stops a fall
function stand(fps: number, seconds: number, F: number): number {
  resetLegacy()
  const h = 1 / fps
  const s: VState = initialVState()
  let ground = true, y = 0
  for (let i = 0; i < Math.round(seconds * fps); i++) {
    beginTick(h, h)
    arriveLegacy(undefined, up(F))
    const launched = legacyLaunches(false)
    const noGravity = legacyHoldsGravity(s, ground)
    handOver(s, ground ? 0 : 10)
    vadvance(s, false, false, ground, noGravity, h)
    if (launched) ground = false
    y += stepLegacy(h, ground, false).y * h
    if (y <= 0) {
      y = 0
      ground = true
    }
  }
  return y
}

test('a standing player under a legacy force of g or more rises as from rest in the air: g holds it, 30 N drifts up', () => {
  for (const fps of [30, 60, 144]) {
    assert.ok(Math.abs(stand(fps, 2, 10)) < 1e-9, `g at ${fps} fps: ${stand(fps, 2, 10)}`)
    for (const F of [10, 30]) {
      const y = stand(fps, 2, F), air = rise(fps, 2, undefined, up(F))
      assert.ok(Math.abs(y - air) < 1e-9, `${F} N at ${fps} fps: ${y} against ${air}`)
    }
  }
})

test('after an upward legacy impulse the model\'s height follows the avatar, so an air jump is allowed', () => {
  // a 15 m/s impulse from standing on flat ground at 0, then a jump press at 0.5 s, high in the air
  resetLegacy()
  const h = 1 / 60
  const s: VState = initialVState()
  s.ground = 0
  let ground = true, avatar = 0, airJumped = false
  for (let i = 0; i < 60; i++) {
    beginTick(h, h)
    s.launched = false
    s.airLaunched = false
    arriveLegacy(i === 0 ? up(15) : undefined, undefined)
    const launched = legacyLaunches(false)
    const noGravity = legacyHoldsGravity(s, ground)
    handOver(s, ground ? 0 : 10)
    const before = s.y
    vadvance(s, false, false, ground, noGravity, h)
    if (i === 30) s.triggerT = s.t
    if (launched) ground = false
    const own = s.y - before
    avatar += own + stepLegacy(h, ground, false).y * h
    assert.ok(Math.abs(s.y - avatar) < 1e-9, `${i}: model ${s.y} against avatar ${avatar}`)
    airJumped ||= s.airLaunched
  }
  assert.ok(avatar > 2, `${avatar}`)
  assert.ok(airJumped)
})
