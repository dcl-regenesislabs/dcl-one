use std::path::PathBuf;

use bevy::{prelude::*, render::view::RenderLayers};
use common::{
    sets::{SceneSets, SetupSets},
    structs::{
        AudioEmitter, AudioType, PrimaryCameraRes, Rolloff, SystemAudio,
        PRIMARY_AVATAR_LIGHT_LAYER_INDEX,
    },
    util::AudioReceiver,
};
use dcl_component::{proto_components::sdk::components::PbAudioSource, SceneComponentId};
use dcl_types::interface::ComponentPosition;
use ipfs::{
    ipfs_path::{IpfsPath, IpfsType},
    IpfsAssetServer,
};
use scene_runner::{
    initialize_scene::SuperUserScene, renderer_context::RendererSceneContext,
    update_world::AddCrdtInterfaceExt, SceneEntity,
};

#[derive(Component, Debug)]
pub struct AudioSource(PbAudioSource);

impl From<PbAudioSource> for AudioSource {
    fn from(value: PbAudioSource) -> Self {
        Self(value)
    }
}

pub struct AudioSourcePlugin;

impl Plugin for AudioSourcePlugin {
    fn build(&self, app: &mut App) {
        // Custom `.audio` loader for scene-content clips fetched by content hash
        // (no on-wire extension). Format is detected from the byte stream.
        app.register_asset_loader(crate::audio_loader::AudioAssetLoader);
        app.add_event::<SystemAudio>();
        app.add_crdt_lww_component::<PbAudioSource, AudioSource>(
            SceneComponentId::AUDIO_SOURCE,
            ComponentPosition::EntityOnly,
        );
        app.add_systems(Update, map_scene_audio_sources.in_set(SceneSets::PostLoop));
        app.add_systems(Startup, setup_audio.in_set(SetupSets::Main));
    }

    fn finish(&self, app: &mut App) {
        if !app.is_plugin_added::<bevy_kira_audio::AudioPlugin>() {
            error!("bevy_kira_audio is missing, there will be no sounds.");
        }
    }
}

/// A scene re-sends `current_time` with every change of the component (volume, loop, pitch), so
/// only a value that differs from the previous write's is a seek. Sending the component again
/// unchanged is the scene's request to play from `current_time` again.
fn asks_to_seek(previous: Option<&AudioEmitter>, next: &AudioEmitter) -> bool {
    next.seek_time.is_some()
        && previous.is_some_and(|previous| {
            previous.seek_time != next.seek_time || same_playback(previous, next)
        })
}

fn same_playback(a: &AudioEmitter, b: &AudioEmitter) -> bool {
    a.playing == b.playing
        && a.playback_speed == b.playback_speed
        && a.r#loop == b.r#loop
        && a.volume == b.volume
        && a.global == b.global
        && a.seek_time == b.seek_time
}

fn setup_audio(mut commands: Commands, camera: Res<PrimaryCameraRes>) {
    commands.entity(camera.0).try_insert(AudioReceiver {
        layers: RenderLayers::default().with(PRIMARY_AVATAR_LIGHT_LAYER_INDEX),
    });
}

fn map_scene_audio_sources(
    mut commands: Commands,
    mut query: Query<
        (
            Entity,
            &SceneEntity,
            &AudioSource,
            Option<&mut AudioEmitter>,
        ),
        Changed<AudioSource>,
    >,
    ipfas: IpfsAssetServer,
    scenes: Query<(&RendererSceneContext, Has<SuperUserScene>)>,
) {
    for (ent, scene_ent, audio_source, maybe_emitter) in query.iter_mut() {
        let Ok((scene, system_scene)) = scenes.get(scene_ent.root) else {
            warn!("failed to load audio source scene");
            continue;
        };
        let ipfs_path = PathBuf::from(&IpfsPath::new(IpfsType::new_content_file(
            scene.hash.to_string(),
            audio_source.0.audio_clip_url.to_owned(),
        )));

        let mut same_clip = maybe_emitter.filter(|existing| {
            existing
                .handle
                .path()
                .is_some_and(|p| p.path() == ipfs_path)
        });
        let handle = match same_clip.as_mut() {
            Some(existing) => std::mem::take(&mut existing.handle),
            None => ipfas.asset_server().load(ipfs_path),
        };

        let seek_time = audio_source.0.current_time.and_then(|time| {
            if time < 1e6 {
                Some(time)
            } else {
                warn!(
                    "ignoring ridiculous time offset {} for audio clip `{}`",
                    time, audio_source.0.audio_clip_url
                );
                None
            }
        });

        let mut emitter = AudioEmitter {
            handle,
            playing: audio_source.0.playing(),
            playback_speed: audio_source.0.pitch.unwrap_or(1.0),
            r#loop: audio_source.0.r#loop(),
            volume: crate::scene_volume(audio_source.0.volume),
            global: audio_source.0.global(),
            seek_time,
            seek: false,
            ty: if system_scene {
                AudioType::System
            } else {
                AudioType::Scene
            },
            rolloff: Rolloff::Quadratic,
        };
        emitter.seek = asks_to_seek(same_clip.as_deref(), &emitter);

        debug!("emitter: {emitter:?}");

        commands.entity(ent).try_insert(emitter);
    }
}

#[cfg(test)]
mod tests {
    use common::structs::AudioEmitter;

    use super::asks_to_seek;

    fn sent(seek_time: Option<f32>) -> AudioEmitter {
        AudioEmitter {
            seek_time,
            ..Default::default()
        }
    }

    #[test]
    fn a_changed_property_with_the_same_current_time_is_not_a_seek() {
        let previous = sent(Some(0.0));
        for changed in [
            AudioEmitter {
                volume: 0.5,
                ..sent(Some(0.0))
            },
            AudioEmitter {
                playback_speed: 1.1,
                ..sent(Some(0.0))
            },
            AudioEmitter {
                r#loop: true,
                ..sent(Some(0.0))
            },
            AudioEmitter {
                global: true,
                ..sent(Some(0.0))
            },
            AudioEmitter {
                playing: false,
                ..sent(Some(0.0))
            },
        ] {
            assert!(!asks_to_seek(Some(&previous), &changed));
        }
    }

    #[test]
    fn a_new_current_time_is_a_seek() {
        assert!(asks_to_seek(Some(&sent(Some(0.0))), &sent(Some(5.0))));
        let louder = AudioEmitter {
            volume: 0.5,
            ..sent(Some(5.0))
        };
        assert!(asks_to_seek(Some(&sent(Some(0.0))), &louder));
    }

    #[test]
    fn a_current_time_set_again_after_it_was_cleared_is_a_seek() {
        assert!(asks_to_seek(Some(&sent(None)), &sent(Some(0.0))));
    }

    #[test]
    fn a_cleared_current_time_is_not_a_seek() {
        assert!(!asks_to_seek(Some(&sent(Some(5.0))), &sent(None)));
    }

    #[test]
    fn the_same_component_sent_again_is_a_seek() {
        assert!(asks_to_seek(Some(&sent(Some(0.0))), &sent(Some(0.0))));
        assert!(asks_to_seek(Some(&sent(Some(2.5))), &sent(Some(2.5))));
    }

    #[test]
    fn the_same_component_sent_again_with_no_current_time_is_not_a_seek() {
        assert!(!asks_to_seek(Some(&sent(None)), &sent(None)));
    }

    #[test]
    fn a_first_write_or_a_new_clip_is_not_a_seek() {
        assert!(!asks_to_seek(None, &sent(Some(0.0))));
    }
}
