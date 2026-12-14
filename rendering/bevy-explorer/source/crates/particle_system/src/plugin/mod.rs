//! Scene-side plugin: turns each `PbParticleSystem` into a renderer child entity holding the
//! particle buffer, its material and the CPU spawner. Value changes update the emitter in
//! place so live particles survive; removing the component purges them.

mod config;
mod debug_panel;
mod material;
mod simulate;

use bevy::{
    pbr::MaterialPlugin,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::{
        mesh::{Indices, MeshTag, PrimitiveTopology},
        primitives::Aabb,
        render_asset::RenderAssetUsages,
        render_resource::BufferUsages,
        storage::ShaderStorageBuffer,
        view::NoFrustumCulling,
    },
    transform::TransformSystem,
};
use common::{debug_panic, structs::PrimaryUser};
use dcl_component::{
    proto_components::{
        common::texture_union::Tex,
        sdk::components::{pb_particle_system::PlaybackState, PbParticleSystem},
    },
    ComponentPosition, SceneComponentId,
};
use scene_runner::{
    renderer_context::RendererSceneContext,
    update_world::{material::TextureResolver, AddCrdtInterfaceExt},
    ContainerEntity, ContainingScene,
};

use crate::ParticleSystem;
use config::{
    features, EmitterConfig, ParticleRing, SimParams, Spawn, Spawner, MAX_CAPACITY, PARTICLE_SIZE,
};
use material::ParticleMaterial;
use simulate::ParticleSimulatePlugin;

/// Prewarm simulates one lifetime in steps of this many seconds.
const PREWARM_STEP: f32 = 1. / 30.;
const MAX_PREWARM_STEPS: usize = 300;
/// Smallest quad mesh handed to a live emitter; buckets double from here.
const MIN_MESH_QUADS: u32 = 16;

pub struct ParticleSystemPlugin;

impl Plugin for ParticleSystemPlugin {
    fn build(&self, app: &mut App) {
        crate::embed_shaders(app);

        app.add_plugins((
            MaterialPlugin::<ParticleMaterial> {
                prepass_enabled: false,
                shadows_enabled: false,
                ..default()
            },
            ParticleSimulatePlugin,
        ));

        app.init_resource::<ActiveScenes>();
        app.init_resource::<ParticleMeshes>();
        app.add_plugins(debug_panel::ParticleDebugPanelPlugin);

        app.add_crdt_lww_component::<PbParticleSystem, ParticleSystem>(
            SceneComponentId::PARTICLE_SYSTEM,
            ComponentPosition::EntityOnly,
        );

        app.add_systems(Update, (collect_active_scenes, sync_emitters));
        app.add_systems(
            PostUpdate,
            tick_emitters.after(TransformSystem::TransformPropagate),
        );

        app.add_observer(particle_system_on_remove);
    }
}

#[derive(Default, Resource, Deref, DerefMut)]
struct ActiveScenes(HashSet<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ParticleRenderers)]
struct ParticleRendererOf(Entity);

#[derive(Component)]
#[relationship_target(relationship = ParticleRendererOf)]
struct ParticleRenderers(Vec<Entity>);

/// The live state of one particle system, on its renderer child entity.
#[derive(Component)]
pub struct ParticleEmitter {
    pub buffer: Handle<ShaderStorageBuffer>,
    pub capacity: u32,
    pub features: u32,
    pub config: EmitterConfig,
    /// simulation steps to run this frame, rebuilt by `tick_emitters`
    pub steps: Vec<SimParams>,
    spawner: Spawner,
    ring: ParticleRing,
    scene_root: Entity,
    material: Handle<ParticleMaterial>,
    pending_prewarm: bool,
    /// where the emitter was at the last step that emitted, while it keeps emitting
    emitted_from: Option<Vec3>,
}

/// Quad meshes by quad count; position.xy is the quad corner, position.z the quad index.
#[derive(Default, Resource)]
struct ParticleMeshes(HashMap<u32, Handle<Mesh>>);

impl ParticleMeshes {
    fn get(&mut self, quads: u32, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        self.0
            .entry(quads)
            .or_insert_with(|| {
                let mut positions = Vec::with_capacity(quads as usize * 4);
                let mut indices = Vec::with_capacity(quads as usize * 6);
                for index in 0..quads {
                    let z = index as f32;
                    positions.extend([
                        [-0.5, -0.5, z],
                        [0.5, -0.5, z],
                        [0.5, 0.5, z],
                        [-0.5, 0.5, z],
                    ]);
                    let base = index * 4;
                    indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                }
                meshes.add(
                    Mesh::new(
                        PrimitiveTopology::TriangleList,
                        RenderAssetUsages::RENDER_WORLD,
                    )
                    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
                    .with_inserted_indices(Indices::U32(indices)),
                )
            })
            .clone()
    }
}

/// The mesh bucket for `alive` particles: the next power of two, at least
/// `MIN_MESH_QUADS`, at most the capacity.
fn mesh_quads(alive: u32, capacity: u32) -> u32 {
    alive
        .next_power_of_two()
        .max(MIN_MESH_QUADS)
        .min(capacity)
        .max(1)
}

fn particle_buffer(capacity: u32) -> ShaderStorageBuffer {
    let size = PARTICLE_SIZE * capacity as u64;
    // zeroed = every slot dead
    let mut buffer =
        ShaderStorageBuffer::new(&vec![0; size as usize], RenderAssetUsages::RENDER_WORLD);
    buffer.buffer_description.label = Some("particles");
    buffer.buffer_description.usage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
    buffer
}

/// Local-space emitters get an analytic bound for frustum culling; world-space particles
/// don't follow the transform, so those emitters are never culled.
fn apply_bounds(entity: &mut EntityCommands, config: &EmitterConfig) {
    if config.features & features::WORLD_SPACE != 0 {
        entity.remove::<Aabb>().insert(NoFrustumCulling);
    } else {
        let radius = config.bound_radius();
        entity
            .remove::<NoFrustumCulling>()
            .insert(Aabb::from_min_max(
                Vec3::splat(-radius),
                Vec3::splat(radius),
            ));
    }
}

fn collect_active_scenes(
    primary_user: Single<Entity, With<PrimaryUser>>,
    mut active_scenes: ResMut<ActiveScenes>,
    containing_scene: ContainingScene,
) {
    let player_in = containing_scene.get(*primary_user);
    if **active_scenes != player_in {
        **active_scenes = player_in;
    }
}

/// Create or update the renderer child for every new or changed `ParticleSystem`.
fn sync_emitters(
    mut commands: Commands,
    particle_systems: Query<
        (
            Entity,
            &ParticleSystem,
            Option<&ContainerEntity>,
            Option<&ParticleRenderers>,
        ),
        Changed<ParticleSystem>,
    >,
    renderer_scene_contexts: Query<&RendererSceneContext>,
    mut emitters: Query<&mut ParticleEmitter>,
    mut buffers: ResMut<Assets<ShaderStorageBuffer>>,
    mut materials: ResMut<Assets<ParticleMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut particle_meshes: ResMut<ParticleMeshes>,
    mut texture_resolver: TextureResolver,
) {
    for (entity, particle_system, maybe_container_entity, maybe_renderers) in &particle_systems {
        let Some(container_entity) = maybe_container_entity else {
            debug_panic!("Particle system does not have ContainerEntity.");
        };
        let Ok(renderer_scene_context) = renderer_scene_contexts.get(container_entity.root) else {
            debug_panic!("Particle system is not contained in a valid scene.");
        };

        let mut config = EmitterConfig::from_proto(particle_system);
        let texture = particle_system.texture.as_ref().and_then(|texture| {
            texture_resolver
                .resolve_texture(renderer_scene_context, &Tex::Texture(texture.clone()))
                .inspect_err(|err| {
                    error!("Could not resolve particle system texture due to '{err:?}'.")
                })
                .ok()
                .map(|resolved| resolved.image)
        });
        if texture.is_some() {
            config.features |= features::TEXTURE;
        }

        let existing = maybe_renderers
            .and_then(|renderers| renderers.collection().first().copied())
            .and_then(|child| emitters.get_mut(child).ok().map(|emitter| (child, emitter)));

        match existing {
            Some((child, mut emitter)) => {
                debug!(
                    "particle emitter {child} updated: features {:#x}",
                    config.features
                );
                // modify in place: live particles survive value changes; the buffer only
                // grows, so lowering max_particles keeps the old limit
                let capacity = config
                    .max_particles
                    .clamp(1, MAX_CAPACITY)
                    .max(emitter.capacity);
                if capacity != emitter.capacity {
                    emitter.buffer = buffers.add(particle_buffer(capacity));
                    emitter.capacity = capacity;
                    emitter.ring.reset();
                }

                let was = emitter.config.playback;
                if config.playback == PlaybackState::PsStopped && was != PlaybackState::PsStopped {
                    emitter.ring.reset();
                }
                if config.playback != PlaybackState::PsStopped && was == PlaybackState::PsStopped {
                    let spawner_config = config.clone();
                    emitter.spawner.reset(&spawner_config);
                    emitter.pending_prewarm = config.prewarm && config.looping;
                }
                emitter.spawner.sync_bursts(&config);

                config.render.capacity = capacity;
                if let Some(material) = materials.get_mut(&emitter.material) {
                    material.params = config.render;
                    material.particles = emitter.buffer.clone();
                    material.texture = texture;
                    material.features = config.features;
                    material.alpha_mode = config.alpha_mode;
                }
                apply_bounds(&mut commands.entity(child), &config);
                emitter.features = config.features;
                emitter.config = config;
            }
            None => {
                let capacity = config.max_particles.clamp(1, MAX_CAPACITY);
                config.render.capacity = capacity;
                let buffer = buffers.add(particle_buffer(capacity));
                let material = materials.add(ParticleMaterial {
                    params: config.render,
                    particles: buffer.clone(),
                    texture,
                    features: config.features,
                    alpha_mode: config.alpha_mode,
                });
                let spawner = Spawner::new(&config);
                let pending_prewarm = config.prewarm && config.looping;
                debug!(
                    "particle emitter for {entity} created: features {:#x}, capacity {capacity}, rate {}, playback {:?}, bursts {}",
                    config.features, config.rate, config.playback, config.bursts.len()
                );
                let mut child = commands.spawn((
                    ChildOf(entity),
                    ParticleRendererOf(entity),
                    Transform::default(),
                    Visibility::Hidden,
                    Mesh3d(particle_meshes.get(mesh_quads(0, capacity), &mut meshes)),
                    MeshMaterial3d(material.clone()),
                    MeshTag(0),
                ));
                apply_bounds(&mut child, &config);
                child.insert(ParticleEmitter {
                    buffer,
                    capacity,
                    features: config.features,
                    config,
                    steps: Vec::new(),
                    spawner,
                    ring: ParticleRing::default(),
                    scene_root: container_entity.root,
                    material,
                    pending_prewarm,
                    emitted_from: None,
                });
            }
        }
    }
}

fn particle_system_on_remove(
    trigger: Trigger<OnRemove, ParticleSystem>,
    mut commands: Commands,
    renderers: Query<&ParticleRenderers>,
) {
    if let Ok(renderers) = renderers.get(trigger.target()) {
        for renderer in renderers.collection() {
            commands.entity(*renderer).try_despawn();
        }
    }
}

/// Build this frame's simulation steps: the spawner decides how many particles to emit,
/// the ring tracks which slots are live, the shader does the rest. The live range goes to
/// the vertex shader through the mesh tag, and the mesh is sized to the live count.
fn tick_emitters(
    time: Res<Time>,
    active_scenes: Res<ActiveScenes>,
    mut particle_meshes: ResMut<ParticleMeshes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut emitters: Query<(
        &mut ParticleEmitter,
        &GlobalTransform,
        &mut MeshTag,
        &mut Mesh3d,
        &mut Visibility,
    )>,
) {
    let dt = time.delta_secs();
    for (mut emitter, transform, mut tag, mut mesh, mut visibility) in &mut emitters {
        let ParticleEmitter {
            capacity,
            config,
            steps,
            spawner,
            ring,
            scene_root,
            pending_prewarm,
            emitted_from,
            ..
        } = &mut *emitter;
        steps.clear();

        let playing = config.playback == PlaybackState::PsPlaying;
        let emitting = playing && config.active && active_scenes.contains(scene_root);

        let (_, rotation, _) = transform.to_scale_rotation_translation();
        let mut params = config.sim;
        params.emitter_transform = transform.compute_matrix();
        params.emitter_rotation = Vec4::from(rotation);
        params.emitter_inv_rotation = Vec4::from(rotation.inverse());
        params.capacity = *capacity;

        // the way the emitter came since the step before, for the particles its rate spawns on
        // the way; an emitter that starts emitting here has no way to leave them on
        let translation = transform.translation();
        let travel = match (emitting, emitted_from.take()) {
            (true, Some(from)) => translation - from,
            _ => Vec3::ZERO,
        };
        if emitting {
            *emitted_from = Some(translation);
        }

        let mut push = |dt: f32, spawn: Spawn, travel: Vec3| {
            let (first, alive, spawned) =
                ring.step(dt, spawn.count, config.sim.lifetime, *capacity);
            steps.push(SimParams {
                dt,
                seed: rand::random(),
                first_slot: first,
                slot_count: alive,
                spawn_count: spawned,
                emitter_travel: travel,
                spread_first: spawn.first,
                spread_step: spawn.step,
                // over capacity the ring drops the newest
                spread_count: spawn.rate_count.min(spawned),
                ..params
            });
        };

        if *pending_prewarm && emitting {
            *pending_prewarm = false;
            let count =
                ((config.sim.lifetime / PREWARM_STEP).ceil() as usize).clamp(1, MAX_PREWARM_STEPS);
            let step = config.sim.lifetime / count as f32;
            for _ in 0..count {
                // prewarmed particles are as if emitted where the emitter is now
                push(step, spawner.tick(step, config), Vec3::ZERO);
            }
        }

        if playing {
            let spawn = if emitting {
                spawner.tick(dt, config)
            } else {
                Spawn::default()
            };
            push(dt, spawn, travel);
        }

        let alive = ring.alive();
        let new_tag = ring.first(*capacity) | (alive << 16);
        if tag.0 != new_tag {
            tag.0 = new_tag;
            // bevy's mesh extraction doesn't watch MeshTag (0.16); Mesh3d is on its list
            mesh.set_changed();
        }
        let new_visibility = if alive == 0 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *visibility != new_visibility {
            *visibility = new_visibility;
        }
        if alive > 0 {
            let quads = mesh_quads(alive, *capacity);
            let handle = particle_meshes.get(quads, &mut meshes);
            if mesh.0 != handle {
                mesh.0 = handle;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use bevy::{
        render::{
            camera::RenderTarget,
            gpu_readback::{Readback, ReadbackComplete},
            render_resource::{CachedPipelineState, PipelineCache, PipelineDescriptor},
            RenderApp,
        },
        time::TimeUpdateStrategy,
    };
    use dcl_component::proto_components::{
        common::{FloatRange, Quaternion, Vector3},
        sdk::components::pb_particle_system::{self, Shape, SimulationSpace},
    };
    use pipeline_test::{
        compile_pipelines, fragment_pipelines, gpu_errors, headless_app, render_target,
        spawn_prepass_cameras, web_limited_app,
    };

    use super::*;

    const RENDER_SHADER: &str = "embedded://particle_system/shaders/render.wgsl";
    const SIMULATE_SHADER: &str = "embedded://particle_system/shaders/simulate.wgsl";

    const RATE: f32 = 140.;
    const SPEED: f32 = 15.;

    /// An emitter as `sync_emitters` makes one, in a scene that is active.
    fn emitter(
        app: &mut App,
        config: EmitterConfig,
        buffer: Handle<ShaderStorageBuffer>,
        material: Handle<ParticleMaterial>,
    ) -> ParticleEmitter {
        let scene_root = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<ActiveScenes>()
            .insert(scene_root);
        ParticleEmitter {
            buffer,
            capacity: config.max_particles,
            features: config.features,
            spawner: Spawner::new(&config),
            config,
            steps: Vec::new(),
            ring: ParticleRing::default(),
            scene_root,
            material,
            pending_prewarm: false,
            emitted_from: None,
        }
    }

    fn app_with_emitter(particle_system: PbParticleSystem) -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ActiveScenes>()
            .init_resource::<ParticleMeshes>()
            .init_resource::<Assets<Mesh>>()
            .add_systems(Update, tick_emitters);
        let config = EmitterConfig::from_proto(&particle_system);
        let emitter = emitter(&mut app, config, Handle::default(), Handle::default());
        let emitter = app
            .world_mut()
            .spawn((
                emitter,
                GlobalTransform::default(),
                MeshTag(0),
                Mesh3d::default(),
                Visibility::Hidden,
            ))
            .id();
        (app, emitter)
    }

    fn trail() -> PbParticleSystem {
        PbParticleSystem {
            rate: Some(RATE),
            lifetime: Some(0.35),
            max_particles: Some(1000),
            simulation_space: Some(SimulationSpace::PssWorld as i32),
            ..Default::default()
        }
    }

    /// One frame of `dt` seconds with the emitter at `x`; returns its step.
    fn frame(app: &mut App, emitter: Entity, dt: f32, x: f32) -> SimParams {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        *app.world_mut().get_mut::<GlobalTransform>(emitter).unwrap() =
            GlobalTransform::from_translation(Vec3::new(x, 0., 0.));
        app.update();
        let steps = &app.world().get::<ParticleEmitter>(emitter).unwrap().steps;
        assert_eq!(steps.len(), 1);
        steps[0]
    }

    fn set_active(app: &mut App, emitter: Entity, active: bool) {
        app.world_mut()
            .get_mut::<ParticleEmitter>(emitter)
            .unwrap()
            .config
            .active = active;
    }

    #[test]
    fn a_moving_emitter_hands_the_shader_its_travel_and_evenly_timed_particles() {
        let (mut app, emitter) = app_with_emitter(trail());
        let (mut x, mut now) = (0., 0.);
        let mut left_at = Vec::new();
        // the first frame starts the emission; uneven frames after it
        let frames = [0.016, 0.017, 0.033, 0.009, 0.016, 0.05, 0.0167, 0.02];
        for (index, dt) in frames.into_iter().enumerate() {
            let from = x;
            x += SPEED * dt;
            let step = frame(&mut app, emitter, dt, x);
            let travel = if index == 0 { 0. } else { x - from };
            assert!(
                step.emitter_travel.distance(Vec3::new(travel, 0., 0.)) < 1e-5,
                "frame {index}: travel {} of {travel}",
                step.emitter_travel
            );
            // no burst: every particle of the step is the rate's
            assert_eq!(step.spread_count, step.spawn_count);
            for n in 0..step.spread_count {
                let at = step.spread_first + n as f32 * step.spread_step;
                assert!(
                    (0. ..=1.0001).contains(&at),
                    "particle {n} at {at} of its step"
                );
                left_at.push(now + at * dt);
            }
            now += dt;
        }
        assert!(left_at.len() >= 20, "{} particles", left_at.len());
        // the particles leave the emitter one rate interval apart, across frames too
        for pair in left_at.windows(2) {
            let gap = pair[1] - pair[0];
            assert!((gap - 1. / RATE).abs() < 1e-4, "gap {gap}");
        }
    }

    #[test]
    fn an_emitter_that_starts_emitting_has_no_travel_from_where_it_was() {
        let mut particle_system = trail();
        particle_system.active = Some(false);
        let (mut app, emitter) = app_with_emitter(particle_system);
        frame(&mut app, emitter, 0.016, 0.);
        // moved 30 m while off, and switched on there
        set_active(&mut app, emitter, true);
        let step = frame(&mut app, emitter, 0.016, 30.);
        assert!(step.spread_count > 0);
        assert_eq!(step.emitter_travel, Vec3::ZERO);
        // switched off and on again later, it does not reach back to where it last emitted
        set_active(&mut app, emitter, false);
        frame(&mut app, emitter, 0.016, 60.);
        set_active(&mut app, emitter, true);
        let step = frame(&mut app, emitter, 0.016, 60.);
        assert!(step.spread_count > 0);
        assert_eq!(step.emitter_travel, Vec3::ZERO);
    }

    #[test]
    fn particles_dropped_over_capacity_are_not_spread() {
        let mut particle_system = trail();
        particle_system.max_particles = Some(3);
        let (mut app, emitter) = app_with_emitter(particle_system);
        frame(&mut app, emitter, 0.016, 0.);
        // the second frame owes 4 particles to a ring with 1 slot free
        let step = frame(&mut app, emitter, 0.03, 0.45);
        assert_eq!((step.spawn_count, step.spread_count), (1, 1));
    }

    /// `gpu_renderer` on `headless_app`, with a camera.
    fn gpu_app() -> App {
        let mut app = gpu_renderer(headless_app());
        let target = render_target(&mut app);
        app.world_mut().spawn((
            Camera3d::default(),
            Camera {
                target: RenderTarget::Image(target.into()),
                ..default()
            },
            Transform::from_xyz(0., 0., 5.).looking_at(Vec3::ZERO, Vec3::Y),
        ));
        app
    }

    /// `app`, a `pipeline_test` app, with the particle material and simulation as
    /// `ParticleSystemPlugin` adds them and `tick_emitters`, finished, with no camera. Each
    /// frame lasts what `TimeUpdateStrategy` says.
    fn gpu_renderer(mut app: App) -> App {
        crate::embed_shaders(&mut app);
        app.add_plugins((
            MaterialPlugin::<ParticleMaterial> {
                prepass_enabled: false,
                shadows_enabled: false,
                ..default()
            },
            ParticleSimulatePlugin,
        ))
        .init_resource::<ActiveScenes>()
        .init_resource::<ParticleMeshes>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )))
        .add_systems(
            PostUpdate,
            tick_emitters.after(TransformSystem::TransformPropagate),
        );
        app.finish();
        app.cleanup();
        app
    }

    /// An emitter with its buffer and material on the GPU. `readable` lets a test copy the
    /// buffer back.
    fn gpu_emitter(app: &mut App, mut config: EmitterConfig, readable: bool) -> Entity {
        let capacity = config.max_particles;
        config.render.capacity = capacity;
        let mut buffer = particle_buffer(capacity);
        if readable {
            buffer.buffer_description.usage |= BufferUsages::COPY_SRC;
        }
        let buffer = app
            .world_mut()
            .resource_mut::<Assets<ShaderStorageBuffer>>()
            .add(buffer);
        let material = app
            .world_mut()
            .resource_mut::<Assets<ParticleMaterial>>()
            .add(ParticleMaterial {
                params: config.render,
                particles: buffer.clone(),
                texture: None,
                features: config.features,
                alpha_mode: config.alpha_mode,
            });
        let emitter = emitter(app, config, buffer, material.clone());
        app.world_mut()
            .spawn((
                emitter,
                Transform::default(),
                Visibility::Hidden,
                Mesh3d::default(),
                MeshMaterial3d(material),
                MeshTag(0),
                NoFrustumCulling,
            ))
            .id()
    }

    /// A turn of `degrees` about the proto's Z axis.
    fn turn_z(degrees: f32) -> Option<Quaternion> {
        let half = degrees.to_radians() * 0.5;
        Some(Quaternion {
            x: 0.,
            y: 0.,
            z: half.sin(),
            w: half.cos(),
        })
    }

    /// How many compiled compute pipelines run the shader at `path`.
    fn compute_pipelines(app: &App, path: &str) -> usize {
        let shader = app
            .world()
            .resource::<AssetServer>()
            .get_handle::<Shader>(path)
            .unwrap_or_else(|| panic!("{path} never loaded"))
            .id();
        let cache = app.sub_app(RenderApp).world().resource::<PipelineCache>();
        cache
            .pipelines()
            .filter(|pipeline| {
                matches!(
                    &pipeline.descriptor,
                    PipelineDescriptor::ComputePipelineDescriptor(descriptor)
                        if descriptor.shader.id() == shader
                ) && matches!(pipeline.state, CachedPipelineState::Ok(_))
            })
            .count()
    }

    /// One emitter per orientation path, seen by both cameras of `spawn_prepass_cameras` so
    /// its simulate and render pipelines are queued, and frames that run the simulation on them.
    fn compile_orientation_variants(app: App) {
        let mut app = gpu_renderer(app);
        let errors = gpu_errors(&app);
        spawn_prepass_cameras(&mut app, Vec3::new(0., 0., 5.), Vec3::ZERO);
        // the sky cube uploads in one frame and reaches the first camera's view key in the
        // next, so the emitters below are specialized for each camera's final key only
        for _ in 0..3 {
            app.update();
        }

        let variants = [
            // camera-facing, no rotation
            PbParticleSystem::default(),
            // camera-facing with a start roll and a roll rate (ROTATE_OVER_TIME)
            PbParticleSystem {
                initial_rotation: turn_z(45.),
                rotation_over_time: turn_z(90.),
                ..default()
            },
            // along the velocity, which ignores the roll
            PbParticleSystem {
                face_travel_direction: Some(true),
                rotation_over_time: turn_z(90.),
                ..default()
            },
            // oriented by the particle's own rotation, local and world space
            PbParticleSystem {
                billboard: Some(false),
                rotation_over_time: turn_z(90.),
                ..default()
            },
            PbParticleSystem {
                billboard: Some(false),
                rotation_over_time: turn_z(90.),
                simulation_space: Some(SimulationSpace::PssWorld as i32),
                ..default()
            },
        ];
        for proto in variants {
            let config = EmitterConfig::from_proto(&PbParticleSystem {
                rate: Some(RATE),
                max_particles: Some(64),
                ..proto
            });
            gpu_emitter(&mut app, config, false);
        }

        compile_pipelines(&mut app);
        for _ in 0..3 {
            app.update();
        }
        let errors = errors.lock().unwrap();
        assert!(errors.is_empty(), "GPU errors:\n{}", errors.join("\n\n"));
        // render keys: BILLBOARD, BILLBOARD | FACE_TRAVEL, none, WORLD_SPACE, each for the two
        // cameras' view keys
        assert_eq!(fragment_pipelines(&app, RENDER_SHADER), 8);
        // simulate keys: none, ROTATE_OVER_TIME, ROTATE_OVER_TIME | WORLD_SPACE
        assert_eq!(compute_pipelines(&app, SIMULATE_SHADER), 3);
    }

    /// The simulate and render variants of every orientation path compile, and the simulation
    /// runs on them without a GPU error. Needs a GPU, so `#[ignore]`d; CI runs it on Linux with
    /// Mesa's Vulkan driver:
    ///
    /// ```text
    /// cargo test -p particle_system orientation_variants_compile -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs a GPU; run with --ignored"]
    fn orientation_variants_compile() {
        compile_orientation_variants(headless_app());
    }

    /// The same held to WebGPU's default limits, with meshes batched on the CPU as on the web.
    #[test]
    #[ignore = "needs a GPU; run with --ignored"]
    fn orientation_variants_compile_on_web_limits() {
        compile_orientation_variants(web_limited_app());
    }

    /// Compiles the simulate pipeline for every set of the feature bits it varies on (each
    /// shape, in world and in local space, with and without the speed limit and the rotation
    /// over time) and the render pipeline in both spaces, then runs frames that dispatch them
    /// with the bind groups `prepare_particle_sims` builds. Needs a GPU, so `#[ignore]`d:
    ///
    /// ```text
    /// cargo test -p particle_system every_simulate_pipeline_variant_compiles -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs a GPU; run with --ignored"]
    fn every_simulate_pipeline_variant_compiles() {
        let mut app = gpu_app();
        let errors = gpu_errors(&app);
        let variants: Vec<u32> = (0..=features::SIM_MASK)
            .filter(|bits| bits & !features::SIM_MASK == 0)
            .collect();
        for bits in &variants {
            let mut config = EmitterConfig::from_proto(&PbParticleSystem {
                rate: Some(RATE),
                max_particles: Some(64),
                ..Default::default()
            });
            config.features = (config.features & !features::SIM_MASK) | bits;
            gpu_emitter(&mut app, config, false);
        }

        compile_pipelines(&mut app);
        for _ in 0..5 {
            app.update();
        }

        assert_eq!(compute_pipelines(&app, SIMULATE_SHADER), variants.len());
        let render = fragment_pipelines(&app, RENDER_SHADER);
        assert!(render >= 2, "{render} render pipelines");
        let errors = errors.lock().unwrap();
        assert!(errors.is_empty(), "GPU errors:\n{}", errors.join("\n"));
    }

    /// The position and age of each live particle in a buffer copied back from the GPU
    /// (`Particle` in common.wgsl).
    fn live_particles(bytes: &[u8]) -> Vec<(Vec3, f32)> {
        let float = |particle: &[u8], at: usize| {
            f32::from_le_bytes(particle[at..at + 4].try_into().unwrap())
        };
        bytes
            .as_chunks::<{ PARTICLE_SIZE as usize }>()
            .0
            .iter()
            .filter_map(|particle| {
                let position =
                    Vec3::new(float(particle, 0), float(particle, 4), float(particle, 8));
                let (age, lifetime) = (float(particle, 12), float(particle, 28));
                (lifetime > 0. && age < lifetime).then_some((position, age))
            })
            .collect()
    }

    /// Runs the simulation on the GPU for two emitters moved together at 15 m/s through uneven
    /// frames, 140 particles a second with no speed of their own, and reads their buffers back:
    /// - in world space, the particles lie 15 / 140 m apart along the path, each as old as the
    ///   time since it left the emitter;
    /// - in local space, every particle is at the emitter's origin.
    ///
    /// Needs a GPU, so `#[ignore]`d:
    ///
    /// ```text
    /// cargo test -p particle_system a_moving_emitter_leaves_an_even_trail_on_the_gpu -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs a GPU; run with --ignored"]
    fn a_moving_emitter_leaves_an_even_trail_on_the_gpu() {
        let mut app = gpu_app();
        let errors = gpu_errors(&app);
        let still = |space: SimulationSpace, active: bool| {
            EmitterConfig::from_proto(&PbParticleSystem {
                rate: Some(RATE),
                lifetime: Some(30.),
                max_particles: Some(1024),
                initial_velocity_speed: Some(FloatRange { start: 0., end: 0. }),
                // a box of no size: every particle leaves from the emitter's origin
                shape: Some(Shape::Box(pb_particle_system::Box {
                    size: Some(Vector3::default()),
                })),
                simulation_space: Some(space as i32),
                active: Some(active),
                ..Default::default()
            })
        };
        let spaces = [SimulationSpace::PssWorld, SimulationSpace::PssLocal];

        // the pipelines compile on emitters that are then dropped, so that every particle of
        // the ones read back is simulated
        let warm_up = spaces.map(|space| gpu_emitter(&mut app, still(space, true), false));
        compile_pipelines(&mut app);
        for entity in warm_up {
            app.world_mut().despawn(entity);
        }

        let emitters = spaces.map(|space| gpu_emitter(&mut app, still(space, false), true));
        for _ in 0..3 {
            app.update();
        }
        for entity in emitters {
            set_active(&mut app, entity, true);
        }
        // the first frame starts the emission where the emitters stand; uneven frames after it
        let mut x = 0.;
        let mut moved_for = 0.;
        for (index, micros) in [
            16_000, 17_000, 33_000, 9_000, 16_000, 50_000, 16_700, 20_000, 16_000,
        ]
        .into_iter()
        .enumerate()
        {
            let frame = Duration::from_micros(micros);
            if index > 0 {
                x += SPEED * frame.as_secs_f32();
                moved_for += frame.as_secs_f32();
            }
            app.insert_resource(TimeUpdateStrategy::ManualDuration(frame));
            for entity in emitters {
                app.world_mut()
                    .get_mut::<Transform>(entity)
                    .unwrap()
                    .translation
                    .x = x;
            }
            app.update();
        }
        // nothing is emitted while the buffers are copied back
        for entity in emitters {
            set_active(&mut app, entity, false);
        }

        let read = emitters.map(|entity| {
            let buffer = app
                .world()
                .get::<ParticleEmitter>(entity)
                .unwrap()
                .buffer
                .clone();
            let bytes: Arc<Mutex<Option<Vec<u8>>>> = default();
            let sink = bytes.clone();
            app.world_mut().spawn(Readback::buffer(buffer)).observe(
                move |trigger: Trigger<ReadbackComplete>| {
                    *sink.lock().unwrap() = Some(trigger.event().0.clone());
                },
            );
            bytes
        });
        for _ in 0..20 {
            app.update();
            if read.iter().all(|bytes| bytes.lock().unwrap().is_some()) {
                break;
            }
        }
        let [world, local] =
            read.map(|bytes| live_particles(&bytes.lock().unwrap().take().expect("no readback")));
        {
            let errors = errors.lock().unwrap();
            assert!(errors.is_empty(), "GPU errors:\n{}", errors.join("\n"));
        }

        let spacing = SPEED / RATE;
        assert!(world
            .iter()
            .all(|(position, _)| position.y == 0. && position.z == 0.));
        // the particles of the frame that started the emission are where the emitter stood
        let mut trail: Vec<(f32, f32)> = world
            .iter()
            .filter(|(position, _)| position.x > 1e-4)
            .map(|(position, age)| (position.x, *age))
            .collect();
        trail.sort_by(|a, b| a.0.total_cmp(&b.0));
        println!(
            "{} particles on {x} m of path: {:?}",
            trail.len(),
            trail.iter().map(|(x, _)| x).collect::<Vec<_>>()
        );
        let expected = RATE * moved_for;
        assert!(
            (trail.len() as f32 - expected).abs() <= 1.,
            "{} particles of {expected}",
            trail.len()
        );
        let (oldest, newest) = (trail[0], trail[trail.len() - 1]);
        assert!(
            oldest.0 <= spacing + 1e-3,
            "the trail starts at {}",
            oldest.0
        );
        assert!(
            newest.0 <= x + 1e-4 && x - newest.0 < spacing + 1e-3,
            "the trail ends at {} behind the emitter at {x}",
            newest.0
        );
        for pair in trail.windows(2) {
            let gap = pair[1].0 - pair[0].0;
            assert!((gap - spacing).abs() < 1e-3, "gap {gap} of {spacing}");
            // the one further back left the emitter one rate interval earlier
            let older_by = pair[0].1 - pair[1].1;
            assert!((older_by - 1. / RATE).abs() < 2e-4, "{older_by} s older");
        }

        assert!(local.len() >= trail.len(), "{} particles", local.len());
        assert!(
            local.iter().all(|(position, _)| *position == Vec3::ZERO),
            "local-space particles away from the emitter: {local:?}"
        );
    }
}
