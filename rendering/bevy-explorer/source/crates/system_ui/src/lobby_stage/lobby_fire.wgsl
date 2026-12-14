// Flames, glow and sparks. The mesh holds one quad per slot (fire.rs): position.xy is the corner,
// position.z the slot. The slots are born one after another at the emitter's rate, each living
// its own lifetime and then waiting for its turn again; the time is the frame's, so the
// particles move without the mesh changing.
#import bevy_pbr::mesh_functions::get_world_from_local
#import bevy_pbr::mesh_view_bindings::{view, globals}

struct LobbyFire {
    // particles a second, slots, metres a second squared upwards, the glow's brightness
    emission: vec4<f32>,
    // seconds min/max, then metres a second upwards at birth min/max
    lifetime_speed: vec4<f32>,
    // metres across min/max, then the turbulence's strength and cells a metre
    size_noise: vec4<f32>,
    // the box particles are born in, then how fast the turbulence scrolls
    spawn_scroll: vec4<f32>,
    // over the particle's life: (life, size factor, slope)
    size_keys: array<vec4<f32>, 3>,
    // (life, srgb)
    color_keys: array<vec4<f32>, 3>,
    // (life, opacity)
    alpha_keys: array<vec4<f32>, 4>,
}

@group(2) @binding(0) var<uniform> fire: LobbyFire;
@group(2) @binding(1) var glow_texture: texture_2d<f32>;
@group(2) @binding(2) var glow_sampler: sampler;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) view_depth: f32,
}

// matches bevy_pbr::forward_io::FragmentOutput: WebGPU needs every target of the transparent pass
struct FragmentOutput {
    @location(0) color: vec4<f32>,
#ifdef TRANSPARENT_FOCUS_OUTPUT
    @location(1) focus: vec4<f32>,
#endif
}

// PCG hash, 0..1
fn random(n: u32) -> f32 {
    var h = n * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return f32(h >> 8u) / 16777216.0;
}

fn hash3(p: vec3<i32>) -> f32 {
    let u = bitcast<vec3<u32>>(p);
    return random(u.x * 0x8da6b343u ^ u.y * 0xd8163841u ^ u.z * 0xcb1ab31fu);
}

fn value_noise(p: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let x00 = mix(hash3(i), hash3(i + vec3(1, 0, 0)), s.x);
    let x10 = mix(hash3(i + vec3(0, 1, 0)), hash3(i + vec3(1, 1, 0)), s.x);
    let x01 = mix(hash3(i + vec3(0, 0, 1)), hash3(i + vec3(1, 0, 1)), s.x);
    let x11 = mix(hash3(i + vec3(0, 1, 1)), hash3(i + vec3(1, 1, 1)), s.x);
    return mix(mix(x00, x10, s.y), mix(x01, x11, s.y), s.z);
}

// metres a second, each axis -strength..strength
fn turbulence(position: vec3<f32>, time: f32) -> vec3<f32> {
    let p = position * fire.size_noise.w + vec3(time * fire.spawn_scroll.w);
    let axis = vec3(value_noise(p), value_noise(p + vec3(31.7)), value_noise(p + vec3(73.1)));
    return (axis * 2.0 - 1.0) * fire.size_noise.z;
}

fn hermite(key: vec4<f32>, next: vec4<f32>, life: f32) -> f32 {
    let span = next.x - key.x;
    if span <= 0.0 {
        return next.y;
    }
    let s = saturate((life - key.x) / span);
    let s2 = s * s;
    let s3 = s2 * s;
    return (2.0 * s3 - 3.0 * s2 + 1.0) * key.y
        + (s3 - 2.0 * s2 + s) * span * key.z
        + (-2.0 * s3 + 3.0 * s2) * next.y
        + (s3 - s2) * span * next.z;
}

fn size_over_life(life: f32) -> f32 {
    if life < fire.size_keys[1].x {
        return hermite(fire.size_keys[0], fire.size_keys[1], life);
    }
    return hermite(fire.size_keys[1], fire.size_keys[2], life);
}

fn step_between(key: f32, next: f32, life: f32) -> f32 {
    if next <= key {
        return 1.0;
    }
    return saturate((life - key) / (next - key));
}

fn color_over_life(life: f32) -> vec3<f32> {
    let a = fire.color_keys[0];
    let b = fire.color_keys[1];
    let c = fire.color_keys[2];
    var srgb = mix(a.yzw, b.yzw, step_between(a.x, b.x, life));
    if life >= b.x {
        srgb = mix(b.yzw, c.yzw, step_between(b.x, c.x, life));
    }
    return pow(srgb, vec3(2.2));
}

fn alpha_over_life(life: f32) -> f32 {
    var alpha = fire.alpha_keys[0].y;
    for (var i = 0; i < 3; i++) {
        let key = fire.alpha_keys[i];
        let next = fire.alpha_keys[i + 1];
        if life >= key.x {
            alpha = mix(key.y, next.y, step_between(key.x, next.x, life));
        }
    }
    return alpha;
}

@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    let corner = vertex.position.xy;
    let slot = u32(vertex.position.z + 0.5);
    let rate = fire.emission.x;
    let slots = fire.emission.y;
    // every slot is born once a period, each a share of the period after the one before
    let period = slots / rate;
    let turns = globals.time / period + f32(slot) / slots;
    let age = fract(turns) * period;
    let born = (slot * 16u) ^ (u32(floor(turns)) * 0x9e3779b9u);
    let lifetime = mix(fire.lifetime_speed.x, fire.lifetime_speed.y, random(born));
    let life = age / lifetime;
    let offset = vec3(random(born + 1u), random(born + 2u), random(born + 3u)) - 0.5;
    let spawn = offset * fire.spawn_scroll.xyz;
    let speed = mix(fire.lifetime_speed.z, fire.lifetime_speed.w, random(born + 4u));
    let rise = speed * age + 0.5 * fire.emission.z * age * age;
    let risen = spawn + vec3(0.0, rise, 0.0);
    let local = risen + turbulence(risen, globals.time) * age;
    // past its lifetime the slot waits unseen
    let alive = step(life, 1.0);
    let size = mix(fire.size_noise.x, fire.size_noise.y, random(born + 5u))
        * size_over_life(min(life, 1.0)) * alive;

    let world_from_local = get_world_from_local(vertex.instance_index);
    let centre = (world_from_local * vec4(local, 1.0)).xyz;
    let scale = length(world_from_local[1].xyz);
    let right = normalize(view.world_from_view[0].xyz);
    let up = normalize(view.world_from_view[1].xyz);
    let world_position = centre + (right * corner.x + up * corner.y) * size * scale;

    var out: VertexOutput;
    out.position = view.clip_from_world * vec4(world_position, 1.0);
    out.uv = vec2(corner.x + 0.5, 0.5 - corner.y);
    out.color = vec4(
        color_over_life(min(life, 1.0)) * fire.emission.w,
        alpha_over_life(min(life, 1.0)) * alive,
    );
    out.view_depth = -(view.view_from_world * vec4(world_position, 1.0)).z;
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    let glow = textureSample(glow_texture, glow_sampler, in.uv);
    let alpha = glow.a * in.color.a;
    var out: FragmentOutput;
    // added to what is behind: the pipeline blends premultiplied, and a zero alpha keeps all of it
    out.color = vec4(glow.rgb * in.color.rgb * alpha, 0.0);
#ifdef TRANSPARENT_FOCUS_OUTPUT
    out.focus = vec4(in.view_depth, 1.0, 0.0, 0.0);
#endif
    return out;
}
