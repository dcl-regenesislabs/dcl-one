// The avatar animator's parameters (character-animator.ts) from the movement model, updated once per tick, and the
// rules that read them. index.ts feeds it the model's state and plays the animator; the tests drive the same wiring.
import { Animator, dominant, Params, treeLength } from './animator';
import { CHARACTER_ANIMATOR, LOCOMOTION, MOVEMENT_TREE } from './character-animator';
import { GlideProp } from './glide-prop';
import { settings } from './settings';

export type Gait = 'idle' | 'walk' | 'jog' | 'run';

// Ground speed (m/s) at which the movement blend reaches each gait's index: the default gait speeds. Fixed per gait, so
// a gait a scene makes faster keeps its index.
export const WALK_CLIP_SPEED = 1.5;
export const JOG_CLIP_SPEED = 8;
export const RUN_CLIP_SPEED = 10;

// The movement blend eases toward its target at MOVE_BLEND_RATE per second, faster when far from it.
const MOVE_BLEND_RATE = 5;
const FALLING_SPEED = -3; // m/s: below it an ungrounded avatar falls
const LONG_FALLING_SPEED = -8; // m/s: below it the fall is a long fall
export const EMOTE_MOVE_BLEND = 0.1; // movement blend above which a requested emote waits

// The movement model's state at the end of a tick, as the animation reads it.
export type ModelState = {
  gait: Gait; // the gait the keys ask for; idle without movement input
  horizontalSpeed: number; // m/s, of the move alone: a scene's push does not change the gait
  verticalSpeed: number; // m/s, of the published velocity
  grounded: boolean;
  jumpCount: number; // jumps since the ground, as the model counts them
  isDoubleJump: boolean; // from an air jump's press until the landing or a glide
  jumpStartHeight: number | undefined; // defined while a jump rises
  glideProp: GlideProp;
  stunned: boolean; // stunned, or the landing the model is about to count stuns
};

export type AnimationTick = {
  params: Params;
  jumpingOrFalling: boolean; // a jump rises or the avatar is off the ground
  newJump: boolean; // a jump launched on this tick
  locomotion: LocomotionClip; // the clip the Movement state plays on this tick
};

// playbackTime (s of the clip): where the clip starts, set only on the tick it takes over from another gait's clip.
// transitionSeconds: the cross-fade into the clip when it takes over from the last tick's (settings.ts).
export type LocomotionClip = { src: string; speed: number; playbackTime?: number; transitionSeconds: number };

// The clip the engine plays, as it last reported it (AvatarMovementInfo.activeAnimationState).
export type PlayedClip = { src: string; speed: number; playbackTime: number; duration: number };

export class AnimationParameters {
  // Movement blend: 0 idle, 1 walk, 2 jog, 3 run, each gait scaled by the horizontal speed over its clip's speed.
  moveBlend = 0;
  // Jumps since the ground the animation has seen; a rise starts a jump state.
  private jumps = 0;
  // Clip variation of the air jump, drawn when one starts: 0 the plain clip, 1 the Right one.
  private jumpVariation = 0;
  // The glider prop last tick: the glide starts when the prop starts opening.
  private prevGlideProp = GlideProp.CLOSED;
  private prevJumpStartHeight: number | undefined = undefined;
  // The locomotion clip of the last tick.
  private prevLocomotion: string | undefined = undefined;

  constructor(private readonly random: () => number = () => Math.random()) {}

  // The parameters of this tick of `dt` s. `played`: the engine's last report, which this frame advances by
  // `stepTime` s.
  update(m: ModelState, dt: number, played?: PlayedClip, stepTime = dt): AnimationTick {
    const jumpingOrFalling = m.jumpStartHeight !== undefined || !m.grounded;
    const newJump = m.jumpStartHeight !== undefined && this.prevJumpStartHeight === undefined;
    this.prevJumpStartHeight = m.jumpStartHeight;

    this.updateMoveBlend(m.gait, m.horizontalSpeed, dt);
    const { jumps, trigger } = countJumps(this.jumps, m.jumpCount, m.isDoubleJump, m.jumpStartHeight, newJump);
    this.jumps = jumps;
    // drawn only for the air jump, the one state that reads it
    if (trigger && jumps > 1) this.jumpVariation = this.random() < 0.5 ? 0 : 1;
    const startGliding = m.glideProp === GlideProp.OPENING && this.prevGlideProp !== GlideProp.OPENING;
    this.prevGlideProp = m.glideProp;

    const params: Params = {
      MovementBlend: this.moveBlend,
      Jump: trigger,
      JumpCount: jumps,
      JumpVariation: this.jumpVariation,
      IsGrounded: !jumpingOrFalling,
      IsFalling: jumpingOrFalling && m.verticalSpeed < FALLING_SPEED,
      IsLongFall: jumpingOrFalling && m.verticalSpeed < LONG_FALLING_SPEED,
      IsStunned: m.stunned,
      StartGliding: startGliding,
      IsGliding: gliderOpen(m.glideProp),
    };
    const moving = m.gait !== 'idle' && m.horizontalSpeed > 0;
    const { src, speed } = locomotionClip(this.moveBlend, moving, m.gait, m.horizontalSpeed);
    const locomotion: LocomotionClip = {
      src, speed, playbackTime: gaitClipSeek(src, this.prevLocomotion, played, stepTime), transitionSeconds: settings.transLocomotion,
    };
    this.prevLocomotion = src;
    return { params, jumpingOrFalling, newJump, locomotion };
  }

  // The movement blend over this tick, on the ground and in the air alike. With no movement input its target is 0
  // whatever the speed.
  private updateMoveBlend(gait: Gait, horizontalSpeed: number, dt: number) {
    const kind = gaitIndex(gait);
    const target = kind === 0 ? 0 : Math.min(1, horizontalSpeed / gaitClipSpeed(gait)) * kind;
    this.moveBlend = moveTowards(this.moveBlend, target, dt * MOVE_BLEND_RATE * Math.max(Math.abs(this.moveBlend - target), 1));
    if (this.moveBlend < 0.01) this.moveBlend = 0;
  }
}

function gaitIndex(gait: Gait): number {
  return gait === 'walk' ? 1 : gait === 'jog' ? 2 : gait === 'run' ? 3 : 0;
}

// The ground speed at which the movement blend reaches the gait's index; 0 for idle.
function gaitClipSpeed(gait: Gait): number {
  return [0, WALK_CLIP_SPEED, JOG_CLIP_SPEED, RUN_CLIP_SPEED][gaitIndex(gait)];
}

function moveTowards(from: number, to: number, maxDelta: number): number {
  return Math.abs(to - from) <= maxDelta ? to : from + Math.sign(to - from) * maxDelta;
}

// The clip the Movement state plays: the locomotion tree's dominant child at the movement blend, the same pick as the
// jump states' tiers, at the rate the tree plays it. The tree's children share their normalized time, so one cycle
// lasts their lengths weighted by the blend.
// Up to the clip speed of the keys' `gait` the blend follows the ground speed and the tree's rate stands. Above it, a
// gait a scene makes faster, the blend stays at the gait's index, and the rate grows by the ground speed over that clip
// speed: a walk of 7.5 m/s plays Walk 5 times as fast.
// An avatar `moving` under its keys plays at least the walk: below a blend of 0.5 (a slow walk, the first ticks of a
// start) the dominant child is Idle, which would stand the avatar still while it moves. The jump tiers start at the
// walk, so the floor keeps the ground and the jump states on one pick.
export function locomotionClip(moveBlend: number, moving: boolean, gait: Gait, horizontalSpeed: number): { src: string; speed: number } {
  const p = { MovementBlend: moveBlend };
  let { clip } = dominant(MOVEMENT_TREE, p);
  if (moving && clip === LOCOMOTION.idle) clip = LOCOMOTION.walk;
  const treeRate = CHARACTER_ANIMATOR.clips[clip].length / treeLength(MOVEMENT_TREE, p, CHARACTER_ANIMATOR);
  const raised = gait === 'idle' ? 1 : Math.max(1, horizontalSpeed / gaitClipSpeed(gait));
  return { src: clip, speed: treeRate * raised };
}

const GAIT_CLIPS: string[] = [LOCOMOTION.walk, LOCOMOTION.jog, LOCOMOTION.run];

// Where a gait's clip (walk, jog, run) starts when it takes over from another gait's: at the normalized time the engine
// plays the clip it replaces, this frame's step included, as the tree's children share their normalized time. The three
// clips put each foot down at nearly the same normalized time (the right at 0.03 to 0.10, the left at 0.53 to 0.60), so
// no clip has an offset. The engine's report counts only while it is of the replaced clip: a report of another clip
// (the landing the Movement state started from) has another clip's time. Undefined for a switch from or to Idle, which
// starts the clip at its first frame; the tick the Movement state starts takes its transition's start (index.ts).
function gaitClipSeek(src: string, prev: string | undefined, played: PlayedClip | undefined, stepTime: number): number | undefined {
  if (src === prev || !GAIT_CLIPS.includes(src) || prev === undefined || !GAIT_CLIPS.includes(prev)) return undefined;
  if (played === undefined || played.src !== prev || !(played.duration > 0)) return undefined;
  const phase = ((played.playbackTime + stepTime * played.speed) / played.duration) % 1;
  return phase * CHARACTER_ANIMATOR.clips[src].length;
}

// A jump starts when the model counts one more jump since the ground, or launches one it has not counted yet. An air
// jump counts from its press. A walk off a ledge counts once the coyote window has passed, because from then on the
// model allows no ground jump, so the fall starts the jump states as a jump does.
// `seen`: the jumps the animation counted last tick. Returns this tick's count and whether a jump state starts.
export function countJumps(
  seen: number, modelJumps: number, isDoubleJump: boolean, jumpStartHeight: number | undefined, newJump: boolean,
): { jumps: number; trigger: boolean } {
  const jumps = Math.max(modelJumps, isDoubleJump ? 2 : jumpStartHeight !== undefined ? 1 : 0);
  return { jumps, trigger: jumps > seen || (newJump && !isDoubleJump) };
}

// The animation's IsGliding: the glider is open from the start of its opening until it starts closing.
export function gliderOpen(prop: GlideProp): boolean {
  return prop === GlideProp.OPENING || prop === GlideProp.GLIDING;
}

// A requested emote waits until the avatar stands: grounded, out of the jump states (the landing until its blend into
// locomotion is over, the hard landing's start until its loop has blended in), and with the movement blend at most
// EMOTE_MOVE_BLEND. A jump state being blended into holds it too, so an emote never cuts into a landing that has
// started.
export function emoteWaits(animator: Animator, jumpingOrFalling: boolean, moveBlend: number): boolean {
  const jumpState = animator.tag === 'Jumping' || CHARACTER_ANIMATOR.states[animator.state].tag === 'Jumping';
  return jumpState || jumpingOrFalling || moveBlend > EMOTE_MOVE_BLEND;
}
