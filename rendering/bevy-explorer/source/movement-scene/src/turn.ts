// The avatar's turn toward its heading. Its own module so the tests run it without loading the movement model.
import { TURN_SHARE, TURN_STEP } from './constants';

const RAD = Math.PI / 180;
// The part of the gap a step keeps
const KEEP = 1 - TURN_SHARE;
// Steps that bring any gap down to where a step only scales it by KEEP: 60 take an about-turn to 0.003 degrees, and
// a part of a step then lands within 1e-8 degrees of where whole steps lead
const LINEAR_DEPTH = 60;

// Radians the facing moves in one step toward a heading `gap` radians away: TURN_SHARE of the way along the rotation
// between them (a normalized quaternion lerp)
function stepTurn(gap: number): number {
  const f = 1 - KEEP;
  return 2 * Math.atan2(f * Math.sin(gap / 2), 1 - f + f * Math.cos(gap / 2));
}

// The gap (radians) one step before a gap of `gap`: the inverse of a step
function unstep(gap: number): number {
  return gap + 2 * Math.asin(((1 - KEEP) / KEEP) * Math.sin(gap / 2));
}

// The facing after `time` seconds of turning from `orientation` toward `target` (degrees, the signed gap between them
// the turn to make).
//
// Each TURN_STEP the facing moves TURN_SHARE of the way to the heading (stepTurn): a small gap eases out exponentially
// and an about-turn opens at 22.6 degrees a step. A tick runs its whole steps, then the part of a step left over: the
// gap is run down by LINEAR_DEPTH steps to where a step only scales it, scaled by KEEP to the power of the part, and
// run back up by as many inverse steps. Parts of steps so add up exactly to whole steps, a tick of any length turns as
// far as 60 fps does in the same time, and 60 fps itself is one whole step a frame. A share compounded from TURN_SHARE
// for the part would not do: the lerp's share does not add up over a wide gap, so an about-turn at 144 fps would run
// 2 degrees behind 60 fps after 0.1 s, and one share for the whole tick would run 17 degrees ahead at 10 fps.
export function turnToward(orientation: number, target: number, time: number): number {
  const steps = time / TURN_STEP;
  const whole = Math.floor(steps);
  for (let i = 0; i < whole; i++) orientation += stepTurn((target - orientation) * RAD) / RAD;
  const part = steps - whole;
  if (part > 0) {
    let gap = (target - orientation) * RAD;
    for (let i = 0; i < LINEAR_DEPTH; i++) gap -= stepTurn(gap);
    gap *= Math.pow(KEEP, part);
    for (let i = 0; i < LINEAR_DEPTH; i++) gap = unstep(gap);
    orientation = target - gap / RAD;
  }
  return orientation;
}
