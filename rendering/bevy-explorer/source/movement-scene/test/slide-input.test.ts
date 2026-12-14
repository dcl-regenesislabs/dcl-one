import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Vector3 } from '@dcl/sdk/math'
import { beginTick } from '../src/clock'
import { GROUND_MAX_ACCEL, GROUNDED_HEIGHT, JOG_SPEED } from '../src/constants'
import { replyVelocity, SteepAhead } from '../src/horizontal'
import { capSpeed, prevActualVelocity, prevRequestedVelocity } from '../src/index'
import { steepNormal } from '../src/ground'
import { initParameters } from '../src/parameters'
import { slope, updateSlope } from '../src/slope'
import { expectSlide, initialVState, slideResync, standOnGround, verticalTick, VState } from '../src/vertical'
import { face, rad, slideOffFaceAndFloor } from './player'

// The scene's slope for a tick on a face of `deg` degrees with the unit normal `n` (0: none), from the engine's report
// of the last frame: the velocity it applied, `applied`, and the one the avatar moved at, `actual` (updateSlope).
function slopeOn(deg: number, n: Vector3 | undefined, applied: Vector3, actual: Vector3) {
  Vector3.copyFrom(applied, prevRequestedVelocity)
  Vector3.copyFrom(actual, prevActualVelocity)
  Vector3.copyFrom(n ?? Vector3.Zero(), steepNormal)
  updateSlope(deg)
}

// The scene's horizontal reply on this tick's slope, after the vertical model's reply `v.y`: the move of (`x`, `z`) m/s,
// cut by the steep slope `ahead` on the ground and by the face, and the slide (updateHorizontalVelocity), capped; then
// what the reply moves the avatar at on the face is recorded (recordSlideReply).
function reply(s: VState, v: Vector3.MutableVector3, x: number, z: number, ahead: SteepAhead | null = null) {
  const h = replyVelocity(x, z, 0, 0, ahead, null, slope, v.y, { x: s.sx, z: s.sz })
  v.x = h.x
  v.z = h.z
  capSpeed(v)
  expectSlide(s, slope, v.x, v.y, v.z)
}

// The avatar on a plane face `deg` degrees from the horizontal that faces +x (down the face is +x), with a move of
// (`x`, `z`) m/s, reaching the face at 1 m/s, ticked `fps` times a second for `seconds` as the scene and the engine
// tick it: the scene takes the speed the avatar moved at, runs the vertical model and the horizontal reply and records
// what the reply moves the avatar at; the engine moves the avatar by collide-and-slide, which takes off the part of a
// move into the face along the face's normal and moves the avatar at all of one along it or away from it. The avatar
// rests on the face within GROUNDED_HEIGHT of it. Returns how far it rose over the start, the vertical speed it moved
// at over the last tick and the model's own vertical speed then.
function slide(deg: number, x: number, z: number, seconds = 2, fps = 60) {
  initParameters(undefined, undefined)
  // off the face of the last run
  updateSlope(0)
  const dt = 1 / fps
  const n = face(deg)
  const s = initialVState()
  // falling at 1 m/s onto the face, which turns it down the face, so the slide does not start stuck
  Object.assign(s, { vy: -1, vg: -1 })
  const v = Vector3.create(0, 0, 0)
  let y = 0, top = 0, gap = 0
  let actual = Vector3.create(0, 0, 0)
  for (let i = 0; i < Math.round(seconds * fps); i++) {
    beginTick(dt, dt)
    s.launched = false
    s.airLaunched = false
    slopeOn(gap <= GROUNDED_HEIGHT ? deg : 0, n, v, actual)
    slideResync(s, slope, actual.y)
    v.y = verticalTick(s, 0, false, false, false, false, false, dt, dt, slope)
    reply(s, v, x, z)
    const d = Vector3.scale(v, dt)
    const into = gap + Vector3.dot(d, n)
    const moved = into < 0 ? Vector3.subtract(d, Vector3.scale(n, into)) : d
    gap = Math.max(0, into)
    actual = Vector3.scale(moved, 1 / dt)
    y += moved.y
    top = Math.max(top, y)
  }
  return { top, vy: actual.y, model: s.vy }
}

test('a move up a steep face does not climb it, nor slow the slide', () => {
  for (const deg of [60, 85]) {
    const none = slide(deg, 0, 0)
    for (const up of [3, 6]) {
      const r = slide(deg, -up, 0)
      assert.ok(r.top < 1e-9, `${deg} degrees, ${up} m/s up the face: rose ${r.top} m`)
      assert.ok(Math.abs(r.vy - none.vy) < 1e-6, `${deg} degrees, ${up} m/s up: ${r.vy} m/s, ${none.vy} m/s with no move`)
    }
  }
})

test('a move down or along a steep face does not speed the slide up', () => {
  for (const deg of [60, 85]) {
    const none = slide(deg, 0, 0)
    for (const [x, z] of [[1, 0], [3, 0], [0, 3]]) {
      const r = slide(deg, x, z)
      // within 1%: a move down the face takes the avatar off it now and then, and it falls back onto it
      assert.ok(r.model >= none.model * 1.01, `${deg} degrees, move (${x}, ${z}): model ${r.model} m/s, ${none.model} m/s with none`)
      // the avatar moves no faster down than the slide and what collide-and-slide turns the move into
      const turned = x * Math.sin(rad(deg)) * Math.cos(rad(deg))
      assert.ok(r.vy >= none.vy * 1.01 - turned, `${deg} degrees, move (${x}, ${z}): ${r.vy} m/s, ${none.vy} m/s with none`)
    }
  }
})

// The avatar on flat ground 0.5 m from the foot of a plane face `deg` degrees from the horizontal that rises toward -x,
// moving into it at `u` m/s and pressing the jump on every tick, the key held or not, for `seconds` at `fps`, with the
// collide-and-slide of slideOffFaceAndFloor() (test/player.ts) against the face and the ground. On the ground the reply
// cuts the move into the face ahead (steepAhead) and the model's jump starts from the ground's height. Returns the
// highest a ground jump launched from, the highest point reached in the first two seconds (the first jump and its air
// jump, at 10 fps too) and over the whole run.
function jumpAtFace(deg: number, u: number, held: boolean, fps: number, seconds = 5) {
  initParameters(undefined, undefined)
  // off the face of the last run
  updateSlope(0)
  const dt = 1 / fps
  const n = face(deg)
  const s = initialVState()
  const v = Vector3.create(0, 0, 0)
  const p = Vector3.create(0.5, 0, 0)
  let actual = Vector3.create(0, 0, 0)
  let launch = 0, first = 0, top = 0
  for (let i = 0; i < seconds * fps; i++) {
    beginTick(dt, dt)
    s.launched = false
    s.airLaunched = false
    const gap = Vector3.dot(p, n)
    const onGround = p.y <= GROUNDED_HEIGHT && p.x >= 0
    slopeOn(!onGround && gap <= GROUNDED_HEIGHT ? deg : 0, n, v, actual)
    standOnGround(s, onGround, slope, p.y)
    slideResync(s, slope, actual.y)
    s.triggerT = s.t
    v.y = verticalTick(s, 0, onGround, false, held, false, false, dt, dt, slope)
    if (s.launched) launch = Math.max(launch, p.y)
    const ahead = onGround ? { x: 1, z: 0, distance: Math.max(0, gap) / n.x } : null
    reply(s, v, -u, 0, ahead)
    const d = Vector3.scale(v, dt)
    // the corner where the face meets the ground
    slideOffFaceAndFloor(p, d, n)
    Vector3.addToRef(p, d, p)
    actual = Vector3.scale(d, 1 / dt)
    top = Math.max(top, p.y)
    if (i < 2 * fps) first = top
  }
  return { launch, first, top }
}

test('jumps into a steep face, pressed at every chance, do not climb it, at any frame rate', () => {
  for (const fps of [10, 30, 60, 90, 120, 144, 240]) {
    for (const deg of [47, 60, 85]) {
      for (const u of [1.5, 3, 6, 10]) {
        for (const held of [false, true]) {
          const r = jumpAtFace(deg, u, held, fps)
          const at = `${fps} fps, ${deg} degrees, ${u} m/s into the face, key ${held ? 'held' : 'released'}`
          // the top of a jump, or of an air jump, against the face is no ground to jump from
          assert.ok(r.launch < 0.1, `${at}: a jump launched ${r.launch} m up the face`)
          assert.ok(r.top < r.first + 0.5, `${at}: ${r.top} m over 5 s, ${r.first} m in the first 2 s`)
        }
      }
    }
  }
})

// The avatar falling into a groove between a face `a` degrees from the horizontal that rises toward -x and one `b`
// degrees that rises toward +x, their foot along the z axis, with no move of its own, ticked `fps` times a second with
// a collide-and-slide against both faces like slideOffFaceAndFloor(), written out here since it differs: it takes the
// faces a pass enters before the pass, and ends a move still into both on the line where they meet. It rests on the
// steeper face within GROUNDED_HEIGHT of it. `until(seconds, done, press, held)` runs ticks until `done` or `seconds`
// pass, the jump pressed on the first or not and the key held or not, and tells whether `done` came.
function groove(a: number, b: number, fps: number) {
  initParameters(undefined, undefined)
  // off the face of the last run
  updateSlope(0)
  const dt = 1 / fps
  const faces = [
    { deg: a, n: face(a) },
    { deg: b, n: Vector3.create(-Math.sin(rad(b)), Math.cos(rad(b)), 0) },
  ]
  const s = initialVState()
  const v = Vector3.create(0, 0, 0)
  // 2 m over the foot and 1 m over the second face, to fall onto it and slide down it first
  const p = Vector3.create(1 / Math.tan(rad(b)), 2, 0)
  let actual = Vector3.create(0, 0, 0)
  const tick = (press: boolean, held: boolean) => {
    beginTick(dt, dt)
    s.launched = false
    s.airLaunched = false
    const on = faces.filter((f) => Vector3.dot(p, f.n) <= GROUNDED_HEIGHT).sort((f, g) => g.deg - f.deg)[0]
    slopeOn(on?.deg ?? 0, on?.n, v, actual)
    standOnGround(s, false, slope, p.y)
    slideResync(s, slope, actual.y)
    if (press) s.triggerT = s.t
    v.y = verticalTick(s, 0, false, false, held, false, false, dt, dt, slope)
    reply(s, v, 0, 0)
    const d = Vector3.scale(v, dt)
    const entered = () => faces.filter((f) => Vector3.dot(p, f.n) + Vector3.dot(d, f.n) < -1e-12)
    for (let k = 0; k < 4; k++) {
      for (const f of entered()) {
        Vector3.subtractToRef(d, Vector3.scale(f.n, Vector3.dot(p, f.n) + Vector3.dot(d, f.n)), d)
      }
    }
    // still into both: the move ends on the line where they meet, the z axis
    if (entered().length > 0) Vector3.copyFromFloats(-p.x, -p.y, d.z, d)
    Vector3.addToRef(p, d, p)
    actual = Vector3.scale(d, 1 / dt)
  }
  const until = (seconds: number, done: () => boolean, press = false, held = false) => {
    for (let i = 0; i < Math.round(seconds * fps); i++) {
      tick(press && i === 0, held)
      if (done()) return true
    }
    return false
  }
  return { s, slope, p, until }
}

test('a fall into a groove of steep faces sticks there, and a jump and an air jump leave it, at any frame rate', () => {
  for (const fps of [10, 30, 60, 90, 120, 144, 240]) {
    for (const [a, b] of [[60, 60], [50, 80], [85, 85], [47, 47]]) {
      const at = `${fps} fps, a groove of ${a} and ${b} degrees`
      const g = groove(a, b, fps)
      for (const fall of ['the fall', 'the fall after a jump and an air jump']) {
        // sticks at the foot of the faces and, once the slide into the corner settles, stays stuck
        assert.ok(g.until(3, () => g.slope.stuck), `${at}, ${fall}: never stuck`)
        g.until(1, () => false)
        assert.ok(g.slope.stuck, `${at}, ${fall}: not stuck once settled`)
        assert.ok(g.p.y < 0.1, `${at}, ${fall}: stuck ${g.p.y} m over the foot`)
        assert.ok(!g.until(0.5, () => !g.slope.stuck), `${at}, ${fall}: slides again`)
        assert.equal(g.s.jumpCount, 0, `${at}, ${fall}: stuck counts as the ground`)
        if (fall !== 'the fall') break
        // a press jumps from the ground, out of the groove; at the top a press jumps in the air
        assert.ok(g.until(0.2, () => g.s.launched, true, true), `${at}: no jump from the groove`)
        assert.equal(g.s.jumpCount, 1, `${at}: a jump from the ground`)
        assert.ok(g.until(2, () => g.s.vy <= 0), `${at}: the jump does not top`)
        assert.ok(g.p.y > 1, `${at}: the jump tops ${g.p.y} m over the foot`)
        assert.ok(g.until(1, () => g.s.airLaunched, true, true), `${at}: no air jump`)
        assert.equal(g.s.jumpCount, 2, `${at}: an air jump`)
        assert.ok(g.until(2, () => g.s.vy < 0), `${at}: the air jump does not top`)
      }
    }
  }
})

// Jumps at a face from a jog, at about 42 fps: the avatar jogs at a plane face `deg` degrees from the horizontal
// that rises toward -x, from `start` m off its foot, and the jump key is held over 0.12 s from 0.9 s, 1.7 s and 2.1 s,
// for 4 s. The engine's frames take a display refresh of 1/60 s, or two of them at `slow` of the frames, picked by
// `seed`, and it moves the avatar by collide-and-slide against the face and the ground, as jumpAtFace() does. It sends
// the scene the avatar's position only once that is more than 0.01 m from the one it last sent, and reports the
// velocity it applied over the last frame and the one the avatar moved at. The scene ticks once a frame: it takes the
// slope from the engine's report (updateSlope), runs the vertical model on the positions it was sent, and replies with
// the jog, cut into the face as the scene cuts it (on the ground by the face ahead, on the face unless the reply
// rises), and the slide. Returns the highest a ground jump launched from.
function liveClimb(deg: number, start: number, seed: number, slow: number) {
  initParameters(undefined, undefined)
  // off the face of the last run
  updateSlope(0)
  let r = seed >>> 0
  const random = () => (r = (Math.imul(r, 1664525) + 1013904223) >>> 0) / 2 ** 32
  const frame = () => (random() < slow ? 2 : 1) / 60
  const n = face(deg)
  const s = initialVState()
  const v = Vector3.create(0, 0, 0)
  const p = Vector3.create(start, 0, 0)
  let sent = Vector3.clone(p)
  let actual = Vector3.create(0, 0, 0)
  let t = 0, last = 1 / 60, u = 0, was = false, held = false, launch = 0
  while (t < 4) {
    const dt = frame()
    beginTick(last, dt)
    s.launched = false
    s.airLaunched = false
    const gap = Vector3.dot(sent, n)
    const onGround = sent.y <= GROUNDED_HEIGHT && sent.x >= 0
    slopeOn(!onGround && gap <= GROUNDED_HEIGHT ? deg : 0, n, v, actual)
    standOnGround(s, onGround, slope, sent.y)
    slideResync(s, slope, actual.y)
    v.y = verticalTick(s, 0, onGround, false, held, false, false, dt, last, slope)
    if (s.launched) launch = Math.max(launch, sent.y)
    const pressed = [0.9, 1.7, 2.1].some((at) => t >= at && t < at + 0.12)
    if (pressed && !was) s.triggerT = s.t
    was = held = pressed
    // the jog speeds up at the ground's most
    if (t >= 0.3) u = Math.min(JOG_SPEED, u + GROUND_MAX_ACCEL * last)
    const ahead = onGround ? { x: 1, z: 0, distance: Math.max(0, gap) / n.x } : null
    reply(s, v, -u, 0, ahead)
    const d = Vector3.scale(v, dt)
    slideOffFaceAndFloor(p, d, n)
    Vector3.addToRef(p, d, p)
    actual = Vector3.scale(d, 1 / dt)
    if (Vector3.distance(p, sent) > 0.01) sent = Vector3.clone(p)
    t += dt
    last = dt
  }
  return launch
}

test('jumps at a steep face from a jog do not climb it at about 42 fps, with frames of one display refresh or two', () => {
  for (const slow of [0, 0.3, 0.43, 0.6]) {
    let worst = 0, climbs = 0, runs = 0
    for (let seed = 1; seed <= 40; seed++) {
      for (const start of [3.9, 4.25, 4.6]) {
        const launch = liveClimb(60, start, seed, slow)
        runs++
        if (launch >= 0.1) climbs++
        worst = Math.max(worst, launch)
      }
    }
    assert.ok(worst < 0.1, `${slow} of the frames 1/30 s: ${climbs} of ${runs} runs jumped from up the face, at most ${worst} m`)
  }
})
