use bevy::{platform::collections::HashMap, prelude::*, render::view::RenderLayers};
use common::{
    structs::{AudioEmitter, AudioSettings, AudioType, OneShotAudio, PrimaryUser, SystemAudio},
    util::VolumePanning,
};
use ipfs::IpfsAssetServer;
use scene_runner::{ContainingScene, SceneEntity};

use crate::{
    audio_buffer_changes::{buffer_changes, BufferChange},
    audio_host_wasm::{send, AudioCommand, InstanceId},
};

pub struct AudioSourcePluginImpl;

impl Plugin for AudioSourcePluginImpl {
    fn build(&self, app: &mut App) {
        // still use kira for audio source asset management
        app.init_resource::<WebAudio>();
        app.add_systems(
            PostUpdate,
            (
                manage_audio_sources,
                play_system_audio,
                |mut ctx: ResMut<WebAudio>,
                 asset_events: EventReader<AssetEvent<bevy_kira_audio::AudioSource>>,
                 assets: ResMut<Assets<bevy_kira_audio::AudioSource>>| {
                    ctx.tick(asset_events, assets);
                },
            )
                .chain()
                .after(TransformSystem::TransformPropagate),
        );
    }
}

/// The engine's view of the page's audio graphs ([`crate::audio_host_wasm`]).
#[derive(Resource, Default)]
pub struct WebAudio {
    /// Clip durations in seconds. Zero marks an empty clip that needs no playback.
    buffers: HashMap<AssetId<bevy_kira_audio::AudioSource>, f64>,
    graphs: HashMap<Entity, (AssetId<bevy_kira_audio::AudioSource>, AudioGraph)>,
    next_instance: InstanceId,
}

impl WebAudio {
    fn tick(
        &mut self,
        mut asset_events: EventReader<AssetEvent<bevy_kira_audio::AudioSource>>,
        mut assets: ResMut<Assets<bevy_kira_audio::AudioSource>>,
    ) {
        for (id, change) in buffer_changes(asset_events.read()) {
            match change {
                BufferChange::Load => {
                    let Some(asset) = assets
                        .bypass_change_detection()
                        .get_mut_bypass_change_detection(id)
                    else {
                        continue;
                    };
                    if asset.sound.frames.is_empty() {
                        // A repeated event after upload must keep the original duration.
                        self.buffers.entry(id).or_insert(0.0);
                        continue;
                    }
                    let frames = asset
                        .sound
                        .frames
                        .iter()
                        .map(|f| (f.left + f.right) / 2.0)
                        .collect::<Vec<_>>();
                    let sample_rate = asset.sound.sample_rate as f32;
                    self.buffers
                        .insert(id, frames.len() as f64 / sample_rate as f64);
                    // The queued command owns the mono samples needed for playback.
                    asset.sound.frames = Default::default();
                    send(AudioCommand::LoadBuffer {
                        id,
                        sample_rate,
                        frames,
                    });
                }
                BufferChange::Drop => {
                    self.buffers.remove(&id);
                    send(AudioCommand::DropBuffer { id });
                }
            }
        }
    }

    /// Starts the sound already at this frame's `volume` and `panning`.
    fn start(
        &mut self,
        id: AssetId<bevy_kira_audio::AudioSource>,
        offset: Option<f32>,
        volume: f32,
        panning: f32,
    ) -> Option<AudioGraph> {
        let duration = *self.buffers.get(&id)?;
        let instance = self.next_instance;
        self.next_instance += 1;
        let gains = channel_gains(volume, panning);
        send(AudioCommand::Start {
            instance,
            buffer: id,
            offset,
            left: gains.left,
            right: gains.right,
        });
        Some(AudioGraph {
            instance,
            elapsed_time: 0.0,
            duration,
        })
    }
}

/// The page's per-channel gains for a mono sound at `volume` and `panning`: kira's own pan law,
/// so a web sound plays as loud and as far to one side as the native mixer plays it.
fn channel_gains(volume: f32, panning: f32) -> kira::Frame {
    kira::Frame::from_mono(volume).panned(panning)
}

pub struct AudioGraph {
    pub instance: InstanceId,
    pub elapsed_time: f64,
    pub duration: f64,
}

impl AudioGraph {
    pub fn stop(&self) {
        send(AudioCommand::Stop {
            instance: self.instance,
        });
    }
}

#[derive(Component)]
pub struct Playing;

#[derive(Component)]
pub struct RetryEmitter;

fn manage_audio_sources(
    mut commands: Commands,
    query: Query<
        (
            Entity,
            Ref<AudioEmitter>,
            Option<&GlobalTransform>,
            Option<&SceneEntity>,
            Option<&RenderLayers>,
            Option<&RetryEmitter>,
        ),
        Or<(
            Changed<AudioEmitter>,
            With<Playing>,
            // Include entities queued for retry: on wasm we can't start
            // playback until the web AudioBuffer is decoded, so the first
            // frame often fails and we insert RetryEmitter without a Playing
            // marker. Without this term the retry never fires.
            With<RetryEmitter>,
        )>,
    >,
    mut audio: ResMut<WebAudio>,
    containing_scene: ContainingScene,
    player: Query<Entity, With<PrimaryUser>>,
    settings: Res<AudioSettings>,
    pan: VolumePanning,
    time: Res<Time>,
) {
    let current_scenes = player
        .single()
        .ok()
        .map(|p| containing_scene.get(p))
        .unwrap_or_default();

    let mut prev_instances = std::mem::take(&mut audio.graphs);
    let elapsed = time.delta_secs_f64();

    for (ent, emitter, maybe_gt, maybe_scene_ent, maybe_layers, maybe_retry) in query.iter() {
        commands.entity(ent).try_remove::<RetryEmitter>();

        if !emitter.playing {
            if let Some((_, instance)) = prev_instances.remove(&ent) {
                instance.stop();
            }

            commands.entity(ent).try_remove::<Playing>();
            continue;
        }

        let existing = match prev_instances.remove(&ent) {
            Some((id, instance)) => {
                if id == emitter.handle.id()
                    && !(emitter.is_changed() && emitter.seek)
                    && (emitter.r#loop || instance.elapsed_time < instance.duration)
                {
                    // reuse existing only if same source AND still playing
                    Some(&mut audio.graphs.entry(ent).insert((id, instance)).into_mut().1)
                } else {
                    instance.stop();
                    None
                }
            }
            None => None,
        };

        if existing.is_none() && !emitter.is_changed() && maybe_retry.is_none() {
            commands.entity(ent).try_remove::<Playing>();
            continue;
        }

        let in_player_scene = maybe_scene_ent.is_some_and(|se| current_scenes.contains(&se.root));
        let source_volume = emitter.source_volume(&settings, in_player_scene);

        let (emitter_volume, panning) =
            pan.emitter_volume_and_panning(&emitter, maybe_gt, maybe_layers);
        let volume = source_volume * emitter_volume;

        let instance = match existing {
            Some(existing) => {
                existing.elapsed_time += elapsed * emitter.playback_speed as f64;
                existing
            }
            None => {
                if audio.buffers.get(&emitter.handle.id()) == Some(&0.0) {
                    commands.entity(ent).try_remove::<Playing>();
                    continue;
                }
                commands.entity(ent).try_insert(Playing);

                let Some(new_instance) =
                    audio.start(emitter.handle.id(), emitter.seek_time, volume, panning)
                else {
                    commands.entity(ent).try_insert(RetryEmitter);
                    continue;
                };

                &mut audio
                    .graphs
                    .entry(ent)
                    .insert((emitter.handle.id(), new_instance))
                    .into_mut()
                    .1
            }
        };

        if emitter.is_changed() || maybe_retry.is_some() {
            send(AudioCommand::SetPlayback {
                instance: instance.instance,
                looping: emitter.r#loop,
                rate: emitter.playback_speed,
            });
        }

        let gains = channel_gains(volume, panning);
        send(AudioCommand::Set {
            instance: instance.instance,
            left: gains.left,
            right: gains.right,
        });
    }

    for (_, (_, instance)) in prev_instances.drain() {
        instance.stop();
    }
}

fn play_system_audio(
    mut commands: Commands,
    mut events: EventReader<SystemAudio>,
    ipfas: IpfsAssetServer,
    stopped_playing: Query<Entity, (With<OneShotAudio>, Without<RetryEmitter>, Without<Playing>)>,
) {
    for event in events.read() {
        let handle = ipfas.asset_server().load(&event.path);
        debug!("play system audio {}", event.path);
        commands.spawn((
            AudioEmitter {
                handle,
                volume: event.volume,
                global: true,
                ty: AudioType::System,
                ..Default::default()
            },
            OneShotAudio,
        ));
    }

    for ent in stopped_playing.iter() {
        debug!("drop system audio");
        commands.entity(ent).despawn();
    }
}
