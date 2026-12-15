//! Plays the sounds the Explorer's emote code asks for. The Explorer's player (its `av` crate)
//! brings scenes and comms with it, so the preview plays the same `AudioEmitter` components itself:
//! each emitter that changes to playing starts its sound once, follows the emote's pause, the host's
//! sound toggle and its stop, and stops when the emitter goes (the emote code despawns it when the
//! emote stops or another replaces it).

use bevy::{platform::collections::HashMap, prelude::*};
use bevy_kira_audio::{
    prelude::{AudioControl, AudioInstance},
    Audio, AudioTween, PlaybackState,
};
use common::structs::AudioEmitter;

/// Whether emote sound plays at all (the host's sound toggle), whether it is held (the emote is
/// paused), and how many times the host stopped the emote: each stop silences what plays then.
#[derive(Resource, Debug)]
pub struct PreviewSound {
    pub enabled: bool,
    pub held: bool,
    pub stops: u32,
}

impl Default for PreviewSound {
    fn default() -> Self {
        Self {
            enabled: true,
            held: false,
            stops: 0,
        }
    }
}

impl PreviewSound {
    /// The emote was stopped: the sounds playing now stop with it.
    pub fn stop(&mut self) {
        self.stops = self.stops.wrapping_add(1);
    }
}

/// A sound the preview started, and the volume its emitter asked for.
struct Playing {
    handle: Handle<AudioInstance>,
    volume: f64,
}

/// The sounds the preview started, by the emitter that asked for each. Kept apart from the emitters:
/// an emitter that is despawned takes its components with it, and its sound would play on.
#[derive(Resource, Default)]
struct PlayingSounds(HashMap<Entity, Playing>);

pub struct PreviewAudioPlugin;

impl Plugin for PreviewAudioPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PreviewSound>()
            .init_resource::<PlayingSounds>()
            .add_systems(
                PostUpdate,
                (stop_orphans, play_emitters, follow_sound_state).chain(),
            );
    }
}

/// The volume a sound plays at: its own, or silent while the host has sound off. A muted sound
/// keeps playing, so turning sound back on lets it be heard from where it has got to, as the Unity
/// renderer mutes by volume.
fn audible(sound: &PreviewSound, volume: f64) -> f64 {
    if sound.enabled {
        volume
    } else {
        0.0
    }
}

/// The emitters among `started` that are gone.
fn orphans(started: &PlayingSounds, exists: impl Fn(Entity) -> bool) -> Vec<Entity> {
    started
        .0
        .keys()
        .copied()
        .filter(|entity| !exists(*entity))
        .collect()
}

/// Stops the sound of each emitter that has gone, as the Unity renderer stops its audio source with
/// the emote.
fn stop_orphans(
    mut started: ResMut<PlayingSounds>,
    emitters: Query<(), With<AudioEmitter>>,
    mut instances: ResMut<Assets<AudioInstance>>,
) {
    for entity in orphans(&started, |entity| emitters.contains(entity)) {
        if let Some(playing) = started.0.remove(&entity) {
            if let Some(instance) = instances.get_mut(&playing.handle) {
                instance.stop(AudioTween::default());
            }
        }
    }
}

/// Whether a sound starts paused: the emote is held (a seek on a stopped emote pauses it before
/// its clip, and its sound, have loaded).
fn starts_paused(sound: &PreviewSound) -> bool {
    sound.held
}

fn play_emitters(
    audio: Res<Audio>,
    sound: Res<PreviewSound>,
    mut started: ResMut<PlayingSounds>,
    emitters: Query<(Entity, &AudioEmitter), Changed<AudioEmitter>>,
    mut instances: ResMut<Assets<AudioInstance>>,
) {
    for (entity, emitter) in emitters.iter() {
        if let Some(instance) = started
            .0
            .remove(&entity)
            .and_then(|p| instances.get_mut(&p.handle))
        {
            instance.stop(AudioTween::default());
        }
        if !emitter.playing {
            continue;
        }
        let volume = emitter.volume as f64;
        let mut play = audio.play(emitter.handle.clone());
        play.with_volume(audible(&sound, volume));
        if starts_paused(&sound) {
            play.paused();
        }
        let handle = play.handle();
        started.0.insert(entity, Playing { handle, volume });
    }
}

/// What a playing sound does when the host's sound state changes.
#[derive(Debug, PartialEq)]
enum Follow {
    Stop,
    /// its volume, then whether to pause or resume it
    Set {
        volume: f64,
        transport: Option<Transport>,
    },
}

#[derive(Debug, PartialEq)]
enum Transport {
    Pause,
    Resume,
}

fn follow(sound: &PreviewSound, stopped: bool, playing: bool, paused: bool, volume: f64) -> Follow {
    if stopped {
        return Follow::Stop;
    }
    let transport = if sound.held && playing {
        Some(Transport::Pause)
    } else if !sound.held && paused {
        Some(Transport::Resume)
    } else {
        None
    };
    Follow::Set {
        volume: audible(sound, volume),
        transport,
    }
}

/// Mutes and unmutes playing sounds with the host's toggle, pauses and resumes them with the emote,
/// and stops them when the host stops the emote.
fn follow_sound_state(
    sound: Res<PreviewSound>,
    started: Res<PlayingSounds>,
    mut instances: ResMut<Assets<AudioInstance>>,
    mut stops: Local<u32>,
) {
    if !sound.is_changed() {
        return;
    }
    let stopped = *stops != sound.stops;
    *stops = sound.stops;
    for sound_playing in started.0.values() {
        let Some(instance) = instances.get_mut(&sound_playing.handle) else {
            continue;
        };
        let state = instance.state();
        let is_playing = matches!(state, PlaybackState::Playing { .. });
        let is_paused = matches!(state, PlaybackState::Paused { .. });
        match follow(&sound, stopped, is_playing, is_paused, sound_playing.volume) {
            Follow::Stop => {
                instance.stop(AudioTween::default());
            }
            Follow::Set { volume, transport } => {
                instance.set_volume(volume, AudioTween::default());
                match transport {
                    Some(Transport::Pause) => instance.pause(AudioTween::default()),
                    Some(Transport::Resume) => instance.resume(AudioTween::default()),
                    None => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(enabled: bool, held: bool) -> PreviewSound {
        PreviewSound {
            enabled,
            held,
            ..default()
        }
    }

    #[test]
    fn sound_off_mutes_a_playing_sound_and_on_brings_it_back_where_it_got_to() {
        assert_eq!(
            follow(&sound(false, false), false, true, false, 0.8),
            Follow::Set {
                volume: 0.0,
                transport: None
            }
        );
        assert_eq!(
            follow(&sound(true, false), false, true, false, 0.8),
            Follow::Set {
                volume: 0.8,
                transport: None
            }
        );
    }

    #[test]
    fn a_paused_emote_pauses_its_sound_and_a_resumed_one_resumes_it() {
        assert_eq!(
            follow(&sound(true, true), false, true, false, 1.0),
            Follow::Set {
                volume: 1.0,
                transport: Some(Transport::Pause)
            }
        );
        assert_eq!(
            follow(&sound(true, false), false, false, true, 1.0),
            Follow::Set {
                volume: 1.0,
                transport: Some(Transport::Resume)
            }
        );
        // muted while paused: it stays paused, silent
        assert_eq!(
            follow(&sound(false, true), false, false, true, 1.0),
            Follow::Set {
                volume: 0.0,
                transport: None
            }
        );
    }

    #[test]
    fn a_stopped_emote_stops_its_sound_whatever_the_toggle() {
        for (enabled, held) in [(true, false), (false, false), (true, true)] {
            assert_eq!(
                follow(&sound(enabled, held), true, true, false, 1.0),
                Follow::Stop
            );
        }
    }

    #[test]
    fn a_sound_started_with_sound_off_starts_silent() {
        assert_eq!(audible(&sound(false, false), 0.7), 0.0);
        assert_eq!(audible(&sound(true, false), 0.7), 0.7);
    }

    #[test]
    fn the_sound_of_an_emitter_that_has_gone_is_stopped() {
        let mut world = World::new();
        let kept = world.spawn_empty().id();
        let gone = world.spawn_empty().id();
        let mut started = PlayingSounds::default();
        for entity in [kept, gone] {
            started.0.insert(
                entity,
                Playing {
                    handle: Handle::default(),
                    volume: 1.0,
                },
            );
        }
        world.despawn(gone);
        assert_eq!(
            orphans(&started, |entity| world.get_entity(entity).is_ok()),
            [gone]
        );
    }

    #[test]
    fn a_sound_that_starts_while_the_emote_is_paused_starts_paused() {
        assert!(starts_paused(&sound(true, true)));
        assert!(!starts_paused(&sound(true, false)));
    }

    #[test]
    fn each_stop_counts_once() {
        let mut s = PreviewSound::default();
        let before = s.stops;
        s.stop();
        assert_ne!(s.stops, before);
    }
}
