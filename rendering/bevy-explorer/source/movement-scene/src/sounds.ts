// The avatar's movement sounds, the slide's and the glider's opening and closing included: the clips index.ts lists in
// MovementAnimation.sounds on the tick each plays. The engine plays each listed clip once on the avatar's audio bus; the
// field lasts one frame, so a clip is listed only on the tick its event happens.
import { Gait, LocomotionClip, PlayedClip } from './animation-parameters';
import { Pose } from './animator';
import { GLIDER_CLOSE_SOUND_CLIPS, LOCOMOTION, SLIDE } from './character-animator';
import { GlideProp } from './glide-prop';

const SOUNDS = 'assets/sounds/avatar/';
const pool = (name: string, count: number) =>
  Array.from({ length: count }, (_, i) => `${SOUNDS}avatar_footstep_${name}${String(i + 1).padStart(2, '0')}.wav`);
export const JUMP_SOUNDS = pool('jump', 3);
export const LAND_SOUNDS = pool('land', 2);
export const AIR_JUMP_SOUND = `${SOUNDS}avatar_double_jump.mp3`;
export const SLIDE_SOUNDS = pool('slide', 3);
// the glider's sounds, its loops (glider-sound.ts) included
export const GLIDER_SOUNDS = 'assets/sounds/glider/';
export const GLIDER_OPEN_SOUND = `${GLIDER_SOUNDS}Glider_Open.mp3`;
export const GLIDER_CLOSE_SOUND = `${GLIDER_SOUNDS}Glider_Close.mp3`;

// The times (s into each locomotion clip, 60 fps) at which a foot lands: the right foot, then the left. Each lies inside
// its clip, so a looping clip steps evenly.
const frames = (n: number) => n / 60;
export const STEP_MARKS: Record<string, number[]> = {
  [LOCOMOTION.walk]: [frames(1), frames(31)],
  [LOCOMOTION.jog]: [frames(3), frames(23)],
  [LOCOMOTION.run]: [frames(1), frames(17)],
};
// The times (s into the Slide clip, 60 fps) at which the slide scrapes: four to its 40 frames.
export const SLIDE_MARKS = [frames(0), frames(10), frames(20), frames(30)];

// The step sounds of the gait the keys ask for, or the gait a move the engine makes plays, whichever clip the movement
// blend plays, and the least time (s) between two of its steps: a clip a scene speeds up, or a switch of clip on the way
// to the gait, steps no faster. Standing keys take the walk's: the blend eases down through the walk.
type Steps = { sounds: string[]; interval: number };
const WALK_STEPS: Steps = { sounds: pool('walk', 8), interval: 0.37 };
export const STEPS: Record<Gait, Steps> = {
  idle: WALK_STEPS,
  walk: WALK_STEPS,
  jog: { sounds: pool('light', 4), interval: 0.31 },
  run: { sounds: pool('run', 8), interval: 0.25 },
};
// Every clip the sounds play, each once: the scene preloads them (index.ts).
export const SOUND_FILES: string[] = [
  ...new Set([
    ...Object.values(STEPS).flatMap((steps) => steps.sounds),
    ...JUMP_SOUNDS,
    ...LAND_SOUNDS,
    AIR_JUMP_SOUND,
    ...SLIDE_SOUNDS,
    GLIDER_OPEN_SOUND,
    GLIDER_CLOSE_SOUND,
  ]),
];
// A step sounds only above this movement blend: a creep plays the walk without its steps.
const STEP_MOVE_BLEND = 0.1;

// A landing from a drop of at least this height (m) sounds, so stepping off a small curb stays silent.
const LAND_DROP = 0.5;

// One tick of the scene as its sounds read it.
export type SoundTick = {
  // s, the scene's clock: the engine's previousStepTime summed over the ticks, each up to MAX_TICK_TIME. It stands a
  // frame ahead of the `played` report this tick reads: the last previousStepTime covers the engine's frame before this
  // tick, while the report gives the playback from before that frame.
  time: number;
  pose: Pose; // the base layer's pose of this tick
  locomotion: LocomotionClip; // the clip the Movement state plays on this tick
  fall: LocomotionClip | undefined; // the clip a fall state plays on this tick, its loop or the slide; else undefined
  start: number | undefined; // s, the playback time this tick publishes for its clip, when it starts the clip part way
  played: PlayedClip | undefined; // the engine's last report of the clip it plays
  gait: Gait; // the gait the animation plays: the keys', or that of a move the engine makes (AnimationTick.gait)
  moveBlend: number; // the movement blend of this tick
  // not IsGrounded: a jump rises, or the avatar is off the ground other than stuck on a steep face
  jumpingOrFalling: boolean;
  newJump: boolean; // a jump launched on this tick
  height: number; // m, the player's
  glideProp: GlideProp; // the glider's state after this tick
};

export class AvatarSounds {
  // The playback time of the clip last tracked for its marks, keyed by its src so a switch of clip resets it.
  private trackedSrc: string | undefined = undefined;
  private trackedTime = 0;
  // The time of the last step heard.
  private stepTime = -Infinity;
  // The highest point since the avatar left the ground, for the landing's drop.
  private topHeight = -Infinity;
  private wasJumpingOrFalling = false;
  // The glider's state last tick, and whether this opening's closing sound has played: before the first opening there
  // is nothing to close.
  private glideProp = GlideProp.CLOSED;
  private gliderClosed = true;

  constructor(private readonly random: () => number = () => Math.random()) {}

  // The clips to play on this tick.
  update(t: SoundTick): string[] {
    if (t.jumpingOrFalling) this.topHeight = Math.max(this.topHeight, t.height);
    const landed = this.wasJumpingOrFalling && !t.jumpingOrFalling;
    this.wasJumpingOrFalling = t.jumpingOrFalling;
    const drop = this.topHeight - t.height;
    if (landed) this.topHeight = -Infinity;

    const marks = t.pose.scene === 'locomotion' ? STEP_MARKS[t.locomotion.src] : undefined;
    const sliding = t.pose.scene === 'fall' && t.fall?.src === SLIDE;
    // a pose with neither step marks nor the slide's (idle, a jump, a fall loop) ends the tracked clip: a return to it
    // counts from its start again
    if (marks === undefined && !sliding) this.trackedSrc = undefined;
    // An air jump sounds as it starts the Double Jump state, on its press; its launch, still in that state, is silent.
    const airJump = t.pose.state === 'Double Jump';
    return [
      ...(marks !== undefined ? this.footstep(t, marks) : []),
      ...(sliding ? this.slide(t) : []),
      ...(t.newJump && !airJump ? [this.pick(JUMP_SOUNDS)] : []),
      ...(airJump && t.pose.entered ? [AIR_JUMP_SOUND] : []),
      ...(landed && drop > LAND_DROP ? [this.pick(LAND_SOUNDS)] : []),
      ...this.glider(t),
    ];
  }

  // The glider's sounds: one as it starts opening and one as it starts closing, once per opening. The closing sound
  // plays with the first of a clip of GLIDER_CLOSE_SOUND_CLIPS starting and the glider's state starting to close: a
  // landing starts its clip a tick before the state closes, and the hard landing's clip, with no glider in it, sounds a
  // glider that was still opening before its state starts to close.
  private glider(t: SoundTick): string[] {
    const sounds: string[] = [];
    if (t.glideProp === GlideProp.OPENING && this.glideProp !== GlideProp.OPENING) {
      sounds.push(GLIDER_OPEN_SOUND);
      this.gliderClosed = false;
    }
    const closeClipStarts = t.pose.entered && t.pose.clip !== undefined && GLIDER_CLOSE_SOUND_CLIPS.has(t.pose.clip);
    if (!this.gliderClosed && (closeClipStarts || (t.glideProp === GlideProp.CLOSING && this.glideProp !== GlideProp.CLOSING))) {
      sounds.push(GLIDER_CLOSE_SOUND);
      this.gliderClosed = true;
    }
    this.glideProp = t.glideProp;
    return sounds;
  }

  // The step of a foot that landed since the last tick: the played clip crossed one of its marks.
  private footstep(t: SoundTick, marks: number[]): string[] {
    const since = this.markCrossed(t, t.locomotion.src, marks);
    if (since === undefined) return [];
    const speed = t.played!.speed;
    // The time the foot landed: a tick hears its step up to a tick late, so the interval between two steps counts from
    // their marks, not from the ticks that hear them.
    return this.step(t, speed > 0 ? t.time - since / speed : t.time);
  }

  // The slide's sound as the Slide clip crosses one of its marks. No least interval holds it back, and the clip plays
  // off the ground, so neither do the steps' rules.
  private slide(t: SoundTick): string[] {
    return this.markCrossed(t, SLIDE, SLIDE_MARKS) === undefined ? [] : [this.pick(SLIDE_SOUNDS)];
  }

  // The playback time (s) since the latest of its marks the clip `src` crossed since the last tick, or undefined when
  // it crossed none. A clip that starts part way, at the `start` the tick publishes, counts its marks from there; one
  // published with no start, from its first frame. Until the engine reports the clip, the ticks that publish no start
  // keep the start it was published at. A tick that restarts the clip while it plays counts from its start too: the
  // tick reads the report of the old run's last frame, whose crossed mark still sounds, and the next report is of the
  // restart.
  private markCrossed(t: SoundTick, src: string, marks: number[]): number | undefined {
    const { start, played } = t;
    if (played === undefined || played.src !== src || start !== undefined) {
      const since = start !== undefined && played?.src === src && this.trackedSrc === src
        ? sinceMarkCrossed(this.trackedTime, played.playbackTime, played.duration, marks) : undefined;
      // A tick publishes `start` only as it takes up its clip, so the ticks after it keep that start until the engine
      // reports the clip, rather than count from 0. A pose with neither step marks nor the slide's ends the tracked clip
      // (update), so a return to the clip never keeps a time from before it. When the engine reports another clip or
      // none for some ticks while the clip stays published (an emote, a gap in the reports), the time kept may be stale:
      // once the reports resume, at most one mark is lost, or one is dated from the wrong mark through the loop wrap's
      // guess.
      if (start !== undefined || this.trackedSrc !== src) {
        this.trackedSrc = src;
        this.trackedTime = start ?? 0;
      }
      return since;
    }
    const cur = played.playbackTime;
    const prev = this.trackedSrc === src ? this.trackedTime : cur;
    this.trackedSrc = src;
    this.trackedTime = cur;
    return sinceMarkCrossed(prev, cur, played.duration, marks);
  }

  // The step of a foot that landed at `time`: heard on the ground, above the least movement blend and no sooner than
  // the gait's interval after the last one.
  private step(t: SoundTick, time: number): string[] {
    const steps = STEPS[t.gait];
    if (t.jumpingOrFalling || t.moveBlend <= STEP_MOVE_BLEND || time - this.stepTime < steps.interval) return [];
    this.stepTime = time;
    return [this.pick(steps.sounds)];
  }

  private pick(sounds: string[]): string {
    return sounds[Math.floor(this.random() * sounds.length)];
  }
}

// The playback time (s) since the latest of the marks (s) the clip crossed while playing forward from `prev` to `cur`,
// or undefined when it crossed none. Backward motion (a playback time that goes back without a loop) is ignored so a
// scrubbing clip can't fire a storm of sounds. A genuine loop wrap is told from backward play by its apparent reverse
// jump spanning more than half the clip.
export function sinceMarkCrossed(prev: number, cur: number, duration: number, marks: number[]): number | undefined {
  if (cur === prev) return undefined;
  const isLoopWrap = cur < prev && duration > 0 && prev - cur > duration * 0.5;
  if (cur < prev && !isLoopWrap) return undefined;
  let since: number | undefined = undefined;
  for (const m of marks) {
    const s = isLoopWrap ? (m > prev ? cur + duration - m : m <= cur ? cur - m : undefined)
      : m > prev && m <= cur ? cur - m : undefined;
    if (s !== undefined && (since === undefined || s < since)) since = s;
  }
  return since;
}
