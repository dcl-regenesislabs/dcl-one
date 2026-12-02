// The vertical model (src/vertical.ts) driven tick by tick as the scene drives it: frames of 1/60 s, the default
// locomotion settings, a jump key press due on the step after it, and the ground found or not as the test says.
import { ModelState } from '../src/animation-parameters'
import { beginTick } from '../src/clock'
import { initParameters } from '../src/parameters'
import { GlideProp, initialVState, vadvance, VState } from '../src/vertical'

export const DT = 1 / 60
const NEVER = initialVState().airLaunchT

export class Player {
  readonly s: VState = initialVState()
  private held = false
  // the rising jump's launch height, kept as the scene keeps it (src/vertical.ts)
  private jumpStartHeight: number | undefined = undefined

  constructor() {
    initParameters(undefined, undefined)
    beginTick(DT, DT)
  }

  // One tick that covers `frames` frames, each a step of the model. The launch flags tell of this tick's launches.
  tick(onGround: boolean, frames = 1) {
    this.s.launched = false
    this.s.airLaunched = false
    vadvance(this.s, this.held, false, onGround, false, frames * DT)
    if (this.s.launched || this.s.airLaunched) this.jumpStartHeight = this.s.y
    if (this.s.vy <= 0 || this.s.prop === GlideProp.GLIDING) this.jumpStartHeight = undefined
  }

  ticks(n: number, onGround: boolean) {
    for (let i = 0; i < n; i++) this.tick(onGround)
  }

  press() {
    this.s.triggerT = this.s.t
    this.held = true
  }

  release() {
    this.held = false
  }

  // The model's state after the last tick as the scene hands it to the animation parameters (src/index.ts), standing
  // still unless `o` says otherwise.
  model(onGround: boolean, o: Partial<ModelState> = {}): ModelState {
    return {
      gait: 'idle',
      horizontalSpeed: 0,
      verticalSpeed: this.s.vy + this.s.ve,
      grounded: onGround,
      jumpCount: this.s.jumpCount,
      isDoubleJump: this.s.airLaunchT !== NEVER && this.s.glideOpenT < this.s.airPressT,
      jumpStartHeight: this.jumpStartHeight,
      glideProp: this.s.prop,
      stunned: this.s.t0 < this.s.stunEndT - 1e-6,
      ...o,
    }
  }
}
