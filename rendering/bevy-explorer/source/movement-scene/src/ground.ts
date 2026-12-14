import { ColliderLayer, engine, Entity, RaycastHit, RaycastQueryType, RaycastShape, raycastSystem, Transform } from '@dcl/sdk/ecs'
import { Vector3 } from '@dcl/sdk/math';
import { playerPosition, prevPlayerPosition, tick } from '.';
import { GROUND_CAST_RANGE, GROUND_SNAP_STEP_DROP, GROUNDED_ANGLE, GROUNDED_HEIGHT, PLAYER_COLLIDER_RADIUS, VEC3_UP, VEC3_ZERO } from './constants';

// updated in raycast update
export var groundNormal = Vector3.Zero();
export var groundDistance = 0;
// ground straight below the centre (point ray): feet height above it (Infinity: none in range) and its normal
export var groundRayDistance = Infinity;
export var groundRayNormal = Vector3.Zero();
// updated in recordGroundPosition @ 100000 - 2
export var grounded = false;
export var prevGrounded = false;
// what the ground casts report this tick, before the models change `grounded`
export var castGrounded = false;
// Angle from the vertical (degrees) of the face too steep to stand on that the capsule rests on this tick, with no
// walkable ground found (steepContactAngle). 0: none.
export var steepAngle = 0;
// that face's unit normal (zero: none)
export var steepNormal = Vector3.Zero();

export const GROUNDED_ANGLE_Y_LEN = Math.cos(GROUNDED_ANGLE / 180 * Math.PI)

// a walkable hit within grounded reach of the capsule's bottom
const groundedHit = (hit: RaycastHit) =>
    hit.length < PLAYER_COLLIDER_RADIUS + GROUNDED_HEIGHT && (hit.normalHit?.y ?? 0) >= GROUNDED_ANGLE_Y_LEN

var groundCaster: Entity;
var groundRayCaster: Entity;
var groundHitTick = 0;
var groundRayHitTick = 0;
// the first hit of each ground cast this tick
const capsuleHit: GroundHit = { length: 0, normal: Vector3.Zero() };
const rayHit: GroundHit = { length: 0, normal: Vector3.Zero() };
var capsuleHitTick = 0;
var rayHitTick = 0;

export function initGroundRaycast() {
    engine.addSystem(recordGroundState, 100000 - 2);

    groundCaster = engine.addEntity();
    Transform.create(groundCaster, { parent: engine.PlayerEntity, position: { x: 0, y: PLAYER_COLLIDER_RADIUS, z: 0 } });

    raycastSystem.registerGlobalDirectionRaycast({
        entity: groundCaster,
        opts: {
            maxDistance: PLAYER_COLLIDER_RADIUS + GROUND_CAST_RANGE,
            queryType: RaycastQueryType.RQT_HIT_FIRST,
            continuous: true,
            collisionMask: ColliderLayer.CL_PHYSICS,
            shape: RaycastShape.RS_AVATAR,
            includeWorld: true,
            direction: Vector3.Down()
        }
    },
        (hit) => {
            Vector3.copyFrom(VEC3_ZERO, groundNormal);
            groundDistance = playerPosition.y;
            if (recordHit(hit.hits[0], capsuleHit)) capsuleHitTick = tick;

            if (hit.hits.some((hit) => {
                Vector3.copyFrom(hit.normalHit ?? VEC3_ZERO, groundNormal);
                groundDistance = Math.min(hit.length - PLAYER_COLLIDER_RADIUS, playerPosition.y);
                return groundedHit(hit);
            })) {
                groundHitTick = tick;
            }
        }
    )

    // Point-ray fallback for the grounded test: the capsule cast's first hit
    // can be a graze against the corner of the step behind (its normal comes
    // from the capsule surface, so a side contact reads near-horizontal and
    // unwalkable, masking the flat tread underfoot). A center ray reports the
    // true face normal below the player and can't graze. It reaches as far as the
    // capsule cast, so the edge test (centreSupported) can tell what lies under the centre.
    groundRayCaster = engine.addEntity();
    Transform.create(groundRayCaster, { parent: engine.PlayerEntity, position: { x: 0, y: PLAYER_COLLIDER_RADIUS, z: 0 } });

    raycastSystem.registerGlobalDirectionRaycast({
        entity: groundRayCaster,
        opts: {
            maxDistance: PLAYER_COLLIDER_RADIUS + GROUND_CAST_RANGE,
            queryType: RaycastQueryType.RQT_HIT_FIRST,
            continuous: true,
            collisionMask: ColliderLayer.CL_PHYSICS,
            shape: RaycastShape.RS_RAY,
            includeWorld: true,
            direction: Vector3.Down()
        }
    },
        (hit) => {
            groundRayDistance = Infinity;
            Vector3.copyFrom(VEC3_ZERO, groundRayNormal);
            if (recordHit(hit.hits[0], rayHit)) rayHitTick = tick;
            for (const h of hit.hits) {
                groundRayDistance = h.length - PLAYER_COLLIDER_RADIUS;
                Vector3.copyFrom(h.normalHit ?? VEC3_ZERO, groundRayNormal);
            }
            if (hit.hits.some(groundedHit)) {
                groundRayHitTick = tick;
            }
        }
    )
}

function recordGroundState() {
    prevGrounded = grounded;
    grounded = ((groundHitTick == tick) || (groundRayHitTick == tick) || (playerPosition.y < 0.01));
    castGrounded = grounded;
    steepAngle = nextSteepContact(grounded, capsuleHitThisTick(),
        rayHitTick == tick ? rayHit : undefined, steepNormal);
    if (playerPosition.y < 0.01) {
        Vector3.copyFrom(VEC3_UP, groundNormal);
    }
    if (!grounded) {
        Vector3.copyFrom(VEC3_ZERO, groundNormal);
    }
}

// A hit of a ground cast: its length (the capsule cast's, less PLAYER_COLLIDER_RADIUS, is the gap under the capsule)
// and its face's normal.
export type GroundHit = { length: number, normal: Vector3 };

// The capsule cast's first hit this tick, in the air too (groundNormal is zero there); undefined: none.
export function capsuleHitThisTick(): GroundHit | undefined {
    return capsuleHitTick == tick ? capsuleHit : undefined;
}

function recordHit(hit: RaycastHit | undefined, into: GroundHit): boolean {
    if (hit === undefined) return false;
    into.length = hit.length;
    Vector3.copyFrom(hit.normalHit ?? VEC3_ZERO, into.normal);
    return true;
}

// The angle from the vertical (degrees) of a face too steep to stand on that the capsule rests on, from the first hits
// of the capsule cast and the ray down from the centre (undefined: no hit); 0 if it rests on none. The capsule's hit
// counts within grounded reach, facing up but not walkable. Resting on the corner of an edge also gives such a hit, the
// normal being the capsule's own surface there, so the ray tells a face from an edge: a face reaches under the centre,
// where the ray finds it (or misses it, for a face so steep that it passes under the centre beyond the ray's reach). An
// edge has walkable ground under the centre (the tread below a step) or nothing where the face would be. A face steeper
// than about 85.5 degrees passes under the centre beyond the ray's reach, so the corner of a ledge over a deeper drop,
// touched that steeply, reads as such a face.
// A hit on a face with the same normal, within a degree, as the face the capsule rested on the tick before (`face`, its
// unit normal; zero: none) is that face whatever the ray finds; an edge's hit turns as the capsule rolls over it. The
// face passes under the centre R / cos(angle) below the bottom sphere's centre (3.4 m at 85 degrees), so within about
// that height of its foot the ray finds the floor in front of it instead, and only the same normal keeps the face
// there. It compares normals, not planes, so a seam of over a degree between the faces of a meshed slope drops the face
// where that matters: at the foot, where the ray finds a floor.
export function steepContactAngle(capsule: GroundHit | undefined, ray: GroundHit | undefined, face?: Vector3): number {
    if (capsule === undefined || capsule.length >= PLAYER_COLLIDER_RADIUS + GROUNDED_HEIGHT) return 0;
    const ny = cosFromVertical(capsule.normal);
    // not a steep face: walkable, an overhang, or a hit with no normal (NaN)
    if (!(ny > 0 && ny < GROUNDED_ANGLE_Y_LEN)) return 0;
    const same = face !== undefined
        && Vector3.dot(capsule.normal, face) >= SAME_FACE_COS * (Vector3.length(capsule.normal) || 1);
    const edge = ray !== undefined ? cosFromVertical(ray.normal) >= GROUNDED_ANGLE_Y_LEN
        // the ray's reach from the centre against the face's depth under the centre
        : capsule.length - PLAYER_COLLIDER_RADIUS + PLAYER_COLLIDER_RADIUS / ny <= PLAYER_COLLIDER_RADIUS + GROUND_CAST_RANGE;
    if (edge && !same) return 0;
    return Math.acos(ny) * 180 / Math.PI;
}
// One tick of the steep face the capsule rests on: its angle (steepContactAngle; 0 on the ground or on none), from the
// first hits of the casts this tick, and `face`, the unit normal of the face it rested on the tick before (zero: none),
// which becomes this tick's.
export function nextSteepContact(
    onGround: boolean, capsule: GroundHit | undefined, ray: GroundHit | undefined, face: Vector3,
): number {
    const angle = onGround ? 0 : steepContactAngle(capsule, ray, face);
    if (angle > 0 && capsule !== undefined) Vector3.normalizeToRef(capsule.normal, face);
    else Vector3.copyFrom(VEC3_ZERO, face);
    return angle;
}
// a capsule hit within a degree of the last tick's face is on that face
const SAME_FACE_COS = Math.cos(Math.PI / 180);
// the cosine of the angle of `n` from the vertical
const cosFromVertical = (n: Vector3) => n.y / (Math.hypot(n.x, n.y, n.z) || 1);

export function setGrounded(g: boolean) {
    grounded = g;
}

export function setPrevGrounded(g: boolean) {
    prevGrounded = g;
}

// height of the ground the avatar stood on at the end of the previous tick (NaN: not grounded). On an edge it is the
// edge's top, where the capsule touches it.
var prevGroundY = NaN;
// slope (tangent of the angle) of the ground under the centre at the end of the previous tick
var prevGroundSlope = 0;
const slopeOf = (n: Vector3) => (n.y > 0 ? Math.sqrt(Math.max(0, 1 - n.y * n.y)) / n.y : Infinity);

export function recordGroundForNextTick() {
    prevGroundY = !grounded ? NaN
        : centreOnGround() ? playerPosition.y - groundRayDistance
        : playerPosition.y - Math.max(0, groundDistance)
            + (groundNormal.y >= GROUNDED_ANGLE_Y_LEN ? PLAYER_COLLIDER_RADIUS * (1 - groundNormal.y) : 0);
    prevGroundSlope = slopeOf(groundRayNormal);
}

// Whether the ray straight down under the centre found walkable ground: a hit `distance` below the feet (Infinity: none
// in range) with the normal `normal`.
function walkableRay(distance: number, normal: Vector3): boolean {
    return distance < Infinity && normal.y >= GROUNDED_ANGLE_Y_LEN;
}

// The height of the walkable ground the ray straight down under the centre finds, the feet being at height `y` and `distance` above
// the hit, which has the normal `normal` (-Infinity: none in range, or not walkable).
export function rayGroundHeight(y: number, distance: number, normal: Vector3): number {
    return walkableRay(distance, normal) ? y - distance : -Infinity;
}

export function centreOnGround(): boolean {
    return walkableRay(groundRayDistance, groundRayNormal)
        && groundRayDistance - Math.max(0, groundDistance) <= GROUND_SNAP_STEP_DROP;
}

// False on an edge, where only the capsule's rim rests on the corner of a ledge, a riser or a steep crest.
export function centreSupported(): boolean {
    return centreOnGround() && stepDropAllowsSnap();
}

// A drop from the ground stood on last tick larger than GROUND_SNAP_STEP_DROP, plus what the steeper slope (then or
// now) drops over the distance moved, is a step edge.
function stepDropAllowsSnap(): boolean {
    if (Number.isNaN(prevGroundY)) return true;
    if (groundRayDistance === Infinity) return false;
    const slope = Math.max(slopeOf(groundRayNormal), prevGroundSlope);
    const travelled = Math.hypot(playerPosition.x - prevPlayerPosition.x, playerPosition.z - prevPlayerPosition.z);
    return prevGroundY - (playerPosition.y - groundRayDistance) <= GROUND_SNAP_STEP_DROP + travelled * slope;
}
