import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { test } from 'node:test'
import {
  AnimationParameters, JOG_CLIP_SPEED, ModelState, PlayedClip, RUN_CLIP_SPEED, SLIDE_IN, WALK_CLIP_SPEED,
} from '../src/animation-parameters'
import { Animator } from '../src/animator'
import { CHARACTER_ANIMATOR, LOCOMOTION, SLIDE, SLIDE_LEADS } from '../src/character-animator'
import { GlideProp } from '../src/glide-prop'
import { AvatarSounds, SLIDE_MARKS, sinceMarkCrossed } from '../src/sounds'
import { DT, model, on, Player } from './player'

const name = (src: string) => src.replace(/^.*\//, '')
const frames = (n: number) => n / 60

// When a foot lands (s into each clip): the right foot, then the left.
const FOOT_DOWN: Record<string, number[]> = {
  [LOCOMOTION.walk]: [frames(1), frames(31)],
  [LOCOMOTION.jog]: [frames(3), frames(23)],
  [LOCOMOTION.run]: [frames(1), frames(17)],
}
// Each gait at the ground speed that brings the movement blend to it, and the clip it plays there.
const GAITS = [
  ['walk', WALK_CLIP_SPEED, LOCOMOTION.walk],
  ['jog', JOG_CLIP_SPEED, LOCOMOTION.jog],
  ['run', RUN_CLIP_SPEED, LOCOMOTION.run],
] as const
// s, the float error a playback time summed over ticks may carry
const SLACK = 1e-6
// A report at `playbackTime` is the first at or past `mark` when it lies less than a frame of the clip, `frame` s,
// past it.
const firstPastMark = (playbackTime: number, mark: number, frame = DT) =>
  playbackTime >= mark - SLACK && playbackTime < mark + frame + SLACK
const WALK = /^avatar_footstep_walk0[1-8]\.wav$/
const LIGHT = /^avatar_footstep_light0[1-4]\.wav$/
const RUN = /^avatar_footstep_run0[1-8]\.wav$/
const STEP = /^avatar_footstep_(walk|light|run)\d\d\.wav$/
const DOUBLE_JUMP = 'avatar_double_jump.mp3'
const SLIDE_SOUND = /^avatar_footstep_slide0[1-3]\.wav$/

// `clock`: the scene's clock the sounds read on the tick, the time before it: at a lag of 0 that of the report in
// `played`, at 1 a frame ahead of it, as in the engine.
// `clip`: the clip the tick published. `start`: the playback time it published for that clip, when it started the clip
// part way.
type Heard = {
  time: number; clock: number; sounds: string[]; played: PlayedClip | undefined; state: string; clip: string | undefined
  start: number | undefined
}
const scrapes = (h: Heard) => h.sounds.filter((s) => SLIDE_SOUND.test(s))
// Off the ground at `verticalSpeed` (m/s) on a face of 85 degrees: the slope slides the avatar down it.
const sliding = (verticalSpeed: number) => model({ grounded: false, verticalSpeed, slope: on(85) })
const SLIDE_LENGTH = CHARACTER_ANIMATOR.clips[SLIDE].length
// the slide's marks to a loop
const MARKS = SLIDE_MARKS.length
// Vertical speeds (m/s) either side of LONG_FALLING_SPEED (animation-parameters.ts, -8): a fall that stays in Down, and
// one that turns to Long Fall.
const DOWN_SPEED = -4
const LONG_FALL_SPEED = -10

// The scene's animation and sounds over ticks of 1/60 s, with the engine in the loop: each tick the parameters, the base
// layer and the sounds update as index.ts updates them, reading the engine's report, and the engine then plays the
// published clip for a frame. `lag`: the ticks by which the engine's report reaches the scene late. At 0 a tick reads
// the report of the frame the last tick published for; at 1, the one before, so the tick after a switch of clip still
// reads the old clip, as the engine reports it. The scene's clock stays on the time before the tick at any lag, so at
// 1 it runs a frame ahead of the report, as in the engine: the previousStepTime the scene sums (index.ts) covers the
// frame before the tick, while the clip report it reads with it is the engine's playback before that frame.
class Scene {
  readonly parameters = new AnimationParameters(() => 0)
  readonly animator = new Animator(CHARACTER_ANIMATOR)
  readonly sounds = new AvatarSounds()
  // the report the next tick reads
  played: PlayedClip | undefined = undefined
  // the clip the engine plays, and its reports the scene has yet to read, oldest first
  private playing: PlayedClip | undefined = undefined
  private readonly reports: (PlayedClip | undefined)[]
  time = 0
  heard: Heard[] = []

  constructor(lag = 0) {
    this.reports = Array.from({ length: lag }, () => undefined)
  }

  tick(m: ModelState, height = 0, dt = DT) {
    this.time += dt
    const tick = this.parameters.update(m, dt, this.played, dt)
    const pose = this.animator.update(tick.params, dt)
    // the clip a fall state plays, its loop or the slide
    const fall = pose.scene === 'fall' ? this.parameters.fallClip(pose.state, pose.entered, tick.params, this.played, dt) : undefined
    const src = pose.scene === 'locomotion' ? tick.locomotion.src : fall?.src ?? pose.clip
    // the start the scene publishes for the clip, as index.ts does
    const start = src !== undefined && pose.entered && pose.seek !== undefined ? pose.seek * CHARACTER_ANIMATOR.clips[src].length
      : pose.scene === 'locomotion' ? tick.locomotion.playbackTime : fall?.playbackTime
    // the sounds' clock is the scene's: the time before this tick, whatever the report's lag
    const sounds = this.sounds.update({
      time: this.time - dt, pose, locomotion: tick.locomotion, fall, start, played: this.played, gait: tick.gait,
      moveBlend: this.parameters.moveBlend, jumpingOrFalling: tick.jumpingOrFalling, newJump: tick.newJump, height,
      glideProp: m.glideProp,
    })
    this.heard.push({
      time: this.time, clock: this.time - dt, sounds: sounds.map(name), played: this.played, state: pose.state, clip: src,
      start,
    })
    const speed = pose.scene === 'locomotion' ? tick.locomotion.speed : (fall?.speed ?? 1) * pose.speed
    this.playing = src === undefined ? undefined : this.play(src, speed, start, dt)
    this.reports.push(this.playing)
    this.played = this.reports.shift()
  }

  // The engine's frame of `dt` s on the published clip: from the start published for it, else on from where the
  // engine plays it, else from its first frame.
  private play(src: string, speed: number, start: number | undefined, dt: number): PlayedClip {
    const clip = CHARACTER_ANIMATOR.clips[src]
    const from = start ?? (this.playing?.src === src ? this.playing.playbackTime : 0)
    const t = from + dt * speed
    return { src, speed, playbackTime: clip.loop ? t % clip.length : Math.min(t, clip.length), duration: clip.length }
  }

  // The steps heard: the ticks with a footstep, with the playback time of the report they read.
  steps(): Heard[] {
    return this.heard.filter((h) => h.sounds.some((s) => STEP.test(s)))
  }
}

// `seconds` at a gait and ground speed, after a second to settle, in ticks of `dt()` s; the steps of that stretch.
function hold(gait: ModelState['gait'], horizontalSpeed: number, seconds = 3, o: Partial<ModelState> = {}, dt = () => DT): Heard[] {
  const scene = new Scene()
  const run = (s: number, m: () => ModelState) => {
    for (let t = 0; t < s - 1e-9;) {
      const d = dt()
      scene.tick(m(), 0, d)
      t += d
    }
  }
  run(1, () => model({ gait, horizontalSpeed }))
  scene.heard = []
  run(seconds, () => model({ gait, horizontalSpeed, ...o }))
  return scene.steps()
}

test('each gait steps as a foot lands, on marks inside its clip, two to a cycle', () => {
  for (const [gait, speed, clip] of GAITS) {
    const length = CHARACTER_ANIMATOR.clips[clip].length
    const marks = FOOT_DOWN[clip]
    for (const mark of marks) assert.ok(mark < length, `${name(clip)}: mark ${mark} is past the clip's ${length} s`)
    const steps = hold(gait, speed)
    assert.ok(steps.every((s) => s.played?.src === clip), `${gait} plays ${name(clip)}`)
    // a step is heard on the first report at or past its mark
    const hit = steps.map((s) => marks.findIndex((m) => firstPastMark(s.played!.playbackTime, m)))
    assert.ok(hit.every((i) => i >= 0), `${gait}: steps at ${steps.map((s) => s.played!.playbackTime.toFixed(3))} s of the clip, marks ${marks}`)
    assert.ok(hit.every((i, k) => k === 0 || i !== hit[k - 1]), `${gait}: the feet alternate`)
    assert.ok(Math.abs(steps.length - 2 * 3 / length) <= 1, `${gait}: ${steps.length} steps in 3 s of a ${length} s cycle`)
  }
})

test('a jog steps with the light footsteps, a walk with the walk\'s, a run with the run\'s', () => {
  const sounds = (gait: ModelState['gait'], speed: number) => hold(gait, speed).flatMap((h) => h.sounds)
  const jog = sounds('jog', 8), walk = sounds('walk', 1.5), run = sounds('run', 10)
  assert.ok(jog.length > 0 && jog.every((s) => LIGHT.test(s)), `jog: ${jog}`)
  assert.ok(walk.length > 0 && walk.every((s) => WALK.test(s)), `walk: ${walk}`)
  assert.ok(run.length > 0 && run.every((s) => RUN.test(s)), `run: ${run}`)
})

// The scene's time at which the foot of a heard step landed: its report's clock, less the playback since the latest
// mark at or before the report's playback time or, when none is, since the clip's last mark one loop back.
function markTime(h: Heard): number {
  const { src, playbackTime, duration, speed } = h.played!
  const marks = FOOT_DOWN[src]
  const before = marks.filter((m) => m <= playbackTime + 1e-9)
  const since = before.length > 0 ? playbackTime - before[before.length - 1] : playbackTime + duration - marks[marks.length - 1]
  return h.clock - since / speed
}

test('a move the engine makes steps with the sounds of the gait its speed plays, with no key held', () => {
  // a timed movePlayerTo: the keys stand, the engine's speed picks the gait
  for (const [speed, clip, sound] of [[9, LOCOMOTION.jog, LIGHT], [12, LOCOMOTION.run, RUN]] as const) {
    const scene = new Scene()
    for (let i = 0; i < 60; i++) scene.tick(model({ engineMoveSpeed: speed }))
    scene.heard = []
    for (let i = 0; i < 3 * 60; i++) scene.tick(model({ engineMoveSpeed: speed }))
    const steps = scene.steps()
    assert.ok(steps.length >= 3, `${speed} m/s: ${steps.length} steps`)
    assert.ok(steps.every((s) => s.played?.src === clip), `${speed} m/s plays ${name(clip)}`)
    const sounds = steps.flatMap((h) => h.sounds)
    assert.ok(sounds.every((s) => sound.test(s)), `${speed} m/s: ${sounds}`)
  }
})

test('at 60 Hz steps are never closer than the gait\'s minimum interval, even on a clip a scene speeds up', () => {
  // a scene's gait five times faster than the default: the clip's marks come every 0.1 s (walk) or so
  for (const [gait, speed, interval] of [['walk', 7.5, 0.37], ['jog', 40, 0.31], ['run', 50, 0.25]] as const) {
    const steps = hold(gait, speed)
    assert.ok(steps.length >= 3, `${gait}: ${steps.length} steps`)
    // a tick hears a step up to a tick after its mark, so the interval holds between the marks' times
    const marks = steps.map(markTime)
    const gaps = marks.slice(1).map((m, i) => m - marks[i])
    assert.ok(Math.min(...gaps) >= interval - 1e-9, `${gait}: marks ${gaps.map((g) => g.toFixed(3))} s apart`)
  }
})

test('a mark crossed by a loop wrap counts from its own time, before or after the clip\'s end', () => {
  const marks = [0.1, 0.9]
  // forward past a mark, then past none
  assert.equal(sinceMarkCrossed(0.05, 0.12, 1, marks), 0.12 - 0.1)
  assert.equal(sinceMarkCrossed(0.12, 0.2, 1, marks), undefined)
  // wrapped from 0.95 to 0.15: the mark at 0.1 after the start
  assert.ok(Math.abs(sinceMarkCrossed(0.95, 0.15, 1, marks)! - 0.05) < 1e-9)
  // wrapped from 0.85 to 0.05: the mark at 0.9 before the clip's end, 0.15 s of playback ago
  assert.ok(Math.abs(sinceMarkCrossed(0.85, 0.05, 1, marks)! - 0.15) < 1e-9)
  // wrapped from 0.85 to 0.15: both marks, the one after the start the latest
  assert.ok(Math.abs(sinceMarkCrossed(0.85, 0.15, 1, marks)! - 0.05) < 1e-9)
  // a step back of less than half the clip is backward play, not a wrap
  assert.equal(sinceMarkCrossed(0.4, 0.05, 1, marks), undefined)
})

test('at a low frame rate every foot that lands still steps, at the gait\'s default speed', () => {
  // a tick is late on the mark by up to its length, so two heard steps can be a tick closer than their marks: the
  // minimum interval counts from the marks, not from the ticks that hear them
  for (const [gait, speed, clip] of GAITS) {
    const length = CHARACTER_ANIMATOR.clips[clip].length
    // steady rates, and uneven ticks of 8 and 45 ms in turn
    for (const hz of [40, 30, 25, 20, 'uneven'] as const) {
      let i = 0
      const steps = hold(gait, speed, 10, {}, hz === 'uneven' ? () => (i++ % 2 === 0 ? 0.008 : 0.045) : () => 1 / hz)
      const at = hz === 'uneven' ? 'on uneven ticks' : `at ${hz} Hz`
      assert.ok(steps.length > 0 && steps.every((s) => s.played?.src === clip), `${gait} ${at} plays ${name(clip)}`)
      assert.ok(Math.abs(steps.length - 2 * 10 / length) <= 1, `${gait} ${at}: ${steps.length} steps in 10 s of a ${length} s cycle`)
    }
  }
})

test('no step sounds off the ground', () => {
  // moving off the ground but not yet falling: the Movement state still plays the walk
  const air = new Scene()
  for (let i = 0; i < 60; i++) air.tick(model({ gait: 'walk', horizontalSpeed: 1.5 }))
  air.heard = []
  for (let i = 0; i < 60; i++) air.tick(model({ gait: 'walk', horizontalSpeed: 1.5, grounded: false, verticalSpeed: -1 }))
  assert.ok(air.heard.every((h) => h.state === 'Movement' && h.played?.src === LOCOMOTION.walk), 'the walk plays')
  assert.deepEqual(air.steps(), [])
})

test('no step sounds at a movement blend of 0.1 or less', () => {
  // a creep: the walk plays (an avatar that moves plays at least the walk) at a movement blend of 0.067
  const scene = new Scene()
  for (let i = 0; i < 4 * 60; i++) scene.tick(model({ gait: 'walk', horizontalSpeed: 0.1 }))
  assert.ok(scene.parameters.moveBlend > 0 && scene.parameters.moveBlend <= 0.1, `blend ${scene.parameters.moveBlend}`)
  assert.ok(scene.heard.some((h) => h.played?.src === LOCOMOTION.walk), 'the walk plays')
  assert.deepEqual(scene.steps(), [])
})

test('an air jump sounds the double jump once, as it starts; the ground jump sounds the jump', () => {
  const player = new Player()
  const scene = new Scene()
  const tick = (onGround: boolean) => {
    player.tick(onGround)
    scene.tick(player.model(onGround), player.s.y)
  }
  for (let i = 0; i < 30; i++) tick(true)
  player.press()
  tick(true)
  for (let i = 0; i < 5; i++) tick(false)
  player.release()
  for (let i = 0; i < 18; i++) tick(false)
  player.press()
  tick(false)
  player.release()
  for (let i = 0; i < 60; i++) tick(false)

  const heard = scene.heard.filter((h) => h.sounds.length > 0)
  const doubleJumps = heard.filter((h) => h.sounds.includes(DOUBLE_JUMP))
  assert.equal(doubleJumps.length, 1, `heard ${JSON.stringify(heard.map((h) => h.sounds))}`)
  const started = scene.heard.findIndex((h) => h.state === 'Double Jump')
  assert.equal(scene.heard.indexOf(doubleJumps[0]), started, 'on the tick the Double Jump state starts')
  const jumps = heard.filter((h) => h.sounds.some((s) => /^avatar_footstep_jump0[1-3]\.wav$/.test(s)))
  assert.equal(jumps.length, 1, 'the ground jump alone sounds the jump')
  assert.ok(jumps[0].time < doubleJumps[0].time)
})

test('landing into a walk, a jog or a run steps on the first mark its clip crosses after the start it is published at', () => {
  // the Grounded state's landing clip, then the Movement state's clip from part way into it: the walk's first mark lies
  // before that start, the jog's and the run's after it. With the engine's report a tick late, the tick after the start
  // still reads the landing clip.
  for (const lag of [0, 1]) for (const [gait, speed, clip] of GAITS) {
    const at = lag === 0 ? gait : `${gait}, the report a tick late`
    const player = new Player()
    const scene = new Scene(lag)
    const tick = (onGround: boolean) => {
      player.tick(onGround)
      scene.tick(player.model(onGround, { gait, horizontalSpeed: speed }), player.s.y)
    }
    for (let i = 0; i < 60; i++) tick(true)
    player.press()
    tick(true)
    for (let i = 0; i < 5; i++) tick(false)
    player.release()
    for (let i = 0; i < 300 && (player.s.y > 0 || player.s.vy > 0); i++) tick(false)
    scene.heard = []
    for (let i = 0; i < 60; i++) tick(true)

    const entered = scene.heard.find((h) => h.state === 'Movement' && h.start !== undefined)
    assert.ok(entered !== undefined, `${at}: the Movement state starts its clip part way`)
    const start = entered.start!
    const after = scene.heard.slice(scene.heard.indexOf(entered) + 1)
    const first = after.find((h) => h.sounds.some((s) => STEP.test(s)))
    assert.ok(first !== undefined && first.played?.src === clip, `${at}: steps on ${name(clip)}`)
    const mark = FOOT_DOWN[clip].find((m) => m > start)!
    // a step is heard on the first report at or past the mark, not before it
    assert.ok(firstPastMark(first.played!.playbackTime, mark),
      `${at}: from ${start.toFixed(3)} s the first step is heard at ${first.played!.playbackTime.toFixed(3)} s of the clip, ` +
      `its first mark after the start ${mark.toFixed(3)} s`)
  }
})

test('a switch of gait clip steps only once the new clip crosses a mark, while the engine still reports the old one', () => {
  // walk to jog from each tick of a walk's cycle in turn, with the engine's report a tick late: the switch tick
  // publishes the jog's start, at the walk's normalized time, and the next tick, which publishes no start, still reads
  // the walk. Every step after the switch is heard on the jog's first report at or past one of its marks.
  const marks = FOOT_DOWN[LOCOMOTION.jog]
  for (let walked = 60; walked < 120; walked++) {
    const scene = new Scene(1)
    for (let i = 0; i < walked; i++) scene.tick(model({ gait: 'walk', horizontalSpeed: 2.5 }))
    scene.heard = []
    for (let i = 0; i < 60; i++) scene.tick(model({ gait: 'jog', horizontalSpeed: JOG_CLIP_SPEED }))
    const at = `after ${walked} ticks of the walk`
    const switched = scene.heard.findIndex((h) => h.start !== undefined)
    assert.ok(switched >= 0, `${at}: the jog starts part way`)
    const start = scene.heard[switched].start!
    assert.equal(scene.heard[switched + 1].played?.src, LOCOMOTION.walk, `${at}: the next tick reads the walk`)
    const steps = scene.heard.slice(switched + 1).filter((h) => h.sounds.some((s) => STEP.test(s)))
    assert.ok(steps.length > 0 && steps.every((h) => h.played?.src === LOCOMOTION.jog), `${at}: steps on the jog`)
    for (const { played } of steps) {
      const { playbackTime, speed } = played!
      assert.ok(marks.some((m) => firstPastMark(playbackTime, m, speed * DT)),
        `${at}: from ${start.toFixed(3)} s a step is heard at ${playbackTime.toFixed(3)} s of the jog, ` +
        `marks ${marks.map((m) => m.toFixed(3))} s`)
    }
  }
})

test('a gait clip resumed after a pose without marks counts from its start, not from where it was left', () => {
  // the walk is tracked from clearly past its second mark (the first report is past it, so no step is heard), left for
  // an idle, then resumed with no start; the engine's first report of it comes late (a low frame rate), past both
  // marks: the steps are those crossed from the clip's start, not from the old time
  const walk = CHARACTER_ANIMATOR.clips[LOCOMOTION.walk].length
  const [first, second] = FOOT_DOWN[LOCOMOTION.walk]
  const left = second + 2 * DT
  const late = second + 3 * DT
  const sounds = new AvatarSounds()
  const gaitPose = { state: 'Movement', scene: 'locomotion', speed: 1, loop: true, blend: 0, entered: false }
  const idlePose = { state: 'Idle', scene: 'clip', speed: 1, loop: true, blend: 0, entered: false }
  let time = 0
  const tick = (pose: typeof gaitPose, played: PlayedClip | undefined) => {
    time += DT
    return sounds.update({
      time, pose, locomotion: { src: LOCOMOTION.walk, speed: 1, playbackTime: undefined, transitionSeconds: 0 },
      fall: undefined, start: undefined, played, gait: 'walk', moveBlend: 1.5, jumpingOrFalling: false, newJump: false, height: 0,
      glideProp: GlideProp.CLOSED,
    }).map(name)
  }
  const report = (playbackTime: number): PlayedClip => ({ src: LOCOMOTION.walk, speed: 1, playbackTime, duration: walk })
  const idle = (playbackTime: number): PlayedClip =>
    ({ src: LOCOMOTION.idle, speed: 1, playbackTime, duration: CHARACTER_ANIMATOR.clips[LOCOMOTION.idle].length })
  // the walk tracked past its second mark, then an idle, then the walk again while the engine still reports the idle
  tick(gaitPose, report(second + DT))
  tick(gaitPose, report(left))
  tick(idlePose, idle(DT))
  assert.deepEqual(tick(gaitPose, idle(2 * DT)), [])
  // the first report of the resumed walk is already past both marks: one step, for the mark it crossed last
  const heard = tick(gaitPose, report(late))
  assert.equal(heard.length, 1, `heard ${JSON.stringify(heard)} at ${late.toFixed(3)} s of the walk, from its start past ${first.toFixed(3)} and ${second.toFixed(3)} s`)
  assert.match(heard[0], STEP)
  // and no more until the clip crosses its next mark
  assert.deepEqual(tick(gaitPose, report(late + DT)), [])
})

test('a landing sounds after a drop of more than half a metre, not after a smaller one', () => {
  const landings = (drop: number) => {
    const scene = new Scene()
    for (let i = 0; i < 30; i++) scene.tick(model())
    for (let i = 0; i < 10; i++) scene.tick(model({ grounded: false, verticalSpeed: -1 }), drop * (1 - i / 10))
    scene.tick(model(), 0)
    return scene.heard.flatMap((h) => h.sounds).filter((s) => /^avatar_footstep_land0[12]\.wav$/.test(s))
  }
  assert.deepEqual(landings(0.45), [])
  assert.equal(landings(0.55).length, 1)
})

test('every sound the scene lists is a file of the scene', () => {
  const listed = new Set<string>()
  for (const gait of ['walk', 'jog', 'run'] as const) {
    for (const h of hold(gait, { walk: 1.5, jog: 8, run: 10 }[gait], 3)) for (const s of h.sounds) listed.add(s)
  }
  assert.ok(listed.size > 0)
  const scene = new Scene()
  for (let i = 0; i < 30; i++) scene.tick(model({ grounded: false, verticalSpeed: DOWN_SPEED }))
  for (let i = 0; i < 60; i++) scene.tick(sliding(DOWN_SPEED))
  for (const h of scene.heard) for (const s of h.sounds) listed.add(s)
  assert.ok([...listed].some((s) => SLIDE_SOUND.test(s)), 'the slide sounds')
  for (const s of listed) assert.ok(existsSync(`assets/sounds/avatar/${s}`), `assets/sounds/avatar/${s}`)
  assert.ok(existsSync(`assets/sounds/avatar/${DOUBLE_JUMP}`))
})

// The slide's mark a heard tick's report is the first at or past: its index in SLIDE_MARKS, or -1 when it is none's.
function slideMark(h: Heard): number {
  const { playbackTime, speed } = h.played!
  return SLIDE_MARKS.findIndex((m) => playbackTime >= m - 1e-6 && playbackTime < m + DT * speed - 1e-6)
}

test('the slide sounds on its four marks, at 0, 1/6, 1/3 and 1/2 s of its 0.667 s loop, four to every loop', () => {
  assert.ok(Math.abs(SLIDE_LENGTH - frames(40)) < 1e-9, `the slide is ${SLIDE_LENGTH} s`)
  assert.deepEqual(SLIDE_MARKS.map((m) => Math.round(m * 60)), [0, 10, 20, 30])
  // Down plays the slide over its fall loops, Long Fall's tree holds it
  for (const [state, verticalSpeed, airTicks] of [['Down', DOWN_SPEED, 30], ['Long Fall', LONG_FALL_SPEED, 60]] as const) {
    const scene = new Scene()
    for (let i = 0; i < 30; i++) scene.tick(model())
    for (let i = 0; i < airTicks; i++) scene.tick(model({ grounded: false, verticalSpeed }))
    scene.heard = []
    for (let i = 0; i < 3 * 60; i++) scene.tick(sliding(verticalSpeed))
    assert.equal(scene.animator.state, state)
    const heard = scene.heard.filter((h) => scrapes(h).length > 0)
    assert.ok(heard.every((h) => h.played?.src === SLIDE && scrapes(h).length === 1), `${state}: one sound a tick, as the slide plays`)
    // each heard on the first report at or past its mark, the marks in turn
    const hits = heard.map(slideMark)
    assert.ok(hits.every((i) => i >= 0),
      `${state}: heard at ${heard.map((h) => h.played!.playbackTime.toFixed(3))} s of the slide, marks ${SLIDE_MARKS}`)
    assert.ok(hits.every((i, k) => k === 0 || i === (hits[k - 1] + 1) % MARKS), `${state}: marks ${hits}`)
    // from the first loop that starts in the stretch, each loop sounds all four, one loop's length apart
    const first = hits.indexOf(0)
    const loops: Heard[][] = []
    for (let k = first; k + MARKS <= heard.length; k += MARKS) loops.push(heard.slice(k, k + MARKS))
    assert.ok(loops.length >= 3, `${state}: ${loops.length} whole loops in 3 s`)
    const loopTime = SLIDE_LENGTH / heard[0].played!.speed
    for (let l = 1; l < loops.length; l++) {
      const gap = loops[l][0].clock - loops[l - 1][0].clock
      assert.ok(Math.abs(gap - loopTime) < DT + 1e-6, `${state}: loop ${l} starts ${gap.toFixed(3)} s after the last`)
    }
  }
})

test('no slide sound in a fall loop or any clip other than the slide', () => {
  const scene = new Scene()
  for (let i = 0; i < 60; i++) scene.tick(model({ gait: 'jog', horizontalSpeed: 8 }))
  // Down's fall loop, the slide, Long Fall's loop, the slide in Long Fall, and Long Fall's loop again
  for (let i = 0; i < 60; i++) scene.tick(model({ grounded: false, verticalSpeed: DOWN_SPEED }))
  for (let i = 0; i < 60; i++) scene.tick(sliding(DOWN_SPEED))
  for (let i = 0; i < 60; i++) scene.tick(model({ grounded: false, verticalSpeed: LONG_FALL_SPEED }))
  for (let i = 0; i < 60; i++) scene.tick(sliding(LONG_FALL_SPEED))
  for (let i = 0; i < 60; i++) scene.tick(model({ grounded: false, verticalSpeed: LONG_FALL_SPEED }))
  // stuck on the face, the avatar stands
  for (let i = 0; i < 60; i++) scene.tick(model({ grounded: false, verticalSpeed: 0, slope: on(85, true) }))
  for (let i = 0; i < 60; i++) scene.tick(model({ gait: 'walk', horizontalSpeed: 1.5 }))
  const clips = [...new Set(scene.heard.map((h) => h.clip ?? ''))]
  for (const clip of [SLIDE, LOCOMOTION.jog, LOCOMOTION.walk]) assert.ok(clips.includes(clip), `${name(clip)} plays`)
  assert.ok(clips.filter((c) => /Fall_Loop/.test(c)).length >= 2, `the fall loops play: ${clips.map(name)}`)
  const heard = scene.heard.filter((h) => scrapes(h).length > 0)
  assert.ok(heard.length > 0, 'the slide sounds')
  const elsewhere = heard.filter((h) => h.clip !== SLIDE || h.played?.src !== SLIDE)
  assert.deepEqual(elsewhere.map((h) => `${h.state} ${name(h.clip ?? '')}`), [])
})

test('the slide counts its marks afresh each time it takes over, with the engine\'s report up to two ticks late: silent as it starts, then its first mark after the start', () => {
  // Down: the fall loop, the slide, back to the loop, and the slide again. The second slide starts later in the clip than
  // the first left it, so a count carried over from the first would sound the mark between the two. With the report
  // late, the ticks after a takeover still read the fall loop and publish no start: the slide keeps the start it was
  // published at, so a mark before that start stays silent.
  for (const lag of [0, 1, 2]) {
    const at = lag === 0 ? 'the report on time' : `the report ${lag === 1 ? 'a tick' : `${lag} ticks`} late`
    const scene = new Scene(lag)
    for (let i = 0; i < 30; i++) scene.tick(model())
    for (let i = 0; i < 30; i++) scene.tick(model({ grounded: false, verticalSpeed: DOWN_SPEED }))
    for (let i = 0; i < 44; i++) scene.tick(sliding(DOWN_SPEED))
    for (let i = 0; i < 12; i++) scene.tick(model({ grounded: false, verticalSpeed: DOWN_SPEED }))
    for (let i = 0; i < 40; i++) scene.tick(sliding(DOWN_SPEED))
    for (let i = 0; i < 20; i++) scene.tick(model({ grounded: false, verticalSpeed: DOWN_SPEED }))
    assert.equal(scene.animator.state, 'Down')
    const entries = scene.heard.filter((h, k) => h.clip === SLIDE && k > 0 && scene.heard[k - 1].clip !== SLIDE)
    assert.equal(entries.length, 2, `${at}: the slide takes over twice`)
    for (const entry of entries) {
      assert.deepEqual(scrapes(entry), [], `${at}: nothing sounds on the tick the slide starts`)
      const start = entry.start
      assert.ok(start !== undefined && start > 0, `${at}: the slide starts part way, at ${start}`)
      const after = scene.heard.slice(scene.heard.indexOf(entry) + 1)
      assert.ok(after.slice(0, lag).every((h) => h.start === undefined && h.played?.src !== SLIDE),
        `${at}: the ticks after the takeover publish no start and read the fall loop`)
      const first = after.find((h) => scrapes(h).length > 0)
      assert.ok(first !== undefined && first.played?.src === SLIDE, `${at}: the slide sounds`)
      // the first mark after the start, or the loop's first one past its end
      const mark = SLIDE_MARKS.find((m) => m > start) ?? SLIDE_MARKS[0]
      const t = first.played!.playbackTime
      assert.ok(t >= mark - 1e-6 && t < mark + DT * first.played!.speed + 1e-6,
        `${at}: from ${start.toFixed(3)} s the first sound is heard at ${t.toFixed(3)} s of the slide, the first mark ` +
        `after the start ${mark.toFixed(3)} s`)
    }
    // the fall loop the slide gives way to is silent
    const back = scene.heard.filter((h, k) => h.clip !== SLIDE && k > 0 && scene.heard[k - 1].clip === SLIDE)
    assert.equal(back.length, 2, `${at}: the slide gives way twice`)
    for (const h of back) assert.deepEqual(scrapes(h), [])
  }
})

test('a slide that starts on a mark is silent until its next one, and a report exactly on a mark sounds it once', () => {
  const fallLoop = Object.keys(CHARACTER_ANIMATOR.clips).find((c) => /Fall_Loop/.test(c))!
  const report = (src: string, playbackTime: number): PlayedClip => (
    { src, speed: 1, playbackTime, duration: CHARACTER_ANIMATOR.clips[src].length })
  // The sounds of the slide in Down over the engine's reports `times` (s of the slide), the first tick starting it at
  // `start` over a report of the fall loop.
  const slide = (start: number | undefined, times: number[]): number[][] => {
    const sounds = new AvatarSounds(() => 0)
    const pose = { state: 'Down', scene: 'fall', speed: 1, loop: true, blend: 0, entered: false }
    const tick = (played: PlayedClip, s: number | undefined, k: number) => sounds.update({
      time: k * DT, pose, locomotion: { src: LOCOMOTION.idle, speed: 1, transitionSeconds: 0 },
      fall: { src: SLIDE, speed: 1, playbackTime: s, transitionSeconds: 0 }, start: s, played, gait: 'idle', moveBlend: 0,
      jumpingOrFalling: true, newJump: false, height: 0, glideProp: GlideProp.CLOSED,
    }).length
    const heard = [tick(report(fallLoop, 0.3), start, 0)]
    times.forEach((t, k) => heard.push(tick(report(SLIDE, t), undefined, k + 1)))
    return heard.map((n, k) => (n > 0 ? [k] : [])).filter((k) => k.length > 0)
  }
  const [frame0, frame10, frame20, frame30] = SLIDE_MARKS
  // from the clip's start, at 0 or with no start published: the mark at frame 0 is behind it
  for (const start of [frame0, undefined]) assert.deepEqual(slide(start, [DT, 2 * DT, 3 * DT]), [], `from ${start}`)
  // from frame 10's mark, silent until frame 20's
  assert.deepEqual(slide(frame10, [frame10 + DT, frame10 + 2 * DT, frame20, frame20 + DT]), [[3]])
  // reports that land exactly on frame 10's mark and then leave it: heard on the first, not again on the next
  assert.deepEqual(slide(frame10 - 2 * DT, [frame10 - DT, frame10, frame10 + DT, frame10 + 2 * DT]), [[2]])
  // a report that loops back to exactly 0 lands on frame 0's mark: heard on it, not again on the next
  assert.equal(sinceMarkCrossed(0.6, 0, SLIDE_LENGTH, SLIDE_MARKS), 0)
  assert.deepEqual(slide(frame30, [0.6, 0, DT, 2 * DT]), [[2]])
})

test('a slide resumed after a fall loop counts its marks from its own start, not from where the first slide was left', () => {
  // the slide is tracked at `left`, gives way to the fall loop for two ticks (the first still reading the slide's
  // report), then takes over again from its first frame with no start, over a report of the loop; the engine's first
  // report of it is at `resumed`. Past frame 30 a count carried over from `left` would read a loop wrap and sound frame
  // 0's mark; past frame 20 it would read backward play and miss frame 10's.
  const fallLoop = Object.keys(CHARACTER_ANIMATOR.clips).find((c) => /Fall_Loop/.test(c))!
  const report = (src: string, playbackTime: number): PlayedClip => (
    { src, speed: 1, playbackTime, duration: CHARACTER_ANIMATOR.clips[src].length })
  const [, frame10, frame20, frame30] = SLIDE_MARKS
  for (const [left, resumed, sounds] of [[frame30 + DT, 2 * DT, 0], [frame20 + 2 * DT, frame10 + DT, 1]]) {
    const at = `left at ${left.toFixed(3)} s, resumed at ${resumed.toFixed(3)} s`
    const avatar = new AvatarSounds(() => 0)
    const pose = { state: 'Down', scene: 'fall', speed: 1, loop: true, blend: 0, entered: false }
    let time = 0
    const tick = (src: string, played: PlayedClip) => {
      time += DT
      return avatar.update({
        time, pose, locomotion: { src: LOCOMOTION.idle, speed: 1, transitionSeconds: 0 },
        fall: { src, speed: 1, playbackTime: undefined, transitionSeconds: 0 }, start: undefined, played, gait: 'idle',
        moveBlend: 0, jumpingOrFalling: true, newJump: false, height: 0, glideProp: GlideProp.CLOSED,
      }).length
    }
    tick(SLIDE, report(SLIDE, left))
    tick(fallLoop, report(SLIDE, left + DT))
    tick(fallLoop, report(fallLoop, DT))
    assert.equal(tick(SLIDE, report(fallLoop, 2 * DT)), 0, `${at}: nothing sounds as the slide takes over again`)
    assert.equal(tick(SLIDE, report(SLIDE, resumed)), sounds, `${at}: the marks the slide crossed from its first frame`)
    assert.equal(tick(SLIDE, report(SLIDE, resumed + DT)), 0, `${at}: no more until its next mark`)
  }
})

test('a fall that starts with the slide leading plays the slide from the start: silent as it starts, four to a loop', () => {
  // stuck on the face, the avatar stands while the slide blend rises; it then slips and Down starts on the slide, with the
  // blend between SLIDE_LEADS and the slide's takeover or past both
  for (const stuckTicks of [4, 60]) {
    const scene = new Scene()
    for (let i = 0; i < 30; i++) scene.tick(model())
    for (let i = 0; i < stuckTicks; i++) scene.tick(model({ grounded: false, verticalSpeed: 0, slope: on(85, true) }))
    scene.heard = []
    scene.tick(sliding(DOWN_SPEED))
    const blend = scene.parameters.slideBlend
    assert.ok(blend >= SLIDE_LEADS && (stuckTicks > 4 || blend < SLIDE_IN), `the slide blend is ${blend}`)
    for (let i = 1; i < 2 * 60; i++) scene.tick(sliding(DOWN_SPEED))
    const [entry] = scene.heard
    assert.equal(entry.state, 'Down')
    assert.ok(scene.heard.every((h) => h.state === 'Down' && h.clip === SLIDE), `at ${blend}: the slide plays from the start`)
    assert.ok(entry.played?.src !== SLIDE && entry.start !== undefined, 'the state starts the slide')
    assert.deepEqual(scrapes(entry), [], 'nothing sounds on the tick the slide starts')
    const heard = scene.heard.filter((h) => scrapes(h).length > 0)
    const hits = heard.map(slideMark)
    // the first mark after the start, then each in turn: the loops that start in the 2 s sound all four
    const first = SLIDE_MARKS.findIndex((m) => m > entry.start!)
    assert.deepEqual(hits, Array.from({ length: hits.length }, (_, k) => (first + k) % MARKS), `at ${blend}: marks ${hits}`)
    assert.ok(hits.length >= MARKS - first + 2 * MARKS, `at ${blend}: ${hits.length} sounds in 2 s`)
  }
})

test('a fall state that restarts the playing slide counts its marks from the restart: silent until the next one', () => {
  // Long Fall slides; the fall slows below Long Fall's speed and Down starts the slide again from its start, over the
  // engine's report of the slide Long Fall played. Long Fall slides for a part of a loop that varies with `slideTicks`.
  for (const slideTicks of [20, 25, 30]) {
    const scene = new Scene()
    for (let i = 0; i < 30; i++) scene.tick(model())
    for (let i = 0; i < 60; i++) scene.tick(model({ grounded: false, verticalSpeed: LONG_FALL_SPEED }))
    for (let i = 0; i < slideTicks; i++) scene.tick(sliding(LONG_FALL_SPEED))
    assert.equal(scene.animator.state, 'Long Fall')
    scene.heard = []
    for (let i = 0; i < 40; i++) scene.tick(sliding(DOWN_SPEED))
    const [entry, next] = scene.heard
    assert.equal(entry.state, 'Down')
    assert.ok(scene.heard.every((h) => h.state === 'Down' && h.clip === SLIDE), `after ${slideTicks}: Down slides`)
    const start = entry.start
    assert.ok(entry.played?.src === SLIDE && start !== undefined && start < entry.played.playbackTime,
      `after ${slideTicks}: Down restarts the slide at ${start}, over its report at ${entry.played?.playbackTime}`)
    assert.ok(next.played!.playbackTime < entry.played.playbackTime, 'the next report is of the restarted slide')
    assert.deepEqual([entry, next].map(scrapes), [[], []], `after ${slideTicks}: silent as Down restarts the slide`)
    // the first mark after the restart, then each in turn. The slide restarts at 0, so a report the summed ticks leave a
    // hair short of a mark hears it a tick later: each sound is heard within two ticks past the latest mark it reached.
    const heard = scene.heard.filter((h) => scrapes(h).length > 0)
    const hits = heard.map((h) => SLIDE_MARKS.filter((m) => m <= h.played!.playbackTime + 1e-6).length - 1)
    const first = SLIDE_MARKS.findIndex((m) => m > start)
    assert.deepEqual(hits, Array.from({ length: hits.length }, (_, k) => (first + k) % MARKS),
      `after ${slideTicks}: marks ${hits} from the restart at ${start.toFixed(3)} s`)
    assert.ok(heard.every((h, k) => h.played!.playbackTime < SLIDE_MARKS[hits[k]] + 2 * DT),
      `after ${slideTicks}: heard at ${heard.map((h) => h.played!.playbackTime.toFixed(3))} s of the slide`)
    assert.ok(hits.length >= 3, `after ${slideTicks}: ${hits.length} sounds`)
  }
})

test('on the tick a fall state restarts the playing slide, a mark the old run crossed sounds once, then silence until the next', () => {
  // Long Fall slides for `slideTicks`, so that the engine's last frame of its slide crosses `mark`, the loop's frame 0
  // included; Down then restarts the slide from its start over the report of that frame.
  for (const [slideTicks, mark] of [[11, 2], [21, 3], [31, 0], [41, 1]]) {
    const scene = new Scene()
    for (let i = 0; i < 30; i++) scene.tick(model())
    for (let i = 0; i < 60; i++) scene.tick(model({ grounded: false, verticalSpeed: LONG_FALL_SPEED }))
    for (let i = 0; i < slideTicks; i++) scene.tick(sliding(LONG_FALL_SPEED))
    assert.equal(scene.animator.state, 'Long Fall')
    const last = scene.heard[scene.heard.length - 1]
    scene.heard = []
    for (let i = 0; i < 20; i++) scene.tick(sliding(DOWN_SPEED))
    const [entry] = scene.heard
    assert.ok(entry.state === 'Down' && entry.clip === SLIDE && entry.start === 0 && last.played?.src === SLIDE &&
      entry.played?.src === SLIDE, `after ${slideTicks}: Down restarts the slide Long Fall played`)
    const [prev, cur] = [last.played.playbackTime, entry.played.playbackTime]
    const crossed = SLIDE_MARKS.findIndex((m) => (cur > prev ? m > prev && m <= cur : m > prev || m <= cur))
    assert.equal(crossed, mark, `after ${slideTicks}: the old run's last frame, ${prev.toFixed(3)} to ${cur.toFixed(3)} s`)
    assert.equal(scrapes(entry).length, 1, `after ${slideTicks}: the crossed mark sounds on the restart tick`)
    // the restarted slide is silent until its frame 10, and heard there
    const restarted = scene.heard.slice(1)
    assert.ok(restarted.every((h) => h.state === 'Down' && h.played?.src === SLIDE), `after ${slideTicks}: Down slides`)
    const before = restarted.filter((h) => h.played!.playbackTime < SLIDE_MARKS[1] - 1e-6)
    assert.ok(before.length >= 9, `after ${slideTicks}: ${before.length} ticks before frame 10`)
    assert.deepEqual(before.flatMap(scrapes), [], `after ${slideTicks}: silent before frame 10 of the restart`)
    const first = restarted.find((h) => scrapes(h).length > 0)
    assert.ok(first !== undefined && slideMark(first) === 1 && scrapes(first).length === 1,
      `after ${slideTicks}: the next sound is frame 10's, at ${first?.played!.playbackTime.toFixed(3)} s of the slide`)
  }
})
