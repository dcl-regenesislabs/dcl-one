import assert from 'node:assert/strict'
import { test } from 'node:test'
import { AnimationParameters } from '../src/animation-parameters'
import { Animator } from '../src/animator'
import { CHARACTER_ANIMATOR } from '../src/character-animator'
import { LANDING_STUN_TIME } from '../src/constants'
import { initParameters } from '../src/parameters'
import { noSlope } from '../src/slope'
import { initialVState } from '../src/vertical'
import { DT, near, Player } from './player'

const NEVER = initialVState().stunLandT

// A fall of more than 8 m onto the ground, standing first.
function fell(): Player {
  const p = new Player()
  p.ticks(30, true)
  p.ticks(120, false)
  p.tick(true)
  return p
}

test('a landing that stuns stuns from its step on the next tick, for the stun time', () => {
  const p = fell()
  const landed = p.s.t0
  assert.ok(!(p.s.t0 < p.s.stunEndT), 'no stun on the landing tick')
  p.tick(true)
  assert.ok(p.s.t0 < p.s.stunEndT, 'stunned on the next')
  assert.ok(near(p.s.stunEndT, landed + LANDING_STUN_TIME), `${p.s.stunEndT - landed}`)
})

test('with the stun off, a landing from more than 8 m neither stuns nor waits a tick to', () => {
  const p = new Player()
  initParameters({ hardLandingCooldown: 0 }, undefined)
  try {
    p.ticks(30, true)
    p.ticks(120, false)
    p.tick(true)
    assert.equal(p.s.stunLandT, NEVER, 'no stun waits')
    assert.equal(p.model(true).grounded, true, 'the animation lands at once')
    p.tick(true)
    assert.ok(!(p.s.t0 < p.s.stunEndT), 'no stun')
  } finally {
    initParameters(undefined, undefined)
  }
})

test('a push that launches the avatar on the tick after a landing that stuns, as a bounce pad does, stuns nothing', () => {
  const p = fell()
  p.tick(false, 1, noSlope(), true)
  for (let i = 0; i < 60; i++) {
    assert.ok(!(p.s.t0 < p.s.stunEndT), `stunned ${i} ticks after the push`)
    p.tick(false)
  }
})

// The model's state each tick as the scene hands it to the base layer (src/index.ts), with the states it entered.
function entered(p: Player, ticks: (p: Player) => boolean[]): string[] {
  const parameters = new AnimationParameters()
  const animator = new Animator(CHARACTER_ANIMATOR)
  const states: string[] = []
  const update = (onGround: boolean) => {
    const pose = animator.update(parameters.update(p.model(onGround), DT).params, DT)
    if (pose.entered) states.push(pose.state)
  }
  p.ticks(30, true)
  for (let i = 0; i < 30; i++) update(true)
  for (let i = 0; i < 120; i++) { p.tick(false); update(false) }
  p.tick(true)
  update(true)
  for (const onGround of ticks(p)) update(onGround)
  return states
}

test('a landing that stuns plays the hard landing from the next tick, and a bounce off it never plays it', () => {
  const stays = entered(new Player(), (p) => { p.tick(true); return [true] })
  assert.equal(stays[stays.length - 1], 'Hard Landing', stays.join(' '))
  const bounces = entered(new Player(), (p) => {
    const grounds: boolean[] = []
    p.tick(false, 1, noSlope(), true)
    grounds.push(false)
    for (let i = 0; i < 30; i++) { p.tick(false); grounds.push(false) }
    return grounds
  })
  assert.ok(!bounces.includes('Hard Landing'), bounces.join(' '))
})
