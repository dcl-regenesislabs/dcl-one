import { MovementAnimation } from '@dcl/sdk/ecs'

// How long the pose takes to leave standing once the movement animation turns non-idle (input, the air, a
// movePlayerTo): long enough to read as easing out of the stance or an emote, where a gait's 0.1 s blend cuts it. The
// engine ends a playing emote on the frame the animation turns non-idle and gives it no fade of its own: it fades each
// clip it starts in over the whole pose below it, the emote included, so the emote is gone when the transition of the
// last clip started ends. A walk that follows the first clip a frame later would otherwise cut the pose over its own
// 0.1 s.
export const START_BLEND_SECONDS = 0.25;

// For START_BLEND_SECONDS after the published animation turns non-idle, every looping clip the scene starts gets a
// transition that ends at that mark, or its own when that is longer. A one-shot keeps its own transition and ends the
// blend, so a jump's take-off leaves standing over its own. Remote avatars: see "The pose leaves standing over 0.25 s,
// a playing emote included" in docs/guidelines/decisions.md.
export class StartBlend {
  private wasIdle = true;
  // s since the animation turned non-idle, while the blend lasts
  private since: number | undefined = undefined;

  // `dt`: the engine time this tick covers.
  update(animation: MovementAnimation, dt: number) {
    if (this.since !== undefined) this.since += dt;
    if (this.wasIdle && !animation.idle) this.since = 0;
    this.wasIdle = animation.idle;
    if (this.since === undefined) return;
    if (!animation.loop || this.since >= START_BLEND_SECONDS) {
      this.since = undefined;
      return;
    }
    animation.transitionSeconds = Math.max(animation.transitionSeconds ?? 0, START_BLEND_SECONDS - this.since);
  }
}
