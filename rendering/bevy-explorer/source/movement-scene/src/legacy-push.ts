// Legacy pushes: the `vector` of PhysicsCombinedImpulse and PhysicsCombinedForce, under the push rules deployed scenes
// rely on. They keep their own rules, held here apart from the physical model (vertical.ts, horizontal.ts), which takes
// the other pushes:
//  - impulses, and the horizontal part of forces, build a push velocity of their own (`side`) that fades at
//    LEGACY_DRAG per second, LEGACY_DRAG + LEGACY_GROUND_FRICTION on the ground, on every axis and either way, capped at
//    MAX_EXTERNAL_SPEED as a whole vector. Its vertical part is dropped on the ground. The glider leaves it alone.
//  - an upward impulse stops the player's fall and leaves the ground, and near the ground it gives the jumps back.
//  - while a force has a vertical part, and until the rise it gave ends, the vertical speed is taken from the model
//    (`lift`, see handOver): stepped on a fixed tick of LEGACY_TICK, it gains (F - g) * tick while not rising and
//    (F - 4g) * tick while rising, with no fade. Gliding, the force is LEGACY_GLIDE_FORCE times as strong and the speed
//    falls no faster than the glider's sink speed.
// The fixed tick is what makes a force between g and 4g hold the player: the speed steps up and back around 0, which
// drifts slowly up or down depending on the force and on the speed it started from.
import { Vector3 } from '@dcl/sdk/math';
import { GRAVITY, MAX_EXTERNAL_SPEED, MAX_SPEED } from './constants';
import { glidingFallingSpeed } from './parameters';

const G = -GRAVITY.y;
const LEGACY_DRAG = 1.5; // 1/s
const LEGACY_GROUND_FRICTION = 4; // 1/s
const LEGACY_TICK = 0.02; // s
const LEGACY_RISE_GRAVITY = 4; // gravity's factor while the force's speed rises
const LEGACY_GLIDE_FORCE = 1.5;
const LEGACY_JUMP_RESET_DISTANCE = 1; // m above the ground within which an upward impulse gives the jumps back
const STOPPED = 0.01; // m/s, a push velocity this slow stops

const side = Vector3.Zero();
var lift = 0;
var holds = false; // `lift` carries the vertical speed
var held = false; // ... and did on the previous tick, which handOver reads
var jumpRises = false; // ... while the model's own jump rises: `lift` takes only the force, the model its gravity
var modelGravity = false; // the model keeps its gravity this tick (legacyHoldsGravity), so `lift` takes none
// the model's state, from handOver: stepLegacy finds a jump launched on its tick, and moves the model's height with the
// legacy vertical travel, which the model's checks of the height (air jumps, the glider) read
var model: { vy: number, y: number } | undefined;
var clock = 0; // s since the last fixed tick
const force = Vector3.Zero();
var upward = false; // an upward impulse arrived this tick

// The tick's legacy pushes, from AvatarMovementInfo: the impulses summed over the tick, the forces' mean.
export function arriveLegacy(impulse: Vector3 | undefined, meanForce: Vector3 | undefined) {
  Vector3.copyFrom(meanForce ?? Vector3.Zero(), force);
  upward = impulse !== undefined && impulse.y > 0;
  if (impulse !== undefined) {
    Vector3.addToRef(side, impulse, side);
    capSide();
  }
  holds = force.y !== 0 || (holds && lift > 0);
}

// The engine moves the player itself: nothing legacy carries on.
export function resetLegacy() {
  Vector3.copyFrom(Vector3.Zero(), side);
  Vector3.copyFrom(Vector3.Zero(), force);
  lift = 0;
  clock = 0;
  holds = held = jumpRises = modelGravity = false;
  model = undefined;
  upward = false;
}

// The legacy pushes lift the player off the ground this tick, or keep it off.
export function legacyLaunches(gliding: boolean): boolean {
  return upward || (holds && (lift > 0 || force.y * forceScale(gliding) >= G));
}

// `lift` carries the vertical speed this tick: the model runs without gravity. Not while the model's own jump rises,
// which keeps its gravity (and its held-key extension) with the force on top, nor on the ground while `lift` is at rest
// under a force too weak to lift the player.
export function legacyHoldsGravity(s: { vy: number }, grounded: boolean): boolean {
  const carries = holds && !(s.vy > 0) && !(grounded && lift <= 0 && force.y < G);
  modelGravity = !carries;
  return carries;
}

// The legacy vertical speed, on top of the model's.
export function legacyVerticalSpeed(): number {
  return side.y + lift;
}

type ModelSpeeds = { vy: number, vg: number, ve: number, jumpCount: number, y: number };

// Before the model's tick: an upward impulse stops the fall (the model's and `lift`'s) and, near the ground, gives the
// jumps back. While `lift` carries the vertical speed it takes the model's on every tick, but a jump of the model's own
// rises in the model, under its gravity, while `lift` adds the force: together they slow at 4g - F, or less while the
// jump key is held, as gravity and the force would on one speed. When `lift` stops, the model takes the fall it is left
// with.
export function handOver(s: ModelSpeeds, groundDistance: number) {
  model = s;
  if (upward) {
    s.vy = Math.max(0, s.vy);
    s.vg = Math.max(0, s.vg);
    s.ve = Math.max(0, s.ve);
    lift = Math.max(0, lift);
    if (groundDistance <= LEGACY_JUMP_RESET_DISTANCE) s.jumpCount = 0;
  }
  const rises = holds && s.vy > 0;
  // a jump sets the vertical speed: it replaces what `lift` carried
  if (rises && !jumpRises) lift = 0;
  jumpRises = rises;
  if (holds) {
    lift += s.ve;
    s.ve = 0;
    if (!jumpRises) {
      lift += s.vy;
      s.vy = s.vg = 0;
    }
  } else if (held) {
    const fall = Math.min(0, lift);
    s.vy += fall;
    s.vg += fall;
    lift = 0;
  }
  held = holds;
}

// Steps the legacy pushes over the tick `h`, after the models: returns their mean velocity over it, which the reply adds.
export function stepLegacy(h: number, grounded: boolean, gliding: boolean): Vector3 {
  const out = Vector3.Zero();
  let gravity = !modelGravity;
  modelGravity = false;
  if (h <= 0) return out;
  const k = forceScale(gliding && !grounded);
  const drag = grounded ? LEGACY_DRAG + LEGACY_GROUND_FRICTION : LEGACY_DRAG;
  if (grounded) side.y = 0;
  const x = dragStep(side.x, force.x * k, drag, h);
  const y = dragStep(side.y, 0, drag, h);
  const z = dragStep(side.z, force.z * k, drag, h);
  side.x = x.v; side.y = y.v; side.z = z.v;
  capSide();
  if (Vector3.length(side) < STOPPED) Vector3.copyFrom(Vector3.Zero(), side);

  let liftTravel = 0;
  if (holds) {
    const F = force.y * k;
    // a jump launched on this tick sets the vertical speed, replacing what `lift` carried: from this tick on `lift` takes
    // only the force, and the model the gravity
    if (!jumpRises && model !== undefined && model.vy > 0) {
      lift = 0;
      jumpRises = true;
      gravity = false;
    }
    if (grounded && lift <= 0 && F < G) {
      lift = 0;
      clock = (clock + h) % LEGACY_TICK;
    } else {
      if (grounded) lift = Math.max(0, lift);
      liftTravel = tickLift(F, gliding && !grounded, gravity, h);
    }
    holds = force.y !== 0 || lift > 0;
  } else {
    clock = (clock + h) % LEGACY_TICK;
  }

  if (model !== undefined) model.y += y.dy + liftTravel;
  out.x = x.dy / h;
  out.y = (y.dy + liftTravel) / h;
  out.z = z.dy / h;
  return out;
}

function forceScale(gliding: boolean): number {
  return gliding ? LEGACY_GLIDE_FORCE : 1;
}

function capSide() {
  const speed = Vector3.length(side);
  if (speed > MAX_EXTERNAL_SPEED) Vector3.scaleToRef(side, MAX_EXTERNAL_SPEED / speed, side);
}

// `lift` over `h` on the fixed tick: it holds between ticks and steps at each one, under the force and, with `gravity`,
// gravity. Returns the height moved.
function tickLift(F: number, gliding: boolean, gravity: boolean, h: number): number {
  let dy = 0, left = h;
  while (left > 1e-9) {
    const toTick = LEGACY_TICK - clock;
    if (toTick > left) {
      dy += lift * left;
      clock += left;
      break;
    }
    dy += lift * toTick;
    left -= toTick;
    clock = 0;
    lift += (F - (gravity ? G * (lift > 0 ? LEGACY_RISE_GRAVITY : 1) : 0)) * LEGACY_TICK;
    // the reply sends at most MAX_SPEED vertically: past it `lift` would build speed the player never moves at
    lift = Math.max(-MAX_SPEED, Math.min(MAX_SPEED, lift));
    if (gliding) lift = Math.max(lift, -glidingFallingSpeed);
  }
  return dy;
}

// Linear drag `k` with a steady acceleration `a` over `h`, exactly: the speed at the end and the distance moved.
function dragStep(v: number, a: number, k: number, h: number): { v: number, dy: number } {
  const e = Math.exp(-k * h);
  const terminal = a / k;
  return { v: terminal + (v - terminal) * e, dy: terminal * h + (v - terminal) * (1 - e) / k };
}
