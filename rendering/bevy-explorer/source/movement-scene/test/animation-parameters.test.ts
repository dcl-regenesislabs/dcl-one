import assert from 'node:assert/strict'
import { test } from 'node:test'
import { AnimationParameters, ModelState } from '../src/animation-parameters'
import { GlideProp } from '../src/glide-prop'

const DT = 1 / 60

// The model standing on the ground, unless `o` says otherwise.
const model = (o: Partial<ModelState> = {}): ModelState => ({
  gait: 'idle', horizontalSpeed: 0, verticalSpeed: 0, grounded: true, jumpCount: 0, isDoubleJump: false,
  jumpStartHeight: undefined, glideProp: GlideProp.CLOSED, stunned: false, ...o,
})

test('an avatar standing on the ground sets no state but the ground', () => {
  const tick = new AnimationParameters().update(model(), DT)
  assert.deepEqual(tick.params, {
    MovementBlend: 0, Jump: false, JumpCount: 0, JumpVariation: 0, IsGrounded: true, IsFalling: false, IsLongFall: false,
    IsStunned: false, StartGliding: false, IsGliding: false,
  })
  assert.equal(tick.jumpingOrFalling, false)
  assert.equal(tick.newJump, false)
})

test('a jump launched from the ground leaves it on its launch tick and starts once', () => {
  const p = new AnimationParameters()
  p.update(model(), DT)
  const launch = p.update(model({ jumpCount: 1, jumpStartHeight: 0 }), DT)
  assert.equal(launch.params.IsGrounded, false, 'the avatar still stands where it launched')
  assert.equal(launch.params.Jump, true)
  assert.equal(launch.params.JumpCount, 1)
  assert.equal(launch.newJump, true)
  assert.equal(launch.jumpingOrFalling, true)
  const rise = p.update(model({ grounded: false, jumpCount: 1, jumpStartHeight: 0, verticalSpeed: 5 }), DT)
  assert.equal(rise.params.Jump, false)
  assert.equal(rise.newJump, false)
})

test('an air jump counts two jumps from its press and draws its clip variation; a first jump draws none', () => {
  let draws = 0
  const p = new AnimationParameters(() => (draws++, 0.75))
  p.update(model({ jumpCount: 1, jumpStartHeight: 0 }), DT)
  assert.equal(draws, 0)
  const air = p.update(model({ grounded: false, jumpCount: 1, isDoubleJump: true, verticalSpeed: -1 }), DT)
  assert.equal(air.params.Jump, true)
  assert.equal(air.params.JumpCount, 2)
  assert.equal(air.params.JumpVariation, 1)
  assert.equal(draws, 1)
})

test('an avatar in the air falls below 3 m/s down and falls long below 8 m/s down; on the ground it does not fall', () => {
  const air = (verticalSpeed: number, grounded = false) =>
    new AnimationParameters().update(model({ grounded, verticalSpeed }), DT).params
  assert.deepEqual([air(-3).IsFalling, air(-3).IsLongFall], [false, false])
  assert.deepEqual([air(-3.01).IsFalling, air(-3.01).IsLongFall], [true, false])
  assert.deepEqual([air(-8).IsFalling, air(-8).IsLongFall], [true, false])
  assert.deepEqual([air(-8.01).IsFalling, air(-8.01).IsLongFall], [true, true])
  assert.deepEqual([air(-9, true).IsFalling, air(-9, true).IsLongFall, air(-9, true).IsGrounded], [false, false, true])
})

test('the stun is the model\'s', () => {
  assert.equal(new AnimationParameters().update(model({ stunned: true }), DT).params.IsStunned, true)
})

test('the glide starts on the tick the glider starts opening and lasts until it starts closing', () => {
  const p = new AnimationParameters()
  const props = [GlideProp.CLOSED, GlideProp.OPENING, GlideProp.OPENING, GlideProp.GLIDING, GlideProp.CLOSING, GlideProp.CLOSED]
  const ticks = props.map((glideProp) => p.update(model({ grounded: false, glideProp }), DT).params)
  assert.deepEqual(ticks.map((t) => t.StartGliding), [false, true, false, false, false, false])
  assert.deepEqual(ticks.map((t) => t.IsGliding), [false, true, true, true, false, false])
})

test('the movement blend eases toward the gait\'s index scaled by the speed over its clip\'s speed', () => {
  const blend = (gait: ModelState['gait'], horizontalSpeed: number, ticks: number, p = new AnimationParameters()) => {
    for (let i = 0; i < ticks; i++) p.update(model({ gait, horizontalSpeed }), DT)
    return p.moveBlend
  }
  // a tick moves it 5 per second, times the distance when farther than 1
  assert.ok(Math.abs(blend('jog', 8, 1) - 2 * 5 * DT) < 1e-9)
  assert.equal(blend('walk', 1.5, 60), 1)
  assert.equal(blend('walk', 0.75, 60), 0.5)
  assert.equal(blend('jog', 8, 60), 2)
  assert.equal(blend('jog', 4, 60), 1)
  assert.equal(blend('run', 10, 60), 3)
  assert.equal(blend('run', 20, 60), 3, 'a speed above the clip\'s plays the gait at its full index')
  const p = new AnimationParameters()
  blend('run', 10, 60, p)
  assert.equal(blend('idle', 10, 60, p), 0, 'without movement input it returns to 0 whatever the speed')
  assert.equal(new AnimationParameters().update(model({ gait: 'jog', horizontalSpeed: 8 }), DT).params.MovementBlend, 2 * 5 * DT)
})
