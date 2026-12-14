// The glider's loops, idle and moving, that play from the opening until the glider has closed. While it glides, the
// loops fade in and the moving loop takes over from the idle one as the glide speeds up. Its opening and closing
// sounds go out with the avatar's other sounds (sounds.ts).
// No ECS writes here: the scene (index.ts) creates the loops' sources (gliderLoopSources) and sets them as
// writeGliderLoops hands it each write.
import { PBAudioSource, TransformType, engine } from '@dcl/sdk/ecs'
import { GlideProp } from './glide-prop'
import { moveTowards } from './math'
import { GLIDER_SOUNDS } from './sounds'

// The loops by name, in the order the scene creates and updates them
export const GLIDER_LOOP_NAMES = ['idle', 'moving'] as const;
export type GliderLoopName = (typeof GLIDER_LOOP_NAMES)[number];

export const GLIDER_LOOPS: Record<GliderLoopName, string> = {
  idle: `${GLIDER_SOUNDS}Gliding_Idle.mp3`,
  moving: `${GLIDER_SOUNDS}Gliding_Forward.mp3`,
};

// m/s of the larger horizontal axis at which the moving loop is at full volume and the idle loop silent
const GLIDER_FULL_SPEED = 6;
// s for the engine level (0 idle, 1 full speed) to move all the way
const GLIDER_LEVEL_TIME = 1;
// s for the loops to fade all the way in once the glider glides, or out once it stops gliding. The fade moves only on
// ticks that end with the glider out, and the loops stop on the first tick that ends with it closed, so they reach
// silence before they stop only while this is no longer than the closing (GLIDE_CLOSE_TIME in constants.ts; a test pins
// that) and the ticks through the close are short. The time of a long tick that ends with the glider closed is not
// faded: such a hitch stops the loops at the volume the fade had reached, which can still be audible.
export const GLIDER_FADE_TIME = 0.25;

// m above the player's origin, at its feet, at which the loops play: around the glider over the avatar's head
const GLIDER_LOOP_HEIGHT = 2;

export type GliderLoop = { playing: boolean; volume: number };
export type GliderLoopSource = { audioSource: PBAudioSource; transform: Pick<TransformType, 'parent' | 'position'> };

// The idle and moving loops' sources, stopped and silent: positional, on two entities, one per loop, that the engine
// keeps on the local player around the glider, so they fade with distance and pan with the camera as the one-shots at
// the avatar do.
export function gliderLoopSources(): Record<GliderLoopName, GliderLoopSource> {
  return { idle: gliderLoopSource(GLIDER_LOOPS.idle), moving: gliderLoopSource(GLIDER_LOOPS.moving) };
}
function gliderLoopSource(audioClipUrl: string): GliderLoopSource {
  return {
    audioSource: { audioClipUrl, loop: true, playing: false, volume: 0, global: false },
    transform: { parent: engine.PlayerEntity, position: { x: 0, y: GLIDER_LOOP_HEIGHT, z: 0 } },
  };
}
export type GliderSoundFrame = Record<GliderLoopName, GliderLoop>;

// What a tick writes to the loops' sources, in GLIDER_LOOP_NAMES order, from this tick's frame and what was last written
// to each source: the loops whose playing or volume differs. Volumes go in hundredths, so a tick writes to the engine
// only when a volume moves by one.
export function gliderLoopWrites(frame: GliderSoundFrame, written: Record<GliderLoopName, GliderLoop>): [GliderLoopName, GliderLoop][] {
  const writes: [GliderLoopName, GliderLoop][] = [];
  for (const name of GLIDER_LOOP_NAMES) {
    const { playing } = frame[name];
    const volume = Math.round(frame[name].volume * 100) / 100;
    if (written[name].playing === playing && written[name].volume === volume) continue;
    writes.push([name, { playing, volume }]);
  }
  return writes;
}

// Hands each of this tick's writes to `write`, which sets that loop's source, and records it in `written`.
export function writeGliderLoops(frame: GliderSoundFrame, written: Record<GliderLoopName, GliderLoop>,
  write: (name: GliderLoopName, loop: GliderLoop) => void) {
  for (const [name, loop] of gliderLoopWrites(frame, written)) {
    write(name, loop);
    written[name] = loop;
  }
}

export class GliderSound {
  // engine level, eased toward the glide speed over full speed
  private level = 0;
  // the loops' fade, eased toward 1 while gliding and 0 otherwise
  private fade = 0;

  // One tick: the glider's state after it, the horizontal velocity (m/s) and the time it covers (s). The level and the
  // fade change only while the glider is out, so the next opening starts from where the last close left them.
  update(prop: GlideProp, vx: number, vz: number, dt: number): GliderSoundFrame {
    const out = prop !== GlideProp.CLOSED;
    if (out) {
      const gliding = prop === GlideProp.GLIDING;
      // the larger axis, not the speed, on purpose (docs/guidelines/decisions.md): at a steady glide speed the level
      // dips as the heading turns off a world axis
      const target = gliding ? Math.min(Math.max(Math.abs(vx), Math.abs(vz)) / GLIDER_FULL_SPEED, 1) : 0;
      this.level = moveTowards(this.level, target, dt / GLIDER_LEVEL_TIME);
      this.fade = moveTowards(this.fade, gliding ? 1 : 0, dt / GLIDER_FADE_TIME);
    }
    return {
      idle: { playing: out, volume: out ? (1 - this.level) * this.fade : 0 },
      moving: { playing: out, volume: out ? this.level * this.fade : 0 },
    };
  }
}
