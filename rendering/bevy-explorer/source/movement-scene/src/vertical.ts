import { ColliderLayer, engine, Entity, InputAction, inputSystem, RaycastQueryType, RaycastShape, raycastSystem, RaycastSystemCallback, Transform } from '@dcl/sdk/ecs'
import { Vector3 } from '@dcl/sdk/math';
import { capsuleHitThisTick, castGrounded, centreOnGround, centreSupported, groundDistance, grounded, GROUNDED_ANGLE_Y_LEN, GroundHit, groundNormal, groundRayDistance, groundRayNormal, prevGrounded, rayGroundHeight, setGrounded, setPrevGrounded, steepAngle } from './ground';
import {
  AIR_JUMP_COOLDOWN, AIR_JUMP_HOVER_SPEED, AIR_JUMP_HOVER_TIME,
  GLIDE_CLOSE_TIME, GLIDE_COOLDOWN, GLIDE_MIN_GROUND_DISTANCE, GLIDE_OPEN_TIME,
  GRAVITY, GROUNDED_HEIGHT,
  JUMP_BUFFER_TIME, JUMP_COYOTE_TIME, JUMP_HOLD_SCALE, JUMP_HOLD_TIME, JUMP_RISE_DECEL,
  JUMP_TO_GLIDE_TIME, LANDING_STUN_DROP, MAX_EXTERNAL_SPEED, MAX_SPEED, MAX_STEP_HEIGHT, MIN_STEP_HEIGHT, STEP_UP_PLAN_SPEED, STEP_UP_REACH_TIME, STEP_UP_TIME,
  GROUNDED_ANGLE, PLAYER_COLLIDER_RADIUS, SLIDE_CARRY_TIME, STUCK_PRESS_SPEED, VEC3_FORWARD, VEC3_ZERO,
  VERTICAL_DAMP_TIME,
} from './constants';
import { engineDriven, horizontalResync, playerPosition, playerRotation, prevActualVelocity, prevExternalVelocity, prevRequestedVelocity, tickTime, velocity } from '.';
import { movementAxis } from './horizontal';
import { doubleJumpHeight, glideEnabled, glidingFallingSpeed, jumpHeight, landingStunTime, maxAirJumps, maxGroundJumps, sprintJumpHeight, sprintSpeed } from './parameters';
import { frameTime, oneStep, stepsFor, tickAdvance } from './clock';
import { GlideProp } from './glide-prop';
import { intoFace, NO_SLOPE, Slope, slope, updateSlope } from './slope';
import { handOver, legacyHoldsGravity, legacyLaunches, legacyVerticalSpeed } from './legacy-push';

const G = -GRAVITY.y;

// What the landing cut (landingReply) took off this tick's vertical reply: the animation reads the fall as it goes on.
export var landingCut = 0;
// This tick's reply is the air's (updateVerticalVelocity), which the landing cut caps once the pushes are in (cutLanding).
var airReply = false;

export function updateVerticalVelocity() {
  landingCut = 0;
  airReply = false;
  leftEdge = false;
  followsGround = false;
  snapSpeed = 0;
  const pushArrived = updatePushLaunch();
  if (engineDriven) {
    stepping = false;
    // Hold the grounded state while the engine drives us (see engineDriven): a lerp lifting
    // us off the ground must not read as a fall, nor arrive as a landing. A jump press still
    // goes through so the player can cancel the move.
    // ... unless an upward push launches us off it
    setGrounded(pushLaunched ? false : prevGrounded);
    updateSlope(0);
    applyJumpAndGravity(true);
    heldOffGround = endEngineMove(vstate, grounded, castGrounded);
    placedY = playerPosition.y;
    return;
  }
  if (heldOffGround) setPrevGrounded(false);
  heldOffGround = false;
  // launched by a push on an earlier tick: in the air until the push ends
  if (pushLaunched && !pushArrived) setGrounded(false);
  stepUp();
  leaveEdge();
  const snap = snapDistance();
  if (snap > 0) setGrounded(true);
  updateSlope(!grounded && !stepping && !pushLaunched ? steepAngle : 0);
  // while a legacy force carries the vertical speed, the model runs without gravity (legacy-push.ts)
  applyJumpAndGravity(legacyHoldsGravity(vstate, grounded));
  // pushed upward: off the ground for this tick's horizontal move, and until the push ends
  if (pushLaunched) setGrounded(false);
  if (!grounded || jumpStartHeight !== undefined) {
    stepping = false;
    airReply = true;
    return;
  }
  if (stepping) {
    // do not overshoot the tread
    velocity.y = Math.min(stepSpeed, (stepTargetY - playerPosition.y) / oneStep());
    vstate.y = playerPosition.y;
    return;
  }
  snapSpeed = snap / oneStep();
  followsGround = centreOnGround();
}

// The engine's last move left the avatar held on the ground where the casts find none (updateVerticalVelocity).
var heldOffGround = false;

// The vertical reply `vy` of a fall, cut so that it reaches the walkable ground the capsule cast hit (`hit`) and goes
// no further: asked to move into the face, collide-and-slide turns the rest of the step into a slide along it, which on
// a slope moves the avatar sideways at each landing. A bounce pad that fires above the ground does not stop the
// landing, since its push reaches this scene a tick after the falling reply goes out. The engine applies the reply for
// a step (`step`) from where the cast was made, with the horizontal reply (`vx`, `vz`), so the cut follows the hit's
// face under that move: down it as far as the face falls, and less far as the face rises, but never up. The face is
// taken as a plane, so a crease in it is missed for a step, until the next cast finds the face beyond. A frame the
// scene misses applies the reply again, and a next frame longer than `step` carries it past the ground too, so both
// still slide. The model keeps its own speed for the landing. On a steep face (`slopeAngle` over 0, or a face the cast
// finds too steep to stand on) the fall goes out whole, since the slide down the face is the engine's.
export function landingReply(
  vy: number, vx: number, vz: number, hit: GroundHit | undefined, slopeAngle: number, step: number,
): number {
  if (!(vy < 0) || hit === undefined || slopeAngle > 0 || !(hit.normal.y >= GROUNDED_ANGLE_Y_LEN) || !(step > 0)) return vy;
  const follow = -(hit.normal.x * vx + hit.normal.z * vz) / hit.normal.y;
  return Math.max(vy, Math.min(0, follow - Math.max(0, hit.length - PLAYER_COLLIDER_RADIUS) / step));
}

// The whole vertical reply `vy` of a tick in the air, the pushes' part included, cut by landingReply with the horizontal
// reply (`vx`, `vz`): a part added after the cut would carry the avatar short of the ground, or past it.
export function cutLanding(vy: number, vx: number, vz: number): number {
  if (!airReply) return vy;
  const cut = landingReply(vy, vx, vz, capsuleHitThisTick(), slope.angle, oneStep());
  landingCut = vy - cut;
  return cut;
}

// On an edge only the capsule's rim rests on the corner, with the centre at most EDGE_REACH past it. A move that carries
// the centre past EDGE_REACH before the next reply lands leaves the ground at once, so it falls at air speed.
var onEdge = false;
export var leftEdge = false;
const EDGE_REACH = PLAYER_COLLIDER_RADIUS * Math.sin(GROUNDED_ANGLE * Math.PI / 180);
function leaveEdge() {
  onEdge = grounded && !stepping && jumpStartHeight === undefined && !centreSupported();
  const h = Math.hypot(groundNormal.x, groundNormal.z);
  if (!onEdge || h < 1e-3) return;
  const out = (velocity.x * groundNormal.x + velocity.z * groundNormal.z) / h;
  if (out > 0 && PLAYER_COLLIDER_RADIUS * h + out * tickTime > EDGE_REACH) {
    setGrounded(false);
    leftEdge = true;
  }
}

// ---------------------------------------------------------------- jump and gravity
// Timers are in seconds of model time. An event happens on the first step that starts at or after its time.

// Height the current (or next) jump was launched for (the apex of a jump released at once).
var currentJumpHeight = 0;
// Feet height at launch while the jump rises, else undefined.
export var jumpStartHeight: number | undefined = undefined;
// From an air jump's press until the landing or a glide.
export var isDoubleJump = false;
// The glider prop (glide-prop.ts).
export { GlideProp };
export var glideProp = GlideProp.CLOSED;
export var isGliding = false;

// The avatar moves at vy + ve. Gravity and scene pushes act on the ballistic speed vg + ve. The player's own moves (a
// jump, an air jump's hover, the glide's fall) shape vy only, so they never cancel a push, and a push never gets the
// jump's slowdown.
export type VState = {
  vy: number; // the player's own vertical velocity: gravity, jumps, an air jump's held height, the glide
  // the ballistic part of vy. While a jump rises or an air jump hovers, it goes on under plain gravity.
  vg: number;
  ve: number; // what scene pushes add to vy
  va: number; // m/s², the part of this tick's push that acts over the frame against gravity (see takePush)
  t: number; // model time at the end of the steps run so far (s)
  t0: number; // start of the last step
  yo: number; // the player's own vertical travel so far (pushes excluded), for the replies' mean velocity
  yo0: number; // the same at the start of the last step
  ye: number; // the pushes' vertical travel so far, for the replies' mean velocity
  ye0: number; // the same at the start of the last step
  groundedLast: boolean;
  lastGroundedEnd: number;
  triggerT: number; // start of the step the latest press is due on
  pressBack: number; // s the latest press may predate its due step (it was made in an earlier frame of its tick)
  consumedT: number; // start of the step the latest jump launched on
  jumpCount: number; // jumps since the ground (falling past the coyote window counts as one)
  glideWanted: boolean;
  prop: GlideProp;
  propT: number; // start of the step the prop entered that state
  glideOpenT: number; // start of the step the prop last started opening
  glideClosedT: number; // start of the step the prop last closed: the glide cooldown counts from it
  launched: boolean; // a jump launched during the last advance
  y: number; // model feet height: the ground height while on the ground, integrated in the air
  airPressT: number; // start of this airtime's air-jump press step
  airLaunchT: number; // the air jump launches on the first step starting at or after it (held height before); NEVER: none
  airLaunched: boolean; // an air jump launched during the last advance
  topY: number; // height a landing stun measures the drop from: the ground, then the avatar's highest since
  stunEndT: number; // steps starting before it are stunned
  stunLandT: number; // start of the step of a landing that stuns unless a push launches the avatar first (NEVER: none)
  // the vertical speed the last reply moves the avatar at on a steep face, less the stuck press (NaN: none)
  slid: number;
  // what the reply sends along a steep face this tick: the horizontal velocity (m/s) of the slide and the press, and
  // the speed the stuck press moves down the face at
  sx: number;
  sz: number;
  press: number;
  // the horizontal speed of the last slide down a steep face, which the next face the avatar reaches within
  // SLIDE_CARRY_TIME, before the ground, a jump or the glider, carries on with the fall speed
  slideH: number;
  slideEndT: number; // model time at the end of the last tick down a steep face
  ground: number; // height of the ground the casts find under the avatar this tick (-Infinity: none in range)
  // height of the walkable ground the ray finds straight under the centre this tick (-Infinity: none in range, or not
  // walkable)
  rayGround: number;
};
const NEVER = -1e9;
// tolerance of time comparisons (s)
const EPS = 1e-6;
// The model's state before its first tick.
export function initialVState(): VState {
  return {
    vy: 0, vg: 0, ve: 0, va: 0, t: 0, t0: 0, yo: 0, yo0: 0, ye: 0, ye0: 0, groundedLast: false, lastGroundedEnd: NEVER, triggerT: NEVER, consumedT: NEVER,
    jumpCount: 0, glideWanted: false, prop: GlideProp.CLOSED, propT: NEVER, glideOpenT: NEVER, glideClosedT: NEVER,
    launched: false, y: 0, airPressT: NEVER, airLaunchT: NEVER, airLaunched: false,
    topY: -Infinity, stunEndT: NEVER, stunLandT: NEVER, pressBack: 0, slid: NaN, sx: 0, sz: 0, press: 0, slideH: 0, slideEndT: NEVER,
    ground: -Infinity, rayGround: -Infinity,
  };
}
const vstate: VState = initialVState();
var jumpWasPressed = false;
var prevJumpPressed = false;
var prevRunning = false;

// Above `floor`, the ground's height (-Infinity: none).
function airJumpAllowed(s: VState, floor: number): boolean {
  return maxAirJumps > 0 && s.jumpCount >= 1 && Math.max(s.jumpCount, 1) <= maxAirJumps
    && s.t0 - s.consumedT >= AIR_JUMP_COOLDOWN - EPS && s.y > floor;
}

function launchFor(height: number): number {
  return Math.sqrt(2 * Math.max(0, height) * JUMP_RISE_DECEL);
}

function launchSpeed(running: boolean): number {
  // Use the more conservative of prev requested vs prev actual so external forces (impulses,
  // moving platforms) don't inflate the running jump.
  const req = Math.sqrt(prevRequestedVelocity.x * prevRequestedVelocity.x + prevRequestedVelocity.z * prevRequestedVelocity.z);
  const act = Math.sqrt(prevActualVelocity.x * prevActualVelocity.x + prevActualVelocity.z * prevActualVelocity.z);
  const maxHeight = running ? sprintJumpHeight : jumpHeight;
  const k = sprintSpeed > 0 ? Math.min(1, Math.max(0, Math.min(req, act) / sprintSpeed)) : 0;
  currentJumpHeight = jumpHeight + (maxHeight - jumpHeight) * k;
  return launchFor(currentJumpHeight);
}

function vstep(
  s: VState, pressed: boolean, running: boolean, onGroundTick: boolean, touchdown: boolean, noGravity: boolean,
  h: number, slope: Slope,
) {
  const prevT0 = s.t0;
  const t0 = s.t;
  // before the step's start is recorded: an air jump that launches on this step still keeps the face from being ground
  const stuck = stuckGround(s, slope);
  s.t0 = t0;
  s.t = t0 + h;
  s.yo0 = s.yo;
  s.ye0 = s.ye;
  const vy0 = s.vy;
  let vb0 = s.vg + s.ve; // the ballistic speed at the start of the step
  let justJumped = false;
  let glideDrag = false;
  const onGround = (onGroundTick || stuck) && s.vy <= 0;
  // a steep face the avatar slides down: reaching it stuns as a landing would, and the slide down it is no drop
  const sliding = !onGround && slope.angle > 0 && s.vy <= 0;
  if (onGround || sliding) {
    if (!s.groundedLast && s.topY - s.y > LANDING_STUN_DROP && landingStunTime > 0) {
      s.stunLandT = t0;
    }
    s.topY = s.y;
  }
  if (onGround) {
    s.lastGroundedEnd = s.t;
    s.jumpCount = 0;
    s.airLaunchT = NEVER; // the landing cancels an air jump that has not launched
  }
  s.groundedLast = onGround || sliding;
  // the ground for an air jump: a steep face the casts find under the feet is none (stuck there, the avatar is on the
  // ground), so on a face it is the walkable ground under the centre, the floor at its foot
  const floor = slope.angle > 0 ? s.rayGround : s.ground;
  // an air jump holds the height until its launch step; no other jump starts meanwhile
  const hover = airJumpHolds(s);
  let airLaunch = false;
  if (hover) {
    s.vy = AIR_JUMP_HOVER_SPEED;
  } else if (s.airLaunchT !== NEVER && prevT0 < s.airLaunchT - EPS) {
    currentJumpHeight = doubleJumpHeight;
    s.vy = launchFor(doubleJumpHeight);
    s.airLaunched = true;
    airLaunch = true;
  }

  let airPress = false;
  if (!hover) {
    const due = Math.abs(t0 - s.triggerT) < EPS;
    const windows = !(s.vy > 0) && t0 >= JUMP_COYOTE_TIME;
    // a late jump off an edge counts from when the press may have been made, not from when the tick saw it
    const coyote = windows && t0 - (due ? s.pressBack : 0) - s.lastGroundedEnd < JUMP_COYOTE_TIME - EPS;
    if (!onGround && !coyote) s.jumpCount = Math.max(s.jumpCount, 1);
    const canJump = s.jumpCount === 0 && (onGround || coyote) && maxGroundJumps > 0 && jumpHeight > 0;
    const wants = due || (windows && t0 - s.triggerT <= JUMP_BUFFER_TIME + EPS);
    if (canJump && wants) {
      s.vy = launchSpeed(running);
      vb0 = keepPush(s);
      justJumped = true;
      s.launched = true;
      s.jumpCount++;
      s.triggerT = NEVER;
      s.consumedT = t0;
    } else if (wants && !onGround && airJumpAllowed(s, floor)) {
      // air jump: gravity still acts on this step, and the hover starts on the next one
      airPress = true;
      vb0 = keepPush(s);
      s.jumpCount++;
      s.triggerT = NEVER;
      s.consumedT = t0;
      s.airPressT = t0;
      s.airLaunchT = s.t + AIR_JUMP_HOVER_TIME;
    }
  }

  // the step slides down the face: a jump's launch, and an air jump's held height and launch, go on as in the air
  const slides = sliding && !hover && !justJumped && !airLaunch;

  // the model's height: the avatar reaches it at the end of the frame
  const canGlide = glideEnabled && s.jumpCount > maxAirJumps && !onGround && slope.angle === 0
    && s.y - s.ground > GLIDE_MIN_GROUND_DISTANCE;
  // Once the prop starts opening it opens fully, through a release or a landing, then closes on the next step.
  if (s.prop === GlideProp.OPENING && t0 - s.propT >= GLIDE_OPEN_TIME - EPS) {
    s.prop = GlideProp.GLIDING;
    s.propT = t0;
  } else if (s.prop === GlideProp.CLOSING && t0 - s.propT >= GLIDE_CLOSE_TIME - EPS) {
    s.prop = GlideProp.CLOSED;
    s.propT = t0;
    s.glideClosedT = t0;
  }
  s.glideWanted = (s.glideWanted || (canGlide && Math.abs(t0 - s.triggerT) < EPS)) && pressed;
  const ready = t0 - s.consumedT >= JUMP_TO_GLIDE_TIME - EPS && t0 - s.glideClosedT >= GLIDE_COOLDOWN - EPS
    && s.prop === GlideProp.CLOSED;
  if (s.glideWanted && canGlide && ready) {
    // the fall goes on while the prop opens: a landing meanwhile still takes a buffered jump
    s.prop = GlideProp.OPENING;
    s.propT = t0;
    s.glideOpenT = t0;
    // the glide's fall carries no slide onto a face
    s.slideH = 0;
  } else if (s.prop === GlideProp.GLIDING) {
    // The close is decided before the move, so a touchdown closes the glider from the tick after the one that finds the
    // ground: the landing starts with the glider open, and the next tick closes it.
    if (!pressed || (!canGlide && !touchdown)) {
      // the prop that has just opened stays open for this step and closes on the next one
      if (s.propT < t0) {
        s.prop = GlideProp.CLOSING;
        s.propT = t0;
      }
    } else {
      glideDrag = true;
    }
  }

  let own: number;
  if (hover) {
    own = s.vy * h;
  } else if (!onGround || justJumped) {
    own = glideDrag ? glideMove(s, noGravity, h) : ownMove(s, pressed, noGravity, t0, h, slides ? sinOf(slope) : 0);
  } else {
    s.vy = 0;
    own = 0.5 * vy0 * h;
  }
  const g = noGravity ? 0 : G;
  // the ballistic speed's acceleration: gravity, less what the pushes cancel of it over the frame
  const gb = Math.max(0, g - s.va);
  // the pushes' travel over the step, for the replies' mean velocity
  let push: number;
  // on the ground the ballistic speed is all the pushes', so gravity takes it and the ground stops it
  if (onGround && !justJumped) {
    const b = ballisticStep(vb0, gb, h);
    push = Math.max(0, b.dy);
    s.ve = Math.max(0, b.v);
    s.vg = 0;
  } else {
    // the pushes' part takes the fade: what the step leaves of the ballistic speed beyond gravity's own fall
    if (glideDrag) {
      const tau = glideTimeConstant();
      const e = glideFade(h);
      const target = s.va * tau;
      push = target * h + (s.ve - target) * tau * (1 - e);
      s.ve = target + (s.ve - target) * e;
    } else {
      // down a steep face the pushes' force acts on the slide (ownMove), and not on their speed
      const fall = slides ? gb : g;
      const vg0 = vb0 - s.ve;
      const b = ballisticStep(vb0, gb, h);
      push = b.dy - (vg0 * h - 0.5 * fall * h * h);
      s.ve -= vb0 - fall * h - b.v;
    }
    if (!hover && s.vy <= 0) s.vg = s.vy;
    else if (!noGravity) s.vg -= G * h;
  }
  s.y += own + push;
  s.yo += own;
  s.ye += push;
  if (onGround || s.launched || s.airLaunched) s.slideH = 0;

  if (airPress && s.y <= floor) {
    // the press step reaches the ground: the landing cancels the air jump and spends the press
    s.airLaunchT = NEVER;
    s.airPressT = NEVER;
  }
}

// The glider fades the vertical speed, up and down alike, with the time constant at which gravity settles at its sink
// speed (sink / G): the player's own speed toward the sink speed (glideMove), the pushes' toward 0 (glideFade).
function glideTimeConstant(): number {
  return glidingFallingSpeed / G;
}

// What the glider leaves of a push's speed after a step of `h`.
function glideFade(h: number): number {
  const tau = glideTimeConstant();
  return tau > 0 ? Math.exp(-h / tau) : 0;
}

// Where the ballistic speed vb0 goes over a step of `h` under gravity `g` (G, or 0 without gravity): while it rises it
// also fades with VERTICAL_DAMP_TIME, and from where it stops rising it falls freely. In closed form, split at that
// point, so the result does not depend on the step length. Returns the speed at the end and the height moved.
function ballisticStep(vb0: number, g: number, h: number): { v: number, dy: number } {
  let v = vb0, dy = 0, t = 0;
  if (v > 0) {
    const tau = VERTICAL_DAMP_TIME;
    const a = v + g * tau;
    const top = g > 0 ? tau * Math.log(a / (g * tau)) : Infinity;
    t = Math.min(h, top);
    const e = Math.exp(-t / tau);
    dy = tau * a * (1 - e) - g * tau * t;
    v = t < top ? a * e - g * tau : 0;
  }
  const rest = h - t;
  return { v: v - g * rest, dy: dy + v * rest - 0.5 * g * rest * rest };
}

// The player's own vertical move over one step of the glide, in closed form. Updates s.vy and returns the height moved.
function glideMove(s: VState, noGravity: boolean, h: number): number {
  const tau = glideTimeConstant();
  const target = noGravity ? 0 : -G * tau;
  const e = glideFade(h);
  const dy = target * h + (s.vy - target) * tau * (1 - e);
  s.vy = target + (s.vy - target) * e;
  return dy;
}

// The player's own vertical move over one step, in closed form. The step splits where the acceleration changes (the
// apex, the end of the held window, the fall reaching its limit), so the height does not depend on the step length. The
// fall stops speeding up where it and the pushes together fall at MAX_SPEED, the most the reply sends, so the model
// falls as far as the avatar; gravity that a push balances is not part of that fall. That push's speed rises at s.va
// over the step (vstep), so the limit on the player's own speed moves down at s.va, and at the limit the fall holds
// MAX_SPEED at any step length.
// Down a steep face (`face`: the sine of its angle from the vertical; 0: none) the fall speeds up at G along the face,
// less the pushes' force: like gravity, the force acts along the face there, so the pushes' speed does not take it
// (vstep), and a force stronger than the held jump's gravity slows the slide. Updates s.vy and returns the height moved.
function ownMove(s: VState, pressed: boolean, noGravity: boolean, t0: number, h: number, face: number): number {
  const holdEnd = heldUntil(s, pressed);
  const r = face > 0 ? 0 : s.va;
  let dy = 0, t = 0;
  for (let k = 0; k < 6 && t < h - 1e-12; k++) {
    const held = t0 + t < holdEnd - 1e-12;
    let seg = held ? Math.min(h - t, holdEnd - t0 - t) : h - t;
    const scale = held ? JUMP_HOLD_SCALE : 1;
    if (s.vy > 0) {
      const a = JUMP_RISE_DECEL * scale;
      const apex = s.vy / a;
      if (apex <= seg) {
        dy += 0.5 * s.vy * apex;
        s.vy = 0;
        seg = apex;
      } else {
        dy += (s.vy - 0.5 * a * seg) * seg;
        s.vy -= a * seg;
      }
    } else if (!noGravity) {
      const a = face > 0 ? (G * scale - s.va) * face : G * scale;
      // the limit at the start of the segment; the fall closes on it at a - r, and never while a <= r
      const floor = -MAX_SPEED - s.ve - r * t;
      const reach = a > r ? Math.max(0, (s.vy - floor) / (a - r)) : Infinity;
      if (reach < seg) {
        const rest = seg - reach;
        dy += (s.vy - 0.5 * a * reach) * reach + (floor - r * reach - 0.5 * r * rest) * rest;
        s.vy = floor - r * seg;
      } else {
        dy += (s.vy - 0.5 * a * seg) * seg;
        s.vy -= a * seg;
      }
    } else {
      dy += s.vy * seg;
    }
    t += seg;
  }
  return dy;
}

// A jump restarts the ballistic speed from what the pushes still add: an upward push only as far as it still lifts the
// avatar, a downward one in full. Returns the ballistic speed.
function keepPush(s: VState): number {
  if (s.ve > 0) s.ve = Math.max(0, s.vg + s.ve);
  s.vg = 0;
  return s.ve;
}

// The held window counts from the latest jump's press (for an air jump, the air press, so the hover uses part of it).
// Any held jump key counts. -Infinity: not held.
function heldUntil(s: VState, pressed: boolean): number {
  return pressed ? s.consumedT + JUMP_HOLD_TIME : -Infinity;
}

// Advances the model by `time` (s) in steps of the frame's length, on `slope` (src/slope.ts). A landing that stuns
// stuns from its step on the next tick, unless a push launches the avatar (`pushLaunched`) by then: scenes run in
// parallel, so a bounce pad's push reaches this scene a tick after the pad's scene saw the avatar, which can be after
// the landing it fired ahead of. A push that reaches it later comes after the stun has started. The horizontal model
// reads the stun on the landing tick, before it is set, so the stun stops the move from the tick after.
export function vadvance(
  s: VState, pressed: boolean, running: boolean, onGround: boolean, noGravity: boolean, time: number,
  slope: Slope = NO_SLOPE, pushLaunched = false,
) {
  if (s.stunLandT !== NEVER) {
    if (!pushLaunched) s.stunEndT = s.stunLandT + landingStunTime;
    s.stunLandT = NEVER;
  }
  const n = stepsFor(time);
  // the tick that finds the ground after the air (see vstep's glide close)
  const touchdown = onGround && !s.groundedLast;
  for (let k = 0; k < n; k++) {
    vstep(s, pressed, running, onGround, touchdown && onGround, noGravity, time / n, slope);
    if (s.launched) onGround = false;
  }
}

// On the ground, or on a steep face, the model stands where the avatar stands, at `y`, unless it rises.
export function standOnGround(s: VState, onGround: boolean, slope: Slope, y: number) {
  if ((onGround || slope.angle > 0) && s.vy <= 0) s.y = y;
}

// On a tick the engine moved the avatar itself (engineDriven), the model is where it put the feet, at `feetY`, on the
// ground or in the air, rising or not: its height from before the move no longer holds, nor does the ground under the
// grounded state held from before it (updateVerticalVelocity). Its speeds, the pushes and the jump, air jump and glider
// state go on.
export function placeModel(s: VState, feetY: number) {
  s.y = feetY;
}

// After the steps of a tick the engine moved the avatar itself, with the grounded state held at `grounded` and the casts
// finding the ground under it or not (`castGrounded`). Left on the ground the casts find (a carry, a move onto the
// ground), the stun's top is the ground the steps stood on. Otherwise no drop from before the move, nor from where it
// left the avatar, stuns: only one from above that. Returns whether the hold leaves the avatar off the ground, where the
// next tick does not take it as on the ground the tick before, so no ground snap pulls it down to the ground below.
export function endEngineMove(s: VState, grounded: boolean, castGrounded: boolean): boolean {
  if (!grounded || !castGrounded) s.topY = -Infinity;
  return grounded && !castGrounded;
}

function applyJumpAndGravity(noGravity: boolean) {
  const pressed = inputSystem.isPressed(InputAction.IA_JUMP);
  const running = inputSystem.isPressed(InputAction.IA_MODIFIER) && (
    inputSystem.isPressed(InputAction.IA_FORWARD) || inputSystem.isPressed(InputAction.IA_BACKWARD)
    || inputSystem.isPressed(InputAction.IA_LEFT) || inputSystem.isPressed(InputAction.IA_RIGHT)
    || Vector3.lengthSquared(movementAxis) > 0);

  if (horizontalResync) resyncVertical(vstate, prevActualVelocity.y);
  handOver(vstate, groundDistance);

  vstate.ground = groundDistance < Infinity ? playerPosition.y - Math.max(0, groundDistance) : -Infinity;
  vstate.rayGround = rayGroundHeight(playerPosition.y, groundRayDistance, groundRayNormal);
  // While the model hovers above the ground in an air jump, the avatar reaching the ground on a late reply is not a
  // landing.
  if (grounded && vstate.airLaunchT !== NEVER && vstate.t < vstate.airLaunchT - EPS && vstate.y > vstate.ground
    && !pushLaunched) {
    setGrounded(false);
  }
  const onGround = grounded;
  if (engineDriven) placeModel(vstate, playerPosition.y);
  else standOnGround(vstate, onGround, slope, playerPosition.y - Math.max(0, groundDistance));
  slideResync(vstate, slope, prevActualVelocity.y);
  // in the air the stun's top is the avatar's highest point since the ground (above where the engine placed it), or its
  // height while gliding
  if (onGround && !noGravity) placedY = -Infinity;
  else if (!onGround) vstate.topY = vstate.prop === GlideProp.GLIDING ? playerPosition.y : playerPosition.y > placedY ? Math.max(vstate.topY, playerPosition.y) : vstate.topY;
  vstate.launched = false;
  vstate.airLaunched = false;
  // the steps up to the end of this frame run on the previous tick's keys
  const replyVy = verticalTick(
    vstate, prevExternalVelocity.y, onGround, pushLaunched, prevJumpPressed, prevRunning, noGravity, tickAdvance, tickTime,
    slope,
  );
  // a push launch ends once the avatar no longer rises
  if (pushLaunched && vstate.vy + vstate.ve + legacyVerticalSpeed() <= 0) pushLaunched = false;
  if (vstate.launched) {
    jumpStartHeight = playerPosition.y;
    setGrounded(false);
  }
  if (vstate.airLaunched) {
    jumpStartHeight = playerPosition.y;
  }

  // a press is due on the first step after this frame
  if (pressed && !jumpWasPressed) {
    vstate.triggerT = vstate.t;
    // the frames of this tick before the current one
    vstate.pressBack = Math.max(0, tickAdvance - frameTime);
  }
  jumpWasPressed = pressed;
  prevJumpPressed = pressed;
  prevRunning = running;

  glideProp = vstate.prop;
  isGliding = vstate.prop === GlideProp.GLIDING;
  isDoubleJump = vstate.airLaunchT !== NEVER && vstate.glideOpenT < vstate.airPressT;
  if (vstate.vy <= 0 || isGliding) jumpStartHeight = undefined;

  velocity.y = replyVy;
}

// The engine applied a velocity other than the last reply (horizontalResync): the model goes on from the vertical speed
// the avatar moved at (`actualVy`), with no push and no slide to carry onto a steep face.
export function resyncVertical(s: VState, actualVy: number) {
  s.vy = actualVy;
  s.vg = Math.min(0, s.vy);
  s.ve = 0;
  s.slid = NaN;
  s.slideH = 0;
}

// One tick of the vertical model: takes the engine's push, summed over the engine's frame `pushTime`, runs the steps
// over `time`, and returns the vertical speed to reply. A push is added before the steps, so they carry it and the
// reply sends what they moved. On the ground a push that does not launch the avatar (`pushLaunched`) is the ground's to
// stop, except on the tick a jump leaves the ground: that tick takes it after its steps, and the reply sends it as it
// is. On a steep face, where the avatar counts as on the ground, the pushes' vertical speed stops unless a push
// launches the avatar or an air jump holds the height, which leaves the face; their steady force up, like gravity, acts
// along the face (ownMove). A jump that leaves the face takes the part of the tick's push that arrives at once after
// its steps, as a jump off the ground takes the push. On a steep face the reply also sends the slide's horizontal
// velocity (s.sx, s.sz: slopeReply).
export function verticalTick(
  s: VState, push: number, onGround: boolean, pushLaunched: boolean, pressed: boolean, running: boolean,
  noGravity: boolean, time: number, pushTime: number, slope: Slope = NO_SLOPE,
): number {
  const pushFirst = !onGround || pushLaunched;
  const faceStops = slope.angle > 0 && !pushLaunched && s.vy <= 0 && !airJumpHolds(s);
  // the part of the push that arrives at once, which a steep face stops
  const atOnce = pushFirst ? takePush(s, push, onGround, noGravity ? 0 : G, pushTime) : 0;
  if (!pushFirst) s.va = 0;
  if (faceStops) s.ve = 0;
  vadvance(s, pressed, running, onGround, noGravity, time, slope, pushLaunched);
  let latePush = 0;
  if (s.launched && (!pushFirst || faceStops)) {
    // a jump off the ground, or off a steep face within the coyote time, takes the tick's push after its steps
    const ve = s.ve;
    if (pushFirst) addPush(s, atOnce);
    else takePush(s, push, false);
    latePush = s.ve - ve;
  }
  return slopeReply(s, slope, replyOwnSpeed(s), replyPushSpeed(s)) + latePush;
}

// ---------------------------------------------------------------- a steep face (src/slope.ts)
const sinOf = (slope: Slope) => Math.sin(slope.angle * Math.PI / 180);
const cosOf = (slope: Slope) => Math.cos(slope.angle * Math.PI / 180);

// Stuck on a steep face counts as ground, except while an air jump holds the height, which keeps the avatar still, up to
// its launch; after the launch it counts again, so a fall into a pit of steep faces lands there.
function stuckGround(s: VState, slope: Slope): boolean {
  return slope.stuck && !airJumpHolds(s);
}

// Before a tick's steps, or before a step: an air jump has not launched by the last step run (s.t0), so it holds the
// height over the steps to come up to the one it launches on.
function airJumpHolds(s: VState): boolean {
  return s.airLaunchT !== NEVER && s.t0 < s.airLaunchT - EPS;
}

// Down a steep face the model's own vertical speed is the avatar's slide, the vertical part of its speed down the face;
// the face stops the pushes' speed (s.ve) unless a push launches the avatar (verticalTick), which then goes on as in
// the air. The first tick on the face turns the fall down the face at its speed, with the horizontal speed of a slide
// down a face that ended at most SLIDE_CARRY_TIME before. Later ticks take what the avatar moved at (`actualVy`) short
// of what the last reply would move it at (s.slid) into the slide, so a slide the faces hold back gathers no speed, and
// a move that collide-and-slide turns up or down the face gives it none; after a tick that held the stuck avatar, the
// press it moved at starts the slide. After the engine took the move over (resyncVertical), the slide takes what the
// avatar moved at. Not while the avatar rises, or an air jump holds the height.
export function slideResync(s: VState, slope: Slope, actualVy: number) {
  if (slope.angle === 0 || s.vy > 0 || airJumpHolds(s) || stuckGround(s, slope)) return;
  const sin = sinOf(slope);
  const carried = s.t - s.slideEndT <= SLIDE_CARRY_TIME + EPS ? s.slideH : 0;
  s.vy = slope.entered ? -Math.hypot(s.vy, carried) * sin
    : Math.min(0, Number.isNaN(s.slid) ? actualVy : s.vy + actualVy - s.slid);
  s.vg = s.vy;
}

// The vertical speed to send on a steep face for the player's own part `own` and the pushes' part `push` (that of a
// push that launches the avatar). Sliding, the reply moves the avatar down the face at the speed whose vertical part is
// `own`: it sends `own` and the pushes' part as they are, and the slide's horizontal velocity down the face (s.sx,
// s.sz), so collide-and-slide leaves the slide as it is, and on the tick past the face's edge the avatar leaves it
// along the face. Stuck, the reply presses down the face at STUCK_PRESS_SPEED on top. Not while the avatar rises or
// a jump launches; while an air jump holds the height, the own speed is 0, and nothing goes along the face.
function slopeReply(s: VState, slope: Slope, own: number, push: number): number {
  s.sx = 0;
  s.sz = 0;
  s.press = 0;
  if (slope.angle === 0 || s.launched || s.airLaunched || s.vy > 0) return own + push;
  const sin = sinOf(slope);
  const cos = cosOf(slope);
  let along: number;
  if (stuckGround(s, slope)) {
    s.press = STUCK_PRESS_SPEED;
    along = s.press;
  } else {
    along = -own / sin;
    s.slideH = -s.vy * cos / sin;
    s.slideEndT = s.t;
  }
  // the face's normal points down the face horizontally
  const h = Math.hypot(slope.normal.x, slope.normal.z);
  if (h > 1e-6) {
    s.sx = along * cos * slope.normal.x / h;
    s.sz = along * cos * slope.normal.z / h;
  }
  return own + push - s.press * sin;
}

// Records in s.slid the vertical speed that a reply of (`x`, `y`, `z`) on a steep face moves the avatar at, less the
// stuck press: collide-and-slide takes off the part of the reply into the face (intoFace). The press runs along the
// face. The scene records the whole velocity it publishes (recordSlideReply).
export function expectSlide(s: VState, slope: Slope, x: number, y: number, z: number) {
  if (slope.angle === 0) {
    s.slid = NaN;
    return;
  }
  const n = slope.normal;
  s.slid = y + s.press * sinOf(slope) - intoFace(x, y, z, n) * n.y;
}

// Adds a tick's vertical push to the pushes' speed. On the ground, the ground stops the fall first, as the tick's ground
// step would, so a pad launches the avatar alike whatever speed it landed at. The cap is on the rise the pushes give over
// gravity's part, which a long airtime under a steady force grows.
// The engine sums impulses and forces * frame into one push, over its frame `time`. Up to gravity `g` over that frame, an
// upward push acts across the steps against gravity (s.va, the force it stands for), and only the rest arrives at once: a
// force that balances gravity holds the speed at any frame rate, where arriving at once it would rise and fade a little
// on every tick. Returns the part that arrives at once.
function takePush(s: VState, push: number, onGround: boolean, g = 0, time = 0): number {
  if (onGround && s.vy <= 0) {
    s.ve = Math.max(0, s.vg + s.ve);
    s.vg = 0;
  }
  const held = time > 0 ? Math.min(Math.max(0, push), g * time) : 0;
  s.va = time > 0 ? held / time : 0;
  addPush(s, push - held);
  return push - held;
}

// Adds `dv` to the pushes' speed, within the cap.
function addPush(s: VState, dv: number) {
  s.ve = Math.max(-MAX_EXTERNAL_SPEED, Math.min(MAX_EXTERNAL_SPEED - s.vg, s.ve + dv));
}

// The vertical speed the reply sends is the player's own part and the pushes' part. The own part carries the model's own
// vertical travel over its last step as a velocity over that step, or over the frame when the step is shorter, so the
// engine integrates the model's height whatever the frame length. A launch, and an air jump's hold and launch, are sent
// as they are. The pushes' travel over the step goes the same way.
function replyOwnSpeed(s: VState): number {
  const airJump = s.airLaunched || (s.airLaunchT !== NEVER && s.t < s.airLaunchT - EPS);
  if (frameTime > 0 && !airJump && !s.launched && (s.vy !== 0 || s.airLaunchT !== NEVER)) {
    return (s.yo - s.yo0) / replyStep(s);
  }
  return s.vy;
}
function replyPushSpeed(s: VState): number {
  const step = replyStep(s);
  return step > 0 ? (s.ye - s.ye0) / step : s.ve;
}
const replyStep = (s: VState) => Math.max(s.t - s.t0, frameTime);
// NEVER: no air jump.
export function airLaunchTime(): number { return vstate.airLaunchT; }
// Before the model lands, landingStuns() tells whether that landing will stun. Once landed it is false,
// because the top is then the ground.
export function stunEndTime(): number { return vstate.stunEndT; }
export function stunned(s: VState = vstate): boolean { return s.t0 < s.stunEndT - EPS; }
export function jumpCount(): number { return vstate.jumpCount; }
// A landing this tick stuns unless a push launches the avatar first (vadvance).
export function stunPending(s: VState = vstate): boolean { return s.stunLandT !== NEVER; }
export function landingStuns(): boolean {
  return landingStunTime > 0 && vstate.topY - vstate.ground > LANDING_STUN_DROP;
}
// The vertical speed the animation reads, for a reply of `reply`: the reply's, or on a steep face the model's own.
// Stuck there, the model stands still while the reply presses down the face (slopeReply).
export function animationVerticalSpeed(reply: number, s: VState = vstate, face: Slope = slope): number {
  return face.angle > 0 ? s.vy + s.ve : reply;
}
// The horizontal velocity this tick's reply sends along the steep face (slopeReply), which the horizontal reply adds.
export function slideVelocity(): { x: number, z: number } {
  slideOut.x = vstate.sx;
  slideOut.z = vstate.sz;
  return slideOut;
}
const slideOut = { x: 0, z: 0 };
// Records what the published velocity `v` moves the avatar at down the steep face (expectSlide).
export function recordSlideReply(v: Vector3) {
  expectSlide(vstate, slope, v.x, v.y, v.z);
}
// Height the engine last moved the avatar to itself (a placement, a timed move's frame, a carry), while it has not
// touched the ground since (a landing stun's top ignores heights up to it).
var placedY = -Infinity;

// An upward push stronger than gravity is meant to lift the avatar, so like a jump it leaves the ground rather than being
// snapped back down. A weaker one (externalVelocity is summed over the tick, so a force shows up as force * tickTime)
// stays on the ground. The launch lasts until the avatar no longer rises, or until it lands: the ground casts find the
// ground after they lost it at least once since the push. The landing reads the casts, not `grounded`, which the push
// tick sets false: a weak push would otherwise read as a landing on the next tick.
var pushLaunched = false;
// the ground casts have lost the ground since the push
var pushLeftGround = false;
// Updates the launch for this tick's pushes; true when a push launches the avatar on this tick.
function updatePushLaunch(): boolean {
  if (prevExternalVelocity.y > G * tickTime || legacyLaunches(isGliding)) {
    pushLaunched = true;
    pushLeftGround = !castGrounded;
    return true;
  }
  if (pushLaunched) {
    if (!castGrounded) pushLeftGround = true;
    else if (pushLeftGround) pushLaunched = false;
  }
  return false;
}

// ---------------------------------------------------------------- the ground: step up, ground snap, ground following

// The engine casts only against the scenes that the cast's centre line crosses. This length finds a wall on the next
// scene's edge for a capsule that meets the wall up to about 75 degrees off its normal.
const FWD_CAST_LENGTH = 1.3; // m
// Landing probe: a ray down onto the tread past the face that the forward cast found. It starts above MAX_STEP_HEIGHT,
// so a tread at exactly that height is still hit. It is placed each tick and read on the next one, after the avatar
// has moved by up to LANDING_CAST_SLACK.
const LANDING_CAST_HEIGHT = MAX_STEP_HEIGHT + 0.1;
const LANDING_CAST_INSET = 0.05; // past the riser face, so the probe lands on the tread rather than the riser
const LANDING_CAST_SLACK = 0.4; // m, more than a run moves in one frame at 30 fps
// It reaches below the feet, because treadRise measures from the ground under the avatar, which can be below the feet.
const LANDING_CAST_RANGE = LANDING_CAST_HEIGHT + FWD_CAST_LENGTH * Math.tan(GROUNDED_ANGLE * Math.PI / 180);

// cast fwd (nearest hit)
var fwdDistance: number = Infinity; // capsule travel to the hit
var fwdWalkable: boolean = true;
var fwdNormal: Vector3 = Vector3.Zero();
// cast down onto the tread past the face: height above the feet (-Infinity: no hit) and walkability (false for a probe
// that starts inside a collider)
var landingHeight = -Infinity;
var landingWalkable = false;
var landingCaster: Entity;
// the forward cast's distance the probe read this tick was placed at, and the one it is placed at for the next tick
var landingFrom = 0;
var landingNext = 0;

export function initStepCasts() {
  function initCast(position: Vector3, local: boolean, opts: { direction: Vector3, maxDistance: number, shape: RaycastShape, queryType?: RaycastQueryType }, cb: RaycastSystemCallback): Entity {
    const e = engine.addEntity();
    Transform.create(e, { parent: engine.PlayerEntity, position });

    const raycastData = {
      entity: e,
      opts: {
        queryType: RaycastQueryType.RQT_HIT_FIRST,
        ...opts,
        continuous: true,
        collisionMask: ColliderLayer.CL_PHYSICS,
        includeWorld: true,
      }
    };
    // local directions follow avatar yaw (the cast entity is parented to the
    // player with identity rotation)
    if (local) {
      raycastSystem.registerLocalDirectionRaycast(raycastData, cb);
    } else {
      raycastSystem.registerGlobalDirectionRaycast(raycastData, cb);
    }
    return e;
  }

  initCast({ x: 0, y: 0, z: 0 }, true, { direction: Vector3.Forward(), maxDistance: FWD_CAST_LENGTH, shape: RaycastShape.RS_AVATAR }, (hits) => {
    fwdDistance = Infinity;
    fwdWalkable = true;

    for (const hit of hits.hits) {
      fwdDistance = Math.min(fwdDistance, hit.length);
      fwdWalkable = (hit.normalHit?.y ?? 0) > GROUNDED_ANGLE_Y_LEN;
      Vector3.copyFrom(hit.normalHit ?? VEC3_ZERO, fwdNormal);
    }
  })

  // the parent's yaw turns this forward offset along the facing
  landingCaster = initCast({ x: 0, y: LANDING_CAST_HEIGHT, z: PLAYER_COLLIDER_RADIUS + LANDING_CAST_INSET }, false, { direction: Vector3.Down(), maxDistance: LANDING_CAST_RANGE, shape: RaycastShape.RS_RAY }, (hits) => {
    landingHeight = -Infinity;
    landingWalkable = false;
    for (const hit of hits.hits) {
      const ny = hit.normalHit?.y ?? 0;
      landingHeight = LANDING_CAST_HEIGHT - hit.length;
      landingWalkable = hit.length > 1e-4 && ny >= GROUNDED_ANGLE_Y_LEN;
    }
  })
}

// Moves the landing probe to the face the forward cast found this tick (none: just past the capsule).
function placeLandingProbe() {
  landingFrom = landingNext;
  landingNext = fwdDistance < Infinity ? fwdDistance : 0;
  Transform.getMutable(landingCaster).position.z = PLAYER_COLLIDER_RADIUS + LANDING_CAST_INSET + landingNext;
}

// The tread past the face along the facing: its height above the ground under the feet. NaN: the probe did not read
// past this face; -Infinity: no ground there that the avatar can stand on.
function treadRise(): number {
  if (fwdDistance === Infinity) return NaN;
  const past = landingFrom + LANDING_CAST_INSET - fwdDistance;
  if (past <= 0 || past > LANDING_CAST_INSET + LANDING_CAST_SLACK) return NaN;
  return landingWalkable ? landingHeight + Math.max(0, groundDistance) : -Infinity;
}

function stepAhead(): boolean {
  if (fwdWalkable) return false;
  const rise = treadRise();
  return rise >= MIN_STEP_HEIGHT && rise <= MAX_STEP_HEIGHT + 1e-3;
}

// A face too steep to walk that the capsule touches along the facing (a wall, a steep slope, a riser higher than a
// step): the horizontal unit normal pointing away from it; null if none.
const wallFace = { x: 0, z: 0 };
export function wallContact(): { x: number, z: number } | null {
  if (fwdDistance > WALL_CONTACT_DISTANCE || fwdWalkable || stepping || stepAhead()) return null;
  const h = Math.hypot(fwdNormal.x, fwdNormal.z);
  if (h < 1e-6) return null;
  wallFace.x = fwdNormal.x / h;
  wallFace.z = fwdNormal.z / h;
  return wallFace;
}
const WALL_CONTACT_DISTANCE = 0.02; // m of capsule travel to the face

// A slope ahead too steep to stand on (not a wall or a riser): its horizontal unit normal and the capsule's distance to
// it, or null. Collide-and-slide would slide a move up it, so the horizontal reply stops the move at the face.
const steepFace = { x: 0, z: 0, distance: 0 };
export function steepAhead(): { x: number, z: number, distance: number } | null {
  if (fwdDistance === Infinity || fwdWalkable || fwdNormal.y < 0.05 || stepping || stepAhead()) return null;
  const h = Math.hypot(fwdNormal.x, fwdNormal.z);
  if (h < 1e-6) return null;
  steepFace.x = fwdNormal.x / h;
  steepFace.z = fwdNormal.z / h;
  steepFace.distance = fwdDistance;
  return steepFace;
}

// Step up onto a riser ahead. A fast move plans the climb, so the feet reach the tread as the capsule reaches the face.
// A slow one climbs on contact, so a walk pauses at each riser. The climb holds the grounded state until the feet are on
// the tread, the keys are released, or it stops rising.
var stepping = false;
// feet height the climb is ascending to: the highest tread planned so far
var stepTargetY = 0;
// climb speed: the fastest planned
var stepSpeed = 0;
var prevSteppingY = 0;
// consecutive ticks a climb has not risen (the first one waits for the reply to land)
var stepStalls = 0;
// the tread the latest plan climbs to
var planTargetY = -Infinity;
const facing: Vector3.MutableVector3 = Vector3.create(0, 0, 0);

function stepUp() {
  placeLandingProbe();
  Vector3.rotateToRef(VEC3_FORWARD, playerRotation, facing);
  facing.y = 0;
  Vector3.normalizeToRef(facing, facing);
  const along = velocity.x * facing.x + velocity.z * facing.z;
  const need = along > 0.1 && Vector3.dot(facing, movementAxis) > 0.9 && (grounded || prevGrounded || stepping)
    && jumpStartHeight === undefined ? planStepUp(along) : -Infinity;
  if (stepping) stepStalls = playerPosition.y <= prevSteppingY + 1e-4 ? stepStalls + 1 : 0;
  if (need > -Infinity) {
    if (!stepping) {
      stepping = true;
      stepStalls = 0;
      prevSteppingY = -Infinity;
      stepTargetY = planTargetY;
      stepSpeed = 0;
    }
    stepTargetY = Math.max(stepTargetY, planTargetY);
    stepSpeed = Math.max(stepSpeed, need);
  }
  if (!stepping) return;
  // the climb ends once the ground cast finds the feet on the tread: until then it reads the ground the climb left
  const onTread = playerPosition.y >= stepTargetY - 1e-3 && groundDistance <= GROUNDED_HEIGHT;
  if (Vector3.lengthSquared(movementAxis) === 0 || onTread || stepStalls > 1) {
    stepping = false;
    return;
  }
  prevSteppingY = playerPosition.y;
  // a climb is ground locomotion: no airborne flicker or landing on each riser
  setGrounded(true);
}

// The vertical speed that puts the feet on the tread past the riser ahead in time (-Infinity: nothing to climb yet), at
// `speed` toward it; sets planTargetY.
function planStepUp(speed: number): number {
  if (!stepAhead()) return -Infinity;
  const reach = fwdDistance / speed;
  let climb: number;
  if (speed >= STEP_UP_PLAN_SPEED) {
    // reached later: a later tick plans it
    if (reach > STEP_UP_REACH_TIME) return -Infinity;
    climb = Math.max(reach, oneStep());
  } else {
    if (fwdDistance > WALL_CONTACT_DISTANCE) return -Infinity;
    climb = STEP_UP_TIME;
  }
  planTargetY = playerPosition.y + landingHeight;
  return Math.max(0, landingHeight) / climb;
}

// Ground snap moves down to the capsule's contact, or to the ground under the centre when the capsule only touches a
// face too steep to stand on.
var snapSpeed = 0;
// the reply follows the ground under the centre (groundSpeed)
var followsGround = false;
const SNAP_MIN = 1e-3; // m

function snapDistance(): number {
  if (stepping || !prevGrounded || jumpStartHeight !== undefined || pushLaunched || !centreSupported()) return 0;
  const d = groundNormal.y >= GROUNDED_ANGLE_Y_LEN ? groundDistance : groundRayDistance;
  return d > SNAP_MIN ? d : 0;
}

// The vertical reply on the ground, added to the model's. follow moves (vx, vz) along the ground under the centre, so
// collide-and-slide neither slows a move up a slope nor leaves the slope going down. snap is the ground snap's speed.
export function groundSpeed(vx: number, vz: number): { follow: number, snap: number } {
  groundReply.follow = followsGround ? -(groundRayNormal.x * vx + groundRayNormal.z * vz) / groundRayNormal.y : 0;
  groundReply.snap = snapSpeed;
  return groundReply;
}
const groundReply = { follow: 0, snap: 0 };
