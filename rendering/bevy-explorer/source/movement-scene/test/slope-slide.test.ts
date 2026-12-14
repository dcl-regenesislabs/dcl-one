import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  animationGrounded, AnimationParameters, emoteWaits, Gait, LocomotionClip, ModelState, nextSlideBlend, PlayedClip, SLIDE_FADE,
  slopeContact,
} from '../src/animation-parameters'
import { Animator, AnimatorController, Pose, Tree, treeLength } from '../src/animator'
import { CHARACTER_ANIMATOR, SLIDE } from '../src/character-animator'
import { beginTick } from '../src/clock'
import { GRAVITY, SLIDE_ANGLE, STUCK_PRESS_SPEED } from '../src/constants'
import { GlideProp } from '../src/glide-prop'
import { initParameters } from '../src/parameters'
import { noSlope, Slope } from '../src/slope'
import { animationVerticalSpeed, expectSlide, initialVState, slideResync, verticalTick } from '../src/vertical'
import { model, nextSlopeFacingX, on, rad } from './player'

const ANIM = 'assets/animations/'
const DT = 1 / 60
const G = -GRAVITY.y

// One tick of what the scene knows: the angle of the steep face the avatar rests on (0: none), the speed (m/s) it moved
// at since the last tick, whether the model stands on the ground, the vertical speed (m/s) the animation reads, and
// whether a jump rises.
type Tick = { angle: number; speed?: number; grounded: boolean; vy: number; rising?: boolean }

// The animation parameters and the base layer fed the slope as the scene feeds them each tick, at `gait` and
// `horizontalSpeed` (m/s). `fall`: the clip a fall state plays on the tick, as the scene picks it; `played`, the
// engine's last report.
class SlopeAnimation {
  readonly parameters = new AnimationParameters()
  readonly animator = new Animator(CHARACTER_ANIMATOR)
  readonly slope = noSlope()
  isGrounded = true
  jumpingOrFalling = false
  fall: LocomotionClip | undefined = undefined

  constructor(private readonly gait: Gait = 'jog', private readonly horizontalSpeed = 8) {}

  update(t: Tick, played?: PlayedClip): Pose {
    nextSlopeFacingX(this.slope, t.angle, t.speed ?? 5)
    const { params, jumpingOrFalling } = this.parameters.update({
      gait: this.gait, horizontalSpeed: this.horizontalSpeed, verticalSpeed: t.vy, grounded: t.grounded, jumpCount: t.rising ? 1 : 0,
      isDoubleJump: false, jumpStartHeight: t.rising ? 0 : undefined, glideProp: GlideProp.CLOSED, stunned: false, slope: this.slope,
    }, DT)
    this.isGrounded = params.IsGrounded === true
    this.jumpingOrFalling = jumpingOrFalling
    const pose = this.animator.update(params, DT)
    this.fall = pose.scene === 'fall' ? this.parameters.fallClip(pose.state, pose.entered, params, played, DT) : undefined
    return pose
  }
}

// Jogging on the ground, then a slide down a face of `angle` degrees that speeds up at 10 m/s² for `seconds`. Returns
// the clip of each state the slide enters, in order.
function slideDown(angle: number, seconds: number): [string, string][] {
  const a = new SlopeAnimation()
  for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: true, vy: 0 })
  const entered: [string, string][] = []
  for (let i = 1; i <= seconds * 60; i++) {
    const pose = a.update({ angle, grounded: false, vy: -10 * i * DT })
    if (pose.entered) entered.push([pose.state, a.fall?.src ?? pose.clip ?? pose.scene!])
  }
  return entered
}

test('the slide blend moves 7 per second toward 1 while the avatar slides and back toward 0 after', () => {
  let blend = 0
  for (let i = 1; i <= 6; i++) {
    blend = nextSlideBlend(blend, true, DT)
    assert.ok(Math.abs(blend - 7 * i * DT) < 1e-9, `frame ${i}: ${blend}`)
  }
  for (let i = 0; i < 3; i++) blend = nextSlideBlend(blend, true, DT)
  assert.equal(blend, 1, 'full after 1/7 s')
  assert.ok(Math.abs(nextSlideBlend(1, false, 0.1) - 0.3) < 1e-9)
  assert.equal(nextSlideBlend(0.1, false, 0.013), 0, 'what is left at 0.01 or less is 0')
  assert.ok(nextSlideBlend(0.1, false, 0.0128) > 0.01)
})

test('the slide blend rises from 0 at any tick rate, and only a blend falling to 0.01 or less is 0', () => {
  for (const fps of [30, 60, 144, 700, 1000, 2000]) {
    let blend = nextSlideBlend(0, true, 1 / fps)
    assert.ok(blend > 0, `${fps} ticks a second: ${blend} after a tick`)
    for (let i = 1; i < Math.ceil(fps / 7) + 1; i++) blend = nextSlideBlend(blend, true, 1 / fps)
    assert.equal(blend, 1, `${fps} ticks a second: full after 1/7 s`)
  }
  assert.equal(nextSlideBlend(0.005, true, 0), 0.005, 'sliding, a blend at 0.01 or less stays')
  assert.equal(nextSlideBlend(0.015, false, 1 / 1000), 0, 'falling, it is 0')
})

test('the animation slides on the faces the slope sets the slide pose on, stuck there or not, unless a jump rises', () => {
  assert.deepEqual(slopeContact(on(85), false), { onSteepSlope: true, sliding: true, stuck: false })
  assert.deepEqual(slopeContact(on(SLIDE_ANGLE), false), { onSteepSlope: true, sliding: true, stuck: false })
  assert.deepEqual(slopeContact(on(85, true), false), { onSteepSlope: true, sliding: true, stuck: true })
  assert.deepEqual(slopeContact(on(60), false), { onSteepSlope: true, sliding: false, stuck: false })
  assert.deepEqual(slopeContact(on(60, true), false), { onSteepSlope: true, sliding: false, stuck: true })
  // the tick a jump leaves a face the avatar was stuck on
  assert.deepEqual(slopeContact(on(85, true), true), { onSteepSlope: false, sliding: false, stuck: false })
  assert.deepEqual(slopeContact(noSlope(), false), { onSteepSlope: false, sliding: false, stuck: false })
})

test('IsGrounded is false on a steep slope unless the avatar is stuck there', () => {
  assert.equal(animationGrounded(true, false, false), true)
  assert.equal(animationGrounded(true, true, false), false)
  assert.equal(animationGrounded(false, true, false), false)
  assert.equal(animationGrounded(false, true, true), true)
  // a stuck avatar lands out of the fall states though the model finds no ground under it, on any steep face
  for (const angle of [85, 60]) {
    const a = new SlopeAnimation()
    for (let i = 1; i <= 30; i++) a.update({ angle, grounded: false, vy: -10 * i * DT })
    assert.equal(a.isGrounded, false)
    assert.equal(a.animator.state, 'Down')
    // stuck, the model stands still on the face
    a.update({ angle, speed: 0, grounded: false, vy: 0 })
    assert.equal(a.isGrounded, true, `stuck at ${angle} degrees`)
    assert.equal(a.animator.state, 'Grounded')
    // the tick a jump leaves the face, the slope still finds the avatar stuck there
    a.update({ angle, speed: 0, grounded: false, vy: 5, rising: true })
    assert.equal(a.isGrounded, false, `a jump off the face at ${angle} degrees`)
    assert.equal(a.animator.state, 'Jump')
  }
})

test('stuck on a steep face the scene lands as the animation does: the landing sound may play, an emote need not wait', () => {
  for (const angle of [85, 60]) {
    const a = new SlopeAnimation('idle', 0)
    for (let i = 1; i <= 30; i++) a.update({ angle, grounded: false, vy: -10 * i * DT })
    assert.equal(a.jumpingOrFalling, true, `sliding at ${angle} degrees`)
    // stuck, the model finds no ground under the avatar, yet it has landed: the tick the landing sound may fire on
    a.update({ angle, speed: 0, grounded: false, vy: 0 })
    assert.equal(a.jumpingOrFalling, false, `stuck at ${angle} degrees`)
    // once the landing has blended into locomotion, an emote starts
    for (let i = 0; i < 60; i++) a.update({ angle, speed: 0, grounded: false, vy: 0 })
    assert.equal(emoteWaits(a.animator, a.jumpingOrFalling, a.parameters.moveBlend), false, `an emote stuck at ${angle} degrees`)
    // a jump off the face leaves the ground
    a.update({ angle, speed: 0, grounded: false, vy: 5, rising: true })
    assert.equal(a.jumpingOrFalling, true, `a jump off the face at ${angle} degrees`)
  }
})

test('on a steep face the animation reads the vertical speed the avatar slides at, not the stuck press down the face', () => {
  initParameters(undefined, undefined)
  const angle = 60
  const sin = Math.sin(rad(angle))
  const s = initialVState()
  const face = noSlope()
  // the vertical speed the avatar moved at over the last tick: the reply sends the slide along the face, which
  // collide-and-slide leaves as it is
  let actual = 0
  for (let i = 0; i < 60; i++) {
    beginTick(DT, DT)
    nextSlopeFacingX(face, angle, 5)
    slideResync(s, face, actual)
    const reply = verticalTick(s, 0, false, false, false, false, false, DT, DT, face)
    expectSlide(s, face, s.sx, reply, s.sz)
    actual = reply
    const vy = animationVerticalSpeed(reply, s, face)
    assert.ok(Math.abs(vy - actual) <= G * DT, `tick ${i}: ${vy} m/s read, ${actual} m/s moved`)
  }
  assert.ok(actual < -5, `${actual} m/s after 1 s`)
  // stuck, the model stands still while the reply presses down the face
  const stuck = on(angle, true)
  const held = initialVState()
  beginTick(DT, DT)
  const press = verticalTick(held, 0, false, false, false, false, false, DT, DT, stuck)
  assert.ok(Math.abs(press + STUCK_PRESS_SPEED * sin) < 1e-9, `${press}`)
  assert.equal(animationVerticalSpeed(press, held, stuck), 0)
  // off a face, the reply's
  assert.equal(animationVerticalSpeed(-4, s, noSlope()), -4)
})

test('a slide down a face too steep to stand on falls into the slide clip, which holds the long fall back', () => {
  assert.deepEqual(slideDown(85, 1.5), [['Down', ANIM + 'Slide.glb']])
})

test('a fall down a steep face below the slide angle plays the fall loop and the long fall', () => {
  assert.deepEqual(slideDown(60, 1.5), [['Down', ANIM + 'Jog_Jump_Fall_Loop.glb'], ['Long Fall', ANIM + 'Long_Fall_Loop.glb']])
})

test('Down goes on to Long Fall only while the slide blend is below 0.5', () => {
  const inDown = () => {
    const a = new Animator(CHARACTER_ANIMATOR)
    a.update({ MovementBlend: 2, IsGrounded: false, IsFalling: true, SlideBlend: 0 }, DT)
    for (let i = 0; i < 60; i++) a.update({ MovementBlend: 2, IsGrounded: false, IsFalling: true, SlideBlend: 0 }, DT)
    assert.equal(a.state, 'Down')
    return a
  }
  const longFall = (slideBlend: number) =>
    ({ MovementBlend: 2, IsGrounded: false, IsFalling: true, IsLongFall: true, SlideBlend: slideBlend })
  const held = inDown()
  for (let i = 0; i < 60; i++) assert.equal(held.update(longFall(0.5), DT).state, 'Down')
  assert.equal(inDown().update(longFall(0.49), DT).state, 'Long Fall')
})

// Jogging on the ground, then falling at 4 m/s for half a second: in Down.
function inDown(): SlopeAnimation {
  const a = new SlopeAnimation()
  for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: true, vy: 0 })
  for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: false, vy: -4 })
  assert.equal(a.animator.state, 'Down')
  return a
}

test('a slide that starts in Down takes over from the fall loop at 0.6 of the slide blend and gives way below 0.4', () => {
  const a = inDown()
  assert.equal(a.fall?.src, ANIM + 'Jog_Jump_Fall_Loop.glb')
  // the engine plays the fall loop a quarter of a second in
  const fallLoop: PlayedClip = { src: ANIM + 'Jog_Jump_Fall_Loop.glb', speed: 1, playbackTime: 0.25, duration: 40 / 60 }
  const slide = { angle: 85, grounded: false, vy: -4 }
  const clips: string[] = []
  for (let i = 0; i < 5; i++) {
    a.update(slide, fallLoop)
    clips.push(a.fall!.src)
    assert.equal(a.fall!.playbackTime, undefined)
  }
  assert.deepEqual(clips, Array(5).fill(ANIM + 'Jog_Jump_Fall_Loop.glb'), 'the slide blend is below 0.6 for 5 ticks')
  a.update(slide, fallLoop)
  assert.equal(a.animator.state, 'Down')
  assert.equal(a.fall!.src, ANIM + 'Slide.glb')
  assert.equal(a.fall!.transitionSeconds, SLIDE_FADE)
  assert.ok(Math.abs(a.fall!.playbackTime! - (0.25 + DT)) < 1e-9, 'it starts at the fall loop\'s normalized time')
  a.update(slide)
  assert.equal(a.fall!.playbackTime, undefined, 'set only on the tick it takes over')
  // off the face, the fall loop the state started on comes back once the slide blend drops below 0.4: from 0.82, 0.7,
  // 0.58, 0.47, then 0.35
  const off = { angle: 0, grounded: false, vy: -4 }
  for (let i = 0; i < 3; i++) {
    a.update(off)
    assert.equal(a.fall!.src, ANIM + 'Slide.glb', `${a.parameters.slideBlend}`)
  }
  a.update(off)
  assert.equal(a.animator.state, 'Down')
  assert.equal(a.fall!.src, ANIM + 'Jog_Jump_Fall_Loop.glb')
  assert.equal(a.fall!.transitionSeconds, SLIDE_FADE)
})

test('a slide that starts in a long fall takes over from the long fall loop', () => {
  const a = new SlopeAnimation()
  for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: true, vy: 0 })
  for (let i = 0; i < 60; i++) a.update({ angle: 0, grounded: false, vy: -10 })
  assert.equal(a.animator.state, 'Long Fall')
  assert.equal(a.fall?.src, ANIM + 'Long_Fall_Loop.glb')
  for (let i = 0; i < 6; i++) a.update({ angle: 85, grounded: false, vy: -10 })
  assert.equal(a.animator.state, 'Long Fall')
  assert.equal(a.fall?.src, ANIM + 'Slide.glb')
})

test('a contact with the face that comes and goes each tick keeps the clip a fall state plays', () => {
  const slide = { angle: 85, grounded: false, vy: -4 }
  const off = { angle: 0, grounded: false, vy: -4 }
  // the slide blend from 0.47 moves to 0.58 and back each tick, across 0.5
  const flicker = (a: SlopeAnimation) => {
    const clips = new Set<string>()
    for (let i = 0; i < 20; i++) {
      a.update(i % 2 === 0 ? slide : off)
      assert.ok(a.parameters.slideBlend > 0.45 && a.parameters.slideBlend < 0.6, `${a.parameters.slideBlend}`)
      clips.add(a.fall!.src)
    }
    return [...clips]
  }
  const falling = inDown()
  for (let i = 0; i < 4; i++) falling.update(slide)
  assert.deepEqual(flicker(falling), [ANIM + 'Jog_Jump_Fall_Loop.glb'])
  const sliding = inDown()
  for (let i = 0; i < 6; i++) sliding.update(slide)
  assert.equal(sliding.fall!.src, ANIM + 'Slide.glb')
  for (let i = 0; i < 2; i++) sliding.update(off)
  assert.deepEqual(flicker(sliding), [ANIM + 'Slide.glb'])
})

test('a fall state starts on the clip the slide blend leads', () => {
  for (const [ticks, clip] of [[4, 'Jog_Jump_Fall_Loop'], [5, 'Slide']] as const) {
    const a = new SlopeAnimation()
    for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: true, vy: 0 })
    // on the face, the slide blend moves 0.12 a tick before the fall starts
    for (let i = 0; i < ticks - 1; i++) a.update({ angle: 85, grounded: false, vy: 0 })
    const pose = a.update({ angle: 85, grounded: false, vy: -4 })
    assert.equal(pose.entered && pose.state, 'Down')
    assert.equal(a.fall!.src, ANIM + clip + '.glb', `slide blend ${a.parameters.slideBlend}`)
  }
})

test('the slide is as long as each fall loop, so the fall loops\' tree times Down whichever clip plays', () => {
  const clips = CHARACTER_ANIMATOR.clips
  const { tree } = CHARACTER_ANIMATOR.states.Down.motion as { tree: Tree }
  for (const { clip } of tree.children) assert.equal(clips[SLIDE].length, clips[clip].length, clip)
  for (const MovementBlend of [0, 1, 1.85, 2.5, 3]) {
    assert.equal(treeLength(tree, { MovementBlend }, CHARACTER_ANIMATOR), clips[SLIDE].length, `${MovementBlend}`)
  }
})

test('a fall state picks its fall loop at the walk and the run as at the jog, and gets it back after the slide', () => {
  for (const [gait, speed, loop] of [['walk', 1.5, 'Jump_Fall_Loop'], ['run', 10, 'Run_Jump_Fall_Loop']] as const) {
    const a = new SlopeAnimation(gait, speed)
    for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: true, vy: 0 })
    for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: false, vy: -4 })
    assert.equal(a.animator.state, 'Down')
    assert.equal(a.fall!.src, ANIM + loop + '.glb', gait)
    for (let i = 0; i < 10; i++) a.update({ angle: 85, grounded: false, vy: -4 })
    assert.equal(a.fall!.src, SLIDE)
    for (let i = 0; i < 10; i++) a.update({ angle: 0, grounded: false, vy: -4 })
    assert.equal(a.animator.state, 'Down')
    assert.equal(a.fall!.src, ANIM + loop + '.glb', `${gait}, after the slide`)
  }
})

test('the slide and the long fall loop, of other lengths, take over from each other at the normalized time', () => {
  const longFall = ANIM + 'Long_Fall_Loop.glb'
  const length = (clip: string) => CHARACTER_ANIMATOR.clips[clip].length
  assert.notEqual(length(longFall), length(SLIDE))
  const a = new SlopeAnimation()
  for (let i = 0; i < 30; i++) a.update({ angle: 0, grounded: true, vy: 0 })
  for (let i = 0; i < 60; i++) a.update({ angle: 0, grounded: false, vy: -10 })
  assert.equal(a.animator.state, 'Long Fall')
  // the engine plays the long fall loop 0.4 s in, at 1.5 times its speed
  const playedLoop: PlayedClip = { src: longFall, speed: 1.5, playbackTime: 0.4, duration: length(longFall) }
  for (let i = 0; i < 5; i++) a.update({ angle: 85, grounded: false, vy: -10 }, playedLoop)
  assert.equal(a.fall!.src, longFall)
  a.update({ angle: 85, grounded: false, vy: -10 }, playedLoop)
  assert.equal(a.fall!.src, SLIDE)
  const toSlide = ((0.4 + DT * 1.5) / length(longFall)) * length(SLIDE)
  assert.ok(Math.abs(a.fall!.playbackTime! - toSlide) < 1e-9, `${a.fall!.playbackTime} s into the slide`)
  // back: the engine plays the slide near its end, and the frame's step wraps it past the end
  const playedSlide: PlayedClip = { src: SLIDE, speed: 1, playbackTime: length(SLIDE) - DT / 2, duration: length(SLIDE) }
  for (let i = 0; i < 2; i++) a.update({ angle: 0, grounded: false, vy: -10 }, playedSlide)
  assert.equal(a.animator.state, 'Long Fall')
  assert.equal(a.fall!.src, SLIDE)
  a.update({ angle: 0, grounded: false, vy: -10 }, playedSlide)
  assert.equal(a.fall!.src, longFall)
  const toLoop = (DT / 2 / length(SLIDE)) * length(longFall)
  assert.ok(Math.abs(a.fall!.playbackTime! - toLoop) < 1e-9, `${a.fall!.playbackTime} s into the long fall loop`)
})

// The fall states with no slide in them: Down plays the fall loops' tree and Long Fall its loop, picked by the animator,
// and Down goes on to Long Fall whatever the slide blend.
const FALLS_WITHOUT_SLIDE: AnimatorController = (() => {
  const { Down, 'Long Fall': longFall } = CHARACTER_ANIMATOR.states
  return {
    ...CHARACTER_ANIMATOR,
    states: {
      ...CHARACTER_ANIMATOR.states,
      Down: {
        ...Down,
        motion: (Down.motion as { tree: Tree }).tree,
        transitions: Down.transitions.map((tr) => ({ ...tr, when: (tr.when ?? []).filter(([param]) => param !== 'SlideBlend') })),
      },
      'Long Fall': { ...longFall, motion: { clip: ANIM + 'Long_Fall_Loop.glb' } },
    },
  }
})()

test('with no steep face the fall states play, time and leave as fall states without the slide do', () => {
  // the model standing on the ground at a jog, unless `o` says otherwise
  const jogging = (o: Partial<ModelState>): ModelState => model({ gait: 'jog', horizontalSpeed: 8, ...o })
  // a gait on the ground, a jump or a walk off a ledge, a fall that turns into a long fall or not while the keys change
  // the gait, and a landing that stuns or not
  const runs: ModelState[][] = []
  for (const [gait, horizontalSpeed] of [['walk', 1.5], ['jog', 8], ['run', 10]] as const) {
    for (const jump of [false, true]) {
      for (const [fallTicks, stuns] of [[25, false], [90, false], [90, true]] as const) {
        const run: ModelState[] = []
        for (let i = 0; i < 30; i++) run.push(jogging({ gait, horizontalSpeed }))
        if (jump) {
          for (let i = 0; i < 30; i++) {
            run.push(jogging({ gait, horizontalSpeed, grounded: false, verticalSpeed: 5 - 10 * i * DT, jumpCount: 1, jumpStartHeight: 0 }))
          }
        }
        for (let i = 0; i < fallTicks; i++) {
          const idle = i > fallTicks / 2
          run.push(jogging({
            gait: idle ? 'idle' : gait, horizontalSpeed: idle ? 0 : horizontalSpeed, grounded: false,
            verticalSpeed: -10 * i * DT, jumpCount: jump ? 1 : 0,
          }))
        }
        for (let i = 0; i < 90; i++) run.push(jogging({ gait: 'idle', horizontalSpeed: 0, stunned: stuns && i < 60 }))
        runs.push(run)
      }
    }
  }
  const states = new Set<string>()
  for (const run of runs) {
    const parameters = new AnimationParameters(() => 0)
    const animator = new Animator(CHARACTER_ANIMATOR)
    const plain = new Animator(FALLS_WITHOUT_SLIDE)
    run.forEach((m, i) => {
      const { params } = parameters.update(m, DT)
      assert.equal(params.SlideBlend, 0)
      const pose = animator.update(params, DT)
      const was = plain.update(params, DT)
      const fall = pose.scene === 'fall' ? parameters.fallClip(pose.state, pose.entered, params, undefined, DT) : undefined
      const at = `tick ${i} in ${pose.state}`
      assert.deepEqual(
        { state: pose.state, entered: pose.entered, blend: pose.blend, speed: pose.speed, seek: pose.seek },
        { state: was.state, entered: was.entered, blend: was.blend, speed: was.speed, seek: was.seek }, at,
      )
      if (fall !== undefined) {
        assert.equal(fall.src, was.clip, at)
        assert.equal(fall.speed, 1, at)
        assert.equal(fall.playbackTime, undefined, at)
      }
      states.add(pose.state)
    })
  }
  for (const state of ['Jump', 'Down', 'Long Fall', 'Hard Landing', 'Grounded']) assert.ok(states.has(state), state)
})
