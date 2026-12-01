import { DeepReadonlyObject, PBAvatarLocomotionSettings, PBInputModifier } from "@dcl/sdk/ecs";
import { settings } from "./settings";
import { AIR_JUMP_COUNT, DOUBLE_JUMP_HEIGHT, GLIDE_FALL_SPEED, GLIDE_HORIZONTAL_SPEED, LANDING_STUN_TIME } from "./constants";
import type { Gait } from "./animation-parameters";

// The gait key held with the movement input: the run key wins over the walk key.
export type GaitKey = 'run' | 'walk' | 'none';

export var sprintSpeed = 0;
export var jogSpeed = 0;
export var walkSpeed = 0;
export var jumpHeight = 0;
export var sprintJumpHeight = 0;
export var doubleJumpHeight = 0;
export var glidingSpeed = 0;
export var glidingFallingSpeed = 0;
export var landingStunTime = LANDING_STUN_TIME;
var doubleJumpEnabled = false;
export var glideEnabled = false;
// Slots available between two grounded frames. The vertical model counts the jumps
// since the ground and falls through to a glide once the air slot is spent.
export var maxGroundJumps = 0; // 1 unless disableJump
export var maxAirJumps = 0;    // 1 unless disableDoubleJump
export var disableOrientation = false;
// The gait each key asks for once the input modifier has disabled some: a disabled gait gives way to another, and the
// move takes that gait's speed. All gaits disabled leave every key idle.
const keyGaits: Record<GaitKey, Gait> = { run: 'run', walk: 'walk', none: 'jog' };

// The gait the movement input moves at with `key` held: the animation reads it and the speed is its own.
export function keyGait(key: GaitKey): Gait {
    return keyGaits[key];
}

export function initParameters(
    locomotion: DeepReadonlyObject<PBAvatarLocomotionSettings> | undefined,
    modifiers: DeepReadonlyObject<PBInputModifier> | undefined
) {
    // Engine-provided locomotion values win over the settings.ts defaults.
    const baseSprintSpeed = locomotion?.runSpeed ?? settings.sprintSpeed;
    const baseJogSpeed = locomotion?.jogSpeed ?? settings.jogSpeed;
    const baseWalkSpeed = locomotion?.walkSpeed ?? settings.walkSpeed;

    const baseJumpHeight = locomotion?.jumpHeight ?? settings.jumpHeight;
    const baseSprintJumpHeight = locomotion?.runJumpHeight ?? settings.sprintJumpHeight;

    // Double-jump height and glide speeds have no entry in settings.ts, so the constants are their defaults.
    doubleJumpHeight = locomotion?.doubleJumpHeight ?? DOUBLE_JUMP_HEIGHT;
    glidingSpeed = locomotion?.glidingSpeed ?? GLIDE_HORIZONTAL_SPEED;
    glidingFallingSpeed = locomotion?.glidingFallingSpeed ?? GLIDE_FALL_SPEED;
    // taken as set: 0 or less means no stun
    landingStunTime = locomotion?.hardLandingCooldown ?? LANDING_STUN_TIME;

    const jogEnabled = !modifiers?.mode?.standard.disableJog && !modifiers?.mode?.standard.disableAll;
    const walkEnabled = !modifiers?.mode?.standard.disableWalk && !modifiers?.mode?.standard.disableAll;
    const runEnabled = !modifiers?.mode?.standard.disableRun && !modifiers?.mode?.standard.disableAll;
    const anyEnabled = jogEnabled || walkEnabled || runEnabled;

    const jumpEnabled = !modifiers?.mode?.standard.disableJump && !modifiers?.mode?.standard.disableAll;
    // Air-jump and glide are independent of the ground-jump gate so that, with
    // disableJump set, the player can still air-jump or glide after walking
    // off a cliff (the air-jump slot is replenished on every grounded frame).
    doubleJumpEnabled = !modifiers?.mode?.standard.disableDoubleJump && !modifiers?.mode?.standard.disableAll;
    glideEnabled = !modifiers?.mode?.standard.disableGliding && !modifiers?.mode?.standard.disableAll;

    // The run key falls back to jog, then walk; the walk key to jog, then run; no key to walk, then run.
    keyGaits.run = !anyEnabled ? 'idle' : runEnabled ? 'run' : jogEnabled ? 'jog' : 'walk';
    keyGaits.walk = !anyEnabled ? 'idle' : walkEnabled ? 'walk' : jogEnabled ? 'jog' : 'run';
    keyGaits.none = !anyEnabled ? 'idle' : jogEnabled ? 'jog' : walkEnabled ? 'walk' : 'run';
    const speed = (gait: Gait) =>
        gait === 'run' ? baseSprintSpeed : gait === 'jog' ? baseJogSpeed : gait === 'walk' ? baseWalkSpeed : 0;
    // each key's speed is its gait's
    sprintSpeed = speed(keyGaits.run);
    walkSpeed = speed(keyGaits.walk);
    jogSpeed = speed(keyGaits.none);

    jumpHeight = jumpEnabled ? baseJumpHeight : 0;
    sprintJumpHeight = jumpEnabled ? baseSprintJumpHeight : 0;

    maxGroundJumps = jumpEnabled ? 1 : 0;
    maxAirJumps = doubleJumpEnabled && doubleJumpHeight > 0 ? AIR_JUMP_COUNT : 0;

    disableOrientation = !anyEnabled;
}