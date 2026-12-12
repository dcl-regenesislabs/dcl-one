//! Translation of `PbParticleSystem` into the fixed-layout uniforms the shaders read, the
//! feature bits that select shader code, and the CPU-side spawner.

use bevy::{prelude::*, render::render_resource::ShaderDefVal};
use dcl_component::proto_components::{
    common::{Color4, ColorRange, FloatRange, Quaternion, Vector3},
    sdk::components::{
        pb_particle_system::{BlendMode, PlaybackState, Shape, SimulationSpace},
        PbParticleSystem,
    },
    Color4DclToBevy,
};

/// Keep in sync with https://github.com/robtfm/movement-scene/blob/main/src/constants.ts
const GRAVITY: Vec3 = Vec3::new(0., -10., 0.);
/// Seconds of continuous emission for a non-looping system.
const CYCLE_DURATION: f32 = 1.0;
/// Byte size of `Particle` in common.wgsl.
pub const PARTICLE_SIZE: u64 = 80;
/// The ring offset and count share a u32 mesh tag.
pub const MAX_CAPACITY: u32 = u16::MAX as u32;
pub const WORKGROUP_SIZE: u32 = 64;

/// Feature bits. Each selects a shader def; the uniform always carries every value.
pub mod features {
    pub const SHAPE_MASK: u32 = 0b11;
    pub const SHAPE_POINT: u32 = 0;
    pub const SHAPE_SPHERE: u32 = 1;
    pub const SHAPE_CONE: u32 = 2;
    pub const SHAPE_BOX: u32 = 3;
    pub const LIMIT_VELOCITY: u32 = 1 << 2;
    pub const ROTATE_OVER_TIME: u32 = 1 << 3;
    pub const WORLD_SPACE: u32 = 1 << 4;
    pub const TEXTURE: u32 = 1 << 5;
    pub const SPRITE_SHEET: u32 = 1 << 6;
    pub const BILLBOARD: u32 = 1 << 7;
    pub const FACE_TRAVEL: u32 = 1 << 8;
    pub const SIZE_OVER_TIME: u32 = 1 << 9;
    pub const COLOR_OVER_TIME: u32 = 1 << 10;

    /// bits the simulation shader varies on
    pub const SIM_MASK: u32 = SHAPE_MASK | LIMIT_VELOCITY | ROTATE_OVER_TIME | WORLD_SPACE;
    /// bits the render shader varies on
    pub const RENDER_MASK: u32 = WORLD_SPACE
        | TEXTURE
        | SPRITE_SHEET
        | BILLBOARD
        | FACE_TRAVEL
        | SIZE_OVER_TIME
        | COLOR_OVER_TIME;
}

pub fn shader_defs(features: u32) -> Vec<ShaderDefVal> {
    let mut defs = Vec::new();
    match features & features::SHAPE_MASK {
        features::SHAPE_SPHERE => defs.push("SHAPE_SPHERE".into()),
        features::SHAPE_CONE => defs.push("SHAPE_CONE".into()),
        features::SHAPE_BOX => defs.push("SHAPE_BOX".into()),
        _ => (),
    }
    for (bit, name) in [
        (features::LIMIT_VELOCITY, "LIMIT_VELOCITY"),
        (features::ROTATE_OVER_TIME, "ROTATE_OVER_TIME"),
        (features::WORLD_SPACE, "WORLD_SPACE"),
        (features::TEXTURE, "TEXTURE"),
        (features::SPRITE_SHEET, "SPRITE_SHEET"),
        (features::BILLBOARD, "BILLBOARD"),
        (features::FACE_TRAVEL, "FACE_TRAVEL"),
        (features::SIZE_OVER_TIME, "SIZE_OVER_TIME"),
        (features::COLOR_OVER_TIME, "COLOR_OVER_TIME"),
    ] {
        if features & bit != 0 {
            defs.push(name.into());
        }
    }
    defs
}

mod uniforms {
    #![expect(
        dead_code,
        reason = "the ShaderType derive emits a never-called check fn per field"
    )]

    use bevy::{prelude::*, render::render_resource::ShaderType};

    /// Matches `SimParams` in common.wgsl.
    #[derive(ShaderType, Clone, Copy, Debug, Default)]
    pub struct SimParams {
        pub emitter_transform: Mat4,
        pub emitter_rotation: Vec4,
        pub emitter_inv_rotation: Vec4,
        pub initial_rotation: Vec4,
        pub angular_velocity: Vec4,
        pub color_min: Vec4,
        pub color_max: Vec4,
        pub acceleration: Vec3,
        pub lifetime: f32,
        pub box_size: Vec3,
        pub shape_radius: f32,
        pub emitter_travel: Vec3,
        pub spread_first: f32,
        pub cone_angle: f32,
        pub speed_min: f32,
        pub speed_max: f32,
        pub size_min: f32,
        pub size_max: f32,
        pub limit_speed: f32,
        pub limit_dampen: f32,
        pub dt: f32,
        pub seed: u32,
        pub first_slot: u32,
        pub slot_count: u32,
        pub spawn_count: u32,
        pub capacity: u32,
        pub spread_step: f32,
        pub spread_count: u32,
        /// the start roll of a billboard, radians clockwise on screen; it rolls by
        /// `angular_velocity.z` per second
        pub initial_roll: f32,
    }

    /// Matches `RenderParams` in common.wgsl.
    #[derive(ShaderType, Clone, Copy, Debug, Default)]
    pub struct RenderParams {
        pub color_over_time_start: Vec4,
        pub color_over_time_end: Vec4,
        pub size_over_time: Vec2,
        pub sprite_tiles: UVec2,
        pub frames_per_second: f32,
        pub capacity: u32,
        pub _pad: Vec2,
    }
}
pub use uniforms::{RenderParams, SimParams};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BurstConfig {
    pub time: f32,
    pub count: u32,
    /// `None` = repeat forever
    pub cycles: Option<u32>,
    pub interval: f32,
    pub probability: f32,
}

#[derive(Clone, Debug)]
pub struct EmitterConfig {
    pub features: u32,
    pub sim: SimParams,
    pub render: RenderParams,
    pub max_particles: u32,
    pub rate: f32,
    pub looping: bool,
    pub prewarm: bool,
    pub bursts: Vec<BurstConfig>,
    pub playback: PlaybackState,
    pub active: bool,
    pub alpha_mode: AlphaMode,
}

fn linear(color: Option<Color4>) -> Vec4 {
    color
        .map(|color| color.convert_srgba().to_linear().to_vec4())
        .unwrap_or(Vec4::ONE)
}

fn range(range: Option<FloatRange>, default: f32) -> (f32, f32) {
    range
        .map(|range| (range.start, range.end))
        .unwrap_or((default, default))
}

/// A quaternion's Euler angles in radians, in the proto's order and frame: Z, then X, then
/// Y, as `(x, y, z)`. Each angle is read in [0, 2π), except that one less than
/// [`WRAP_TOLERANCE`] below zero, the rounding error of a quaternion with no turn about that
/// axis, stays near zero rather than becoming a full turn. Near a quarter turn about X, where
/// Z and Y coincide, the whole turn reads as Y and Z is zero. A zero or invalid quaternion has
/// no angles.
fn euler_angles(quat: Quaternion) -> Option<Vec3> {
    let len = (quat.x * quat.x + quat.y * quat.y + quat.z * quat.z + quat.w * quat.w).sqrt();
    if !(len.is_finite() && len > 0.) {
        return None;
    }
    let (x, y, z, w) = (quat.x / len, quat.y / len, quat.z / len, quat.w / len);
    // the rotation matrix Ry * Rx * Rz has row 0 (.., .., sin Y cos X),
    // row 1 (cos X sin Z, cos X cos Z, -sin X) and row 2 (.., .., cos Y cos X)
    let sin_x = 2. * (w * x - y * z);
    let (angle_x, angle_y, angle_z) = if sin_x.abs() > GIMBAL_SIN {
        // cos X is zero and row 0 starts (cos(Y ∓ Z), ±sin(Y ∓ Z)): the turn reads as Y alone
        let (m00, m01) = (1. - 2. * (y * y + z * z), 2. * (x * y - w * z));
        let angle_y = if sin_x > 0. {
            m01.atan2(m00)
        } else {
            (-m01).atan2(m00)
        };
        (std::f32::consts::FRAC_PI_2.copysign(sin_x), angle_y, 0.)
    } else {
        (
            sin_x.asin(),
            (2. * (x * z + w * y)).atan2(1. - 2. * (x * x + y * y)),
            (2. * (x * y + w * z)).atan2(1. - 2. * (x * x + z * z)),
        )
    };
    Some(Vec3::new(angle_x, angle_y, angle_z).map(make_positive))
}

/// |sin X| above which [`euler_angles`] treats X as a quarter turn.
const GIMBAL_SIN: f32 = 0.9999;

/// Radians within which an angle just below zero counts as zero.
const WRAP_TOLERANCE: f32 = 1e-4;

/// An angle from [-π, π] read in [0, 2π), keeping rounding near zero at zero.
fn make_positive(angle: f32) -> f32 {
    if angle < -WRAP_TOLERANCE {
        angle + std::f32::consts::TAU
    } else {
        angle
    }
}

/// The roll a quaternion gives a camera-facing particle, in radians clockwise on screen.
///
/// Billboards keep facing the camera and turn only in the screen plane, by the
/// quaternion's Euler Z angle: the start roll for `initial_rotation`. Per second they roll by
/// the Z angle of `rotation_over_time`, which `angular_velocity.z` carries.
fn billboard_roll(quat: Quaternion) -> f32 {
    euler_angles(quat).map_or(0., |angles| angles.z)
}

fn color_range(range: Option<&ColorRange>) -> (Vec4, Vec4) {
    range
        .map(|range| (linear(range.start), linear(range.end)))
        .unwrap_or((Vec4::ONE, Vec4::ONE))
}

impl EmitterConfig {
    /// How far any particle can get from the emitter origin, in local units: the shape
    /// extent plus the furthest reach over a lifetime, plus half the largest quad.
    pub fn bound_radius(&self) -> f32 {
        let sim = &self.sim;
        let extent = match self.features & features::SHAPE_MASK {
            features::SHAPE_BOX => sim.box_size.abs().max_element() * 0.5,
            _ => sim.shape_radius,
        };
        let lifetime = sim.lifetime;
        let reach = sim.speed_max.max(sim.speed_min).abs() * lifetime
            + 0.5 * sim.acceleration.length() * lifetime * lifetime;
        let size = sim.size_max.max(sim.size_min).abs()
            * self
                .render
                .size_over_time
                .x
                .max(self.render.size_over_time.y)
                .abs()
                .max(1.);
        extent + reach + size * 0.5
    }

    pub fn from_proto(ps: &PbParticleSystem) -> Self {
        let mut features = 0;

        let (shape, shape_radius, cone_angle, box_size) = match ps.shape.as_ref() {
            None | Some(Shape::Point(_)) => (features::SHAPE_POINT, 0., 0., Vec3::ONE),
            Some(Shape::Sphere(sphere)) => (
                features::SHAPE_SPHERE,
                sphere.radius.unwrap_or(1.),
                0.,
                Vec3::ONE,
            ),
            Some(Shape::Cone(cone)) => (
                features::SHAPE_CONE,
                cone.radius.unwrap_or(1.),
                cone.angle.unwrap_or(25.).to_radians(),
                Vec3::ONE,
            ),
            Some(Shape::Box(r#box)) => (
                features::SHAPE_BOX,
                0.,
                0.,
                r#box
                    .size
                    .as_ref()
                    .map(Vector3::world_vec_to_vec3)
                    .unwrap_or(Vec3::ONE),
            ),
        };
        features |= shape;

        let (limit_speed, limit_dampen) = match ps.limit_velocity.as_ref() {
            Some(limit) => {
                features |= features::LIMIT_VELOCITY;
                (limit.speed, limit.dampen.unwrap_or(1.).clamp(0., 1.))
            }
            None => (0., 0.),
        };

        // Each Euler angle of `rotation_over_time` is read as radians per second about its
        // axis. For a turn about one axis that is the spin about it; with several, particles
        // spin about the axis of the combined rate, not the quaternion's own per-second turn.
        // The spin is about fixed axes, so with a tilted `initial_rotation` it is not about the
        // particle's own axes. In Bevy's frame the X and Y turns reverse.
        let angular_velocity = ps
            .rotation_over_time
            .and_then(euler_angles)
            .map_or(Vec3::ZERO, |angles| {
                Vec3::new(-angles.x, -angles.y, angles.z)
            });
        if angular_velocity != Vec3::ZERO {
            features |= features::ROTATE_OVER_TIME;
        }

        if ps.simulation_space() == SimulationSpace::PssWorld {
            features |= features::WORLD_SPACE;
        }
        if ps.billboard.unwrap_or(true) {
            features |= features::BILLBOARD;
        }
        if ps.face_travel_direction.unwrap_or(false) {
            features |= features::FACE_TRAVEL;
        }

        let size_over_time = range(ps.size_over_time, 1.);
        if size_over_time != (1., 1.) {
            features |= features::SIZE_OVER_TIME;
        }
        let color_over_time = color_range(ps.color_over_time.as_ref());
        if color_over_time != (Vec4::ONE, Vec4::ONE) {
            features |= features::COLOR_OVER_TIME;
        }

        let (sprite_tiles, frames_per_second) = match ps.sprite_sheet.as_ref() {
            Some(sheet) => {
                features |= features::SPRITE_SHEET;
                (
                    UVec2::new(sheet.tiles_x.max(1), sheet.tiles_y.max(1)),
                    sheet.frames_per_second.unwrap_or(30.),
                )
            }
            None => (UVec2::ONE, 0.),
        };

        let (speed_min, speed_max) = range(ps.initial_velocity_speed, 1.);
        let (size_min, size_max) = range(ps.initial_size, 1.);
        let (color_min, color_max) = color_range(ps.initial_color.as_ref());
        let additional_force = ps
            .additional_force
            .as_ref()
            .map(Vector3::world_vec_to_vec3)
            .unwrap_or(Vec3::ZERO);

        let sim = SimParams {
            emitter_transform: Mat4::IDENTITY,
            emitter_rotation: Vec4::from(Quat::IDENTITY),
            emitter_inv_rotation: Vec4::from(Quat::IDENTITY),
            initial_rotation: Vec4::from(
                ps.initial_rotation
                    .map(|quat| quat.to_bevy_normalized())
                    .unwrap_or_default(),
            ),
            angular_velocity: angular_velocity.extend(0.),
            color_min,
            color_max,
            acceleration: GRAVITY * ps.gravity.unwrap_or(0.) + additional_force,
            lifetime: ps.lifetime.unwrap_or(5.).max(f32::EPSILON),
            box_size,
            shape_radius,
            emitter_travel: Vec3::ZERO,
            spread_first: 0.,
            cone_angle,
            speed_min,
            speed_max,
            size_min,
            size_max,
            limit_speed,
            limit_dampen,
            dt: 0.,
            seed: 0,
            first_slot: 0,
            slot_count: 0,
            spawn_count: 0,
            capacity: 0,
            spread_step: 0.,
            spread_count: 0,
            initial_roll: ps.initial_rotation.map(billboard_roll).unwrap_or(0.),
        };

        let render = RenderParams {
            color_over_time_start: color_over_time.0,
            color_over_time_end: color_over_time.1,
            size_over_time: Vec2::new(size_over_time.0, size_over_time.1),
            sprite_tiles,
            frames_per_second,
            capacity: 0,
            _pad: Vec2::ZERO,
        };

        let bursts = ps
            .bursts
            .as_ref()
            .map(|bursts| {
                bursts
                    .values
                    .iter()
                    .map(|burst| {
                        let interval = burst.interval.unwrap_or(0.01);
                        BurstConfig {
                            time: burst.time.max(0.),
                            count: burst.count,
                            cycles: match burst.cycles.unwrap_or(1) {
                                0 => None,
                                cycles => Some(cycles.max(1) as u32),
                            },
                            // repeated bursts need a positive interval or they never end
                            interval: if interval.is_finite() {
                                interval.max(0.001)
                            } else {
                                0.001
                            },
                            probability: burst.probability.unwrap_or(1.).clamp(0., 1.),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        Self {
            features,
            sim,
            render,
            max_particles: ps.max_particles.unwrap_or(1000),
            rate: ps.rate.unwrap_or(10.).max(0.),
            looping: ps.r#loop.unwrap_or(true),
            prewarm: ps.prewarm.unwrap_or(false),
            bursts,
            playback: ps.playback_state(),
            active: ps.active.unwrap_or(true),
            alpha_mode: match ps.blend_mode() {
                BlendMode::PsbAlpha => AlphaMode::Blend,
                BlendMode::PsbAdd => AlphaMode::Add,
                BlendMode::PsbMultiply => AlphaMode::Multiply,
            },
        }
    }
}

#[derive(Clone, Debug)]
struct BurstState {
    config: BurstConfig,
    next: f32,
    remaining: Option<u32>,
}

/// What a step spawns: `count` particles, the first `rate_count` of them from the continuous rate.
/// Rate particle `n` leaves the emitter at `first + n * step` of the way through the step; a
/// burst's leave it at the step's end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spawn {
    pub count: u32,
    pub rate_count: u32,
    pub first: f32,
    pub step: f32,
}

/// Decides how many particles to spawn each frame: the continuous rate plus bursts.
#[derive(Clone, Debug, Default)]
pub struct Spawner {
    time: f32,
    accumulator: f32,
    bursts: Vec<BurstState>,
}

impl Spawner {
    pub fn new(config: &EmitterConfig) -> Self {
        let mut spawner = Self::default();
        spawner.sync_bursts(config);
        spawner
    }

    pub fn reset(&mut self, config: &EmitterConfig) {
        *self = Self::new(config);
    }

    /// Restart the burst schedule when the burst list changes; running bursts are kept.
    pub fn sync_bursts(&mut self, config: &EmitterConfig) {
        if self
            .bursts
            .iter()
            .map(|burst| burst.config)
            .eq(config.bursts.iter().copied())
        {
            return;
        }
        self.bursts = config
            .bursts
            .iter()
            .map(|config| BurstState {
                config: *config,
                next: self.time.max(config.time),
                remaining: config.cycles,
            })
            .collect();
    }

    pub fn tick(&mut self, dt: f32, config: &EmitterConfig) -> Spawn {
        let start = self.time;
        self.time += dt;

        let emitting = if config.looping {
            dt
        } else {
            (CYCLE_DURATION - start).clamp(0., dt)
        };
        let owed = self.accumulator;
        self.accumulator += config.rate * emitting;
        let whole = self.accumulator.floor();
        self.accumulator -= whole;
        let rate_count = whole as u32;
        let mut count = rate_count;
        let per_step = config.rate * dt;
        let (first, step) = if rate_count > 0 && per_step > 0. {
            ((1. - owed) / per_step, 1. / per_step)
        } else {
            (0., 0.)
        };

        for burst in &mut self.bursts {
            // bound the catch-up after a long stall
            let mut guard = 0;
            while burst.remaining != Some(0) && self.time >= burst.next && guard < 100 {
                guard += 1;
                if burst.config.probability >= 1.
                    || rand::random::<f32>() < burst.config.probability
                {
                    count += burst.config.count;
                }
                burst.next += burst.config.interval;
                if let Some(remaining) = burst.remaining.as_mut() {
                    *remaining -= 1;
                }
            }
        }

        Spawn {
            count,
            rate_count,
            first,
            step,
        }
    }
}

/// The live particles as a FIFO ring over the buffer: the CPU decides spawn counts and
/// knows every lifetime, so it knows which slots are live without reading the GPU back.
#[derive(Clone, Debug, Default)]
pub struct ParticleRing {
    /// simulation time, the sum of the dts sent to the shader
    time: f32,
    /// next slot to spawn into
    head: u32,
    /// live slots ending at `head`
    alive: u32,
    /// (death time, count) in spawn order
    events: std::collections::VecDeque<(f32, u32)>,
}

impl ParticleRing {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn alive(&self) -> u32 {
        self.alive
    }

    /// The oldest live slot.
    pub fn first(&self, capacity: u32) -> u32 {
        let capacity = capacity.max(1);
        (self.head + capacity - self.alive % capacity) % capacity
    }

    /// Advance one step: retire expired particles, then spawn up to `spawn` new ones.
    /// Returns (first live slot, live count, spawned count).
    pub fn step(&mut self, dt: f32, spawn: u32, lifetime: f32, capacity: u32) -> (u32, u32, u32) {
        self.time += dt;
        while let Some(&(death, count)) = self.events.front() {
            if death > self.time {
                break;
            }
            self.events.pop_front();
            self.alive = self.alive.saturating_sub(count);
        }
        // over capacity, drop the new ones (Unity stops emitting at max)
        let spawn = spawn.min(capacity.saturating_sub(self.alive));
        if spawn > 0 {
            self.events.push_back((self.time + lifetime, spawn));
            self.head = (self.head + spawn) % capacity.max(1);
            self.alive += spawn;
        }
        (self.first(capacity), self.alive, spawn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

    /// A rotation from Euler angles in degrees, in the proto's order: Z, then X, then Y.
    fn euler_degrees(x: f32, y: f32, z: f32) -> Quaternion {
        let q = Quat::from_rotation_y(y.to_radians())
            * Quat::from_rotation_x(x.to_radians())
            * Quat::from_rotation_z(z.to_radians());
        Quaternion {
            x: q.x,
            y: q.y,
            z: q.z,
            w: q.w,
        }
    }

    fn assert_near(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn billboard_roll_is_the_euler_z_angle() {
        assert_near(billboard_roll(euler_degrees(0., 0., 45.)), FRAC_PI_4);
        // the X and Y turns are dropped, the Z turn stays
        assert_near(
            billboard_roll(euler_degrees(30., 40., 50.)),
            50f32.to_radians(),
        );
        assert_near(
            billboard_roll(euler_degrees(-20., 170., 120.)),
            120f32.to_radians(),
        );
        // Euler angles are read in [0, 2π)
        assert_near(billboard_roll(euler_degrees(0., 0., -90.)), 3. * FRAC_PI_2);
        // the magnitude of the quaternion does not matter
        let mut doubled = euler_degrees(0., 0., 45.);
        doubled.x *= 2.;
        doubled.y *= 2.;
        doubled.z *= 2.;
        doubled.w *= 2.;
        assert_near(billboard_roll(doubled), FRAC_PI_4);
    }

    #[test]
    fn billboard_roll_of_identity_zero_or_invalid_is_zero() {
        assert_eq!(billboard_roll(euler_degrees(0., 0., 0.)), 0.);
        assert_eq!(billboard_roll(euler_degrees(0., 90., 0.)), 0.);
        let zero = Quaternion {
            x: 0.,
            y: 0.,
            z: 0.,
            w: 0.,
        };
        assert_eq!(billboard_roll(zero), 0.);
        let nan = Quaternion {
            x: f32::NAN,
            ..zero
        };
        assert_eq!(billboard_roll(nan), 0.);
        let roll = billboard_roll(euler_degrees(10., 20., 359.));
        assert!((0. ..TAU).contains(&roll), "{roll}");
    }

    #[test]
    fn billboard_roll_without_a_z_turn_stays_near_zero() {
        // rounding can put the angle a hair below zero; that is no turn, not a full one
        assert_near(billboard_roll(euler_degrees(30., 40., 0.)), 0.);
        for x in (-80..=80).step_by(10) {
            for y in (-180..=180).step_by(10) {
                let roll = billboard_roll(euler_degrees(x as f32, y as f32, 0.));
                assert!(roll.abs() < 1e-3, "X {x} Y {y}: {roll}");
            }
        }
    }

    #[test]
    fn billboard_roll_at_gimbal_lock_is_zero() {
        // a quarter turn about X folds the Z turn into Y, so no roll is left
        assert_eq!(billboard_roll(euler_degrees(90., 0., 30.)), 0.);
        assert_eq!(billboard_roll(euler_degrees(-90., 0., 30.)), 0.);
        assert_eq!(billboard_roll(euler_degrees(90., 45., 30.)), 0.);
    }

    #[test]
    fn billboard_roll_reaches_the_shader_params() {
        let config = EmitterConfig::from_proto(&PbParticleSystem {
            initial_rotation: Some(euler_degrees(0., 0., 45.)),
            rotation_over_time: Some(euler_degrees(0., 0., 90.)),
            ..Default::default()
        });
        assert_near(config.sim.initial_roll, FRAC_PI_4);
        assert_near(config.sim.angular_velocity.z, FRAC_PI_2);
        assert_ne!(config.features & features::BILLBOARD, 0);
        assert_ne!(config.features & features::ROTATE_OVER_TIME, 0);
    }

    #[test]
    fn a_negative_roll_rate_wraps_to_a_positive_one() {
        // -90°/s reads as 270°/s clockwise, as the Euler angle in [0, 2π) gives it
        let config = EmitterConfig::from_proto(&PbParticleSystem {
            rotation_over_time: Some(euler_degrees(0., 0., -90.)),
            ..Default::default()
        });
        assert_near(config.sim.angular_velocity.z, 3. * FRAC_PI_2);
    }

    #[test]
    fn no_rotation_leaves_billboards_unturned() {
        for rotation in [None, Some(euler_degrees(0., 0., 0.))] {
            let config = EmitterConfig::from_proto(&PbParticleSystem {
                initial_rotation: rotation,
                rotation_over_time: rotation,
                ..Default::default()
            });
            assert_eq!(config.sim.initial_roll, 0.);
            assert_eq!(config.sim.angular_velocity.z, 0.);
            assert_eq!(config.features & features::ROTATE_OVER_TIME, 0);
        }
    }

    /// The angular velocity of a `rotation_over_time` turning `degrees` about `axis`, in
    /// the proto's frame.
    fn spin(axis: Vec3, degrees: f32) -> Vec3 {
        let q = Quat::from_axis_angle(axis, degrees.to_radians());
        angular_velocity(Quaternion {
            x: q.x,
            y: q.y,
            z: q.z,
            w: q.w,
        })
    }

    /// The angular velocity `rotation_over_time` gives a particle, in Bevy's frame.
    fn angular_velocity(rotation_over_time: Quaternion) -> Vec3 {
        EmitterConfig::from_proto(&PbParticleSystem {
            rotation_over_time: Some(rotation_over_time),
            ..Default::default()
        })
        .sim
        .angular_velocity
        .truncate()
    }

    fn assert_near_vec(actual: Vec3, expected: Vec3) {
        assert!(
            actual.abs_diff_eq(expected, 1e-4),
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn rotation_over_time_spins_at_its_euler_rate() {
        assert_near_vec(spin(Vec3::Z, 10.), Vec3::Z * 10f32.to_radians());
        assert_near_vec(spin(Vec3::Z, 90.), Vec3::Z * FRAC_PI_2);
        // the proto's X and Y turns reverse in Bevy's frame
        assert_near_vec(spin(Vec3::X, 30.), -Vec3::X * 30f32.to_radians());
        assert_near_vec(spin(Vec3::Y, 10.), -Vec3::Y * 10f32.to_radians());
    }

    #[test]
    fn a_negative_rotation_over_time_wraps_to_a_positive_rate() {
        // -90° reads as 270°/s, as the Euler angle in [0, 2π) gives it
        assert_near_vec(spin(Vec3::Z, -90.), Vec3::Z * 3. * FRAC_PI_2);
    }

    #[test]
    fn a_zero_rotation_over_time_does_not_spin() {
        let config = EmitterConfig::from_proto(&PbParticleSystem {
            rotation_over_time: Some(Quaternion {
                x: 0.,
                y: 0.,
                z: 0.,
                w: 0.,
            }),
            ..Default::default()
        });
        assert_eq!(config.sim.angular_velocity, Vec4::ZERO);
        assert_eq!(config.features & features::ROTATE_OVER_TIME, 0);
    }

    #[test]
    fn rotation_over_time_reads_its_euler_angles_in_order() {
        // Z, then X, then Y: Ry(40) * Rx(30) * Rz(50) spins at 30, 40 and 50°/s
        assert_near_vec(
            angular_velocity(euler_degrees(30., 40., 50.)),
            Vec3::new(-30f32.to_radians(), -40f32.to_radians(), 50f32.to_radians()),
        );
    }

    #[test]
    fn rotation_over_time_without_a_z_turn_has_no_z_rate() {
        // Quaternion.fromEulerDegrees(45, 45, 0) as a scene sends it: its Z angle rounds to a
        // hair below zero, which is no turn, not a full turn per second
        let quat = Quaternion {
            x: 0.35355338,
            y: 0.35355338,
            z: -0.14644662,
            w: 0.8535534,
        };
        assert_near_vec(
            angular_velocity(quat),
            Vec3::new(-FRAC_PI_4, -FRAC_PI_4, 0.),
        );
        let config = EmitterConfig::from_proto(&PbParticleSystem {
            rotation_over_time: Some(quat),
            ..Default::default()
        });
        assert_near(config.sim.angular_velocity.z, 0.);
    }

    #[test]
    fn make_positive_keeps_rounding_near_zero() {
        assert!(make_positive(-1e-7).abs() < 1e-6);
        assert_eq!(make_positive(-0.5), TAU - 0.5);
        assert_eq!(make_positive(FRAC_PI_2), FRAC_PI_2);
    }

    #[test]
    fn euler_angles_at_gimbal_lock_read_the_turn_as_y() {
        // a quarter turn about X folds the Z turn into Y
        assert_near_vec(
            euler_angles(euler_degrees(90., 0., 30.)).unwrap(),
            Vec3::new(FRAC_PI_2, TAU - 30f32.to_radians(), 0.),
        );
        assert_near_vec(
            euler_angles(euler_degrees(-90., 0., 30.)).unwrap(),
            Vec3::new(3. * FRAC_PI_2, 30f32.to_radians(), 0.),
        );
        // the lock starts where |sin X| passes 0.9999, about 89.2°
        assert_near_vec(
            euler_angles(euler_degrees(89., 0., 30.)).unwrap(),
            Vec3::new(89f32.to_radians(), 0., 30f32.to_radians()),
        );
        assert_eq!(euler_angles(euler_degrees(89.5, 0., 30.)).unwrap().z, 0.);
    }

    fn rate(rate: f32) -> EmitterConfig {
        EmitterConfig::from_proto(&PbParticleSystem {
            rate: Some(rate),
            ..Default::default()
        })
    }

    /// The moments a spawner's rate particles leave the emitter over `steps`, in seconds.
    fn leave_times(spawner: &mut Spawner, config: &EmitterConfig, steps: &[f32]) -> Vec<f32> {
        let mut start = 0.;
        let mut times = Vec::new();
        for dt in steps {
            let spawn = spawner.tick(*dt, config);
            for n in 0..spawn.rate_count {
                let at = spawn.first + n as f32 * spawn.step;
                assert!(
                    (0. ..=1.0001).contains(&at),
                    "particle {n} at {at} of its step"
                );
                times.push(start + at * dt);
            }
            start += dt;
        }
        times
    }

    #[test]
    fn the_rate_spaces_its_particles_evenly_through_uneven_steps() {
        let config = rate(140.);
        let mut spawner = Spawner::new(&config);
        let steps = [0.016, 0.017, 0.033, 0.008, 0.016, 0.05, 0.0167, 0.004, 0.02];
        let times = leave_times(&mut spawner, &config, &steps);
        assert!(times.len() >= 20, "{} particles", times.len());
        for pair in times.windows(2) {
            let gap = pair[1] - pair[0];
            assert!((gap - 1. / 140.).abs() < 1e-4, "gap {gap}");
        }
    }

    #[test]
    fn a_step_with_no_rate_particle_spreads_none() {
        // 10 a second: most 16 ms steps spawn nothing
        let config = rate(10.);
        let mut spawner = Spawner::new(&config);
        let spawn = spawner.tick(0.016, &config);
        assert_eq!(spawn, Spawn::default());
        // and a system with no rate at all never divides by it
        let config = rate(0.);
        let mut spawner = Spawner::new(&config);
        assert_eq!(spawner.tick(0.016, &config), Spawn::default());
    }

    #[test]
    fn a_burst_is_counted_after_the_rate() {
        let mut config = rate(100.);
        config.bursts = vec![BurstConfig {
            time: 0.,
            count: 7,
            cycles: Some(1),
            interval: 0.01,
            probability: 1.,
        }];
        let mut spawner = Spawner::new(&config);
        let spawn = spawner.tick(0.05, &config);
        assert_eq!((spawn.count, spawn.rate_count), (12, 5));
    }
}
