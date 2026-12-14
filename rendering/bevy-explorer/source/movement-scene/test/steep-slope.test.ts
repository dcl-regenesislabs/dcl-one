import assert from 'node:assert/strict'
import { test } from 'node:test'
import { engine, Transform } from '@dcl/sdk/ecs'
import { Vector3 } from '@dcl/sdk/math'
import { beginTick } from '../src/clock'
import { GRAVITY, JUMP_COYOTE_TIME, MAX_SPEED, STUCK_ASK_SPEED, STUCK_PRESS_SPEED } from '../src/constants'
import { GroundHit, nextSteepContact, rayGroundHeight, steepContactAngle } from '../src/ground'
import { initParameters } from '../src/parameters'
import {
  composeHorizontalReply, horizontalResyncMove, recordSentSlide, replyVelocity, resyncMove, sentSlideOf,
  updateHorizontalVelocity,
} from '../src/horizontal'
import { capSpeed, velocity } from '../src/index'
import { alongFace, intoFace, nextSlope, noSlope, Slope } from '../src/slope'
import { expectSlide, GlideProp, initialVState, resyncVertical, slideResync, verticalTick, VState } from '../src/vertical'
import { initWalkSystem } from '../src/walk'
import { DT, face, near, nextSlopeFacingX, on, Player, rad } from './player'

const G = -GRAVITY.y
const R = 0.3 // the capsule's radius
// The capsule cast's hit `gap` under the capsule, and the ray's hit `depth` under the bottom sphere's centre.
const capsule = (deg: number, gap = 0.01): GroundHit => ({ length: R + gap, normal: face(deg) })
const ray = (deg: number, depth: number): GroundHit => ({ length: depth, normal: face(deg) })
// how far under the bottom sphere's centre the ray meets a plane face the capsule rests on
const under = (deg: number, gap = 0.01) => gap + R / Math.cos(rad(deg))

// The tick the avatar first rests on the face.
function reaching(angle: number): Slope {
  const s = noSlope()
  nextSlopeFacingX(s, angle, 5)
  return s
}

test('the capsule rests on a steep face where the ray from the centre finds that face or one as steep, or nothing out of its reach', () => {
  assert.ok(near(steepContactAngle(capsule(85), ray(85, under(85))), 85))
  assert.ok(near(steepContactAngle(capsule(60), ray(60, under(60))), 60))
  assert.ok(near(steepContactAngle(capsule(47), ray(47, under(47))), 47))
  // a groove: the capsule touches one face, the centre is over the other
  assert.ok(near(steepContactAngle(capsule(60), ray(85, 0.5)), 60))
  // a face so steep that it passes under the centre beyond the ray's reach
  assert.ok(near(steepContactAngle(capsule(88), undefined), 88))
})

test('walkable ground, an overhang, a face out of reach and the edge of a step or a ledge are no steep face', () => {
  assert.equal(steepContactAngle(capsule(30), ray(30, under(30))), 0, 'walkable')
  assert.equal(steepContactAngle(capsule(46), ray(46, under(46))), 0, 'walkable at 46 degrees')
  assert.equal(steepContactAngle(capsule(30), ray(60, 1)), 0, 'walkable, over a steep face')
  assert.equal(steepContactAngle({ length: R, normal: Vector3.create(0.9, -0.44, 0) }, undefined), 0, 'an overhang')
  assert.equal(steepContactAngle(capsule(85, 0.2), ray(85, under(85, 0.2))), 0, 'beyond grounded reach')
  assert.equal(steepContactAngle(undefined, ray(0, 1)), 0, 'no capsule hit')
  // the capsule's rim on the edge of a step, the tread below under the centre: the hit's normal is the capsule's
  // surface at the corner
  assert.equal(steepContactAngle(capsule(60), ray(0, 0.3)), 0, 'the edge of a step down')
  assert.equal(steepContactAngle(capsule(85), ray(0, 0.4)), 0, 'the edge of a step down, the centre further out')
  // the centre on a tread while the capsule grazes the corner of the riser behind
  assert.equal(steepContactAngle(capsule(80, 0), ray(0, R)), 0, 'a riser behind')
  // the edge of a ledge with nothing under the centre in reach, where a face that steep would be
  assert.equal(steepContactAngle(capsule(60), undefined), 0, 'the edge of a ledge')
  assert.equal(steepContactAngle(capsule(85), undefined), 0, 'the edge of a ledge, the centre further out')
  // a hit that reports no normal
  const none: GroundHit = { length: R + 0.01, normal: Vector3.create(NaN, NaN, NaN) }
  assert.equal(steepContactAngle(none, ray(85, under(85))), 0, 'a hit with a NaN normal')
  assert.equal(steepContactAngle(none, undefined, face(85)), 0, 'a hit with a NaN normal, on the face the tick before')
})

test('the capsule keeps the steep face it rested on near the foot of the face, where the ray finds the ground in front of it', () => {
  // 2 m over the floor at the foot of an 85 degree face, whose plane passes 3.4 m under the centre
  assert.equal(steepContactAngle(capsule(85), ray(0, 2.3)), 0, 'first touched there, it reads as the edge of a ledge')
  assert.ok(near(steepContactAngle(capsule(85), ray(0, 2.3), face(85)), 85), 'slid down to there')
  assert.ok(near(steepContactAngle(capsule(85), undefined, face(85)), 85), 'with nothing in reach under the centre')
  // the faces a hit on an edge gives as the capsule rolls over it, and another face
  assert.equal(steepContactAngle(capsule(60), ray(0, 0.3), face(62)), 0, 'the edge of a step, rolled over')
  assert.equal(steepContactAngle(capsule(85), ray(0, 2.3), Vector3.create(-face(85).x, face(85).y, 0)), 0,
    'the face across a groove')
  assert.equal(steepContactAngle(capsule(85), ray(0, 2.3), Vector3.Zero()), 0, 'no face the tick before')
})

test('tick by tick, the steep face the capsule rested on high up carries it down to the foot of the face', () => {
  const last = Vector3.Zero()
  // high on an 85 degree face, where the ray finds the face under the centre; a cast's normal need not be unit
  const cast = { length: R + 0.01, normal: Vector3.scale(face(85), 2) }
  assert.ok(near(nextSteepContact(false, cast, ray(85, under(85)), last), 85))
  assert.ok(near(Vector3.length(last), 1), 'the face is kept by its unit normal')
  assert.ok(near(Vector3.dot(last, face(85)), 1), 'the face is kept for the next tick')
  // 2 m over the floor at its foot, where the ray finds the floor in front of the face
  assert.ok(near(nextSteepContact(false, capsule(85), ray(0, 2.3), last), 85), 'slid down to the foot')
  // the ground, or no face, ends it
  assert.equal(nextSteepContact(true, capsule(85), ray(0, 2.3), last), 0, 'on the ground')
  assert.equal(Vector3.length(last), 0)
  assert.equal(nextSteepContact(false, capsule(85), ray(0, 2.3), last), 0, 'first touched there after the ground')
  nextSteepContact(false, capsule(85), ray(85, under(85)), last)
  assert.equal(nextSteepContact(false, undefined, undefined, last), 0, 'off the face')
  assert.equal(Vector3.length(last), 0)
})

test('the floor for an air jump on a face is the walkable ground the ray finds under the centre', () => {
  // the feet at 10 m, the ray's hit 2 m under them
  assert.equal(rayGroundHeight(10, 2, face(0)), 8, 'a level floor')
  assert.equal(rayGroundHeight(10, 2, face(46)), 8, 'walkable at 46 degrees')
  assert.equal(rayGroundHeight(10, 2, face(47)), -Infinity, 'too steep to stand on')
  assert.equal(rayGroundHeight(10, 2, face(85)), -Infinity, 'the face itself')
  assert.equal(rayGroundHeight(10, Infinity, Vector3.Zero()), -Infinity, 'nothing in range')
})

test('the avatar is stuck on a steep face where a frame that asked it along the face did not move it, and the slide pose is for faces from 80 degrees', () => {
  const s = noSlope()
  const n = Vector3.create(0, Math.cos(rad(85)), -Math.sin(rad(85)))
  nextSlope(s, 85, 0, n, 1)
  assert.deepEqual(s, { angle: 85, normal: n, entered: true, stuck: true, slidePose: true }, 'a fall the face stops as it reaches it')
  nextSlopeFacingX(s, 85, 0.1)
  assert.deepEqual(s, { angle: 85, normal: face(85), entered: false, stuck: true, slidePose: true }, 'facing +x unless given')
  nextSlopeFacingX(s, 85, STUCK_PRESS_SPEED, undefined, STUCK_PRESS_SPEED)
  assert.equal(s.stuck, false, 'the press down the face moves it fast enough to slide again')
  nextSlopeFacingX(s, 85, 0, undefined, STUCK_PRESS_SPEED)
  assert.equal(s.stuck, true, 'the faces hold the press')
  // the top of a jump against the face, or the start of a slide: the avatar moves at the little the frame asks
  nextSlopeFacingX(s, 85, 0.1, undefined, 0.1)
  assert.equal(s.stuck, false, 'a frame that moves the avatar at what it asks')
  nextSlopeFacingX(s, 85, 0.05, undefined, 0.1)
  assert.equal(s.stuck, true, 'a frame that moves it at half of what it asks')
  nextSlopeFacingX(s, 85, 0, undefined, STUCK_ASK_SPEED * 0.9)
  assert.equal(s.stuck, false, 'a frame that asks for next to nothing')
  nextSlopeFacingX(s, 79, 5)
  assert.deepEqual(s, { angle: 79, normal: face(79), entered: false, stuck: false, slidePose: false })
  nextSlopeFacingX(s, 0, 0)
  assert.deepEqual(s, { angle: 0, normal: Vector3.Zero(), entered: false, stuck: false, slidePose: false })
})

test('a frame asks the avatar along a steep face at what collide-and-slide leaves of its velocity', () => {
  const n = face(60)
  const press = Vector3.create(STUCK_PRESS_SPEED * Math.cos(rad(60)), -STUCK_PRESS_SPEED * Math.sin(rad(60)), 0)
  assert.ok(near(alongFace(press, n), STUCK_PRESS_SPEED), 'the press down the face')
  // a jog into the face while a jump rises: the climb collide-and-slide turns it into
  const into = Vector3.create(-8, 2, 0)
  const climb = Vector3.subtract(into, Vector3.scale(n, Vector3.dot(into, n)))
  assert.ok(near(alongFace(into, n), Vector3.length(climb)), `${alongFace(into, n)}`)
  assert.ok(near(alongFace(Vector3.create(1, 1, 0), n), Math.SQRT2), 'away from the face, all of it')
})

// The avatar off the ground, from rest, ticked as the scene ticks it `fps` times a second: each tick the scene takes
// the speed the avatar moved at, steps the model with the tick's push and replies, with no move of its own: the
// horizontal reply sends the slide (replyVelocity), and the scene records what the reply moves the avatar at
// (expectSlide). On a face, collide-and-slide takes off the part of the reply into the face (intoFace) and moves the
// avatar at the rest; in the air, at all of it.
class Slide {
  readonly s: VState = initialVState()
  readonly slope: Slope = noSlope()
  // the vertical speed the avatar moved at over the last tick
  actual = 0
  // the last reply's horizontal velocity
  x = 0
  z = 0

  constructor(readonly fps = 60) {
    initParameters(undefined, undefined)
  }

  // One tick on a face of `angle` degrees (0: in the air) with a push of `push` (m/s, summed over the tick). A face that
  // holds the avatar back moves it at `held` of what it would. A push up stronger than gravity over the tick launches the
  // avatar, as the scene finds it. Returns the reply's vertical speed.
  tick(angle: number, push = 0, held = 1): number {
    const dt = 1 / this.fps
    beginTick(dt, dt)
    this.s.launched = false
    this.s.airLaunched = false
    nextSlopeFacingX(this.slope, angle, 5)
    slideResync(this.s, this.slope, this.actual)
    const reply = verticalTick(this.s, push, false, push > G * dt, false, false, false, dt, dt, this.slope)
    const h = replyVelocity(0, 0, 0, 0, null, null, this.slope, reply, { x: this.s.sx, z: this.s.sz })
    this.x = h.x
    this.z = h.z
    expectSlide(this.s, this.slope, this.x, reply, this.z)
    const n = this.slope.normal
    this.actual = (reply - intoFace(this.x, reply, this.z, n) * n.y) * held
    return reply
  }

  // the speed down a face of `angle` degrees the avatar moved at over the last tick
  along(angle: number): number {
    return -this.actual / Math.sin(rad(angle))
  }
}

// The speed down a face of `angle` degrees after sliding `seconds` from rest at `fps`.
function slideSpeed(angle: number, fps: number, seconds: number, held = 1): number {
  const p = new Slide(fps)
  for (let i = 0; i < Math.round(seconds * fps); i++) p.tick(angle, 0, held)
  return p.along(angle)
}

test('the slide down a steep face speeds up at g along the face, at any frame rate', () => {
  for (const angle of [50, 60, 85]) {
    for (const fps of [30, 60, 144]) {
      // the speed the avatar moved at over the last frame, which ends 1 s after the slide began
      const v = slideSpeed(angle, fps, 1)
      assert.ok(Math.abs(v - G * (1 - 0.5 / fps)) < 1e-6, `${angle} degrees at ${fps} fps: ${v} m/s after 1 s`)
    }
  }
})

test('the model takes the speed the avatar slides at, so a slide the faces hold back gathers no speed', () => {
  const v = slideSpeed(85, 60, 1, 0.5)
  assert.ok(v < G * 0.05, `${v} m/s after 1 s at half the speed asked`)
  // the first tick on the face turns the fall down the face at its speed
  const s = initialVState()
  Object.assign(s, { vy: -10, vg: -10 })
  slideResync(s, reaching(60), -1)
  assert.ok(Math.abs(s.vy + 10 * Math.sin(rad(60))) < 1e-9, `${s.vy}`)
})

test('on a steep face, where the avatar counts as on the ground, a push loses its vertical speed', () => {
  const free = new Slide()
  const hit = new Slide()
  for (let i = 0; i < 60; i++) {
    free.tick(60)
    hit.tick(60, i === 10 ? -5 : 0)
    assert.ok(Math.abs(hit.actual - free.actual) < 1e-9, `tick ${i}: ${hit.actual - free.actual} m/s`)
  }
  // a push down in the air stops where the avatar reaches the face
  const fall = new Slide()
  const pushed = new Slide()
  fall.tick(0)
  pushed.tick(0, -5)
  for (let i = 0; i < 30; i++) {
    fall.tick(60)
    pushed.tick(60)
    assert.ok(Math.abs(pushed.actual - fall.actual) < 1e-9, `tick ${i}: ${pushed.actual - fall.actual} m/s`)
  }
})

test('a steady force up takes its part off the speed-up down a steep face, as it does off gravity, at any frame rate', () => {
  for (const angle of [50, 85]) {
    for (const fps of [30, 60, 144]) {
      const p = new Slide(fps)
      for (let i = 0; i < fps; i++) p.tick(angle, G / 2 / fps)
      const v = p.along(angle)
      assert.ok(Math.abs(v - G / 2 * (1 - 0.5 / fps)) < 1e-6, `${angle} degrees at ${fps} fps: ${v} m/s after 1 s`)
    }
  }
})

test('on the step a jump leaves a steep face, and while an air jump holds the height there or launches, a steady force up acts as in the air', () => {
  const t = 1
  const cases: [string, Partial<VState>][] = [
    // sliding within the coyote time, a press due on this step
    ['a jump', { vy: -1, vg: -1, lastGroundedEnd: t - 0.05, triggerT: t }],
    ['the held height', { vy: 0, vg: -1, jumpCount: 1, airPressT: t - 0.1, consumedT: t - 0.1, airLaunchT: t + 0.1 }],
    ['the air jump\'s launch', { vy: 0, vg: -1, jumpCount: 1, airPressT: t - 0.2, consumedT: t - 0.2, airLaunchT: t }],
  ]
  for (const [name, start] of cases) {
    const run = (slope: Slope) => {
      initParameters(undefined, undefined)
      beginTick(DT, DT)
      const s = initialVState()
      Object.assign(s, { t, t0: t - DT }, start)
      const reply = verticalTick(s, G / 2 * DT, false, false, false, false, false, DT, DT, slope)
      return { reply, vy: s.vy, ve: s.ve, y: s.y }
    }
    const air = run(noSlope())
    const face = run(on(60))
    assert.ok(air.ve > 0, `${name}: the force builds the pushes' speed in the air`)
    for (const k of ['reply', 'vy', 've', 'y'] as const) {
      assert.ok(Math.abs(face[k] - air[k]) < 1e-12, `${name}: ${k} ${face[k]} on the face, ${air[k]} in the air`)
    }
  }
})

test('while an air jump holds the height on a steep face, or launches there, a push keeps its speed, as in the air', () => {
  const t = 1
  const cases: [string, Partial<VState>][] = [
    ['the held height', { vy: 0, vg: -1, jumpCount: 1, airPressT: t - 0.1, consumedT: t - 0.1, airLaunchT: t + 0.1 }],
    ['the air jump\'s launch', { vy: 0, vg: -1, jumpCount: 1, airPressT: t - 0.2, consumedT: t - 0.2, airLaunchT: t }],
  ]
  for (const [name, start] of cases) {
    // a hit down on this tick
    const run = (slope: Slope) => {
      initParameters(undefined, undefined)
      beginTick(DT, DT)
      const s = initialVState()
      Object.assign(s, { t, t0: t - DT }, start)
      const reply = verticalTick(s, -3, false, false, false, false, false, DT, DT, slope)
      return { reply, vy: s.vy, ve: s.ve, y: s.y }
    }
    const air = run(noSlope())
    const face = run(on(60))
    assert.ok(air.ve < -2, `${name}: ${air.ve} m/s of pushes in the air`)
    for (const k of ['reply', 'vy', 've', 'y'] as const) {
      assert.ok(Math.abs(face[k] - air[k]) < 1e-12, `${name}: ${k} ${face[k]} on the face, ${air[k]} in the air`)
    }
  }
})

test('a fall after an air jump turns down the steep face it reaches', () => {
  const sin = Math.sin(rad(60))
  // an air jump that launched 1 s ago, and the fall since
  const s = initialVState()
  Object.assign(s, { t: 2, t0: 2 - DT, vy: -5, vg: -5, jumpCount: 2, airPressT: 0.8, consumedT: 0.8, airLaunchT: 1 })
  slideResync(s, reaching(60), -5)
  assert.ok(Math.abs(s.vy + 5 * sin) < 1e-9, `${s.vy} m/s, not ${-5 * sin} m/s`)
})

test('the reply sends the slide along the steep face, at its speed, so past the face\'s edge the avatar leaves it along the face', () => {
  for (const angle of [47, 60, 85]) {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(angle)
    const reply = p.tick(angle)
    const n = p.slope.normal
    const along = Math.hypot(p.x, reply, p.z)
    assert.ok(Math.abs(p.x * n.x + reply * n.y + p.z * n.z) < 1e-9, `${angle} degrees: along the face`)
    assert.ok(p.x > 0, `${angle} degrees: down the face`)
    // the speed the model slides at, within the last step's speed-up
    assert.ok(Math.abs(along + p.s.vy / Math.sin(rad(angle))) < G * DT, `${angle} degrees: ${along} m/s, model ${-p.s.vy / Math.sin(rad(angle))} m/s`)
  }
})

test('the scene expects what collide-and-slide leaves of a reply: off the part into the face along its normal', () => {
  const s = initialVState()
  const n = face(60)
  // a move up the face with a fall: the part into the face goes, the rest moves the avatar up the face
  expectSlide(s, on(60), -3, -1, 0)
  const into = -3 * n.x - 1 * n.y
  assert.ok(Math.abs(s.slid - (-1 - into * n.y)) < 1e-12, `${s.slid}`)
  assert.ok(s.slid > -1, 'the move up the face lifts the avatar')
  // along the face (down it, and across it), or away from it, all of it
  expectSlide(s, on(60), 2 * n.y, -2 * n.x, 3)
  assert.ok(Math.abs(s.slid + 2 * n.x) < 1e-12, `${s.slid}`)
  expectSlide(s, on(60), 3, -1, 0)
  assert.equal(s.slid, -1)
  // off a face, none
  expectSlide(s, noSlope(), 0, -1, 0)
  assert.ok(Number.isNaN(s.slid))
})

test('a jump off a steep face within the coyote time keeps a push of the same tick, as a jump off the ground does', () => {
  const t = 1
  // the jump's reply and pushes' speed with a push of `push` on its tick, less those with none
  const gain = (onGround: boolean, start: Partial<VState>, slope: Slope, push: number) => {
    const run = (p: number) => {
      initParameters(undefined, undefined)
      beginTick(DT, DT)
      const s = initialVState()
      Object.assign(s, { t, t0: t - DT, triggerT: t }, start)
      const reply = verticalTick(s, p, onGround, false, false, false, false, DT, DT, slope)
      assert.ok(s.launched, 'the jump launches')
      return { reply, ve: s.ve }
    }
    const pushed = run(push)
    const none = run(0)
    return { reply: pushed.reply - none.reply, ve: pushed.ve - none.ve }
  }
  // standing on the ground; sliding down the face, last on the ground within the coyote time
  const ground = (push: number) => gain(true, { lastGroundedEnd: t }, noSlope(), push)
  const face = (push: number) => gain(false, { vy: -1, vg: -1, lastGroundedEnd: t - 0.05 }, on(60), push)
  // a hit down arrives at once on both
  for (const k of ['reply', 've'] as const) {
    assert.ok(near(face(-3)[k], -3) && near(ground(-3)[k], -3), `${k}: ${face(-3)[k]} off the face, ${ground(-3)[k]} off the ground`)
  }
  // a hit up leaves the pushes the same speed; off the face the part up to gravity over the tick acts over the step as
  // a force against gravity, as in the air, so the reply carries half of it, and the rest arrives at once
  assert.ok(near(face(5).ve, 5) && near(ground(5).ve, 5), `${face(5).ve} off the face, ${ground(5).ve} off the ground`)
  assert.ok(near(ground(5).reply, 5), `${ground(5).reply} off the ground`)
  assert.ok(near(face(5).reply, 5 - 0.5 * G * DT), `${face(5).reply} off the face, not ${5 - 0.5 * G * DT}`)
})

test('with the jump key held, a steady force up stronger than the held gravity slows the slide down a steep face', () => {
  initParameters(undefined, undefined)
  const s = initialVState()
  Object.assign(s, { t: 1, t0: 1 - DT, vy: -2, vg: -2, consumedT: 1 })
  const ticks = 10
  for (let i = 0; i < ticks; i++) {
    beginTick(DT, DT)
    verticalTick(s, 0.75 * G * DT, false, false, true, false, false, DT, DT, on(60))
  }
  // along the face the net acceleration is 0.25 G up it
  const expected = -2 + 0.25 * G * Math.sin(rad(60)) * ticks * DT
  assert.ok(Math.abs(s.vy - expected) < 1e-9, `${s.vy} m/s, not ${expected} m/s`)
})

test('a push up that lifts the avatar off a steep face is sent as it is, not scaled up as the slide is', () => {
  const free = new Slide()
  const hit = new Slide()
  for (let i = 0; i < 30; i++) {
    free.tick(47)
    hit.tick(47)
  }
  // the push is mostly an impulse, a little of it a force against this tick's gravity
  const extra = hit.tick(47, 10) - free.tick(47)
  assert.ok(hit.actual > 0, 'off the face')
  assert.ok(Math.abs(extra - 10) < 0.5, `${extra} m/s more`)
  // on the face still on the next tick, the slide takes nothing of the push's lift as its own speed
  const vy = hit.s.vy
  slideResync(hit.s, on(47), hit.actual)
  assert.equal(hit.s.vy, vy)
})

test('a steady force up leaves the slide down a steep face the same limit on its speed', () => {
  for (const force of [0, G / 2]) {
    initParameters(undefined, undefined)
    const s = initialVState()
    Object.assign(s, { vy: -MAX_SPEED + 1, vg: -MAX_SPEED + 1 })
    for (let i = 0; i < 60; i++) {
      beginTick(DT, DT)
      verticalTick(s, force * DT, false, false, false, false, false, DT, DT, on(60))
    }
    assert.ok(Math.abs(s.vy + MAX_SPEED) < 1e-9, `${s.vy} m/s under a force of ${force} m/s²`)
  }
})

test('the slide keeps its speed down a face it touches again after a tick off it', () => {
  for (const angle of [47, 60, 85]) {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(angle)
    const before = p.along(angle)
    p.tick(0)
    p.tick(angle)
    const after = p.along(angle)
    // over the two ticks gravity adds less than 2 G / 60 along the face
    assert.ok(after >= before && after < before + 2 * G * DT, `${angle} degrees: ${before} m/s, then ${after} m/s`)
  }
})

test('a slide keeps its speed onto another face only after a short break: a longer fall, or the glider opening, starts it from the fall speed', () => {
  const sin = Math.sin(rad(60))
  // off the face for `ticks` ticks, then reaching another one: the speed down it
  const reach = (ticks: number) => {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(60)
    for (let i = 0; i < ticks; i++) p.tick(0)
    const fall = p.s.vy
    slideResync(p.s, reaching(60), p.actual)
    return { fall: -fall, along: -p.s.vy / sin }
  }
  const short = reach(Math.floor(JUMP_COYOTE_TIME / DT))
  assert.ok(short.along > short.fall + 1, `within the coyote time: ${short.along} m/s down the face, ${short.fall} m/s fall`)
  const long = reach(Math.floor(JUMP_COYOTE_TIME / DT) + 1)
  assert.ok(Math.abs(long.along - long.fall) < 1e-9, `past it: ${long.along} m/s down the face, ${long.fall} m/s fall`)

  // the glider opens on the tick after the slide
  const q = new Slide()
  for (let i = 0; i < 60; i++) q.tick(60)
  Object.assign(q.s, { jumpCount: 9, consumedT: -10, glideClosedT: -10, triggerT: q.s.t })
  beginTick(DT, DT)
  verticalTick(q.s, 0, false, false, true, false, false, DT, DT)
  assert.equal(q.s.prop, GlideProp.OPENING)
  const fall = q.s.vy
  slideResync(q.s, reaching(60), 0)
  assert.ok(Math.abs(q.s.vy - fall * sin) < 1e-9, `${-q.s.vy / sin} m/s down the face, ${-fall} m/s fall`)
})

test('stuck on a steep face, the fall speed does not build up, and the reply presses down the face', () => {
  initParameters(undefined, undefined)
  beginTick(DT, DT)
  const p = new Player()
  p.ticks(30, true)
  for (let i = 0; i < 30; i++) p.tick(false, 1, on(85))
  assert.ok(p.s.vy < -2, 'sliding')
  for (let i = 0; i < 60; i++) p.tick(false, 1, on(85, true))
  assert.equal(p.s.vy, 0)
  assert.equal(p.s.jumpCount, 0)
  const reply = verticalTick(p.s, 0, false, false, false, false, false, DT, DT, on(85, true))
  // along the face, which collide-and-slide leaves as it is
  assert.ok(Math.abs(reply + STUCK_PRESS_SPEED * Math.sin(rad(85))) < 1e-9, `${reply}`)
  assert.ok(Math.abs(p.s.sx - STUCK_PRESS_SPEED * Math.cos(rad(85))) < 1e-9 && p.s.sz === 0, `${p.s.sx}, ${p.s.sz}`)
})

test('on a steep face the reply cuts the move into the face unless it rises, and adds the slide down the face', () => {
  const f = on(60)
  const slide = { x: 1, z: 0 }
  const is = (r: { x: number, z: number, moveSpeed: number }, x: number, z: number, moveSpeed: number, at: string) =>
    assert.ok(Math.abs(r.x - x) < 1e-9 && Math.abs(r.z - z) < 1e-9 && Math.abs(r.moveSpeed - moveSpeed) < 1e-9,
      `${at}: (${r.x}, ${r.z}), move ${r.moveSpeed} m/s`)
  // a move up the face (-x) and across it (+z)
  for (const [name, vy] of [['sliding', -2], ['while an air jump holds the height', 0]] as const) {
    is(replyVelocity(-3, 2, 0, 0, null, null, f, vy, slide), 1, 2, 2, `${name}: the move up the face is cut, the slide added`)
  }
  // a face down toward +z, a move up it (-z) and across it (+x)
  const towardZ = noSlope()
  for (let i = 0; i < 2; i++) nextSlopeFacingX(towardZ, 60, 5, Vector3.create(0, Math.cos(rad(60)), Math.sin(rad(60))))
  is(replyVelocity(2, -3, 0, 0, null, null, towardZ, -2, { x: 0, z: 1 }), 2, 1, 2, 'a face down toward +z')
  // a jump rising off the face keeps the move, and sends no slide (slopeReply)
  is(replyVelocity(-3, 2, 0, 0, null, null, f, 1, { x: 0, z: 0 }), -3, 2, Math.hypot(3, 2), 'rising')
  // off a face, nothing is cut
  is(replyVelocity(-3, 2, 0, 0, null, null, noSlope(), -2), -3, 2, Math.hypot(3, 2), 'off a face')
})

// The resync tick after the ticks of `p`: the engine moved the avatar at `actual`, and the vertical model goes on from
// it on `slope`. Returns the vertical speed this tick's reply sends; p.s.sx and p.s.sz hold the slide it sends.
function resyncTick(p: Slide, actual: Vector3, slope: Slope = p.slope): number {
  beginTick(DT, DT)
  resyncVertical(p.s, actual.y)
  slideResync(p.s, slope, actual.y)
  return verticalTick(p.s, 0, false, false, false, false, false, DT, DT, slope)
}

// Sliding, the last reply sent only the slide: it is that reply's horizontal velocity.
const sent = (p: Slide) => ({ x: p.x, z: p.z })

// An air jump pressed on the face, holding the height from the next tick on.
function holdAirJump(p: Slide) {
  const t = p.s.t
  Object.assign(p.s, { jumpCount: 1, airPressT: t - 0.1, consumedT: t - 0.1, airLaunchT: t + 0.1 })
}

const nearXZ = (v: { x: number, z: number }, x: number, z: number) => Math.abs(v.x - x) < 1e-9 && Math.abs(v.z - z) < 1e-9

test('after the engine takes the move over mid-slide, the move goes on without the slide, so the reply sends the slide once', () => {
  for (const angle of [47, 60, 85]) {
    for (const [name, down, across] of [['no move', 0, 0], ['a move across the face', 0, 2], ['a move down the face', 2, 0]] as const) {
      const at = `${angle} degrees, ${name}`
      const p = new Slide()
      for (let i = 0; i < 60; i++) p.tick(angle)
      // the engine moved the avatar down the face at the slide, and at a move of its own that the face leaves as it is
      const actual = Vector3.create(p.x + down, p.actual, p.z + across)
      const move = resyncMove(actual, sent(p))
      assert.ok(nearXZ(move, down, across), `${at}: move (${move.x}, ${move.z})`)
      // the vertical model takes the slide from the speed the avatar moved at, and the reply adds it
      const vy = resyncTick(p, actual)
      const r = replyVelocity(move.x, move.z, 0, 0, null, null, p.slope, vy, { x: p.s.sx, z: p.s.sz })
      assert.ok(Math.abs(r.x - p.s.sx - down) < 1e-9 && Math.abs(r.z - across) < 1e-9, `${at}: reply (${r.x}, ${r.z}), slide ${p.s.sx}`)
      // down the face at the slide's speed, within this tick's speed-up
      const speed = Math.hypot(r.x - down, vy)
      assert.ok(speed < -actual.y / Math.sin(rad(angle)) + G * DT + 1e-9, `${at}: ${speed} m/s down the face`)
    }
  }
})

test('after the engine takes the move over as the avatar reaches a steep face, the move goes on from all of what it moved at', () => {
  // a fall that reaches a 60 degree face: the last reply came from the air and sent no slide; this tick's sends one
  const p = new Slide()
  Object.assign(p.s, { t: 1, t0: 1 - DT, vy: -5, vg: -5 })
  const actual = Vector3.create(5, -5, 0)
  resyncTick(p, actual, reaching(60))
  assert.ok(p.s.sx > 0, `this tick's reply sends the slide: ${p.s.sx} m/s`)
  const move = resyncMove(actual, sent(p))
  assert.ok(nearXZ(move, 5, 0), `move (${move.x}, ${move.z})`)
})

test('after the engine takes the move over on the first tick an air jump holds the height on a steep face, the move goes on without the last slide', () => {
  for (const angle of [47, 60, 85]) {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(angle)
    holdAirJump(p)
    const actual = Vector3.create(p.x + 2, p.actual, p.z + 1)
    resyncTick(p, actual)
    assert.ok(p.s.sx === 0 && p.s.sz === 0, `${angle} degrees: this tick's reply sends no slide: (${p.s.sx}, ${p.s.sz})`)
    const move = resyncMove(actual, sent(p))
    assert.ok(nearXZ(move, 2, 1), `${angle} degrees: move (${move.x}, ${move.z})`)
  }
})

test('after the engine takes the move over while an air jump goes on holding the height on a steep face, the move goes on from all of what the avatar moved at', () => {
  for (const angle of [47, 60, 85]) {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(angle)
    holdAirJump(p)
    p.tick(angle)
    assert.ok(p.x === 0 && p.z === 0, `${angle} degrees: the last reply sent no slide: (${p.x}, ${p.z})`)
    const actual = Vector3.create(2, 0, 1)
    resyncTick(p, actual)
    const move = resyncMove(actual, sent(p))
    assert.ok(nearXZ(move, 2, 1), `${angle} degrees: move (${move.x}, ${move.z})`)
  }
})

test('after the engine takes the move over as the avatar leaves a steep face, the move goes on without the last slide', () => {
  for (const angle of [47, 60, 85]) {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(angle)
    const actual = Vector3.create(p.x + 2, p.actual, p.z + 1)
    resyncTick(p, actual, noSlope())
    assert.ok(p.s.sx === 0 && p.s.sz === 0, `${angle} degrees: off the face the reply sends no slide: (${p.s.sx}, ${p.s.sz})`)
    const move = resyncMove(actual, sent(p))
    assert.ok(nearXZ(move, 2, 1), `${angle} degrees: move (${move.x}, ${move.z})`)
  }
})

test('after the engine takes the move over, the move loses only the part of what the avatar moved at along the last slide, up to that slide, and none while the avatar rises', () => {
  // the last slide: 5 m/s along (0.6, 0.8); across it, (-0.8, 0.6)
  const slide = { x: 3, z: 4 }
  const moved = (along: number, across: number, y = 0) => Vector3.create(0.6 * along - 0.8 * across, y, 0.8 * along + 0.6 * across)
  const is = (along: number, across: number, left: { x: number, z: number }, name: string, y = 0) => {
    const move = resyncMove(moved(along, across, y), slide)
    assert.ok(nearXZ(move, left.x, left.z), `${name}: move (${move.x}, ${move.z}), not (${left.x}, ${left.z})`)
  }
  is(2, 1, moved(0, 1), 'a blocked slide: only its 2 m/s go')
  is(-1, 1, moved(-1, 1), 'a move against the slide: nothing goes')
  is(7, 1, moved(2, 1), 'faster than the slide: its 5 m/s go')
  is(2, 1, moved(0, 1), 'descending', -3)
  // a reply with a slide never rises, so a rise holds none of it
  is(2, 1, moved(2, 1), 'rising: nothing goes', 0.5)
})

test('a published reply sends its slide scaled as its horizontal velocity was on the way out', () => {
  // the slide (3, 4) in a reply composed at (6, 8)
  const slide = { x: 3, z: 4 }
  const composed = { x: 6, z: 8 }
  const is = (published: Vector3, x: number, z: number, name: string, from = composed) => {
    const p = sentSlideOf(slide, from, published)
    assert.ok(nearXZ(p, x, z), `${name}: slide (${p.x}, ${p.z}), not (${x}, ${z})`)
  }
  is(Vector3.create(6, -2, 8), 3, 4, 'no cap: all of the slide')
  is(Vector3.create(4.8, -1.6, 6.4), 2.4, 3.2, 'the speed cap scales the horizontal by 0.8: so does the slide')
  is(Vector3.create(0, 0, 0), 0, 0, 'the zero snap: no slide')
  is(Vector3.create(1e-9, 0, 0), 0, 0, 'a composed velocity of about zero: no slide', { x: 1e-9, z: 0 })
  is(Vector3.create(0, 0, 0), 0, 0, 'a composed velocity that is not a number: no slide', { x: NaN, z: 0 })
})

test('the takeover step takes out the slide the scene last published, as the speed cap scaled it', async () => {
  // The scene's horizontal step reads the camera and the walk's drop cast, which the engine's first update registers.
  initWalkSystem()
  await engine.update(0)
  Transform.createOrReplace(engine.CameraEntity, {})
  // On a 60 degree face that faces +x, a tick composes the reply from a move across the face, (0, `across`), and the
  // slide down it, (`down`, 0), then caps and publishes it. The engine then takes the move over at `actual`, and the
  // next tick, which advances no time, off the face and with no slide, replies with the move the model goes on from.
  const is = (down: number, across: number, actual: Vector3, x: number, z: number, name: string) => {
    composeHorizontalReply(0, across, 0, 0, null, null, on(60), -2, { x: down, z: 0 })
    velocity.y = -2
    capSpeed(velocity)
    recordSentSlide(velocity)
    horizontalResyncMove(actual)
    beginTick(0, 0)
    updateHorizontalVelocity()
    assert.ok(nearXZ(velocity, x, z), `${name}: move (${velocity.x}, ${velocity.z}), not (${x}, ${z})`)
  }
  is(3, 4, Vector3.create(3, -2, 4), 0, 4, 'no cap: the whole slide goes')
  // composed at (36, 48), 60 m/s, the reply goes out at (30, 40): the slide it sent is (30, 0)
  is(36, 48, Vector3.create(34, -2, 1), 4, 1, 'capped by 5/6: the capped slide goes')
  is(0, 4, Vector3.create(3, -2, 4), 3, 4, 'a reply with no slide: the move keeps all of the speed')
})

test('the ground, or the engine taking the move over, ends a slide: the next face starts from the speed the avatar has', () => {
  const sin = Math.sin(rad(60))
  const sliding = () => {
    const p = new Slide()
    for (let i = 0; i < 60; i++) p.tick(60)
    return p.s
  }
  // a tick on the ground, then a face
  const landed = sliding()
  beginTick(DT, DT)
  verticalTick(landed, 0, true, false, false, false, false, DT, DT)
  slideResync(landed, reaching(60), 0)
  assert.ok(Math.abs(landed.vy) < 1e-12, `${landed.vy} m/s after the ground`)
  // the engine moves the avatar at its own velocity, then a face
  const taken = sliding()
  resyncVertical(taken, -2)
  slideResync(taken, reaching(60), -2)
  assert.ok(Math.abs(taken.vy + 2 * sin) < 1e-12, `${taken.vy} m/s after the engine's move`)
})

test('after a stuck tick that carried a push, the slide starts at the press the avatar moved at, not the push', () => {
  // the stuck tick's reply: the press down the face and a push up, which lifts the avatar off the face, so the avatar
  // moves at all of it
  const sin = Math.sin(rad(60))
  const push = 0.2
  const s = initialVState()
  Object.assign(s, { vy: 0, vg: 0, ve: push, press: STUCK_PRESS_SPEED, sx: STUCK_PRESS_SPEED * Math.cos(rad(60)) })
  const reply = push - STUCK_PRESS_SPEED * sin
  expectSlide(s, on(60, true), s.sx, reply, 0)
  slideResync(s, on(60), reply)
  assert.ok(Math.abs(s.vy + STUCK_PRESS_SPEED * sin) < 1e-9, `${s.vy} m/s, not ${-STUCK_PRESS_SPEED * sin} m/s`)
})

test('stuck on a steep face, a press jumps from the ground', () => {
  const p = new Player()
  p.ticks(30, true)
  const jump = new Player()
  jump.ticks(30, true)
  jump.press()
  jump.tick(true)
  assert.ok(jump.s.launched)

  for (let i = 0; i < Math.ceil(JUMP_COYOTE_TIME / DT) + 10; i++) p.tick(false, 1, on(85))
  assert.equal(p.s.jumpCount, 1, 'sliding past the coyote time is in the air')
  const sliding = new Player()
  Object.assign(sliding.s, p.s)
  sliding.press()
  sliding.tick(false, 1, on(85))
  assert.ok(!sliding.s.launched && sliding.s.airLaunchT > sliding.s.t, 'sliding, a press is an air jump')
  p.tick(false, 1, on(85, true))
  p.press()
  p.tick(false, 1, on(85, true))
  assert.ok(p.s.launched, 'a jump from the ground')
  assert.equal(p.s.vy, jump.s.vy)
  assert.equal(p.s.jumpCount, 1)
})

test('sliding down a steep face past the coyote time, a press is an air jump though the ground cast finds the face under the feet', () => {
  for (const angle of [60, 85]) {
    const p = new Player()
    p.ticks(30, true)
    // on the face the scene stands the model where the avatar is, and the ground cast hits the face there
    const tick = () => {
      p.s.ground = p.s.y
      p.tick(false, 1, on(angle))
    }
    for (let i = 0; i < Math.ceil(JUMP_COYOTE_TIME / DT) + 10; i++) tick()
    assert.equal(p.s.jumpCount, 1, `${angle} degrees: sliding past the coyote time is in the air`)
    p.press()
    tick()
    p.release()
    assert.ok(p.s.airLaunchT > p.s.t, `${angle} degrees: no air jump`)
    let launched = false
    for (let i = 0; i < 20 && !launched; i++) {
      tick()
      launched = p.s.airLaunched
    }
    assert.ok(launched && p.s.vy > 0, `${angle} degrees: the air jump does not launch`)
    assert.equal(p.s.jumpCount, 2)
  }
})

test('stuck in a pit of steep faces after an air jump, a press jumps from the ground, and stuck while one holds the height it still launches', () => {
  const jump = new Player()
  jump.ticks(30, true)
  jump.press()
  jump.tick(true)
  assert.ok(jump.s.launched)

  // a jump, an air jump, and the fall since its launch
  const p = new Player()
  p.ticks(30, true)
  p.press()
  p.tick(true)
  p.release()
  p.ticks(30, false)
  p.press()
  p.tick(false)
  p.release()
  let launched = false
  for (let i = 0; i < 20 && !launched; i++) {
    p.tick(false)
    launched = p.s.airLaunched
  }
  assert.ok(launched, 'the air jump launches')
  p.ticks(60, false)
  assert.ok(p.s.vy < 0 && p.s.jumpCount === 2, 'falling after the air jump')
  // the fall reaches the faces of the pit, slides down one and sticks at the bottom
  p.tick(false, 1, reaching(85))
  p.ticks(10, false, on(85))
  p.ticks(5, false, on(85, true))
  assert.equal(p.s.jumpCount, 0, 'stuck counts as the ground')
  p.press()
  p.tick(false, 1, on(85, true))
  assert.ok(p.s.launched, 'a jump from the ground')
  assert.equal(p.s.vy, jump.s.vy)
  assert.equal(p.s.jumpCount, 1)

  // an air jump pressed while sliding: the held height keeps the avatar still, so it sticks, yet the jump launches
  const q = new Player()
  q.ticks(30, true)
  for (let i = 0; i < Math.ceil(JUMP_COYOTE_TIME / DT) + 10; i++) q.tick(false, 1, on(85))
  q.press()
  q.tick(false, 1, on(85))
  q.release()
  assert.ok(q.s.airLaunchT > q.s.t, 'an air jump')
  let airLaunched = false
  for (let i = 0; i < 20 && !airLaunched; i++) {
    q.tick(false, 1, on(85, true))
    airLaunched = q.s.airLaunched
  }
  assert.ok(airLaunched, 'stuck on the launch step, the air jump launches')
  assert.ok(q.s.vy > 0)
  assert.equal(q.s.jumpCount, 2)
})

test('sliding down a steep face, or stuck there, the glider does not open', () => {
  // in the air: a jump, then an air jump, falling with the key pressed and held
  const fall = (slope?: Slope) => {
    const p = new Player()
    p.ticks(30, true)
    p.press()
    p.tick(true)
    p.release()
    p.ticks(30, false)
    p.press()
    p.tick(false)
    p.release()
    p.ticks(60, false)
    p.press()
    p.ticks(40, false, slope)
    return p
  }
  assert.equal(fall().s.prop, GlideProp.GLIDING, 'in the air the glider opens')
  assert.equal(fall(on(85)).s.prop, GlideProp.CLOSED)
  assert.equal(fall(on(85, true)).s.prop, GlideProp.CLOSED, 'nor stuck')
})

test('a slide that reaches the ground lands there with no stun, however far it slid', () => {
  const p = new Player()
  p.ticks(30, true)
  p.tick(false, 1, reaching(85))
  for (let i = 0; i < 150; i++) p.tick(false, 1, on(85))
  assert.ok(p.s.y < -10, `slid ${-p.s.y} m`)
  p.tick(true)
  assert.equal(p.s.vy, 0)
  assert.equal(p.s.jumpCount, 0)
  assert.equal(p.s.stunEndT < p.s.t0, true, 'no stun')
  assert.equal(p.s.stunLandT, initialVState().stunLandT, 'no stun waits')

  // a fall of more than 8 m that reaches a steep face stuns there
  const q = new Player()
  q.ticks(30, true)
  q.ticks(90, false)
  q.tick(false, 1, reaching(85))
  q.tick(false, 1, on(85))
  assert.ok(q.s.stunEndT > q.s.t0, 'stunned')
})

// A run that meets no steep face, on `slope` (none unless given): standing, a held jump, a steady force up, a hit down,
// an air jump, the glide and a landing. Returns the replies, the model's state after them and what the run went
// through: a jump, an air jump, the glide, and anything sent along a face or carried onto one.
function offFace(slope?: Slope) {
  initParameters(undefined, undefined)
  const s = initialVState()
  const replies: number[] = []
  const seen = { jump: false, airJump: false, glide: false, slide: false }
  let pressed = false
  const tick = (onGround: boolean, push = 0) => {
    beginTick(DT, DT)
    s.launched = false
    s.airLaunched = false
    replies.push(verticalTick(s, push, onGround, false, pressed, false, false, DT, DT, slope))
    seen.jump ||= s.launched
    seen.airJump ||= s.airLaunched
    seen.glide ||= s.prop === GlideProp.GLIDING
    seen.slide ||= s.sx !== 0 || s.sz !== 0 || s.press !== 0 || s.slideH !== 0
  }
  const press = () => {
    s.triggerT = s.t
    pressed = true
  }
  for (let i = 0; i < 30; i++) tick(true)
  press()
  for (let i = 0; i < 11; i++) tick(i === 0)
  pressed = false
  for (let i = 0; i < 20; i++) tick(false, G / 2 * DT)
  tick(false, -3)
  press()
  for (let i = 0; i < 10; i++) tick(false)
  pressed = false
  for (let i = 0; i < 30; i++) tick(false)
  press()
  for (let i = 0; i < 60; i++) tick(false)
  pressed = false
  for (let i = 0; i < 40; i++) tick(false)
  for (let i = 0; i < 10; i++) tick(true)
  return { replies, s, seen }
}

test('off a steep face, the model moves and replies as it does with no slope state, and sends nothing along a face', () => {
  const none = offFace()
  // a slope state left by a face the avatar has left
  const left = noSlope()
  nextSlopeFacingX(left, 85, 5)
  nextSlopeFacingX(left, 0, 5)
  const after = offFace(left)
  assert.deepEqual(after.replies, none.replies)
  assert.deepEqual(after.s, none.s)
  // the run goes through the jump, the air jump and the glide, and no slide
  assert.deepEqual(none.seen, { jump: true, airJump: true, glide: true, slide: false })
  // nor does the scene's resync of the slide touch the model off a face
  const s = initialVState()
  Object.assign(s, { vy: -3, vg: -3, ve: -1, slid: -2, slideH: 1 })
  const before = { ...s }
  slideResync(s, left, -7)
  assert.deepEqual(s, before)
})
