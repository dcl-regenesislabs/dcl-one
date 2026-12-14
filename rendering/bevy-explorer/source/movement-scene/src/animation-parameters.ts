// The avatar animator's parameters (character-animator.ts) from the movement model, updated once per tick, and the
// rules that read them. index.ts feeds it the model's state and plays the animator; the tests drive the same wiring.
import { Animator, dominant, Params, Tree, treeLength } from './animator';
import { CHARACTER_ANIMATOR, LOCOMOTION, MOVEMENT_TREE, SLIDE, SLIDE_LEADS } from './character-animator';
import { GlideProp } from './glide-prop';
import { moveTowards } from './math';
import { settings } from './settings';
import { Slope } from './slope';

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
// The slide blend eases toward 1 while the slide pose is the slope's target (src/slope.ts), and back to 0, at
// SLIDE_BLEND_RATE per second.
const SLIDE_BLEND_RATE = 7;
// A slide blend that falls to SLIDE_BLEND_SNAP or less is 0. Only on the way down: rising, frames of
// SLIDE_BLEND_SNAP / SLIDE_BLEND_RATE (1/700 s) or shorter would hold it at 0.
const SLIDE_BLEND_SNAP = 0.01;
// The cross-fade (s) between a fall state's loop and the slide: the time the slide blend takes over its whole range.
export const SLIDE_FADE = 1 / SLIDE_BLEND_RATE;
// A fall state's clip turns to the slide once the slide blend reaches SLIDE_IN, and back to the fall loop once it drops
// below SLIDE_OUT. A contact with the face that comes and goes each tick moves the blend by 0.12 a tick at 60 fps,
// across SLIDE_LEADS (character-animator.ts) and back: between the two the clip stays, so such a contact keeps one clip
// instead of a new cross-fade each tick.
export const SLIDE_IN = 0.6;
const SLIDE_OUT = 0.4;
// Horizontal speed (m/s) above which a move the engine makes itself jogs, and above which it runs.
export const ENGINE_JOG_SPEED = 4;
export const ENGINE_RUN_SPEED = 9.5;

// The movement model's state at the end of a tick, as the animation reads it.
export type ModelState = {
  gait: Gait; // the gait the keys ask for, idle without movement input
  horizontalSpeed: number; // m/s, of the move alone: a scene's push does not change the gait
  // m/s, the horizontal speed of a move the engine makes itself (a timed movePlayerTo), while it makes it: no key is held,
  // so its gait (engineMoveGait) and its speed take the place of the keys'
  engineMoveSpeed?: number;
  // m/s: of the published velocity, or on a steep face the model's own, as the reply of a stuck avatar presses down
  // the face (src/vertical.ts, animationVerticalSpeed)
  verticalSpeed: number;
  grounded: boolean;
  jumpCount: number; // jumps since the ground, as the model counts them
  isDoubleJump: boolean; // from an air jump's press until the landing or a glide
  jumpStartHeight: number | undefined; // defined while a jump rises
  glideProp: GlideProp;
  stunned: boolean; // stunned, or the landing the model is about to count stuns
  slope: Slope; // the face too steep to stand on the avatar rests on (src/slope.ts)
};

export type AnimationTick = {
  params: Params;
  // not IsGrounded: a jump rises, or the avatar is off the ground other than stuck on a steep face. It gates the landing
  // sound and holds an emote back.
  jumpingOrFalling: boolean;
  newJump: boolean; // a jump launched on this tick
  locomotion: LocomotionClip; // the clip the Movement state plays on this tick
  gait: Gait; // the gait the animation plays: the keys', or that of a move the engine makes
};

// The clip that a state whose clip the scene picks (Movement, the fall states) plays on this tick.
// playbackTime (s of the clip): where the clip starts, set only on the tick it takes over from another clip of the
// state's tree. transitionSeconds: the cross-fade into the clip when it takes over from the last tick's.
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
  // The gait phase the last stop left off at, moved on while Idle plays; the next start from Idle opens after the next
  // point where the feet pass (nextFeetPass). Before the first stop, 0.
  private stoppedPhase = 0;
  // Whether the avatar moved under its keys last tick, and whether the current stop started on Walk.
  private prevMoving = false;
  private stopFromWalk = false;
  // Slide blend: 0 the fall, 1 the slide.
  slideBlend = 0;
  // The fall loop the current fall state started on, and the clip it played last tick.
  private fall: string | undefined = undefined;
  private prevFall: string | undefined = undefined;

  constructor(private readonly random: () => number = () => Math.random()) {}

  // The parameters of this tick of `dt` s. `played`: the engine's last report, which this frame advances by
  // `stepTime` s.
  update(m: ModelState, dt: number, played?: PlayedClip, stepTime = dt): AnimationTick {
    const inAir = m.jumpStartHeight !== undefined || !m.grounded;
    const newJump = m.jumpStartHeight !== undefined && this.prevJumpStartHeight === undefined;
    this.prevJumpStartHeight = m.jumpStartHeight;

    const gait = m.engineMoveSpeed === undefined ? m.gait : engineMoveGait(m.engineMoveSpeed);
    const horizontalSpeed = m.engineMoveSpeed ?? m.horizontalSpeed;
    this.updateMoveBlend(gait, horizontalSpeed, dt);
    const { jumps, trigger } = countJumps(this.jumps, m.jumpCount, m.isDoubleJump, m.jumpStartHeight, newJump);
    this.jumps = jumps;
    // drawn only for the air jump, the one state that reads it
    if (trigger && jumps > 1) this.jumpVariation = this.random() < 0.5 ? 0 : 1;
    const startGliding = m.glideProp === GlideProp.OPENING && this.prevGlideProp !== GlideProp.OPENING;
    this.prevGlideProp = m.glideProp;
    const slope = slopeContact(m.slope, m.jumpStartHeight !== undefined);
    this.slideBlend = nextSlideBlend(this.slideBlend, slope.sliding, dt);
    const isGrounded = animationGrounded(!inAir, slope.onSteepSlope, slope.stuck);

    const params: Params = {
      MovementBlend: this.moveBlend,
      Jump: trigger,
      JumpCount: jumps,
      JumpVariation: this.jumpVariation,
      IsGrounded: isGrounded,
      IsFalling: !isGrounded && m.verticalSpeed < FALLING_SPEED,
      IsLongFall: !isGrounded && m.verticalSpeed < LONG_FALLING_SPEED,
      SlideBlend: this.slideBlend,
      IsStunned: m.stunned,
      StartGliding: startGliding,
      IsGliding: gliderOpen(m.glideProp),
    };
    const moving = gait !== 'idle' && horizontalSpeed > 0;
    // A stop starts on Walk when Walk played on the tick before the move ended and the move ended with its input; moving
    // again ends it. A move cut to zero with input held (a wall, a steep slope ahead) is left to the blend.
    if (moving) this.stopFromWalk = false;
    else if (this.prevMoving && gait === 'idle') this.stopFromWalk = this.prevLocomotion === LOCOMOTION.walk;
    this.prevMoving = moving;
    const { src, speed } = locomotionClip(this.moveBlend, moving, gait, horizontalSpeed, this.stopFromWalk);
    const locomotion: LocomotionClip = {
      src, speed, playbackTime: this.locomotionSeek(src, played, stepTime, dt),
      transitionSeconds: this.stopFromWalk && src === LOCOMOTION.idle ? settings.transWalkStop : settings.transLocomotion,
    };
    this.prevLocomotion = src;
    return { params, jumpingOrFalling: !isGrounded, newJump, locomotion, gait };
  }

  // Where this tick's locomotion clip starts. A gait clip that gives way to Idle records its gait phase, and the next
  // gait clip to follow Idle opens past the first point after it where the feet pass; between gaits, gaitClipSeek. While
  // Idle plays, the recorded phase moves on at Idle's rate, as the tree's shared normalized time does with Idle leading.
  private locomotionSeek(src: string, played: PlayedClip | undefined, stepTime: number, dt: number): number | undefined {
    const prev = this.prevLocomotion;
    if (prev !== undefined && GAIT_CLIPS.includes(prev) && src === LOCOMOTION.idle) {
      const phase = playedPhase(prev, played, stepTime);
      if (phase !== undefined) this.stoppedPhase = toGaitPhase(prev, phase);
    } else if (prev === LOCOMOTION.idle && src === LOCOMOTION.idle) {
      this.stoppedPhase = (this.stoppedPhase + dt / CHARACTER_ANIMATOR.clips[LOCOMOTION.idle].length) % 1;
    }
    if (prev === LOCOMOTION.idle && GAIT_CLIPS.includes(src)) {
      return fromGaitPhase(src, nextFeetPass(this.stoppedPhase) + START_PAST_FEET_PASS);
    }
    return gaitClipSeek(src, prev, played, stepTime);
  }

  // The clip a fall state (Down, Long Fall) plays on this tick, after the animator's update with these parameters;
  // `entered`: the state started on it. The renderer plays one clip at a time: the fall loop, or the slide that the
  // slide blend weighs against it. Long Fall's tree holds both, the slide at SlideBlend 1; Down's tree holds the fall
  // loops alone, and the scene puts the slide over it the same way. The fall loop is the clip the state starts on with
  // no slide (Down's tier is picked when the state starts). The state starts on the clip the slide blend leads (the
  // slide at SLIDE_LEADS or more); then the slide takes over at SLIDE_IN and gives way below SLIDE_OUT, each
  // cross-fading over SLIDE_FADE from the normalized time of the clip it replaces, as a blend tree's children share
  // their normalized time. On the tick the state starts, its transition sets the start and the cross-fade (index.ts).
  fallClip(state: string, entered: boolean, p: Params, played?: PlayedClip, stepTime = 0): LocomotionClip {
    if (entered || this.fall === undefined) {
      this.fall = dominant(fallTree(state), { ...p, SlideBlend: 0 }).clip;
      this.prevFall = undefined;
    }
    const blend = Number(p.SlideBlend ?? 0);
    const prev = this.prevFall;
    const src = blend >= SLIDE_IN ? SLIDE : blend < SLIDE_OUT ? this.fall : prev ?? (blend >= SLIDE_LEADS ? SLIDE : this.fall);
    this.prevFall = src;
    const playbackTime = prev !== undefined && src !== prev ? sharedPhaseSeek(src, prev, played, stepTime) : undefined;
    return { src, speed: 1, playbackTime, transitionSeconds: SLIDE_FADE };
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

// The gait of a move the engine makes itself (a timed movePlayerTo), from its horizontal speed: no key is held to ask
// for one. A move with no horizontal speed, one straight up or down, stands.
export function engineMoveGait(horizontalSpeed: number): Gait {
  return horizontalSpeed > ENGINE_RUN_SPEED ? 'run'
    : horizontalSpeed > ENGINE_JOG_SPEED ? 'jog'
    : horizontalSpeed > 0 ? 'walk'
    : 'idle';
}

function gaitIndex(gait: Gait): number {
  return gait === 'walk' ? 1 : gait === 'jog' ? 2 : gait === 'run' ? 3 : 0;
}

// The ground speed at which the movement blend reaches the gait's index; 0 for idle.
function gaitClipSpeed(gait: Gait): number {
  return [0, WALK_CLIP_SPEED, JOG_CLIP_SPEED, RUN_CLIP_SPEED][gaitIndex(gait)];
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
export function locomotionClip(
  moveBlend: number, moving: boolean, gait: Gait, horizontalSpeed: number, stopFromWalk = false,
): { src: string; speed: number } {
  const p = { MovementBlend: moveBlend };
  let { clip } = dominant(MOVEMENT_TREE, p);
  if (moving && clip === LOCOMOTION.idle) clip = LOCOMOTION.walk;
  // A stop that starts on Walk goes to Idle at once (settings.transWalkStop), not at a blend of 0.5.
  if (stopFromWalk && clip === LOCOMOTION.walk) clip = LOCOMOTION.idle;
  const treeRate = CHARACTER_ANIMATOR.clips[clip].length / treeLength(MOVEMENT_TREE, p, CHARACTER_ANIMATOR);
  const raised = gait === 'idle' ? 1 : Math.max(1, horizontalSpeed / gaitClipSpeed(gait));
  return { src: clip, speed: treeRate * raised };
}

const GAIT_CLIPS: string[] = [LOCOMOTION.walk, LOCOMOTION.jog, LOCOMOTION.run];

// Where a gait's clip (walk, jog, run) starts when it takes over from another gait's: at the gait phase the engine plays
// the clip it replaces at, this frame's step included, as the tree's children share their normalized time; Run's
// offset (GAIT_PHASE_OFFSET) lines its feet up with the others'. The engine's report counts only while it is of the
// replaced clip: a report of another clip (the landing the Movement state started from) has another clip's time.
// Undefined for a switch from or to Idle (a start from Idle takes up the last stop's phase, locomotionSeek); the tick
// the Movement state starts takes its transition's start (index.ts).
function gaitClipSeek(src: string, prev: string | undefined, played: PlayedClip | undefined, stepTime: number): number | undefined {
  if (src === prev || !GAIT_CLIPS.includes(src) || prev === undefined || !GAIT_CLIPS.includes(prev)) return undefined;
  const phase = playedPhase(prev, played, stepTime);
  return phase === undefined ? undefined : fromGaitPhase(src, toGaitPhase(prev, phase));
}

// Where each gait clip puts its feet down against Walk and Jog, in normalized time: Run's land 0.07 to 0.09 of a
// cycle earlier (foot contact and furthest reach measured from the clips).
const GAIT_PHASE_OFFSET: Record<string, number> = { [LOCOMOTION.run]: -0.08 };
const wrap01 = (x: number) => ((x % 1) + 1) % 1;
// Where Walk's feet pass each other, in the gait phase: the right foot planted, then the left (measured from the clip).
// A start from Idle opens its stride from there, on the foot after the one the last stop left planted.
const FEET_PASS = [0.286, 0.784];
const nextFeetPass = (phase: number) => FEET_PASS.find((p) => p >= phase) ?? FEET_PASS[0];
// How far past that point (in the gait phase) a start from Idle opens: half way to the widest stance, which Walk
// reaches at 0.5 and 1.0, so the stride is under way.
const START_PAST_FEET_PASS = 0.107;
// A gait clip's normalized time as the shared gait phase (Walk's), and back.
const toGaitPhase = (clip: string, phase: number) => wrap01(phase - (GAIT_PHASE_OFFSET[clip] ?? 0));
const fromGaitPhase = (clip: string, phase: number) =>
  wrap01(phase + (GAIT_PHASE_OFFSET[clip] ?? 0)) * CHARACTER_ANIMATOR.clips[clip].length;

// Where `src` starts when it takes over from `prev`, a clip of the same tree: at the normalized time the engine plays
// `prev`, this frame's step included. Undefined unless the engine's last report is of `prev`.
function sharedPhaseSeek(src: string, prev: string, played: PlayedClip | undefined, stepTime: number): number | undefined {
  const phase = playedPhase(prev, played, stepTime);
  return phase === undefined ? undefined : phase * CHARACTER_ANIMATOR.clips[src].length;
}

// The normalized time the engine plays `prev` at, this frame's step included. Undefined unless the engine's last report
// is of `prev`.
function playedPhase(prev: string, played: PlayedClip | undefined, stepTime: number): number | undefined {
  if (played === undefined || played.src !== prev || !(played.duration > 0)) return undefined;
  return ((played.playbackTime + stepTime * played.speed) / played.duration) % 1;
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

// The avatar on a face too steep to stand on as the animation reads the model's slope (src/slope.ts): on the face, the
// slide pose's target there, and stuck there. While a jump rises it is on none, so the tick a jump leaves a face the
// avatar was stuck on starts the jump in the air.
export function slopeContact(slope: Slope, rising: boolean): { onSteepSlope: boolean; sliding: boolean; stuck: boolean } {
  const onSteepSlope = slope.angle > 0 && !rising;
  return { onSteepSlope, sliding: onSteepSlope && slope.slidePose, stuck: onSteepSlope && slope.stuck };
}

// The tree that times a fall state, whose clip the scene picks (character-animator.ts: Down, Long Fall).
function fallTree(state: string): Tree {
  const { motion } = CHARACTER_ANIMATOR.states[state];
  if (typeof motion === 'object' && 'scene' in motion && motion.tree !== undefined) return motion.tree;
  throw new Error(`${state}: not a fall state`);
}

// The slide blend after `dt` s: toward 1 while sliding, else toward 0, at SLIDE_BLEND_RATE per second; on the way
// down SLIDE_BLEND_SNAP or less is 0.
export function nextSlideBlend(blend: number, sliding: boolean, dt: number): number {
  const next = moveTowards(blend, sliding ? 1 : 0, SLIDE_BLEND_RATE * dt);
  return !sliding && next <= SLIDE_BLEND_SNAP ? 0 : next;
}

// The animation's IsGrounded: on the ground and not on a steep slope, or stuck on one, where the model stands as on the
// ground.
export function animationGrounded(grounded: boolean, onSteepSlope: boolean, stuck: boolean): boolean {
  return (grounded && !onSteepSlope) || stuck;
}

// What the animation reads of the fall: while a landing's stun waits a tick for a push that launches the avatar first
// (`pending`, vadvance), the vertical speed it read before (`held`), off the ground and stunned, so the hard landing
// starts a tick late and a bounce off the landing never plays it; otherwise the model's.
export function heldFall(
  pending: boolean, held: number, verticalSpeed: number, grounded: boolean, stunned: boolean,
): { verticalSpeed: number; grounded: boolean; stunned: boolean } {
  return pending ? { verticalSpeed: held, grounded: false, stunned: true } : { verticalSpeed, grounded, stunned };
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
