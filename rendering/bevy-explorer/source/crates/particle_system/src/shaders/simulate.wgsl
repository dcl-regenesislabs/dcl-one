// One thread per live slot of the ring (see SimParams): the last `spawn_count` threads spawn
// into their slot, the rest advance it. The CPU owns the ring, so there are no atomics.
#import "embedded://particle_system/shaders/common.wgsl"::{Particle, SimParams, is_alive, Rng, rng_new, rng_next, quat_mul, quat_rotate}
#import "embedded://particle_system/shaders/shape.wgsl"::{emit_position, emit_direction}
#import "embedded://particle_system/shaders/forces.wgsl"::apply_forces
#import "embedded://particle_system/shaders/limit_velocity.wgsl"::apply_limit_velocity
#import "embedded://particle_system/shaders/rotation.wgsl"::{initial_rotation, rotate_over_time}
#import "embedded://particle_system/shaders/size.wgsl"::initial_size
#import "embedded://particle_system/shaders/color.wgsl"::initial_color

@group(0) @binding(0) var<uniform> params: SimParams;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;

@compute @workgroup_size(64)
fn simulate(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index >= params.slot_count {
        return;
    }
    let slot = (params.first_slot + index) % params.capacity;
    var p = particles[slot];

    let first_spawned = params.slot_count - params.spawn_count;
    if index >= first_spawned {
        var rng = rng_new(slot, params.seed);
        spawn(&p, &rng, index - first_spawned);
    } else if is_alive(p) {
        p.age += params.dt;
        apply_forces(&p, params);
#ifdef LIMIT_VELOCITY
        apply_limit_velocity(&p, params);
#endif
        p.position += p.velocity * params.dt;
#ifdef ROTATE_OVER_TIME
        rotate_over_time(&p, params);
#endif
    }

    particles[slot] = p;
}

// The share of the step left when spawned particle `n` leaves the emitter: the rate's particles
// leave it one after another through the step, a burst's at its end.
fn step_left(n: u32) -> f32 {
    if n >= params.spread_count {
        return 0.0;
    }
    return 1.0 - clamp(params.spread_first + f32(n) * params.spread_step, 0.0, 1.0);
}

fn spawn(p: ptr<function, Particle>, rng: ptr<function, Rng>, n: u32) {
    let position = emit_position(rng, params);
    let direction = emit_direction(position, rng, params);
    let speed = mix(params.speed_min, params.speed_max, rng_next(rng));
    (*p).age = 0.0;
    (*p).lifetime = params.lifetime;
#ifdef WORLD_SPACE
    // A particle starts where the emitter was when it left, aged by the rest of the step and
    // flown that long at its initial velocity. One whose lifetime is shorter than the rest of
    // the step starts dead.
    let left = step_left(n);
    let velocity = quat_rotate(params.emitter_rotation, direction) * speed;
    (*p).age = left * params.dt;
    (*p).position = (params.emitter_transform * vec4(position, 1.0)).xyz
        - params.emitter_travel * left
        + velocity * (*p).age;
    (*p).velocity = velocity;
    (*p).rotation = quat_mul(params.emitter_rotation, initial_rotation(params));
#else
    (*p).position = position;
    (*p).velocity = direction * speed;
    (*p).rotation = initial_rotation(params);
#endif
    (*p).roll = params.initial_roll;
    (*p).size = initial_size(rng, params);
    (*p).color = initial_color(rng, params);
    (*p).seed = (*rng).state;
}
