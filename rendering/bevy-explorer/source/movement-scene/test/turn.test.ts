import assert from 'node:assert/strict'
import { test } from 'node:test'
import { turnToward } from '../src/turn'

// Degrees the facing may differ by between two frame rates after the same time: far below a visible difference, and far
// above the law's own rounding
const TOLERANCE = 0.01

// The facing after a turn of `turn` degrees has run for `seconds` in the ticks `tick` gives, the last one cut short to
// end at `seconds`
function turnFor(turn: number, seconds: number, tick: () => number): number {
  let facing = 0
  let left = seconds
  while (left > 1e-12) {
    const time = Math.min(tick(), left)
    facing = turnToward(facing, turn, time)
    left -= time
  }
  return facing
}

// The facing at 60 fps: whole 1/60 s ticks
function at60(turn: number, seconds: number): number {
  let facing = 0
  for (let i = 0; i < Math.round(seconds * 60); i++) facing = turnToward(facing, turn, 1 / 60)
  return facing
}

// Ticks of `mean` s give or take 40%, from a seeded generator (mulberry32) so a run repeats
function jittered(mean: number, seed: number): () => number {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return mean * (0.6 + 0.8 * (((t ^ (t >>> 14)) >>> 0) / 4294967296))
  }
}

test('an about-turn opens at 22.6 degrees in a 60 fps frame', () => {
  assert.ok(Math.abs(at60(180, 1 / 60) - 2 * Math.atan(1 / 5) * 180 / Math.PI) < 1e-9)
})

const RATES: [string, () => () => number][] = [
  ...[10, 20, 24, 30, 45, 50, 72, 75, 90, 120, 144, 165, 240].map((fps): [string, () => () => number] =>
    [`${fps} fps`, () => () => 1 / fps]),
  ['uneven frames around 45 fps', () => jittered(1 / 45, 45)],
  ['uneven frames around 144 fps', () => jittered(1 / 144, 144)],
]

for (const [rate, ticks] of RATES) {
  test(`an about-turn and a quarter turn at ${rate} face where they face at 60 fps after the same time`, () => {
    for (const turn of [180, 90]) {
      for (const seconds of [0.1, 0.25, 0.5, 1]) {
        const facing = turnFor(turn, seconds, ticks())
        const reference = at60(turn, seconds)
        assert.ok(Math.abs(facing - reference) <= TOLERANCE,
          `${turn} degree turn after ${seconds} s: ${facing} at ${rate}, ${reference} at 60 fps`)
      }
    }
  })
}

test('a 60 fps frame a little longer or shorter than 1/60 s turns about as far as a 1/60 s frame', () => {
  const reference = at60(180, 1 / 60)
  for (const frame of [0.0164, 0.0169]) {
    const facing = turnToward(0, 180, frame)
    assert.ok(Math.abs(facing - reference) < 0.5, `${facing} in a ${frame} s frame, ${reference} in 1/60 s`)
  }
})

test('a 0.25 s tick turns as far as 60 fps does in 0.25 s and stops short of the heading', () => {
  const facing = turnToward(0, 180, 0.25)
  assert.ok(180 - facing > 1, `the facing snaps to ${facing}`)
  const reference = at60(180, 0.25)
  assert.ok(Math.abs(facing - reference) <= TOLERANCE, `${facing} in one 0.25 s tick, ${reference} at 60 fps`)
})
