import assert from 'node:assert/strict'
import { test } from 'node:test'
import { AnimationParameters } from '../src/animation-parameters'
import { Animator, Pose } from '../src/animator'
import { CHARACTER_ANIMATOR } from '../src/character-animator'
import { GlideProp } from '../src/vertical'
import { DT, Player } from './player'

const ANIM = 'assets/animations/'

// The player with its animation: each tick the model steps, and the animation parameters and the base layer update
// from its state as the scene updates them.
class AnimatedPlayer extends Player {
  readonly parameters = new AnimationParameters()
  readonly animator = new Animator(CHARACTER_ANIMATOR)
  pose: Pose | undefined

  override tick(onGround: boolean, frames = 1) {
    super.tick(onGround, frames)
    this.pose = this.animator.update(this.parameters.update(this.model(onGround), frames * DT).params, frames * DT)
  }
}

// A jump, an air jump, then the key pressed and held until the glider has glided for a while, the avatar still in the
// air.
function glidingInTheAir() {
  const player = new AnimatedPlayer()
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
  player.ticks(90, false)
  assert.equal(player.s.prop, GlideProp.GLIDING, 'the glider is open before the touchdown')
  assert.equal(player.animator.state, 'Gliding Loop', 'the glide loop plays before the touchdown')
  return player
}

test('a glide that touches down with the key held keeps the glider open on that tick and closes it on the next', () => {
  const player = glidingInTheAir()
  player.tick(true)
  assert.equal(player.s.prop, GlideProp.GLIDING)
  player.tick(true)
  assert.equal(player.s.prop, GlideProp.CLOSING)
})

test('releasing the key on the touchdown tick closes the glider at once', () => {
  const player = glidingInTheAir()
  player.release()
  player.tick(true)
  assert.equal(player.s.prop, GlideProp.CLOSING)
})

test('a touchdown tick that spans several frames keeps the glider open through all its steps', () => {
  const player = glidingInTheAir()
  player.tick(true, 3)
  assert.equal(player.s.prop, GlideProp.GLIDING)
  player.tick(true)
  assert.equal(player.s.prop, GlideProp.CLOSING)
})

test('a landing with the glider open plays the landing clip with the glider closing', () => {
  const player = glidingInTheAir()
  player.tick(true)
  assert.equal(player.pose?.state, 'Grounded')
  assert.equal(player.pose?.clip, ANIM + 'Gliding_Idle_Jump_EndRig.glb')
})

test('a landing on the tick the key is released plays the plain landing clip', () => {
  const player = glidingInTheAir()
  player.release()
  player.tick(true)
  assert.equal(player.pose?.state, 'Grounded')
  assert.equal(player.pose?.clip, ANIM + 'Idle_Jump_End.glb')
})
