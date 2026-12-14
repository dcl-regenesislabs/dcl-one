import assert from 'node:assert/strict'
import { test } from 'node:test'
import { AnimationParameters, ENGINE_JOG_SPEED, ENGINE_RUN_SPEED, engineMoveGait, ModelState, PlayedClip } from '../src/animation-parameters'
import { Animator } from '../src/animator'
import { CHARACTER_ANIMATOR, LOCOMOTION } from '../src/character-animator'
import { GaitKey, initParameters, jogSpeed, keyGait, sprintSpeed, walkSpeed } from '../src/parameters'
import { PBInputModifier_StandardInput } from '@dcl/sdk/ecs'
import { replyVelocity } from '../src/horizontal'
import { EXTERNAL_ENV_DRAG, EXTERNAL_GROUND_FRICTION } from '../src/constants'
import { model } from './player'

const DT = 1 / 60
const name = (src: string | undefined) => src?.replace(/^.*\//, '').replace(/\.glb$/, '')

// Holds a gait at a ground speed for 2 s, as the scene updates the parameters and the base layer, then jumps. Returns
// the locomotion clip before the jump and the clip the jump takes off on.
function groundAndTakeOff(gait: ModelState['gait'], horizontalSpeed: number): [string?, string?] {
  const parameters = new AnimationParameters()
  const animator = new Animator(CHARACTER_ANIMATOR)
  let ground = ''
  for (let i = 0; i < 120; i++) {
    const tick = parameters.update(model({ gait, horizontalSpeed }), DT)
    animator.update(tick.params, DT)
    ground = tick.locomotion.src
  }
  const jump = parameters.update(model({ gait, horizontalSpeed, jumpCount: 1, jumpStartHeight: 0 }), DT)
  const pose = animator.update(jump.params, DT)
  assert.equal(pose.state, 'Jump')
  return [name(ground), name(pose.clip)]
}

test('the ground clip and the jump\'s take-off come from one gait classification', () => {
  // the run key while the speed is still below the run's: the movement blend is 2.7
  assert.deepEqual(groundAndTakeOff('run', 9), ['Run', 'Run_Jump_Start'])
  // a scene's walk speed above the default walk's: the movement blend stays at the walk's 1
  assert.deepEqual(groundAndTakeOff('walk', 4), ['Walk', 'Jump_Start'])
  // each gait at its default speed plays its own clip and tier
  assert.deepEqual(groundAndTakeOff('idle', 0), ['Idle', 'Jump_Start'])
  assert.deepEqual(groundAndTakeOff('walk', 1.5), ['Walk', 'Jump_Start'])
  assert.deepEqual(groundAndTakeOff('jog', 8), ['Jog', 'Jog_Jump_Start'])
  assert.deepEqual(groundAndTakeOff('run', 10), ['Run', 'Run_Jump_Start'])
})

// Holds a gait at a ground speed for 2 s; the locomotion clip and its rate.
function held(gait: ModelState['gait'], horizontalSpeed: number): [string?, number?] {
  const p = new AnimationParameters()
  let tick = p.update(model({ gait, horizontalSpeed }), DT)
  for (let i = 0; i < 120; i++) tick = p.update(model({ gait, horizontalSpeed }), DT)
  return [name(tick.locomotion.src), +tick.locomotion.speed.toFixed(6)]
}

test('up to its gait\'s default speed the locomotion clip plays at the rate of its tree', () => {
  assert.deepEqual(held('walk', 1.5), ['Walk', 1])
  assert.deepEqual(held('jog', 8), ['Jog', 1])
  assert.deepEqual(held('run', 10), ['Run', 1])
  // between children the tree's cycle is their lengths weighted by the blend: Walk (1 s) and Jog (2/3 s) at 1.25
  assert.deepEqual(held('jog', 5), ['Walk', +(1 / (0.75 * 1 + 0.25 * 2 / 3)).toFixed(6)])
})

test('a gait a scene makes faster plays its clip faster by its speed over the default', () => {
  // a scene's walk of 7.5 m/s: the movement blend stays at the walk's 1, and Walk plays 5 times as fast
  assert.deepEqual(held('walk', 7.5), ['Walk', 5])
  assert.deepEqual(held('walk', 4), ['Walk', +(4 / 1.5).toFixed(6)])
  assert.deepEqual(held('run', 12), ['Run', 1.2])
})

// Gaits held in turn, each [gait, ground speed, ticks], as the scene updates the parameters with the engine's report of
// the clip of the last tick: played at its rate, from where the scene started it. Each change of clip as
// [clip replaced, its normalized time at the end of the tick, new clip, the normalized time it starts at, the tick].
function clipChanges(...legs: [ModelState['gait'], number, number][]): [string?, number?, string?, number?, number?][] {
  const p = new AnimationParameters()
  let played: PlayedClip | undefined
  const changes: [string?, number?, string?, number?, number?][] = []
  let tick = 0
  for (const [gait, horizontalSpeed, ticks] of legs) {
    for (let i = 0; i < ticks; i++, tick++) {
      const { src, speed, playbackTime } = p.update(model({ gait, horizontalSpeed }), DT, played, DT).locomotion
      const length = CHARACTER_ANIMATOR.clips[src].length
      const at = played && (played.playbackTime + DT * played.speed) / played.duration % 1
      if (played && src !== played.src) {
        changes.push([name(played.src), +at!.toFixed(6), name(src), playbackTime === undefined ? undefined : +(playbackTime / length).toFixed(6), tick])
      }
      const time = played && src === played.src ? at! * length : playbackTime ?? 0
      played = { src, speed, playbackTime: time, duration: length }
    }
  }
  return changes
}

// Run's feet land 0.08 of a cycle before Walk's and Jog's.
const GAIT_OFFSET: Record<string, number> = { Walk: 0, Jog: 0, Run: -0.08 }
const wrap01 = (x: number) => ((x % 1) + 1) % 1
// Where Walk's feet pass each other, and the first of them at or after a gait phase.
const FEET_PASS = [0.286, 0.784]
const nextFeetPass = (phase: number) => FEET_PASS.find((p) => p >= phase) ?? FEET_PASS[0]
// A start from Idle opens half way from that point to the widest stance.
const startAfter = (phase: number) => wrap01(nextFeetPass(phase) + 0.107)

test('a gait\'s clip that takes over from another gait\'s starts at the gait phase the engine plays', () => {
  const changes = clipChanges(['idle', 0, 10], ['walk', 1.5, 100], ['jog', 8, 70], ['run', 10, 70], ['idle', 0, 60])
  assert.deepEqual(changes.map(([from, , to]) => `${from} -> ${to}`),
    ['Idle -> Walk', 'Walk -> Jog', 'Jog -> Run', 'Run -> Jog', 'Jog -> Walk', 'Walk -> Idle'])
  for (const [from, at, to, start] of changes) {
    // the first start from Idle opens at the first point where the feet pass; a stop starts Idle at its start
    if (from === 'Idle') {
      assert.ok(Math.abs(start! - startAfter(0)) < 2e-6, `${from} -> ${to}: ${start}`)
      continue
    }
    if (to === 'Idle') {
      assert.equal(start, undefined, `${from} -> ${to}`)
      continue
    }
    const expected = wrap01(at! - GAIT_OFFSET[from!] + GAIT_OFFSET[to!])
    assert.ok(Math.abs(start! - expected) < 2e-6, `${from} -> ${to}: ${start} for ${expected}`)
  }
})

test('a start from Idle opens where the feet pass next after the last stop\'s gait phase, moved on at Idle\'s rate', () => {
  const idleLength = CHARACTER_ANIMATOR.clips[LOCOMOTION.idle].length
  for (const [gait, speed] of [['walk', 1.5], ['run', 10]] as const) {
    const changes = clipChanges(['walk', 1.5, 100], [gait, speed, 100], ['idle', 0, 40], ['walk', 1.5, 10])
    const [, stoppedAt, , , stopTick] = changes.find(([, , to]) => to === 'Idle')!
    const [from, , to, start, startTick] = changes[changes.length - 1]
    assert.equal(`${from} -> ${to}`, 'Idle -> Walk')
    // Idle plays from the stop's tick to the tick before the start; the phase moves on from the tick after the stop's
    const expected = startAfter(wrap01(stoppedAt! + (startTick! - stopTick! - 1) * DT / idleLength))
    assert.ok(Math.abs(start! - expected) < 2e-6, `after ${gait}: ${start} for ${expected}`)
  }
})

test('every switch between the locomotion clips, Idle, Walk, Jog and Run, either way, cross-fades over 0.1 s, but a stop that starts on Walk', () => {
  const p = new AnimationParameters()
  const fades: string[] = []
  let prev: string | undefined
  const legs: [ModelState['gait'], number, number][] = [
    ['idle', 0, 10], ['walk', 1.5, 100], ['jog', 8, 70], ['run', 10, 70], ['jog', 8, 70], ['idle', 0, 60], ['run', 10, 70], ['idle', 0, 60],
  ]
  for (const [gait, horizontalSpeed, ticks] of legs) {
    for (let i = 0; i < ticks; i++) {
      const { src, transitionSeconds } = p.update(model({ gait, horizontalSpeed }), DT).locomotion
      if (prev !== undefined && src !== prev) fades.push(`${name(prev)} -> ${name(src)} ${transitionSeconds}`)
      prev = src
    }
  }
  assert.deepEqual(fades, [
    'Idle -> Walk 0.1', 'Walk -> Jog 0.1', 'Jog -> Run 0.1', 'Run -> Jog 0.1', 'Jog -> Walk 0.1', 'Walk -> Idle 0.1',
    'Idle -> Walk 0.1', 'Walk -> Jog 0.1', 'Jog -> Run 0.1', 'Run -> Jog 0.1', 'Jog -> Walk 0.1', 'Walk -> Idle 0.1',
  ])
})

test('a stop that starts on Walk switches to Idle on its first tick, over 0.2 s', () => {
  const p = new AnimationParameters()
  for (let i = 0; i < 120; i++) p.update(model({ gait: 'walk', horizontalSpeed: 1.5 }), DT)
  const { src, transitionSeconds } = p.update(model(), DT).locomotion
  assert.deepEqual([name(src), transitionSeconds], ['Idle', 0.2])
  // the next start fades as every switch does
  const start = p.update(model({ gait: 'walk', horizontalSpeed: 1.5 }), DT).locomotion
  assert.deepEqual([name(start.src), start.transitionSeconds], ['Walk', 0.1])
})

test('a tick that cuts the move to zero with the keys held keeps Walk playing, its stride undisturbed', () => {
  const p = new AnimationParameters()
  for (let i = 0; i < 120; i++) p.update(model({ gait: 'walk', horizontalSpeed: 1.5 }), DT)
  // a wall or a steep slope ahead for one tick
  const cut = p.update(model({ gait: 'walk', horizontalSpeed: 0 }), DT).locomotion
  assert.equal(name(cut.src), 'Walk')
  const resumed = p.update(model({ gait: 'walk', horizontalSpeed: 1.5 }), DT).locomotion
  assert.deepEqual([name(resumed.src), resumed.playbackTime], ['Walk', undefined])
})

test('a stop eases through the slower gaits\' clips as the movement blend falls', () => {
  const p = new AnimationParameters()
  for (let i = 0; i < 120; i++) p.update(model({ gait: 'jog', horizontalSpeed: 8 }), DT)
  const clips: string[] = []
  for (let i = 0; i < 30; i++) {
    const clip = name(p.update(model(), DT).locomotion.src)!
    if (clips[clips.length - 1] !== clip) clips.push(clip)
  }
  assert.deepEqual(clips, ['Jog', 'Walk', 'Idle'])
})

test('an avatar that moves under its keys plays at least the walk, however slow', () => {
  const hold = (gait: ModelState['gait'], horizontalSpeed: number, ticks: number) => {
    const p = new AnimationParameters()
    let tick = p.update(model({ gait, horizontalSpeed }), DT)
    for (let i = 1; i < ticks; i++) tick = p.update(model({ gait, horizontalSpeed }), DT)
    return [name(tick.locomotion.src), +tick.locomotion.speed.toFixed(6)]
  }
  // a scene's walk of 0.6 m/s: the movement blend settles at 0.4, where the tree's dominant child is Idle; the walk
  // plays at the tree's rate there, Idle (2 s) and Walk (1 s) weighted 0.6 and 0.4
  assert.deepEqual(hold('walk', 0.6, 120), ['Walk', +(1 / (0.6 * 2 + 0.4 * 1)).toFixed(6)])
  // the first tick of a start, the blend still near 0
  assert.equal(hold('jog', 0.4, 1)[0], 'Walk')
  // keys held against a wall: no ground speed, no walk
  assert.equal(hold('walk', 0, 120)[0], 'Idle')
})

test('a gait the input modifier disables gives way to another, whose clip and tier play at its speed', () => {
  // the key's gait and speed with the modifier, then that gait held at that speed: the ground clip, its rate and the
  // jump's take-off
  const moving = (standard: PBInputModifier_StandardInput, key: GaitKey) => {
    initParameters(undefined, { mode: { $case: 'standard', standard } })
    const gait = keyGait(key)
    const speed = key === 'run' ? sprintSpeed : key === 'walk' ? walkSpeed : jogSpeed
    const p = new AnimationParameters()
    let tick = p.update(model({ gait, horizontalSpeed: speed }), DT)
    for (let i = 0; i < 120; i++) tick = p.update(model({ gait, horizontalSpeed: speed }), DT)
    return [gait, speed, name(tick.locomotion.src), +tick.locomotion.speed.toFixed(6), groundAndTakeOff(gait, speed)[1]]
  }
  // jog disabled: no key walks
  assert.deepEqual(moving({ disableJog: true }, 'none'), ['walk', 1.5, 'Walk', 1, 'Jump_Start'])
  // walk disabled: the walk key jogs
  assert.deepEqual(moving({ disableWalk: true }, 'walk'), ['jog', 8, 'Jog', 1, 'Jog_Jump_Start'])
  assert.deepEqual(moving({ disableWalk: true, disableRun: true }, 'walk'), ['jog', 8, 'Jog', 1, 'Jog_Jump_Start'])
  // run only: every key runs
  assert.deepEqual(moving({ disableJog: true, disableWalk: true }, 'none'), ['run', 10, 'Run', 1, 'Run_Jump_Start'])
  assert.deepEqual(moving({ disableJog: true, disableWalk: true }, 'walk'), ['run', 10, 'Run', 1, 'Run_Jump_Start'])
  // run disabled: the run key jogs, or walks when jog is disabled too
  assert.deepEqual(moving({ disableRun: true }, 'run'), ['jog', 8, 'Jog', 1, 'Jog_Jump_Start'])
  assert.deepEqual(moving({ disableJog: true, disableRun: true }, 'run'), ['walk', 1.5, 'Walk', 1, 'Jump_Start'])
  // every gait disabled: no move
  assert.deepEqual(moving({ disableAll: true }, 'none'), ['idle', 0, 'Idle', 1, 'Jump_Start'])
  initParameters(undefined, undefined)
})

test('a scene\'s push against the jog leaves the jog\'s clip: the movement blend reads the move alone', () => {
  const p = new AnimationParameters()
  const jog = (ez: number) => {
    const reply = replyVelocity(0, 8, 0, ez, null, null)
    return [reply.z, name(p.update(model({ gait: 'jog', horizontalSpeed: reply.moveSpeed }), DT).locomotion.src)]
  }
  for (let i = 0; i < 120; i++) jog(0)
  // a push of 10 m/s backward, damped on the ground as the model damps it: the reply slows, stops and moves back
  const replies: number[] = []
  const clips = new Set<string>()
  for (let i = 0, ez = -10; i < 60; i++, ez *= Math.exp(-(EXTERNAL_ENV_DRAG + EXTERNAL_GROUND_FRICTION) * DT)) {
    const [z, clip] = jog(ez)
    replies.push(z as number)
    clips.add(clip as string)
  }
  assert.ok(Math.min(...replies) < 0, 'the push moves the avatar back')
  assert.deepEqual([...clips], ['Jog'])
  // a wall cuts the move as it cuts the reply: 45 degrees into it, the jog keeps 1 - cos 45 of its speed
  const wall = replyVelocity(8 * Math.SQRT1_2, 8 * Math.SQRT1_2, 0, 0, null, { x: 0, z: -1 })
  assert.ok(Math.abs(wall.moveSpeed - 8 * (1 - Math.SQRT1_2)) < 1e-9)
  assert.ok(Math.abs(wall.moveSpeed - Math.hypot(wall.x, wall.z)) < 1e-9)
})

test('a move the engine makes takes its gait from its horizontal speed', () => {
  assert.equal(engineMoveGait(0.01), 'walk')
  assert.equal(engineMoveGait(ENGINE_JOG_SPEED), 'walk')
  assert.equal(engineMoveGait(ENGINE_JOG_SPEED + 0.01), 'jog')
  assert.equal(engineMoveGait(ENGINE_RUN_SPEED), 'jog')
  assert.equal(engineMoveGait(ENGINE_RUN_SPEED + 0.01), 'run')
  assert.equal(engineMoveGait(50), 'run')
  // a move straight up or down has no gait, nor has a speed that is no number
  assert.equal(engineMoveGait(0), 'idle')
  assert.equal(engineMoveGait(NaN), 'idle')
})

test('a move the engine makes plays the clip of its speed, with no key held', () => {
  const clip = (speed: number) => held(engineMoveGait(speed), speed)[0]
  assert.equal(clip(0), 'Idle')
  assert.equal(clip(2), 'Walk')
  // a jog short of 6 m/s shows the walk, the tree's dominant child there, as a jog under the keys does
  assert.equal(clip(5), 'Walk')
  assert.equal(clip(8), 'Jog')
  assert.equal(clip(ENGINE_RUN_SPEED), 'Jog')
  assert.equal(clip(ENGINE_RUN_SPEED + 0.1), 'Run')
  assert.equal(clip(12), 'Run')
})
