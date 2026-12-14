import {
  WALK_SPEED, JOG_SPEED, SPRINT_SPEED,
  HORIZONTAL_ACCEL_TIME_GROUND, HORIZONTAL_DAMP_TIME_GROUND,
  JUMP_HEIGHT, JUMP_HEIGHT_SPRINT,
} from './constants';

export const settings = {
  // --- Movement speeds ---
  walkSpeed: WALK_SPEED,
  jogSpeed: JOG_SPEED,
  sprintSpeed: SPRINT_SPEED,
  accelTimeGround: HORIZONTAL_ACCEL_TIME_GROUND,
  dampTimeGround: HORIZONTAL_DAMP_TIME_GROUND,

  // --- Animation phasing ---
  // Cross-fade time (s) between the locomotion clips, Idle, Walk, Jog and Run, either way. The clip switches at the
  // movement blend's midpoint between two gaits, half a gait after the tree starts moving weight to the next one, so a
  // short fade keeps the shown gait close to the ground speed.
  transLocomotion: 0.1,
  // Cross-fade time (s) into Idle when a stop starts on Walk: the clip switches on the stop's first tick, not at the
  // blend's midpoint, so the fade stands for the blend's fall.
  transWalkStop: 0.2,
  // --- Glide pose selection ---
  // Turn rate (deg/s) at which the glide bank reaches its full angle (GLIDE_TILT_FULL_ANGLE).
  glideLeanRate: 300,
  // h-speed (m/s) above which glide uses the forward (pitched) pose; below it
  // uses the upright/idle pose ("lean back").
  glideForwardSpeed: 3,
  // Crossfade time (s) between the forward and idle glide poses.
  gliderFade: 0.5,

  // --- Jump look & feel ---
  jumpHeight: JUMP_HEIGHT,
  sprintJumpHeight: JUMP_HEIGHT_SPRINT,
};
