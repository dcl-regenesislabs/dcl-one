use common::sync::MutexExt;
#[cfg(not(target_arch = "wasm32"))]
use std::borrow::Cow;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};

use bevy::{
    ecs::{relationship::Relationship, system::SystemParam},
    prelude::*,
};
#[cfg(target_arch = "wasm32")]
use common::structs::AppConfig;
#[cfg(any(target_arch = "wasm32", test))]
use common::structs::MicrophoneDevices;
use common::structs::{AudioSettings, ClientWindowFocus, MicState, SystemAudio};
use tokio::{sync::oneshot, task::JoinHandle};
use web_time::Instant;
#[cfg(target_arch = "wasm32")]
use {
    bevy::render::view::RenderLayers,
    common::{util::AsH160, util::VolumePanning},
    livestream_manager::AudioTransmitterVolume,
};
#[cfg(not(target_arch = "wasm32"))]
use {
    cpal::{
        traits::{DeviceTrait, HostTrait, StreamTrait},
        Device,
    },
    livekit::{
        options::TrackPublishOptions,
        participant::Participant,
        track::{LocalAudioTrack, LocalTrack, TrackSource},
        webrtc::{
            audio_source::native::NativeAudioSource,
            prelude::{AudioFrame, AudioSourceOptions, RtcAudioSource},
        },
    },
    tokio::sync::broadcast,
};

#[cfg(not(target_arch = "wasm32"))]
use crate::global_crdt::{LocalAudioFrame, LocalAudioSource};
#[cfg(target_arch = "wasm32")]
use crate::{
    global_crdt::{ForeignAudioSource, ForeignPlayer, NearbyPanning, VoicePan},
    livekit::{
        track::{plugin::ProximityMicrophone, LivekitTrack, Publishing, Subscribed},
        web::{
            prompt_microphone_permission, setup_microphone_permission, AudioCaptureOptions,
            LocalAudioTrack, LocalTrack, MicrophoneStatus, Participant, TrackPublishOptions,
            TrackSource,
        },
    },
};
use crate::{
    livekit::{
        participant::{HostedBy, LivekitParticipant, Local as LivekitLocalParticipant},
        LivekitRuntimeRes,
    },
    private_chat::PrivateChatRoom,
    recovery::RetryState,
    voice_chat::{CallMic, VoiceRoom},
};

#[path = "mic_debug.rs"]
mod debug;

pub struct MicPlugin;

impl Plugin for MicPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(target_arch = "wasm32"))]
        app.init_non_send_resource::<MicStream>();

        app.add_plugins(debug::MicDebugPlugin);
        app.init_state::<MicrophoneAvailability>();
        app.init_state::<MicrophonePermission>();
        app.init_state::<MicrophoneState>();
        app.init_state::<MicrophoneTransmissionState>();
        app.init_resource::<MicrophoneDrain>();
        app.init_resource::<LastTransmission>();

        #[cfg(target_arch = "wasm32")]
        app.add_systems(Startup, setup_microphone_permission);
        app.add_systems(
            Update,
            (
                #[cfg(target_arch = "wasm32")]
                poll_microphone_permission,
                verify_availability.run_if(in_state(MicrophoneAvailability::Unavailable)),
                verify_microphone_device_health.run_if(in_state(MicrophoneAvailability::Available)),
                enable_microphone_state_system.run_if(
                    in_state(MicrophoneAvailability::Available)
                        .and(in_state(MicrophoneState::Disabled)),
                ),
                disable_microphone_state_system.run_if(in_state(MicrophoneState::Enabled)),
                // Revocation runs even when permission or device availability was lost.
                reconcile_publications,
            )
                .chain(),
        );
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(OnEnter(MicrophoneState::Enabled), build_cpal_stream);
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(OnEnter(MicrophoneState::Disabled), drop_cpal_stream);
        #[cfg(target_arch = "wasm32")]
        app.add_systems(
            OnEnter(MicrophoneState::Enabled),
            prompt_microphone_permission.run_if(in_state(MicrophonePermission::Prompt)),
        );
        #[cfg(target_arch = "wasm32")]
        app.add_systems(
            OnEnter(MicrophonePermission::Prompt),
            prompt_microphone_permission.run_if(in_state(MicrophoneState::Enabled)),
        );
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(OnEnter(MicrophoneAvailability::Available), setup_microphone);
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(
            OnExit(MicrophoneAvailability::Available),
            tear_down_microphone,
        );

        #[cfg(target_arch = "wasm32")]
        app.add_systems(
            Update,
            follow_microphone_choice.after(reconcile_publications),
        );
        app.add_systems(Startup, add_ping_systems);
        app.add_systems(
            Update,
            (close_nearby_mic_while_hearing_is_off, transmission_state),
        );
        app.add_systems(
            Update,
            suppress_nearby_voice_on_refusal
                .run_if(resource_exists_and_changed::<crate::SceneAdmission>),
        );

        #[cfg(not(target_arch = "wasm32"))]
        app.insert_state(MicrophonePermission::Granted);

        #[cfg(target_arch = "wasm32")]
        app.add_systems(Update, locate_foreign_streams);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, States)]
enum MicrophoneAvailability {
    #[default]
    Unavailable,
    Available,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, States)]
enum MicrophonePermission {
    #[default]
    Denied,
    #[cfg(target_arch = "wasm32")]
    Prompt,
    Granted,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, States)]
enum MicrophoneState {
    #[default]
    Disabled,
    Enabled,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, States)]
enum MicrophoneTransmissionState {
    #[default]
    Disabled,
    Enabled,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource, Deref, DerefMut)]
struct MicrophoneDevice(Device);

/// New routes wait until every revoked route has acknowledged stopping its source.
#[derive(Resource, Default, Clone)]
pub(crate) struct MicrophoneDrain(Arc<AtomicUsize>);

impl MicrophoneDrain {
    pub(crate) fn pending(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct PublicationControl {
    track: Option<LocalAudioTrack>,
    revoked: bool,
    stopped_at: Option<Instant>,
    draining: bool,
    transmitting: bool,
    retry: RetryState,
    /// The input last asked of the live track; not asked again until the inputs change.
    #[cfg(target_arch = "wasm32")]
    switching_to: Option<String>,
}

/// Dropping a participant or changing its route revokes its async work, including work which
/// has not created a track yet. The task continues only to stop/unpublish its own track.
#[derive(Component)]
pub(crate) struct MicrophonePublication {
    state: Arc<Mutex<PublicationControl>>,
    revoked: Arc<AtomicBool>,
    cancel: tokio::sync::watch::Sender<bool>,
    drain: MicrophoneDrain,
    task: JoinHandle<()>,
}

impl MicrophonePublication {
    fn queue_insert(self, commands: &mut Commands, entity: Entity, start: oneshot::Sender<()>) {
        // A linked participant can disappear before the command applies. In that case dropping
        // the command revokes the publication and leaves the task without permission to start.
        commands
            .entity(entity)
            .queue_silenced(move |mut entity: EntityWorldMut| {
                // A previous room may have been despawned earlier in this command flush.
                if self.drain.pending() == 0 {
                    entity.insert(self);
                    let _ = start.send(());
                }
            });
    }

    fn should_remove(&self, eligible: bool) -> bool {
        // A task exit without an acknowledged stop still needs the drain barrier.
        !eligible
            || self.revoked.load(Ordering::SeqCst)
            || (self.task.is_finished() && self.state.lock_ignore_poison().stopped_at.is_none())
    }

    fn retry_state(&self, now: Instant) -> Option<RetryState> {
        if !self.task.is_finished() {
            return None;
        }
        let state = self.state.lock_ignore_poison();
        let elapsed = now
            .saturating_duration_since(state.stopped_at?)
            .as_secs_f64();
        (!state.revoked && state.retry.ready(elapsed)).then(|| state.retry.clone())
    }

    /// Runs from `Drop`, outside the livekit runtime, so it only signals: the capture stops
    /// feeding samples, and the task mutes, disables and unpublishes the track. On web it also
    /// tells the page to stop the browser mic.
    pub(crate) fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
        let mut state = self.state.lock_ignore_poison();
        state.revoked = true;
        state.transmitting = false;
        // On web this is a command to the page, which stops the browser source now, even while
        // `publish_track` still waits. On native, muting a published track spawns on tokio.
        #[cfg(target_arch = "wasm32")]
        if let Some(track) = &state.track {
            mute_local_track(track, true);
        }
        if state.stopped_at.is_none() && !state.draining {
            state.draining = true;
            self.drain.0.fetch_add(1, Ordering::SeqCst);
        }
        let _ = self.cancel.send(true);
    }
}

impl Drop for MicrophonePublication {
    fn drop(&mut self) {
        self.revoke();
    }
}

fn complete_publication(state: &Mutex<PublicationControl>, drain: &MicrophoneDrain, stopped: bool) {
    let mut state = state.lock_ignore_poison();
    state.transmitting = false;
    if stopped {
        state.track = None;
        state.stopped_at = Some(Instant::now());
        if !state.revoked {
            state.retry.failed(0.0, None);
        }
        if state.draining {
            state.draining = false;
            drain.0.fetch_sub(1, Ordering::SeqCst);
        }
    } else if !state.draining {
        // Missing acknowledgment fails closed even if cleanup failed before revocation.
        state.draining = true;
        drain.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn mute_local_track(track: &LocalAudioTrack, muted: bool) {
    #[cfg(not(target_arch = "wasm32"))]
    if muted {
        track.mute();
        // The native SDK enables the RTC track at the end of publish even if it is logically muted.
        track.disable();
    } else {
        track.unmute();
    }
    #[cfg(target_arch = "wasm32")]
    track.set_enabled(!muted);
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default, Deref, DerefMut)]
struct MicStream(Option<cpal::Stream>);

#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource)]
struct CaptureFormat {
    sample_rate: u32,
    channels: u32,
}

fn add_ping_systems(world: &mut World) {
    // This stops the ping being played during startup
    world.resource_scope::<Schedules, ()>(|_, mut schedules| {
        schedules.add_systems(
            OnEnter(MicrophoneTransmissionState::Enabled),
            ping_enabled.run_if(|last: Res<LastTransmission>| !last.focus_paused),
        );
        schedules.add_systems(
            OnEnter(MicrophoneTransmissionState::Disabled),
            ping_disabled.run_if(
                |mic_state: Res<MicState>,
                 audio: Res<AudioSettings>,
                 last: Res<LastTransmission>| {
                    !last.focus_paused
                        && mic_off_pings(
                            mic_state.scene_blocked() || !audio.hear_nearby_voice,
                            last.call,
                        )
                },
            ),
        );
    });
}

/// Whether the call's mic was among those transmitting when the last one stopped, and whether
/// that stop was a focus pause still awaiting its resume.
#[derive(Resource, Default)]
struct LastTransmission {
    call: bool,
    focus_paused: bool,
}

/// The scene room refused the player as banned: nearby voice is off until the admission resets
/// on the next scene, realm or wallet, or the room admits the player. Calls are unaffected.
fn suppress_nearby_voice_on_refusal(
    admission: Res<crate::SceneAdmission>,
    mut mic_state: ResMut<MicState>,
) {
    let banned = admission.is_refused();
    if mic_state.scene_banned() != banned {
        mic_state.set_scene_banned(banned);
    }
}

/// With [`AudioSettings::hear_nearby_voice`] off the nearby mic stays closed. Turning hearing
/// back on does not reopen it.
fn close_nearby_mic_while_hearing_is_off(
    audio: Res<AudioSettings>,
    mut mic_state: ResMut<MicState>,
) {
    if !audio.hear_nearby_voice && (mic_state.enabled || mic_state.key_held()) {
        mic_state.key_up();
    }
}

/// The client window's focus as [`AudioSettings::microphone_focus`] adjusts it.
#[derive(SystemParam)]
pub(crate) struct MicrophoneFocus<'w> {
    focus: Res<'w, ClientWindowFocus>,
    audio: Res<'w, AudioSettings>,
}

impl MicrophoneFocus<'_> {
    pub(crate) fn get(&self) -> ClientWindowFocus {
        self.audio.microphone_focus(self.window())
    }

    fn window(&self) -> ClientWindowFocus {
        *self.focus
    }

    pub(crate) fn hears_nearby_voice(&self) -> bool {
        self.audio.hear_nearby_voice
    }
}

/// While nearby voice is off (the scene blocks it, or the player turned hearing off), only the
/// call's mic can be the one that stopped by choice.
fn mic_off_pings(nearby_off: bool, call_was_transmitting: bool) -> bool {
    !nearby_off || call_was_transmitting
}

/// How loud the mic chimes play for a nearby mic the key opened, so quick presses stay quiet.
const NEARBY_KEY_CHIME_VOLUME: f32 = 0.2;

fn mic_chime_volume(mic_state: &MicState, call_was_transmitting: bool) -> f32 {
    if !call_was_transmitting && mic_state.opened_by_key() {
        NEARBY_KEY_CHIME_VOLUME
    } else {
        1.0
    }
}

fn transmission_state(
    tracks: Query<(&MicrophonePublication, &HostedBy)>,
    voice_rooms: Query<(), With<VoiceRoom>>,
    microphone_transmission_state: Res<State<MicrophoneTransmissionState>>,
    mut next_state: ResMut<NextState<MicrophoneTransmissionState>>,
    mut last: ResMut<LastTransmission>,
    focus: MicrophoneFocus,
    mic: Res<MicState>,
    call_mic: Res<CallMic>,
) {
    let focus = focus.get();
    let mut transmitting = false;
    let mut call = false;
    for (publication, room) in &tracks {
        let state = publication.state.lock_ignore_poison();
        if state.transmitting {
            transmitting = true;
            call |= voice_rooms.contains(room.get());
        }
    }
    if transmitting && last.call != call {
        last.call = call;
    }
    // the pause ends on focus with nothing left to resume or a mic change since
    if focus == ClientWindowFocus::Focused
        && (!can_capture_microphone(&mic, &call_mic, focus)
            || mic.is_changed()
            || call_mic.is_changed())
    {
        last.focus_paused = false;
    }
    if !transmitting && microphone_transmission_state.get() == &MicrophoneTransmissionState::Enabled
    {
        last.focus_paused = focus == ClientWindowFocus::NoFocus;
        next_state.set(MicrophoneTransmissionState::Disabled);
    } else if transmitting
        && microphone_transmission_state.get() == &MicrophoneTransmissionState::Disabled
    {
        next_state.set(MicrophoneTransmissionState::Enabled);
    } else if transmitting {
        // the pause ends once transmission is back
        last.focus_paused = false;
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_availability(mut commands: Commands, mut mic_state: ResMut<MicState>) {
    let default_host = cpal::default_host();
    let maybe_device = default_host.default_input_device();

    if let Some(device) = maybe_device {
        debug!(
            "Default microphone '{}' set as input device.",
            device
                .name()
                .expect("Shouldn't became unavailable in such a short span.")
        );
        mic_state.available = true;
        commands.set_state(MicrophoneAvailability::Available);
    }
}

#[cfg(target_arch = "wasm32")]
fn verify_availability(
    mut commands: Commands,
    mut mic_state: ResMut<MicState>,
    microphone_status: Res<MicrophoneStatus>,
) {
    // Check if microphone is available in the browser
    let current_available = microphone_status.available;

    // Only update availability if it changed
    if current_available {
        debug!("Microphone became available.");
        mic_state.available = true;
        commands.set_state(MicrophoneAvailability::Available);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_microphone_device_health(
    mut commands: Commands,
    microphone_device: Res<MicrophoneDevice>,
    mut mic_state: ResMut<MicState>,
) {
    if let Err(err) = microphone_device.name() {
        debug!("Microphone device became unavailable due to '{err}'.");
        mic_state.available = false;
        commands.set_state(MicrophoneAvailability::Unavailable);
    }
}

#[cfg(target_arch = "wasm32")]
fn verify_microphone_device_health(
    mut commands: Commands,
    mut mic_state: ResMut<MicState>,
    microphone_status: Res<MicrophoneStatus>,
) {
    // Check if microphone is available in the browser
    let current_available = microphone_status.available;

    if !current_available {
        debug!("Microphone became unavailable.");
        mic_state.available = false;
        commands.set_state(MicrophoneAvailability::Unavailable);
    }
}

#[cfg(target_arch = "wasm32")]
fn poll_microphone_permission(
    mut commands: Commands,
    microphone_permission: Res<State<MicrophonePermission>>,
    microphone_status: Res<MicrophoneStatus>,
) {
    match microphone_status.permission.as_str() {
        "granted" => {
            if *microphone_permission.get() != MicrophonePermission::Granted {
                debug!("Granted microphone permission.");
                commands.set_state(MicrophonePermission::Granted);
            }
        }
        "prompt" => {
            if *microphone_permission.get() != MicrophonePermission::Prompt {
                debug!("Microphone permission needs to be prompted.");
                commands.set_state(MicrophonePermission::Prompt);
            }
        }
        "denied" => {
            if *microphone_permission.get() != MicrophonePermission::Denied {
                debug!("Denied microphone permission.");
                commands.set_state(MicrophonePermission::Denied);
            }
        }
        other => panic!("Unknown microphone permission '{}'.", other),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn setup_microphone(mut commands: Commands) {
    let default_host = cpal::default_host();
    let maybe_device = default_host.default_input_device();

    if let Some(device) = maybe_device {
        commands.insert_resource(MicrophoneDevice(device));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn tear_down_microphone(mut commands: Commands) {
    commands.remove_resource::<MicrophoneDevice>();
}

/// A call holds the nearby mic off without changing the user's setting.
const fn nearby_mic_on(mic_state: &MicState, call_mic: &CallMic) -> bool {
    mic_state.enabled && !mic_state.scene_blocked() && !call_mic.suppress_nearby
}

/// True while focused and the nearby mic or the call mic is on.
const fn can_capture_microphone(
    mic_state: &MicState,
    call_mic: &CallMic,
    focus: ClientWindowFocus,
) -> bool {
    matches!(focus, ClientWindowFocus::Focused)
        && (nearby_mic_on(mic_state, call_mic) || call_mic.enabled)
}

/// The focus [`MicrophoneState`] follows: the client window's natively, always `Focused` on the
/// web.
const fn microphone_state_focus(focus: ClientWindowFocus) -> ClientWindowFocus {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = focus;
        ClientWindowFocus::Focused
    }
    #[cfg(not(target_arch = "wasm32"))]
    focus
}

fn enable_microphone_state_system(
    mut commands: Commands,
    mic_state: Res<MicState>,
    call_mic: Res<CallMic>,
    focus: MicrophoneFocus,
) {
    if can_capture_microphone(&mic_state, &call_mic, microphone_state_focus(focus.get())) {
        debug!("Microphone is now enabled.");
        commands.set_state(MicrophoneState::Enabled);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_cpal_stream(
    mut commands: Commands,
    microphone_device: Res<MicrophoneDevice>,
    local_audio_source: Res<LocalAudioSource>,
    mut mic_stream: NonSendMut<MicStream>,
) {
    let Ok(config) = microphone_device
        .default_input_config()
        .inspect_err(|err| error!("{err}"))
    else {
        // Do not change state until `MicState::enabled` changes to prevent
        // log spam
        return;
    };
    let sender = local_audio_source.sender.clone();

    let num_channels = config.channels() as u32;
    let sample_rate = config.sample_rate().0;

    let Ok(new_stream) = microphone_device
        .build_input_stream(
            &config.into(),
            move |data_f32: &[f32], _: &cpal::InputCallbackInfo| {
                // an exact-size iterator, so this allocates once and writes in place
                let data: Arc<[i16]> = data_f32
                    .iter()
                    .map(|src| (*src * i16::MAX as f32).round() as i16)
                    .collect();
                if sender
                    .send(LocalAudioFrame {
                        data: data.to_owned(),
                        sample_rate,
                        num_channels,
                        samples_per_channel: data.len() as u32 / num_channels,
                    })
                    .is_err()
                {
                    warn!("mic channel closed?");
                }
            },
            |err: cpal::StreamError| {
                warn!("mic error: {err}");
            },
            None,
        )
        .inspect_err(|err| error!("{err}"))
    else {
        return;
    };

    if let Err(err) = new_stream.play() {
        error!("{err}");
    } else {
        debug!("Cpal stream built.");
        commands.set_state(MicrophoneState::Enabled);
        **mic_stream = Some(new_stream);
        commands.insert_resource(CaptureFormat {
            sample_rate,
            channels: num_channels,
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn drop_cpal_stream(mut commands: Commands, mut mic_stream: NonSendMut<MicStream>) {
    **mic_stream = None;
    commands.remove_resource::<CaptureFormat>();
    commands.set_state(MicrophoneState::Disabled);
}

fn disable_microphone_state_system(
    mut commands: Commands,
    mic_state: Res<MicState>,
    call_mic: Res<CallMic>,
    focus: MicrophoneFocus,
) {
    if !can_capture_microphone(&mic_state, &call_mic, microphone_state_focus(focus.get())) {
        debug!("Microphone is now disabled.");
        commands.set_state(MicrophoneState::Disabled);
    }
}

/// True while focused and the mic is available, permitted and on its device.
const fn microphone_routes_open(
    focus: ClientWindowFocus,
    mic: &MicState,
    permission: MicrophonePermission,
    availability: MicrophoneAvailability,
) -> bool {
    matches!(focus, ClientWindowFocus::Focused)
        && mic.available
        && matches!(permission, MicrophonePermission::Granted)
        && matches!(availability, MicrophoneAvailability::Available)
}

fn can_publish_microphone(participant: &Participant) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if let Participant::Local(local) = participant {
        return local
            .permission()
            .is_none_or(|permission| permission.can_publish);
    }
    matches!(participant, Participant::Local(_))
}

fn microphone_route_enabled(
    (proximity, private, voice, connected): (bool, bool, bool, bool),
    mic: &MicState,
    call_mic: &CallMic,
) -> bool {
    connected
        && !private
        && if voice {
            call_mic.enabled
        } else {
            proximity && nearby_mic_on(mic, call_mic)
        }
}

fn reconcile_publications(
    mut commands: Commands,
    participants: Query<
        (
            Entity,
            &LivekitParticipant,
            &HostedBy,
            Option<&MicrophonePublication>,
        ),
        With<LivekitLocalParticipant>,
    >,
    rooms: Query<(
        Has<crate::Transport>,
        Has<PrivateChatRoom>,
        Has<VoiceRoom>,
        Has<super::room::Connected>,
    )>,
    mic: Res<MicState>,
    call_mic: Res<CallMic>,
    focus: MicrophoneFocus,
    permission: Res<State<MicrophonePermission>>,
    availability: Res<State<MicrophoneAvailability>>,
    drain: Res<MicrophoneDrain>,
    livekit_runtime: LivekitRuntimeRes,
    #[cfg(not(target_arch = "wasm32"))] source: Res<LocalAudioSource>,
    #[cfg(not(target_arch = "wasm32"))] format: Option<Res<CaptureFormat>>,
    #[cfg(target_arch = "wasm32")] config: Res<AppConfig>,
) {
    let enabled = microphone_routes_open(focus.get(), &mic, *permission.get(), *availability.get());
    let eligible = |room: Entity, participant: &LivekitParticipant| {
        rooms.get(room).is_ok_and(|room| {
            enabled
                && microphone_route_enabled(room, &mic, &call_mic)
                && can_publish_microphone(participant)
        })
    };

    // Revoke all old routes before considering any new one. Removing the component runs Drop
    // at the next command flush; avoid starting a replacement in this same update.
    let mut revoking = false;
    for (entity, participant, room, publication) in &participants {
        if let Some(publication) = publication {
            if publication.should_remove(eligible(room.get(), participant)) {
                commands
                    .entity(entity)
                    .try_remove::<MicrophonePublication>();
                revoking = true;
            }
        }
    }
    if revoking || drain.pending() != 0 {
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let Some(format) = format
    else {
        return;
    };

    let now = Instant::now();
    for (entity, participant, room, publication) in &participants {
        if !eligible(room.get(), participant) {
            continue;
        }
        let retry = if let Some(publication) = publication {
            let Some(retry) = publication.retry_state(now) else {
                continue;
            };
            retry
        } else {
            RetryState::default()
        };
        let Participant::Local(participant) = &**participant else {
            continue;
        };
        let participant = participant.clone();
        let state = Arc::new(Mutex::new(PublicationControl {
            retry,
            ..Default::default()
        }));
        let task_state = state.clone();
        let revoked = Arc::new(AtomicBool::new(false));
        let task_revoked = revoked.clone();
        let task_drain = drain.clone();
        let (cancel, mut cancellation) = tokio::sync::watch::channel(false);
        let (start, installed) = oneshot::channel();
        #[cfg(not(target_arch = "wasm32"))]
        let receiver = source.subscribe();
        #[cfg(not(target_arch = "wasm32"))]
        let (sample_rate, channels) = (format.sample_rate, format.channels);
        // starts on the chosen input when it is present, else on the system default, which the
        // browser lists as "default", as livekit's fallback does
        #[cfg(target_arch = "wasm32")]
        let task_device = config
            .audio
            .microphone
            .clone()
            .unwrap_or_else(|| "default".to_owned());

        let task = livekit_runtime.spawn(async move {
            if installed.await.is_err() || task_revoked.load(Ordering::SeqCst) {
                complete_publication(&task_state, &task_drain, true);
                return;
            }
            #[cfg(not(target_arch = "wasm32"))]
            let (track, capture) = build_audio_local_track(
                receiver,
                sample_rate,
                channels,
                task_revoked.clone(),
                task_state.clone(),
            )
            .await;
            #[cfg(target_arch = "wasm32")]
            let track = match build_audio_local_track(task_device).await {
                Ok(Ok(track)) => track,
                Ok(Err(err)) => {
                    warn!("microphone creation failed: {err}");
                    complete_publication(&task_state, &task_drain, true);
                    return;
                }
                Err(err) => {
                    warn!("microphone creation was not acknowledged: {err}");
                    complete_publication(&task_state, &task_drain, false);
                    return;
                }
            };
            // Both backends create tracks muted. Publishing itself may outlive cancellation;
            // a canceled publication is never unmuted.
            {
                let mut state = task_state.lock_ignore_poison();
                state.track = Some(track.clone());
            }
            let mut published = false;
            if !task_revoked.load(Ordering::SeqCst) {
                published = participant
                    .publish_track(
                        LocalTrack::Audio(track.clone()),
                        TrackPublishOptions {
                            source: TrackSource::Microphone,
                            ..Default::default()
                        },
                    )
                    .await
                    .is_ok();
                if !published {
                    warn!("microphone publication failed");
                }
            }
            if published {
                {
                    let mut state = task_state.lock_ignore_poison();
                    if !state.revoked {
                        mute_local_track(&track, false);
                        state.transmitting = true;
                    }
                }
                if !task_revoked.load(Ordering::SeqCst) {
                    let _ = cancellation.changed().await;
                }
            }

            // Stop the source before releasing the drain barrier. On web this is an acknowledged
            // page operation, so no later route races an asynchronous old media operation.
            mute_local_track(&track, true);
            #[cfg(not(target_arch = "wasm32"))]
            {
                capture.abort();
                let _ = capture.await;
            }
            #[cfg(target_arch = "wasm32")]
            let stopped = track.stop(!published).await.is_ok();
            #[cfg(not(target_arch = "wasm32"))]
            let stopped = true;
            if published {
                #[cfg(not(target_arch = "wasm32"))]
                let unpublished = participant.unpublish_track(&track.sid()).await;
                #[cfg(target_arch = "wasm32")]
                let unpublished = participant.unpublish_track(&LocalTrack::Audio(track)).await;
                if unpublished.is_err() {
                    warn!("microphone unpublish failed after stopping capture");
                }
            }
            complete_publication(&task_state, &task_drain, stopped);
        });
        MicrophonePublication {
            state,
            revoked,
            cancel,
            drain: drain.clone(),
            task,
        }
        .queue_insert(&mut commands, entity, start);
    }
}

#[cfg(target_arch = "wasm32")]
fn locate_foreign_streams(
    mut streams: Query<(
        &GlobalTransform,
        Option<&RenderLayers>,
        &ForeignAudioSource,
        &ForeignPlayer,
        &mut VoicePan,
    )>,
    participants: Query<(&LivekitParticipant, &Publishing, &HostedBy)>,
    proximity_rooms: Query<(), (With<crate::Transport>, Without<VoiceRoom>)>,
    tracks: Query<
        (&LivekitTrack, Option<&AudioTransmitterVolume>),
        (With<Subscribed>, With<ProximityMicrophone>),
    >,
    pan: VolumePanning,
    settings: Res<AudioSettings>,
    mic_state: Res<MicState>,
    panning_settings: Res<NearbyPanning>,
    mutes: Res<crate::nearby_mutes::NearbyMutes>,
    time: Res<Time>,
) {
    for (emitter_transform, render_layers, source, player, mut voice_pan) in streams.iter_mut() {
        if source.current_transport.is_some() {
            let Some(publishing) = participants
                .iter()
                .filter_map(|(participant, publishing, room)| {
                    if proximity_rooms.contains(room.get())
                        && participant
                            .identity()
                            .as_str()
                            .as_h160()
                            .filter(|h160| *h160 == player.address)
                            .is_some()
                    {
                        Some(publishing.collection().to_vec())
                    } else {
                        None
                    }
                })
                .reduce(|mut accumulator, mut next| {
                    accumulator.append(&mut next);
                    accumulator
                })
            else {
                error!("No participant with address {}.", player.address);
                continue;
            };

            let (volume, panning) =
                pan.voice_volume_and_panning(emitter_transform.translation(), render_layers);
            let volume = if mic_state.scene_blocked() || mutes.is_muted(player.address) {
                0.0
            } else {
                volume * settings.voice()
            };
            let panning = voice_pan.update(panning, &panning_settings, time.delta_secs());
            for (livekit_track, multiplier) in tracks.iter_many(publishing) {
                if let Some(track) = livekit_track.track() {
                    let multiplier =
                        crate::livekit::track::transmitter_volume(multiplier.map(|value| **value));
                    track.pan_and_volume(panning, volume * multiplier);
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn build_audio_local_track(
    mic_receiver: broadcast::Receiver<LocalAudioFrame>,
    sample_rate: u32,
    num_channels: u32,
    revoked: Arc<AtomicBool>,
    state: Arc<Mutex<PublicationControl>>,
) -> (LocalAudioTrack, JoinHandle<()>) {
    let new_source = NativeAudioSource::new(
        AudioSourceOptions {
            echo_cancellation: true,
            noise_suppression: true,
            auto_gain_control: true,
        },
        sample_rate,
        num_channels,
        50,
    );
    let local_audio_track =
        LocalAudioTrack::create_audio_track("mic", RtcAudioSource::Native(new_source.clone()));
    local_audio_track.mute();

    let local_audio_track_clone = local_audio_track.clone();
    let capture = tokio::task::spawn(async move {
        let mut mic_receiver = mic_receiver;
        while let Ok(frame) = mic_receiver.recv().await {
            if revoked.load(Ordering::SeqCst) || (frame.sample_rate == 0 && frame.num_channels == 0)
            {
                // Termination frame
                break;
            }
            // Keep real samples out of the source until this route has activated transmission.
            if !state.lock_ignore_poison().transmitting {
                continue;
            }
            if let Err(e) = new_source
                .capture_frame(&AudioFrame {
                    data: Cow::Borrowed(&frame.data),
                    sample_rate: frame.sample_rate,
                    num_channels: frame.num_channels,
                    samples_per_channel: frame.samples_per_channel,
                })
                .await
            {
                warn!("failed to capture from mic: {e}");
            };
        }
        debug!(
            "Mic worker for local audio track {} closed.",
            local_audio_track_clone.sid()
        );
    });

    (local_audio_track, capture)
}

/// The input a live track should capture from: the chosen one while the page lists it, the
/// browser's `"default"` without a choice, and none (leave the track where livekit restarted it)
/// while the chosen input is unplugged.
#[cfg(any(target_arch = "wasm32", test))]
fn input_to_follow<'a>(choice: Option<&'a str>, devices: &MicrophoneDevices) -> Option<&'a str> {
    match choice {
        Some(id) if devices.offers(id) => Some(id),
        Some(_) => None,
        None => Some("default"),
    }
}

/// Keeps each live route's track on the chosen input, in place. A new choice moves the track;
/// once an unplugged choice is listed again, the track moves back from the system default livekit
/// restarted it on.
#[cfg(target_arch = "wasm32")]
fn follow_microphone_choice(
    config: Res<AppConfig>,
    devices: Res<MicrophoneDevices>,
    inputs: Res<super::web::MicrophoneTrackInputs>,
    routes: Query<&MicrophonePublication>,
) {
    let choice = config.audio.microphone.as_deref();
    let wanted = input_to_follow(choice, &devices);
    for route in &routes {
        let mut state = route.state.lock_ignore_poison();
        if devices.is_changed() {
            state.switching_to = None;
        }
        // a restart enables the capture, so only a published, unmuted track is switched
        if state.revoked || !state.transmitting {
            continue;
        }
        let (Some(wanted), Some(track)) = (wanted, state.track.clone()) else {
            continue;
        };
        let Some(input) = inputs.get(track.id()) else {
            continue;
        };
        if input.device == wanted {
            state.switching_to = None;
        } else if state.switching_to.as_deref() != Some(wanted) {
            state.switching_to = Some(wanted.to_owned());
            track.set_device(choice.map(str::to_owned));
        }
    }
}

#[cfg(target_arch = "wasm32")]
async fn build_audio_local_track(
    device_id: String,
) -> super::web::RoomResult<Result<LocalAudioTrack, String>> {
    LocalAudioTrack::new(AudioCaptureOptions {
        device_id: Some(device_id),
        echo_cancellation: Some(true),
        noise_suppression: Some(true),
        auto_gain_control: Some(true),
        ..Default::default()
    })
    .await
}

fn ping_enabled(mut commands: Commands, mic_state: Res<MicState>, last: Res<LastTransmission>) {
    commands.send_event(
        SystemAudio::new("embedded://sounds/ui/voice_chat_mic_on.wav")
            .with_volume(mic_chime_volume(&mic_state, last.call)),
    );
}

fn ping_disabled(mut commands: Commands, mic_state: Res<MicState>, last: Res<LastTransmission>) {
    commands.send_event(
        SystemAudio::new("embedded://sounds/ui/voice_chat_mic_off.wav")
            .with_volume(mic_chime_volume(&mic_state, last.call)),
    );
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod routing_tests {
    use bevy::ecs::world::CommandQueue;
    use web_time::Duration;

    use super::*;

    fn mic_state(available: bool, enabled: bool) -> MicState {
        let mut mic = MicState::default();
        mic.available = available;
        mic.enabled = enabled;
        mic
    }

    fn pending(
        runtime: &tokio::runtime::Runtime,
        drain: &MicrophoneDrain,
    ) -> MicrophonePublication {
        let (cancel, _) = tokio::sync::watch::channel(false);
        MicrophonePublication {
            state: Arc::new(Mutex::new(PublicationControl::default())),
            revoked: Arc::new(AtomicBool::new(false)),
            cancel,
            drain: drain.clone(),
            task: runtime.spawn(std::future::pending()),
        }
    }

    #[test]
    fn a_track_follows_the_choice_while_listed_and_stays_on_the_default_while_it_is_unplugged() {
        let mut devices = MicrophoneDevices::default();
        let headset = common::structs::MicrophoneInput {
            id: "headset".to_owned(),
            label: "Headset".to_owned(),
        };
        assert_eq!(input_to_follow(None, &devices), Some("default"));
        assert_eq!(input_to_follow(Some("headset"), &devices), None);
        devices.replace(vec![headset.clone()]);
        assert_eq!(input_to_follow(Some("headset"), &devices), Some("headset"));
        devices.replace(Vec::new());
        assert_eq!(input_to_follow(Some("headset"), &devices), None);
        devices.replace(vec![headset]);
        assert_eq!(input_to_follow(Some("headset"), &devices), Some("headset"));
    }

    #[test]
    fn call_routing_suppresses_nearby_and_waits_for_both_publications_to_stop() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let mic = mic_state(true, true);
        let mut call_mic = CallMic::default();
        let nearby_room = (true, false, false, true);
        let voice_room = (false, false, true, true);
        let nearby = pending(&runtime, &drain);
        let nearby_state = nearby.state.clone();
        assert!(microphone_route_enabled(nearby_room, &mic, &call_mic));
        assert!(!microphone_route_enabled(voice_room, &mic, &call_mic));

        call_mic.enabled = true;
        call_mic.in_call = true;
        call_mic.suppress_nearby = true;
        assert!(nearby.should_remove(microphone_route_enabled(nearby_room, &mic, &call_mic,)));
        assert!(microphone_route_enabled(voice_room, &mic, &call_mic));
        drop(nearby);
        assert_eq!(drain.pending(), 1);
        complete_publication(&nearby_state, &drain, true);
        assert_eq!(drain.pending(), 0);

        let call = pending(&runtime, &drain);
        let call_state = call.state.clone();
        call_mic = CallMic::default();
        assert!(call.should_remove(microphone_route_enabled(voice_room, &mic, &call_mic,)));
        assert!(microphone_route_enabled(nearby_room, &mic, &call_mic));
        drop(call);
        assert_eq!(drain.pending(), 1);
        complete_publication(&call_state, &drain, true);
        assert_eq!(drain.pending(), 0);
        assert!(mic.enabled);
    }

    #[test]
    fn call_mute_and_reconnect_never_restore_nearby_publication() {
        let mic = mic_state(true, true);
        let mut call_mic = CallMic {
            enabled: false,
            in_call: true,
            suppress_nearby: true,
        };
        let nearby_room = (true, false, false, true);
        let voice_room = (false, false, true, true);
        assert!(!microphone_route_enabled(nearby_room, &mic, &call_mic));
        assert!(!microphone_route_enabled(voice_room, &mic, &call_mic));

        call_mic.enabled = true;
        assert!(microphone_route_enabled(voice_room, &mic, &call_mic));
        call_mic.in_call = false;
        assert!(!microphone_route_enabled(
            (false, false, true, false),
            &mic,
            &call_mic,
        ));
        assert!(!microphone_route_enabled(nearby_room, &mic, &call_mic));
        assert!(mic.enabled);
    }

    #[test]
    fn call_publication_uses_its_own_mute_and_never_enables_private_chat() {
        let mic = mic_state(true, false);
        let call_mic = CallMic {
            enabled: true,
            in_call: true,
            suppress_nearby: true,
        };
        assert!(microphone_route_enabled(
            (false, false, true, true),
            &mic,
            &call_mic,
        ));
        assert!(!microphone_route_enabled(
            (false, true, false, true),
            &mic,
            &call_mic,
        ));
        assert!(!microphone_route_enabled(
            (true, false, false, true),
            &mic,
            &CallMic::default(),
        ));
        assert!(!microphone_route_enabled(
            (false, false, false, true),
            &mic,
            &call_mic,
        ));
    }

    #[test]
    fn cancellation_before_creation_blocks_new_route_until_stop_acknowledged() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let publication = pending(&runtime, &drain);
        let state = publication.state.clone();
        let revoked = publication.revoked.clone();
        publication.revoke();
        publication.revoke();
        assert_eq!(drain.pending(), 1);
        drop(publication);
        assert_eq!(drain.pending(), 1);
        assert!(revoked.load(Ordering::SeqCst));
        // A late completion retains revocation; it can never unmute the old route.
        assert!(state.lock_ignore_poison().revoked);
        complete_publication(&state, &drain, true);
        assert_eq!(drain.pending(), 0);
    }

    #[test]
    fn failed_stop_acknowledgment_keeps_routing_closed() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let publication = pending(&runtime, &drain);
        let state = publication.state.clone();
        drop(publication);
        complete_publication(&state, &drain, false);
        assert_eq!(drain.pending(), 1);
    }

    #[test]
    fn failed_stop_before_revoke_keeps_routing_closed() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let publication = pending(&runtime, &drain);
        complete_publication(&publication.state, &drain, false);
        assert_eq!(drain.pending(), 1);
        drop(publication);
        assert_eq!(drain.pending(), 1);
    }

    #[test]
    fn failed_attempt_retries_after_cooldown_without_a_route_change() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let mut publication = pending(&runtime, &drain);
        let state = publication.state.clone();
        let task_drain = drain.clone();
        publication.task.abort();
        publication.task =
            runtime.spawn(async move { complete_publication(&state, &task_drain, true) });
        runtime.block_on(&mut publication.task).unwrap();
        let stopped_at = publication.state.lock_ignore_poison().stopped_at.unwrap();
        assert!(publication.retry_state(stopped_at).is_none());
        assert!(publication.should_remove(false));
        assert!(!publication.should_remove(true));
        assert!(publication
            .retry_state(stopped_at + Duration::from_secs(60))
            .is_some());
    }

    #[test]
    fn pending_publication_is_revoked_if_its_host_despawns_before_insertion() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let publication = pending(&runtime, &drain);
        let state = publication.state.clone();
        let cancelled = publication.cancel.subscribe();
        let mut world = World::new();
        let room = world.spawn_empty().id();
        let participant = world.spawn(<HostedBy as Relationship>::from(room)).id();
        let mut queue = CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        let (start, mut installed) = oneshot::channel();
        commands.entity(room).despawn();
        publication.queue_insert(&mut commands, participant, start);
        queue.apply(&mut world);

        assert!(world.get_entity(participant).is_err());
        assert_eq!(
            installed.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        assert!(*cancelled.borrow());
        assert_eq!(drain.pending(), 1);
        complete_publication(&state, &drain, true);
        assert_eq!(drain.pending(), 0);
    }

    #[test]
    fn publication_starts_after_insertion() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let publication = pending(&runtime, &MicrophoneDrain::default());
        let mut world = World::new();
        let participant = world.spawn_empty().id();
        let mut queue = CommandQueue::default();
        let (start, mut installed) = oneshot::channel();
        publication.queue_insert(&mut Commands::new(&mut queue, &world), participant, start);
        assert_eq!(
            installed.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );

        queue.apply(&mut world);

        assert!(world.get::<MicrophonePublication>(participant).is_some());
        assert_eq!(installed.try_recv(), Ok(()));
    }

    #[test]
    fn publication_does_not_start_if_a_previous_route_begins_draining_at_flush() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let mut world = World::new();
        let old = world.spawn(pending(&runtime, &drain)).id();
        let new = world.spawn_empty().id();
        let mut queue = CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        let (start, mut installed) = oneshot::channel();
        commands.entity(old).despawn();
        pending(&runtime, &drain).queue_insert(&mut commands, new, start);
        assert_eq!(drain.pending(), 0);

        queue.apply(&mut world);

        assert!(world.get::<MicrophonePublication>(new).is_none());
        assert_eq!(
            installed.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
    }

    /// A muted track on `publication`, enabled as native LiveKit leaves it at the end of publish,
    /// with its frame source and capture task.
    fn reenabled_native_track(
        runtime: &tokio::runtime::Runtime,
        publication: &MicrophonePublication,
    ) -> (
        LocalAudioTrack,
        broadcast::Sender<LocalAudioFrame>,
        JoinHandle<()>,
    ) {
        let (source, receiver) = broadcast::channel::<LocalAudioFrame>(1);
        let (track, capture) = runtime.block_on(build_audio_local_track(
            receiver,
            48_000,
            1,
            publication.revoked.clone(),
            publication.state.clone(),
        ));
        publication.state.lock_ignore_poison().track = Some(track.clone());
        track.enable();
        assert!(track.is_muted() && track.is_enabled());
        (track, source, capture)
    }

    #[test]
    fn revoke_leaves_the_native_track_to_the_task() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let publication = pending(&runtime, &MicrophoneDrain::default());
        let (track, source, capture) = reenabled_native_track(&runtime, &publication);

        // Revocation runs outside the runtime: muting a published track there would spawn with
        // no runtime entered.
        publication.revoke();
        assert!(track.is_enabled());

        drop(source);
        runtime.block_on(capture).unwrap();
    }

    #[test]
    fn muting_disables_a_muted_track_reenabled_by_publish() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let publication = pending(&runtime, &MicrophoneDrain::default());
        let (track, source, capture) = reenabled_native_track(&runtime, &publication);

        mute_local_track(&track, true);
        assert!(!track.is_enabled());

        drop(source);
        runtime.block_on(capture).unwrap();
    }

    #[test]
    fn completed_publication_does_not_leave_a_phantom_drain() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let publication = pending(&runtime, &drain);
        complete_publication(&publication.state, &drain, true);
        drop(publication);
        assert_eq!(drain.pending(), 0);
    }

    #[test]
    fn a_scene_that_disables_nearby_voice_holds_the_nearby_mic_off() {
        let mut mic = mic_state(true, false);
        mic.set_scene_disabled(true);
        // The route reads the block itself, not only the closed mic.
        mic.enabled = true;
        let call_mic = CallMic::default();
        let nearby_room = (true, false, false, true);
        assert!(!microphone_route_enabled(nearby_room, &mic, &call_mic));

        mic.set_scene_disabled(false);
        assert!(microphone_route_enabled(nearby_room, &mic, &call_mic));
    }

    #[test]
    fn a_scene_room_ban_turns_nearby_voice_off_until_the_admission_resets() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.insert_resource(mic_state(true, true));
        let mut admit = |admission: crate::SceneAdmission| {
            world.insert_resource(admission);
            world
                .run_system_once(suppress_nearby_voice_on_refusal)
                .unwrap();
            let mic = world.resource::<MicState>();
            (mic.scene_blocked(), mic.enabled)
        };
        assert_eq!(admit(crate::SceneAdmission::allowed("s")), (false, true));
        assert_eq!(
            admit(crate::SceneAdmission::from_refusal(
                403,
                Some("User is banned from this scene"),
                false,
                "s",
            )),
            (true, false),
            "a scene ban closes the mic and silences nearby voice"
        );
        assert_eq!(
            admit(crate::SceneAdmission::unknown()),
            (false, false),
            "leaving lifts the ban without reopening the mic"
        );
        assert_eq!(
            admit(crate::SceneAdmission::from_refusal(
                401,
                Some("You are banned from world x"),
                true,
                "w",
            )),
            (true, false),
            "a world ban too"
        );
    }

    #[test]
    fn a_scene_that_disables_nearby_voice_leaves_the_call_mic_alone() {
        let mut mic = mic_state(true, false);
        mic.set_scene_disabled(true);
        let call_mic = CallMic {
            enabled: true,
            in_call: true,
            suppress_nearby: true,
        };
        assert!(microphone_route_enabled(
            (false, false, true, true),
            &mic,
            &call_mic,
        ));
    }

    #[test]
    fn muting_the_call_in_a_scene_that_disables_nearby_voice_still_pings() {
        assert!(mic_off_pings(false, false), "nearby mic closed by the user");
        assert!(mic_off_pings(false, true), "call mic muted");
        assert!(
            !mic_off_pings(true, false),
            "nearby mic closed by the scene"
        );
        assert!(
            mic_off_pings(true, true),
            "call mic muted in a blocked scene"
        );
    }

    #[test]
    fn only_a_nearby_mic_the_key_opened_chimes_quietly() {
        let mut mic = mic_state(true, false);
        mic.request_enabled(true);
        assert_eq!(mic_chime_volume(&mic, false), 1.0, "opened from the HUD");
        mic.request_enabled(false);
        mic.key_down();
        assert_eq!(mic_chime_volume(&mic, false), NEARBY_KEY_CHIME_VOLUME);
        mic.key_up();
        assert_eq!(
            mic_chime_volume(&mic, false),
            NEARBY_KEY_CHIME_VOLUME,
            "the closing chime of a key press"
        );
        assert_eq!(mic_chime_volume(&mic, true), 1.0, "the call's mic");
    }

    #[test]
    fn hearing_off_closes_the_nearby_mic_and_hearing_on_leaves_it_closed() {
        let mut app = App::new();
        app.insert_resource(mic_state(true, false))
            .init_resource::<AudioSettings>()
            .add_systems(Update, close_nearby_mic_while_hearing_is_off);
        app.world_mut().resource_mut::<MicState>().key_down();
        app.update();
        assert!(app.world().resource::<MicState>().enabled);

        app.world_mut()
            .resource_mut::<AudioSettings>()
            .hear_nearby_voice = false;
        app.update();
        let mic = app.world().resource::<MicState>();
        assert!(!mic.enabled && !mic.key_held());

        app.world_mut()
            .resource_mut::<AudioSettings>()
            .hear_nearby_voice = true;
        app.update();
        assert!(!app.world().resource::<MicState>().enabled);
    }

    #[test]
    fn the_nearby_mic_captures_only_while_the_window_has_focus() {
        let mic = mic_state(true, true);
        let call_mic = CallMic::default();
        assert!(can_capture_microphone(
            &mic,
            &call_mic,
            ClientWindowFocus::Focused
        ));
        assert!(!can_capture_microphone(
            &mic,
            &call_mic,
            ClientWindowFocus::NoFocus
        ));
    }

    #[test]
    fn the_call_mic_captures_only_while_the_window_has_focus() {
        let mic = mic_state(true, false);
        let call_mic = CallMic {
            enabled: true,
            in_call: true,
            suppress_nearby: true,
        };
        assert!(can_capture_microphone(
            &mic,
            &call_mic,
            ClientWindowFocus::Focused
        ));
        assert!(!can_capture_microphone(
            &mic,
            &call_mic,
            ClientWindowFocus::NoFocus
        ));
    }

    #[test]
    fn microphone_routes_close_without_focus_and_reopen_with_it() {
        let mic = mic_state(true, true);
        let open = |focus| {
            microphone_routes_open(
                focus,
                &mic,
                MicrophonePermission::Granted,
                MicrophoneAvailability::Available,
            )
        };
        assert!(!open(ClientWindowFocus::NoFocus));
        assert!(open(ClientWindowFocus::Focused));
    }

    #[test]
    fn a_focus_pause_plays_no_mic_chimes_and_a_player_toggle_still_does() {
        use bevy::state::app::StatesPlugin;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let drain = MicrophoneDrain::default();
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<MicrophoneTransmissionState>()
            .add_event::<SystemAudio>()
            .init_resource::<LastTransmission>()
            .insert_resource(mic_state(true, true))
            .init_resource::<CallMic>()
            .insert_resource(ClientWindowFocus::Focused)
            .init_resource::<AudioSettings>()
            .add_systems(Startup, add_ping_systems)
            .add_systems(Update, transmission_state);
        let room = app.world_mut().spawn_empty().id();
        let publication = pending(&runtime, &drain);
        let control = publication.state.clone();
        app.world_mut()
            .spawn((publication, <HostedBy as Relationship>::from(room)));
        // two frames: one to request the transmission state, one to enter it
        let volume = std::cell::Cell::new(0.0);
        let chimes = |app: &mut App| {
            (0..2)
                .map(|_| {
                    app.update();
                    app.world()
                        .resource::<Events<SystemAudio>>()
                        .iter_current_update_events()
                        .inspect(|chime| volume.set(chime.volume))
                        .count()
                })
                .sum::<usize>()
        };
        let transmit = |transmitting: bool| {
            control.lock_ignore_poison().transmitting = transmitting;
        };

        transmit(true);
        assert_eq!(chimes(&mut app), 1, "the player opens the mic");
        assert_eq!(volume.get(), 1.0, "a mic the key did not open");

        transmit(false);
        assert_eq!(chimes(&mut app), 1, "the player closes the mic");
        app.world_mut().resource_mut::<MicState>().enabled = false;
        app.world_mut().resource_mut::<MicState>().key_down();
        transmit(true);
        assert_eq!(chimes(&mut app), 1, "the key opens the mic");
        assert_eq!(volume.get(), NEARBY_KEY_CHIME_VOLUME);
        app.world_mut().resource_mut::<MicState>().key_up();
        transmit(false);
        assert_eq!(chimes(&mut app), 1, "the key's release closes the mic");
        assert_eq!(volume.get(), NEARBY_KEY_CHIME_VOLUME);
        app.world_mut()
            .resource_mut::<MicState>()
            .request_enabled(true);
        transmit(true);
        assert_eq!(chimes(&mut app), 1, "the player opens the mic");
        assert_eq!(volume.get(), 1.0);

        app.insert_resource(ClientWindowFocus::NoFocus);
        transmit(false);
        assert_eq!(chimes(&mut app), 0, "focus loss");
        app.insert_resource(ClientWindowFocus::Focused);
        assert_eq!(chimes(&mut app), 0, "focus return, republish pending");
        transmit(true);
        assert_eq!(chimes(&mut app), 0, "resume");

        transmit(false);
        assert_eq!(chimes(&mut app), 1, "the player closes the mic");

        // the mic closed during the pause: nothing resumes, and reopening it chimes
        transmit(true);
        assert_eq!(chimes(&mut app), 1, "the player opens the mic");
        app.insert_resource(ClientWindowFocus::NoFocus);
        transmit(false);
        assert_eq!(chimes(&mut app), 0, "focus loss");
        app.world_mut().resource_mut::<MicState>().enabled = false;
        assert_eq!(chimes(&mut app), 0, "the player closes the mic while away");
        app.insert_resource(ClientWindowFocus::Focused);
        assert_eq!(chimes(&mut app), 0, "focus return");
        app.world_mut().resource_mut::<MicState>().enabled = true;
        transmit(true);
        assert_eq!(chimes(&mut app), 1, "the player reopens the mic");

        // a resume that never republishes: the player's next start still chimes
        app.insert_resource(ClientWindowFocus::NoFocus);
        transmit(false);
        assert_eq!(chimes(&mut app), 0, "focus loss");
        app.insert_resource(ClientWindowFocus::Focused);
        assert_eq!(chimes(&mut app), 0, "focus return, nothing republishes");
        app.world_mut().resource_mut::<CallMic>().enabled = true;
        transmit(true);
        assert_eq!(chimes(&mut app), 1, "the player's call mic starts");

        // Mute Mic in Background off: a stop without focus chimes
        app.world_mut()
            .resource_mut::<AudioSettings>()
            .mute_mic_in_background = false;
        app.insert_resource(ClientWindowFocus::NoFocus);
        transmit(false);
        assert_eq!(chimes(&mut app), 1, "the player closes the mic while away");
    }
}
