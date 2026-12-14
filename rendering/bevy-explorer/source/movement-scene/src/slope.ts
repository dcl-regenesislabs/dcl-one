// The avatar on a face too steep to stand on (ground.ts, steepAngle and steepNormal). It slides down the face, speeding
// up at g along it (src/vertical.ts), and is in the air for the jump: the jump from the ground waits for the coyote
// time to pass, and the glider does not open. Faces that hold it still (a groove, a corner) leave it stuck, which
// counts as ground.
import { Vector3 } from '@dcl/sdk/math';
import { prevActualVelocity, prevRequestedVelocity } from '.';
import { SLIDE_ANGLE, STUCK_ASK_SPEED, STUCK_HELD, STUCK_SPEED, VEC3_ZERO } from './constants';
import { steepNormal } from './ground';

export type Slope = {
  angle: number; // from the vertical (degrees), of the steep face the avatar rests on; 0: none
  normal: Vector3.MutableVector3; // that face's unit normal; zero: none
  entered: boolean; // the first tick on a steep face
  // held by the faces: over the last frame the avatar moved at most STUCK_SPEED, and at most STUCK_HELD of what that
  // frame asked of it along the face
  stuck: boolean;
  slidePose: boolean; // the slide pose's target: on a face SLIDE_ANGLE or steeper, stuck or not
};

export function noSlope(): Slope {
  return { angle: 0, normal: Vector3.Zero(), entered: false, stuck: false, slidePose: false };
}

// No steep face, for the models' steps that are given none. Nothing writes it: only nextSlope writes a slope, and only
// this tick's (updateSlope).
export const NO_SLOPE: Slope = Object.freeze({ ...noSlope(), normal: Object.freeze(Vector3.Zero()) });

// The slope after a tick that finds the avatar on a face of `angle` (0: none) with the unit normal `normal`, the last
// frame having moved it at `speed` (m/s) where it asked it along the face at `asked` (m/s, alongFace).
export function nextSlope(s: Slope, angle: number, speed: number, normal: Vector3, asked: number) {
  const was = s.angle > 0;
  s.angle = angle;
  Vector3.copyFrom(angle === 0 ? VEC3_ZERO : normal, s.normal);
  s.entered = angle > 0 && !was;
  s.stuck = angle > 0 && asked >= STUCK_ASK_SPEED && speed <= Math.min(STUCK_SPEED, STUCK_HELD * asked);
  s.slidePose = angle >= SLIDE_ANGLE;
}

// The part of a velocity (`x`, `y`, `z`) into a face of unit normal `n`, along the normal (0 or less), which
// collide-and-slide takes off it: it moves the avatar at all of one along the face or away from it.
export function intoFace(x: number, y: number, z: number, n: Vector3): number {
  return Math.min(0, x * n.x + y * n.y + z * n.z);
}

// The speed a velocity `v` moves the avatar at against a face of unit normal `n`, as collide-and-slide moves it, off
// the part into the face (intoFace).
export function alongFace(v: Vector3, n: Vector3): number {
  const into = intoFace(v.x, v.y, v.z, n);
  return Math.hypot(v.x - into * n.x, v.y - into * n.y, v.z - into * n.z);
}

// This tick's slope, for the vertical model, the horizontal reply and the animation.
export const slope: Slope = noSlope();

// `angle`: of the steep face the avatar rests on this tick (ground.ts, steepAngle and steepNormal; 0: none, or the
// avatar is on the ground, climbing a step or pushed up). The move is the engine's report of the last frame, the
// velocity it applied and the one the avatar moved at: the transform the scene is sent changes only once the avatar has
// moved 0.01 m, or turned over 0.0001 rad, from the last one sent, so a slow slide reads there as no move on most ticks.
export function updateSlope(angle: number) {
  nextSlope(slope, angle, Vector3.length(prevActualVelocity), steepNormal,
    angle > 0 ? alongFace(prevRequestedVelocity, steepNormal) : 0);
}
