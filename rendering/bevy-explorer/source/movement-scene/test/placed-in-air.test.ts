import assert from 'node:assert/strict'
import { test } from 'node:test'
import { endEngineMove, GlideProp, initialVState, placeModel, vadvance } from '../src/vertical'
import { DT, Player } from './player'

const NEVER = initialVState().airLaunchT

// A tick the engine moves the player itself (a scene's movePlayerTo with no duration, a carry), its feet to `feetY`,
// over the ground the casts find at `ground` (0: none in range, the cast reporting the feet's height over y 0), within
// grounded reach or not (`castGrounded`). The tick holds the grounded state from before the move (`held`) and runs no
// gravity, as the scene runs it (src/vertical.ts, updateVerticalVelocity). Returns whether the hold leaves the player
// off the ground.
function place(player: Player, feetY: number, ground: number, held: boolean, castGrounded = false): boolean {
  player.s.ground = ground
  placeModel(player.s, feetY)
  vadvance(player.s, false, false, held, true, DT)
  return endEngineMove(player.s, held, castGrounded)
}

// The player standing on the ground at `y`.
function standingAt(y: number): Player {
  const player = new Player()
  player.s.y = y
  player.ticks(30, true)
  return player
}

// Falls until the model is `drop` m below where it starts, then lands: whether the landing stuns.
function fallAndLand(player: Player, drop: number): boolean {
  const from = player.s.y
  for (let i = 0; i < 1000 && player.s.y > from - drop; i++) player.tick(false)
  player.tick(true)
  return player.model(true).stunned
}

// The player standing on the ground, then placed 100 m up, where the casts find no ground.
function placedFromTheGround(): Player {
  const player = new Player()
  player.ticks(30, true)
  place(player, 100, 0, true)
  return player
}

// The player rising in a jump off the ground at y 0, then placed at y 101 over ground at y 99.5, which the casts find.
function placedInAJump(): Player {
  const player = new Player()
  player.ticks(30, true)
  player.press()
  player.tick(true)
  player.ticks(5, false)
  player.release()
  place(player, 101, 99.5, false)
  return player
}

test('placed in the air from the ground, the model is where the avatar was placed', () => {
  assert.equal(placedFromTheGround().s.y, 100)
})

test('placed in the air from the ground, the hold leaves the player off the ground', () => {
  const player = standingAt(0)
  assert.equal(place(player, 100, 0, true), true)
})

test('carried on the ground, the hold leaves the player on it', () => {
  const player = standingAt(20)
  assert.equal(place(player, 20.5, 20.5, true, true), false)
})

test('a fall off a platform that carried the player still stuns', () => {
  const player = standingAt(20)
  place(player, 20.5, 20.5, true, true)
  assert.equal(fallAndLand(player, 12), true)
})

test('a fall from where the engine placed the player in the air does not stun', () => {
  const player = placedFromTheGround()
  assert.equal(fallAndLand(player, 100), false)
})

test('a move from a roof to just above the street does not stun on the landing', () => {
  const player = standingAt(50)
  place(player, 2, 0, true)
  assert.equal(fallAndLand(player, 2), false)
})

test('placed in the air from the ground, the player can air-jump once past the coyote window', () => {
  const player = placedFromTheGround()
  player.ticks(20, false)
  player.press()
  player.tick(false)
  assert.notEqual(player.s.airLaunchT, NEVER, 'the air jump is taken')
})

test('placed in the air from the ground, the player can open the glider after the air jump', () => {
  const player = placedFromTheGround()
  player.ticks(20, false)
  player.press()
  player.tick(false)
  player.release()
  player.ticks(36, false)
  player.press()
  player.ticks(30, false)
  assert.equal(player.s.prop, GlideProp.GLIDING)
})

test('placed during a jump over higher ground, the model is where the avatar was placed', () => {
  const player = placedInAJump()
  // the placement tick's step goes on rising from there
  assert.ok(player.s.y > 101 && player.s.y < 101.2, `model height ${player.s.y}`)
})

test('placed during a jump over higher ground, the player can air-jump', () => {
  const player = placedInAJump()
  // past the air jump's cooldown from the jump's press
  player.ticks(15, false)
  assert.ok(player.s.y > 99.5, 'still above the ground')
  player.press()
  player.tick(false)
  assert.notEqual(player.s.airLaunchT, NEVER, 'the air jump is taken')
})
