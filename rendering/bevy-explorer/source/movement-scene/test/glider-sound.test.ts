import assert from 'node:assert/strict'
import { test } from 'node:test'
import { AnimationParameters } from '../src/animation-parameters'
import { Animator, Pose } from '../src/animator'
import { CHARACTER_ANIMATOR } from '../src/character-animator'
import { engine } from '@dcl/sdk/ecs'
import { GLIDE_CLOSE_TIME, GLIDE_OPEN_TIME } from '../src/constants'
import { GLIDER_FADE_TIME, GLIDER_LOOPS, GliderLoop, GliderLoopName, GliderSound, GliderSoundFrame, gliderLoopSources, gliderLoopWrites, writeGliderLoops } from '../src/glider-sound'
import { AvatarSounds, GLIDER_CLOSE_SOUND, GLIDER_OPEN_SOUND } from '../src/sounds'
import { GlideProp } from '../src/vertical'
import { DT, Player } from './player'

// The player with its animation and its glider sound: each tick the model steps, the base layer updates from its
// state, the avatar's sounds update from the glider's state and the clip that starts, and the loops from the glider's
// state and the horizontal velocity, as the scene updates them.
class SoundingPlayer extends Player {
  readonly sound = new GliderSound()
  readonly avatarSounds = new AvatarSounds()
  readonly parameters = new AnimationParameters()
  readonly animator = new Animator(CHARACTER_ANIMATOR)
  pose: Pose | undefined
  frame: GliderSoundFrame | undefined
  // the glider's sounds among those the avatar's sounds list on the last tick
  oneShots: string[] = []
  vx = 0
  vz = 0

  override tick(onGround: boolean, frames = 1) {
    super.tick(onGround, frames)
    const tick = this.parameters.update(this.model(onGround), frames * DT)
    this.pose = this.animator.update(tick.params, frames * DT)
    this.oneShots = this.avatarSounds.update({
      time: this.s.t, pose: this.pose, locomotion: tick.locomotion, fall: undefined, start: undefined, played: undefined,
      gait: tick.gait, moveBlend: this.parameters.moveBlend, jumpingOrFalling: tick.jumpingOrFalling, newJump: tick.newJump,
      height: this.s.y, glideProp: this.s.prop,
    }).filter((sound) => sound === GLIDER_OPEN_SOUND || sound === GLIDER_CLOSE_SOUND)
    this.frame = this.sound.update(this.s.prop, this.vx, this.vz, frames * DT)
  }

  // ticks until the glider's state is `prop`, with the one-shots they played
  ticksUntil(prop: GlideProp, onGround: boolean, max = 120): string[] {
    const oneShots: string[] = []
    for (let i = 0; i < max && this.s.prop !== prop; i++) {
      this.tick(onGround)
      oneShots.push(...this.oneShots)
    }
    assert.equal(this.s.prop, prop)
    return oneShots
  }
}

// A jump, an air jump, then the key pressed and held in the air: the glider opens.
function pressedToGlide(): SoundingPlayer {
  const player = new SoundingPlayer()
  player.ticks(30, true)
  player.press()
  player.tick(true)
  player.ticks(5, false)
  player.release()
  player.ticks(18, false)
  player.press()
  player.tick(false)
  player.release()
  player.ticks(36, false)
  player.press()
  return player
}

test('the glider plays its opening sound once, on the tick it starts opening and its opening clip starts', () => {
  const player = pressedToGlide()
  const oneShots = player.ticksUntil(GlideProp.OPENING, false)
  assert.deepEqual(oneShots, [GLIDER_OPEN_SOUND])
  assert.equal(player.pose?.state, 'Gliding_Start')
  assert.equal(player.pose?.entered, true)
  assert.deepEqual(player.ticksUntil(GlideProp.GLIDING, false), [])
})

test('the glider plays its closing sound once, on the tick it starts closing and its closing clip starts', () => {
  const player = pressedToGlide()
  player.ticksUntil(GlideProp.GLIDING, false)
  player.ticks(30, false)
  player.release()
  assert.deepEqual(player.ticksUntil(GlideProp.CLOSING, false), [GLIDER_CLOSE_SOUND])
  assert.equal(player.pose?.state, 'Gliding_End')
  assert.equal(player.pose?.entered, true)
  assert.deepEqual(player.ticksUntil(GlideProp.CLOSED, false), [])
})

// The landing clip carries the glider's closing from its first frame, and the glider's state starts closing a tick
// later (glide-landing.test.ts): the sound goes with the clip.
test('a landing with the glider open plays the closing sound once, on the tick its landing clip starts', () => {
  const player = pressedToGlide()
  player.ticksUntil(GlideProp.GLIDING, false)
  player.ticks(30, false)
  player.tick(true)
  assert.equal(player.pose?.clip, 'assets/animations/Gliding_Idle_Jump_EndRig.glb')
  assert.equal(player.s.prop, GlideProp.GLIDING)
  assert.deepEqual(player.oneShots, [GLIDER_CLOSE_SOUND], 'the closing sound on the landing tick')
  assert.deepEqual(player.ticksUntil(GlideProp.CLOSED, true), [], 'no second closing sound as the glider closes')
})

// A landing while the glider opens closes it too: the sound goes with the clip the landing starts, the hard landing's
// included, and plays once. A landing that stuns holds the fall for a tick first (src/index.ts).
for (const stunned of [false, true]) {
  test(`a ${stunned ? 'stunned' : 'plain'} landing while the glider opens plays the closing sound once, on the tick its landing clip starts`, () => {
    const player = pressedToGlide()
    player.ticksUntil(GlideProp.OPENING, false)
    // past the press's jump buffer, so the landing takes no jump
    player.ticks(12, false)
    // a drop from 10 m above stuns the landing
    if (stunned) {
      player.s.topY = player.s.y + 10
      player.tick(true)
      assert.equal(player.pose?.state, 'Gliding_Start', 'the fall holds while the stun waits')
      assert.deepEqual(player.oneShots, [])
    }
    player.tick(true)
    assert.equal(player.pose?.state, stunned ? 'Hard Landing' : 'Grounded')
    assert.equal(player.pose?.entered, true)
    assert.deepEqual(player.oneShots, [GLIDER_CLOSE_SOUND], 'the closing sound on the landing tick')
    assert.deepEqual(player.ticksUntil(GlideProp.CLOSED, true), [], 'no second closing sound as the glider closes')
  })
}

test('a hard landing from a long fall with the glider never opened plays no closing sound', () => {
  const player = new SoundingPlayer()
  player.ticks(30, true)
  player.ticks(120, false)
  player.tick(true)
  assert.equal(player.pose?.state, 'Long Fall', 'the fall holds while the stun waits')
  player.tick(true)
  assert.equal(player.pose?.state, 'Hard Landing')
  assert.equal(player.pose?.entered, true)
  assert.deepEqual(player.oneShots, [])
})

test('the loops play from the glider opening until it has closed, and not while it is closed', () => {
  const player = pressedToGlide()
  // the frame of the last tick before the press
  assert.equal(player.frame!.idle.playing, false)
  assert.equal(player.frame!.moving.playing, false)
  player.ticksUntil(GlideProp.OPENING, false)
  assert.equal(player.frame!.idle.playing, true)
  assert.equal(player.frame!.moving.playing, true)
  player.ticksUntil(GlideProp.GLIDING, false)
  player.ticks(30, false)
  player.release()
  player.ticksUntil(GlideProp.CLOSING, false)
  assert.equal(player.frame!.idle.playing, true)
  player.ticksUntil(GlideProp.CLOSED, false)
  assert.deepEqual(player.frame!.idle, { playing: false, volume: 0 })
  assert.deepEqual(player.frame!.moving, { playing: false, volume: 0 })
})

test('the loops are silent while the glider opens and fade in over a quarter second of gliding', () => {
  const sound = new GliderSound()
  let frame = sound.update(GlideProp.OPENING, 0, 0, GLIDE_OPEN_TIME)
  assert.equal(frame.idle.volume, 0)
  frame = sound.update(GlideProp.GLIDING, 0, 0, 0.125)
  assert.ok(Math.abs(frame.idle.volume - 0.5) < 1e-9, `idle at ${frame.idle.volume} after 0.125 s`)
  frame = sound.update(GlideProp.GLIDING, 0, 0, 0.125)
  assert.equal(frame.idle.volume, 1)
  assert.equal(frame.moving.volume, 0)
})

test('the moving loop takes over from the idle loop as the glide speeds up, over a second to full speed', () => {
  const sound = new GliderSound()
  sound.update(GlideProp.GLIDING, 0, 0, 1)
  // 6 m/s on one axis is full speed
  let frame = sound.update(GlideProp.GLIDING, 6, 0, 0.5)
  assert.ok(Math.abs(frame.moving.volume - 0.5) < 1e-9, `moving at ${frame.moving.volume} after 0.5 s`)
  assert.ok(Math.abs(frame.idle.volume - 0.5) < 1e-9, `idle at ${frame.idle.volume} after 0.5 s`)
  frame = sound.update(GlideProp.GLIDING, 0, -6, 0.5)
  assert.equal(frame.moving.volume, 1)
  assert.equal(frame.idle.volume, 0)
  // the level is the larger horizontal axis over full speed: 3 m/s on each axis is half speed
  frame = sound.update(GlideProp.GLIDING, 3, 3, 1)
  assert.ok(Math.abs(frame.moving.volume - 0.5) < 1e-9, `moving at ${frame.moving.volume} at half speed`)
  assert.ok(Math.abs(frame.idle.volume - 0.5) < 1e-9, `idle at ${frame.idle.volume} at half speed`)
  // faster than full speed stays at full
  frame = sound.update(GlideProp.GLIDING, 20, 0, 1)
  assert.equal(frame.moving.volume, 1)
})

// The loops stop when the glider has closed; they are silent by then only while the fade is no longer than the close.
test('the loops fade out no slower than the glider closes', () => {
  assert.ok(GLIDER_FADE_TIME <= GLIDE_CLOSE_TIME, `fade ${GLIDER_FADE_TIME} s longer than the close ${GLIDE_CLOSE_TIME} s`)
})

test('the loops fade out while the glider closes and keep their level for the next opening', () => {
  const sound = new GliderSound()
  sound.update(GlideProp.GLIDING, 6, 0, 2)
  let frame = sound.update(GlideProp.CLOSING, 6, 0, 0.125)
  assert.ok(Math.abs(frame.moving.volume - 0.875 * 0.5) < 1e-9, `moving at ${frame.moving.volume} while closing`)
  // the rest of the close: the loops are silent, still playing, before the glider has closed
  frame = sound.update(GlideProp.CLOSING, 6, 0, GLIDE_CLOSE_TIME - 0.125)
  assert.deepEqual(frame.idle, { playing: true, volume: 0 })
  assert.deepEqual(frame.moving, { playing: true, volume: 0 })
  frame = sound.update(GlideProp.CLOSED, 6, 0, 0.15)
  assert.deepEqual(frame.moving, { playing: false, volume: 0 })
  // the next opening starts from the level the close left, 0.72, which settles toward zero while the glider opens,
  // and fades in from silence
  frame = sound.update(GlideProp.OPENING, 0, 0, GLIDE_OPEN_TIME)
  assert.equal(frame.moving.volume, 0)
  frame = sound.update(GlideProp.GLIDING, 6, 0, 0.125)
  assert.ok(Math.abs(frame.moving.volume - 0.485 * 0.5) < 1e-9, `moving at ${frame.moving.volume} on reopening`)
})

test('the loops play at the player, around the glider over its head, not at constant volume across the scene', () => {
  const sources = gliderLoopSources()
  assert.equal(sources.idle.audioSource.audioClipUrl, GLIDER_LOOPS.idle)
  assert.equal(sources.moving.audioSource.audioClipUrl, GLIDER_LOOPS.moving)
  for (const { audioSource, transform } of Object.values(sources)) {
    assert.deepEqual(audioSource, { audioClipUrl: audioSource.audioClipUrl, loop: true, playing: false, volume: 0, global: false })
    assert.equal(transform.parent, engine.PlayerEntity)
    assert.equal(transform.position.x, 0)
    assert.equal(transform.position.z, 0)
    assert.ok(transform.position.y > 1 && transform.position.y < 3, `loop at ${transform.position.y} m above the feet`)
  }
})

// The loops' sources as the scene writes them (index.ts, writeGliderLoops): stopped and silent at first, then each
// tick's writes.
class LoopSources {
  readonly written: Record<GliderLoopName, GliderLoop> = { idle: { playing: false, volume: 0 }, moving: { playing: false, volume: 0 } }
  writes = 0

  write(frame: GliderSoundFrame) {
    writeGliderLoops(frame, this.written, () => this.writes++)
  }
}

const frame = (idle: GliderLoop, moving: GliderLoop): GliderSoundFrame => ({ idle, moving })

test('the loops are written in hundredths of volume', () => {
  const written = { idle: { playing: true, volume: 0.12 }, moving: { playing: true, volume: 0.88 } }
  assert.deepEqual(gliderLoopWrites(frame({ playing: true, volume: 0.4449 }, { playing: true, volume: 0.5551 }), written), [
    ['idle', { playing: true, volume: 0.44 }],
    ['moving', { playing: true, volume: 0.56 }],
  ])
})

test('a loop is written only when its playing or its volume in hundredths changes', () => {
  const written = { idle: { playing: true, volume: 0.12 }, moving: { playing: true, volume: 0.88 } }
  // within half a hundredth of what was written: nothing to write
  assert.deepEqual(gliderLoopWrites(frame({ playing: true, volume: 0.1249 }, { playing: true, volume: 0.8751 }), written), [])
  // one loop's volume moves by a hundredth: that loop alone
  assert.deepEqual(gliderLoopWrites(frame({ playing: true, volume: 0.12 }, { playing: true, volume: 0.87 }), written), [
    ['moving', { playing: true, volume: 0.87 }],
  ])
  // one loop stops at the same volume: that loop alone
  assert.deepEqual(gliderLoopWrites(frame({ playing: false, volume: 0.12 }, { playing: true, volume: 0.88 }), written), [
    ['idle', { playing: false, volume: 0.12 }],
  ])
})

test('a glide writes the loops only while their volumes move, and leaves them stopped once the glider has closed', () => {
  const player = pressedToGlide()
  const sources = new LoopSources()
  const tick = () => {
    player.tick(false)
    sources.write(player.frame!)
  }
  for (let i = 0; i < 120 && player.s.prop !== GlideProp.GLIDING; i++) tick()
  player.vx = 6
  for (let i = 0; i < 90; i++) tick()
  assert.deepEqual(sources.written, { idle: { playing: true, volume: 0 }, moving: { playing: true, volume: 1 } })
  let writes = sources.writes
  for (let i = 0; i < 30; i++) tick()
  assert.equal(sources.writes, writes, 'no write while the glide holds its speed')
  player.release()
  for (let i = 0; i < 120 && player.s.prop !== GlideProp.CLOSED; i++) tick()
  assert.equal(player.s.prop, GlideProp.CLOSED)
  assert.deepEqual(sources.written, { idle: { playing: false, volume: 0 }, moving: { playing: false, volume: 0 } })
  writes = sources.writes
  for (let i = 0; i < 30; i++) tick()
  assert.equal(sources.writes, writes, 'no write while the glider stays closed')
})

// The level is the larger horizontal axis over full speed, whatever the heading: 4.5 m/s back along z and 3 m/s along x
// is three quarters of full speed.
test('a glide across both axes sets the loops from the larger axis', () => {
  const player = pressedToGlide()
  const sources = new LoopSources()
  for (let i = 0; i < 120 && player.s.prop !== GlideProp.GLIDING; i++) {
    player.tick(false)
    sources.write(player.frame!)
  }
  player.vx = 3
  player.vz = -4.5
  for (let i = 0; i < 90; i++) {
    player.tick(false)
    sources.write(player.frame!)
  }
  assert.equal(player.s.prop, GlideProp.GLIDING)
  assert.deepEqual(sources.written, { idle: { playing: true, volume: 0.25 }, moving: { playing: true, volume: 0.75 } })
})

// A tick that covers several frames through the close (a hitch, or a low frame rate) plays the closing sound once. The
// loops stop on the tick that ends with the glider closed, at the volume the fade had reached by the tick before, not at
// silence: one tick of 0.3 s from a full-speed glide stops the moving loop from full volume, and ticks of 0.2 s stop it
// from 0.16.
for (const [frames, closingTicks, stoppedFrom] of [[18, 1, 1], [12, 2, 0.16]] as const) {
  test(`ticks of ${frames} frames through the close play the closing sound once and stop the moving loop from ${stoppedFrom}`, () => {
    const player = pressedToGlide()
    const sources = new LoopSources()
    const tick = (n = 1) => {
      player.tick(false, n)
      sources.write(player.frame!)
    }
    for (let i = 0; i < 120 && player.s.prop !== GlideProp.GLIDING; i++) tick()
    player.vx = 6
    for (let i = 0; i < 90; i++) tick()
    assert.deepEqual(sources.written, { idle: { playing: true, volume: 0 }, moving: { playing: true, volume: 1 } })
    player.release()
    const oneShots: string[] = []
    let beforeStop = sources.written.moving
    let ticks = 0
    while (ticks < 10 && player.s.prop !== GlideProp.CLOSED) {
      beforeStop = sources.written.moving
      tick(frames)
      oneShots.push(...player.oneShots)
      ticks++
    }
    assert.equal(player.s.prop, GlideProp.CLOSED)
    assert.equal(ticks, closingTicks)
    assert.deepEqual(oneShots, [GLIDER_CLOSE_SOUND])
    assert.deepEqual(beforeStop, { playing: true, volume: stoppedFrom })
    assert.deepEqual(sources.written, { idle: { playing: false, volume: 0 }, moving: { playing: false, volume: 0 } })
    for (let i = 0; i < 30; i++) {
      tick()
      assert.deepEqual(player.oneShots, [], 'no second closing sound once the glider has closed')
    }
  })
}
