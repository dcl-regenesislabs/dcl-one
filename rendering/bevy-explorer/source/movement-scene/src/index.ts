import { AssetLoad, AudioSource, AvatarAnimationState, AvatarMovement, AvatarMovementInfo, engine, Entity, MovementAnimation, Transform } from '@dcl/sdk/ecs'
import { Quaternion, Vector3 } from '@dcl/sdk/math';
import { grounded, initGroundRaycast, recordGroundForNextTick } from './ground';
import { gait, moveSpeed, orientation, recordSentSlide, relativeDegrees, updateHorizontalVelocity } from './horizontal';
import { animationVerticalSpeed, cutLanding, glideProp, groundSpeed, initStepCasts, isDoubleJump, isGliding, jumpCount, jumpStartHeight, landingCut, landingStuns, recordSlideReply, stunned, stunPending, updateVerticalVelocity } from './vertical';
import { initParameters } from './parameters';
import { slope } from './slope';
import { initWalkSystem, updateEngineWalk, consumeWalkResult } from './walk';
import { MAX_SPEED, MAX_TICK_TIME, GLIDE_TILT_DAMP_TIME, GLIDE_TILT_FULL_ANGLE, VEC3_DOWN, VEC3_ZERO } from './constants';
import { settings } from './settings';
import { beginTick } from './clock';
import { endEmoteOnInput } from './emote';
import { StartBlend } from './start-blend';
import { Animator } from './animator';
import { CHARACTER_ANIMATOR, GLIDE_POSE, LOCOMOTION } from './character-animator';
import { AnimationParameters, emoteWaits, heldFall, LocomotionClip } from './animation-parameters';
import { GLIDER_LOOPS, GliderLoop, GliderLoopName, GliderLoopSource, GliderSound, gliderLoopSources, writeGliderLoops } from './glider-sound';
import { AvatarSounds, SOUND_FILES } from './sounds';
import { arriveLegacy, resetLegacy, stepLegacy } from './legacy-push';

// Every GLB clip the scene can drive and every sound it plays, pre-loaded by a single AssetLoad entity in main(). The
// engine keeps each loaded file while that AssetLoad exists, so for the scene's lifetime: otherwise the first use of a
// clip hitches while its GLB streams in (most visible on the first jump/glide of a session), and the first play of a
// sound starts late.
export const PRELOAD_ASSETS: string[] = [
  ...Object.keys(CHARACTER_ANIMATOR.clips),
  ...SOUND_FILES,
  ...Object.values(GLIDER_LOOPS),
];

// export all the functions required to make the scene work
export * from '@dcl/sdk'

// setup
export function main() {
  // Pre-load every movement clip and sound up front so playback never hitches or starts late on first use.
  AssetLoad.create(engine.addEntity(), { assets: PRELOAD_ASSETS });

  initGroundRaycast();
  initStepCasts();
  initWalkSystem();
  initGliderLoops();

  engine.addSystem(initFrame, 100000 + 1);
  engine.addSystem(applyMovement, 100000 - 3);
}

export var time = 0;
export var tick = 0;
export var stepTime = 0;
// Engine time this tick covers: the scene can miss engine frames (its reply lands after the
// frame's scene-loop deadline), so rate-based state integrates over everything applied since
// the previous tick (previousStepTime) rather than a single stepTime.
export var tickTime = 0;
var prevStepTime = 0;
export var playerPosition: Vector3 = Vector3.Zero();
export var prevPlayerPosition: Vector3 = Vector3.Zero();
export var playerRotation: Quaternion = Quaternion.Identity();

export var velocity = Vector3.Zero();
// True on frames where the engine moved the player itself (movePlayerTo lerp / teleport,
// or a platform carry) while consuming none of our velocity. Gravity is skipped and the
// grounded state is held, so the lerp neither asserts a fall velocity
// (which would cancel the engine move) nor arms a landing on arrival.
export var engineDriven = false;
// The velocity of a move the engine makes itself (a timed movePlayerTo), while it makes it: the engine then reports an
// applied velocity with no requested one beside it. Undefined otherwise: a platform's carry and a teleport report none.
// The animation reads it for the gait and the emotes; the models never do, so the scene publishes none of it (a
// velocity published during the move would cancel it).
export var engineMoveVelocity: Vector3 | undefined = undefined;
export var prevRequestedVelocity = Vector3.Zero();
// The velocity the engine applied of the one we published; zero while the engine moves the player itself.
export var prevActualVelocity = Vector3.Zero();
export var prevExternalVelocity = Vector3.Zero();
// True when the engine applied a velocity other than the one we published last tick.
export var horizontalResync = false;

// What we published last frame. Compared against prevRequestedVelocity in
// initFrame to detect engine takeover (resync to prevActual when they differ).
var lastPublished = Vector3.Zero();

function initFrame() {
  tick += 1;
  Vector3.copyFrom(playerPosition, prevPlayerPosition);
  const playerTransform = Transform.get(engine.PlayerEntity)
  Vector3.copyFrom(playerTransform.position, playerPosition);
  playerRotation = playerTransform.rotation;

  const movementInfo = AvatarMovementInfo.getOrNull(engine.PlayerEntity);
  activeAnimationState = movementInfo?.activeAnimationState;
  engineMoveVelocity = movementInfo?.requestedVelocity === undefined ? movementInfo?.actualVelocity : undefined;
  if (movementInfo !== null) {
    Vector3.copyFrom(movementInfo.requestedVelocity ?? VEC3_ZERO, prevRequestedVelocity);
    Vector3.copyFrom(engineMoveVelocity === undefined ? movementInfo.actualVelocity ?? VEC3_ZERO : VEC3_ZERO, prevActualVelocity);
    // the models take the pushes other than the legacy ones, which legacy-push.ts takes: the engine adds legacy forces
    // to externalVelocity as force * frame, which over the period is the mean force * previousStepTime
    const legacyForce = Vector3.scale(movementInfo.legacyForce ?? VEC3_ZERO, movementInfo.previousStepTime);
    Vector3.copyFrom(movementInfo.externalVelocity ?? VEC3_ZERO, prevExternalVelocity);
    Vector3.subtractToRef(prevExternalVelocity, movementInfo.legacyImpulse ?? VEC3_ZERO, prevExternalVelocity);
    Vector3.subtractToRef(prevExternalVelocity, legacyForce, prevExternalVelocity);
    stepTime = movementInfo.stepTime;
    prevStepTime = movementInfo.previousStepTime;
  }
  arriveLegacy(movementInfo?.legacyImpulse, movementInfo?.legacyForce);
  tickTime = Math.min(prevStepTime > 0 ? prevStepTime : stepTime, MAX_TICK_TIME);
  beginTick(tickTime, stepTime);
  time += tickTime;

  initParameters(movementInfo?.activeAvatarLocomotionSettings, movementInfo?.activeInputModifier);
  updateEngineWalk(movementInfo?.walkTarget, movementInfo?.walkThreshold);

  // If we are not in control (engine consumed a different velocity than we
  // published), resync velocity to prevActual: zero during a move the engine makes itself.
  // A missing requestedVelocity also means the engine applied zero. If the scene published zero, that is not a
  // takeover, so the horizontal model resyncs only on a real mismatch.
  horizontalResync = Vector3.distance(lastPublished, prevRequestedVelocity) > 0.1;
  const notInControl = horizontalResync || movementInfo?.requestedVelocity === undefined;
  if (notInControl) {
    Vector3.copyFrom(prevActualVelocity, velocity);
    Vector3.copyFrom(prevActualVelocity, prevRequestedVelocity);
  }
  engineDriven = movementInfo?.requestedVelocity === undefined
    && Vector3.distanceSquared(prevPlayerPosition, playerPosition) > 1e-8;
  // a takeover (a timed movePlayerTo, or the engine applying another velocity than ours) drops the legacy pushes; a
  // carry with no requested velocity is not one: the engine reports none while the scene sends zero, as it does
  // standing still, on a moving platform too
  if (horizontalResync || engineMoveVelocity !== undefined) resetLegacy();
}

// The engine's report of the scene animation it plays, read in initFrame: the glide pose swap and the footsteps read
// its playback time.
var activeAnimationState: AvatarAnimationState | undefined = undefined;

// --- Animation state ---
// The avatar animator's parameters from the movement model (animation-parameters.ts), and its base layer
// (character-animator.ts), advanced once per tick from them.
const animationParameters = new AnimationParameters();
const animator = new Animator(CHARACTER_ANIMATOR);
// The movement sounds (sounds.ts), from the same tick.
const avatarSounds = new AvatarSounds();
// The transitions that take the pose out of standing, a playing emote included (start-blend.ts).
const startBlend = new StartBlend();

// --- Glide turn rate ---
// Smoothed avatar turn rate (deg/s), used to pick the left/right glide lean.
// Computed each frame in applyMovement from the change in facing.
var glidePrevOrientation = 0;
var glideTurnRate = 0;
// Smoothed procedural glide bank (roll, degrees), eased toward a target derived from
// glideTurnRate while gliding and back to 0 otherwise. Published as AvatarMovement.tiltRoll
// so the engine banks the whole avatar.
var glideTilt = 0;

// Glide pose clip published last frame (forward/idle), to detect a swap mid-glide.
var prevGlideSrc: string | undefined = undefined;

// The glide loop's pose. Left/right banking is procedural via tiltRoll (see applyMovement / writeMovement): the engine
// rolls the whole avatar, so the clip only distinguishes forward-lean (moving fast, pitched) from idle (slow /
// lean-back).
function glidePoseAnimation(horizontalSpeed: number, entered: boolean): MovementAnimation {
  const src = horizontalSpeed > settings.glideForwardSpeed ? GLIDE_POSE.forward : GLIDE_POSE.idle;
  // On a forward<->idle swap mid-glide, hand the engine the current playback time so the new clip, glider included,
  // continues in phase instead of snapping to 0. `activeAnimationState.playbackTime` is the engine's value from its
  // last report, so add this frame's `stepTime`. Sent only on the swap frame: the clip has no prop to load, so the
  // engine applies it in that frame.
  const poseSwapped = !entered && prevGlideSrc !== src;
  prevGlideSrc = src;
  return {
    src,
    speed: 1,
    loop: true,
    idle: true,
    transitionSeconds: settings.gliderFade,
    playbackTime: poseSwapped && activeAnimationState !== undefined ? activeAnimationState.playbackTime + stepTime : undefined,
    sounds: [],
  };
}

// The vertical speed the animation last read.
var animatedVerticalSpeed = 0;

function selectAnimation(): MovementAnimation {
  // the model may count the touchdown a frame after this one: landingStuns() tells it before
  const held = heldFall(stunPending(), animatedVerticalSpeed, animationVerticalSpeed(velocity.y + landingCut), grounded,
    stunned() || landingStuns());
  animatedVerticalSpeed = held.verticalSpeed;
  const horizontalSpeed = Math.sqrt(velocity.x * velocity.x + velocity.z * velocity.z);
  const engineMoveSpeed = engineMoveVelocity === undefined ? undefined : Math.hypot(engineMoveVelocity.x, engineMoveVelocity.z);
  const { params, jumpingOrFalling, newJump, locomotion, gait: animatedGait } = animationParameters.update({
    gait, horizontalSpeed: moveSpeed, engineMoveSpeed,
    verticalSpeed: held.verticalSpeed, grounded: held.grounded, jumpCount: jumpCount(), isDoubleJump, jumpStartHeight,
    glideProp,
    stunned: held.stunned,
    slope,
  }, tickTime, activeAnimationState, stepTime);

  const pose = animator.update(params, tickTime);
  const fall = pose.scene === 'fall'
    ? animationParameters.fallClip(pose.state, pose.entered, params, activeAnimationState, stepTime) : undefined;
  const animation: MovementAnimation = pose.scene === 'locomotion' ? locomotionAnimation(locomotion)
    : pose.scene === 'glidePose' ? glidePoseAnimation(horizontalSpeed, pose.entered)
    : fall !== undefined ? fallAnimation(fall, pose.speed)
    : { src: pose.clip!, speed: pose.speed, loop: pose.loop, idle: true, transitionSeconds: pose.blend, sounds: [] };
  if (pose.entered) {
    animation.transitionSeconds = pose.blend;
    if (pose.seek !== undefined) animation.playbackTime = pose.seek * CHARACTER_ANIMATOR.clips[animation.src].length;
  }
  // A published animation that is not idle holds a requested emote back.
  if (emoteWaits(animator, jumpingOrFalling, animationParameters.moveBlend)) animation.idle = false;
  animation.sounds = avatarSounds.update({
    time, pose, locomotion, fall, start: animation.playbackTime, played: activeAnimationState, gait: animatedGait,
    moveBlend: animationParameters.moveBlend, jumpingOrFalling, newJump, height: playerPosition.y, glideProp,
  });
  return animation;
}

// A fall state's loop or the slide (animation-parameters.ts), at the state's speed.
function fallAnimation({ src, speed, playbackTime, transitionSeconds }: LocomotionClip, stateSpeed: number): MovementAnimation {
  return { src, speed: speed * stateSpeed, loop: true, idle: true, transitionSeconds, playbackTime, sounds: [] };
}

// --- Glider loops ---
// The glider's opening and closing sounds go out with the avatar's animation (sounds.ts), so they play on the avatar's
// audio with the glider's clips. Its idle and moving loops are AudioSources of the scene: their volume changes every
// tick, which the animation's sounds cannot do. They play for the local player only, on purpose: other players hear
// the opening and closing sounds.
const gliderSound = new GliderSound();
// each loop's entity, and what the scene last wrote to it, set by initGliderLoops
let gliderLoopEntities: Record<GliderLoopName, Entity>;
let gliderLoopsWritten: Record<GliderLoopName, GliderLoop>;

// The loops' sources exist from the start, stopped, so no entity is created mid-glide; PRELOAD_ASSETS loads the clips.
function initGliderLoops() {
  const sources = gliderLoopSources();
  gliderLoopEntities = { idle: createGliderLoop(sources.idle), moving: createGliderLoop(sources.moving) };
  gliderLoopsWritten = { idle: { playing: false, volume: 0 }, moving: { playing: false, volume: 0 } };
}
function createGliderLoop({ audioSource, transform }: GliderLoopSource) {
  const entity = engine.addEntity();
  Transform.create(entity, transform);
  AudioSource.create(entity, audioSource);
  return entity;
}

// `currentTime` stays unset, so a volume change keeps the loop playing where it is.
function updateGliderLoops() {
  writeGliderLoops(gliderSound.update(glideProp, velocity.x, velocity.z, tickTime), gliderLoopsWritten, (name, loop) => {
    const source = AudioSource.getMutable(gliderLoopEntities[name]);
    source.playing = loop.playing;
    source.volume = loop.volume;
  });
}

// The clip, its speed, its start and its cross-fade come from the animation parameters, so the ground and the jump
// states classify the gait alike.
function locomotionAnimation({ src, speed, playbackTime, transitionSeconds }: LocomotionClip): MovementAnimation {
  return {
    src,
    speed,
    loop: true,
    idle: src === LOCOMOTION.idle,
    transitionSeconds,
    playbackTime,
    sounds: [],
  };
}

function writeMovement() {
  const animation = selectAnimation();
  endEmoteOnInput(animation, engineMoveVelocity !== undefined);
  startBlend.update(animation, tickTime);
  AvatarMovement.createOrReplace(engine.PlayerEntity, {
    velocity,
    orientation: -orientation,
    // Render-only glide bank. Negated to match `orientation`'s sign convention; if the
    // avatar banks the wrong way relative to the turn, flip this sign (verify in-app).
    tiltRoll: -glideTilt,
    groundDirection: VEC3_DOWN,
    walkSuccess: consumeWalkResult(),
    animation,
  })
  // The glider's loops, from the same tick as the animation's sounds above
  updateGliderLoops();

  Vector3.copyFrom(velocity, lastPublished);
}


// Caps the horizontal speed and the vertical speed apart at MAX_SPEED, so the vertical model's limited fall (vertical.ts)
// goes out in full whatever the sideways speed.
export function capSpeed(v: Vector3.MutableVector3) {
  const across = Math.hypot(v.x, v.z);
  if (across > MAX_SPEED) {
    v.x *= MAX_SPEED / across;
    v.z *= MAX_SPEED / across;
  }
  v.y = Math.max(-MAX_SPEED, Math.min(MAX_SPEED, v.y));
}

function applyMovement() {
  updateVerticalVelocity();
  // the legacy pushes step after the vertical model; their horizontal part goes through the horizontal model's cuts
  const legacy = stepLegacy(tickTime, grounded, isGliding);
  updateHorizontalVelocity(legacy);
  velocity.y += legacy.y;
  const ground = groundSpeed(velocity.x, velocity.z);
  velocity.y += ground.follow;
  velocity.y = cutLanding(velocity.y, velocity.x, velocity.z);

  // Track smoothed turn rate (deg/s) from the change in facing, for glide lean.
  const turnDelta = relativeDegrees(0, orientation - glidePrevOrientation);
  glidePrevOrientation = orientation;
  const turnAlpha = 1 - Math.exp(-tickTime / 0.2);
  glideTurnRate += (turnDelta / Math.max(tickTime, 1e-3) - glideTurnRate) * turnAlpha;

  // Procedural glide bank: roll proportional to how hard we're turning, clamped to
  // GLIDE_TILT_FULL_ANGLE and eased over GLIDE_TILT_DAMP_TIME. glideLeanRate (deg/s) is the
  // turn rate at which the bank reaches full angle. Target is 0 when not gliding so we ease
  // back upright.
  const tiltTarget = isGliding
    ? Math.max(
        -GLIDE_TILT_FULL_ANGLE,
        Math.min(GLIDE_TILT_FULL_ANGLE, (glideTurnRate / settings.glideLeanRate) * GLIDE_TILT_FULL_ANGLE),
      )
    : 0;
  const tiltAlpha = 1 - Math.exp(-tickTime / GLIDE_TILT_DAMP_TIME);
  glideTilt += (tiltTarget - glideTilt) * tiltAlpha;

  // Scene pushes are already in the velocity of the horizontal and vertical models.

  // The ground snap's speed down is capped with the rest, so the engine applies what the scene sends; a snap longer than
  // a frame at MAX_SPEED takes the rest on the next ticks, which measure the ground again.
  velocity.y -= ground.snap;
  capSpeed(velocity);

  if (Vector3.length(velocity) < 0.01 || Number.isNaN(Vector3.length(velocity))) {
    Vector3.copyFrom(VEC3_ZERO, velocity);
  }
  recordGroundForNextTick();
  recordSlideReply(velocity);
  recordSentSlide(velocity);
  writeMovement();
}
