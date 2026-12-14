// The vertical model (src/vertical.ts) driven tick by tick as the scene drives it: frames of 1/60 s, the default
// locomotion settings, a jump key press due on the step after it, and the ground found or not as the test says.
import { Vector3 } from '@dcl/sdk/math'
import { heldFall, ModelState } from '../src/animation-parameters'
import { beginTick } from '../src/clock'
import { initParameters } from '../src/parameters'
import { nextSlope, noSlope, Slope } from '../src/slope'
import { GlideProp, initialVState, stunned, stunPending, vadvance, VState } from '../src/vertical'

export const DT = 1 / 60
const NEVER = initialVState().airLaunchT

export const rad = (deg: number) => deg * Math.PI / 180

// Whether `a` and `b` are equal but for rounding.
export const near = (a: number, b: number) => Math.abs(a - b) < 1e-9

// The model standing on the ground, unless `o` says otherwise, as the scene hands it to the animation parameters.
export const model = (o: Partial<ModelState> = {}): ModelState => ({
  gait: 'idle', horizontalSpeed: 0, verticalSpeed: 0, grounded: true, jumpCount: 0, isDoubleJump: false,
  jumpStartHeight: undefined, glideProp: GlideProp.CLOSED, stunned: false, slope: noSlope(), ...o,
})

// The unit normal of a face `deg` degrees from the horizontal, facing up and +x.
export const face = (deg: number) => Vector3.create(Math.sin(rad(deg)), Math.cos(rad(deg)), 0)

// The slope after a tick on a face of `angle` (src/slope.ts, nextSlope), its unit normal that of the face of that angle
// that faces +x unless given, the frame having asked the avatar along the face at `asked` (m/s; by default a slide
// under way).
export function nextSlopeFacingX(s: Slope, angle: number, speed: number, normal?: Vector3, asked = Infinity) {
  nextSlope(s, angle, speed, normal ?? face(angle), asked)
}

// The engine's collide-and-slide of a move `d` from `p` against the plane face of unit normal `n` through the origin
// and the floor at y 0, where they meet: `d` slides off each plane in turn, over at most 4 passes, until it enters
// neither.
export function slideOffFaceAndFloor(p: Vector3, d: Vector3.MutableVector3, n: Vector3) {
  const up = Vector3.create(0, 1, 0)
  for (let k = 0; k < 4; k++) {
    for (const [m, g] of [[n, Vector3.dot(p, n)], [up, p.y]] as const) {
      const into = g + Vector3.dot(d, m)
      if (into < 0) Vector3.subtractToRef(d, Vector3.scale(m, into), d)
    }
  }
}

// The slope as the scene finds it after ticks on a face of `angle` degrees that faces +x: sliding, or stuck.
export function on(angle: number, stuck = false): Slope {
  const s = noSlope()
  nextSlopeFacingX(s, angle, 5)
  nextSlopeFacingX(s, angle, stuck ? 0 : 5)
  return s
}

export class Player {
  readonly s: VState = initialVState()
  private held = false
  // the rising jump's launch height, kept as the scene keeps it (src/vertical.ts)
  private jumpStartHeight: number | undefined = undefined
  // the vertical speed the animation last read, which it holds while a landing's stun waits (src/index.ts)
  private animatedVerticalSpeed = 0

  constructor() {
    initParameters(undefined, undefined)
    beginTick(DT, DT)
  }

  // One tick that covers `frames` frames, each a step of the model, on `slope` (none unless given), with a push
  // launching the avatar if `pushLaunched`. The launch flags tell of this tick's launches.
  tick(onGround: boolean, frames = 1, slope: Slope = noSlope(), pushLaunched = false) {
    this.s.launched = false
    this.s.airLaunched = false
    vadvance(this.s, this.held, false, onGround, false, frames * DT, slope, pushLaunched)
    if (this.s.launched || this.s.airLaunched) this.jumpStartHeight = this.s.y
    if (this.s.vy <= 0 || this.s.prop === GlideProp.GLIDING) this.jumpStartHeight = undefined
  }

  ticks(n: number, onGround: boolean, slope?: Slope) {
    for (let i = 0; i < n; i++) this.tick(onGround, 1, slope)
  }

  press() {
    this.s.triggerT = this.s.t
    this.held = true
  }

  release() {
    this.held = false
  }

  // The model's state after the last tick as the scene hands it to the animation parameters (src/index.ts), standing
  // still unless `o` says otherwise. While a landing's stun waits a tick, the fall holds (heldFall).
  model(onGround: boolean, o: Partial<ModelState> = {}): ModelState {
    // the scene adds landingStuns(), which reads the ground the casts find under a fall: the model here has none
    const held = heldFall(stunPending(this.s), this.animatedVerticalSpeed, this.s.vy + this.s.ve, onGround,
      stunned(this.s))
    this.animatedVerticalSpeed = held.verticalSpeed
    return {
      gait: 'idle',
      horizontalSpeed: 0,
      verticalSpeed: held.verticalSpeed,
      grounded: held.grounded,
      jumpCount: this.s.jumpCount,
      isDoubleJump: this.s.airLaunchT !== NEVER && this.s.glideOpenT < this.s.airPressT,
      jumpStartHeight: this.jumpStartHeight,
      glideProp: this.s.prop,
      stunned: held.stunned,
      slope: noSlope(),
      ...o,
    }
  }
}
