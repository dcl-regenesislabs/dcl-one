use bevy::{
    ecs::{error::debug, relationship::Relationship, system::entity_command},
    prelude::*,
    render::render_resource::Extent3d,
};
#[cfg(target_arch = "wasm32")]
use common::structs::AudioSettings;
use common::{debug_panic, util::AsH160};
use dcl_component::proto_components::sdk::components::VideoState;
use livestream_manager::{
    ActiveAudioTransmitter, ActiveTransmitter, ActiveVideoCast, AudioTransmitterKind,
    AudioTransmitterVolume, AutomaticVideoShown, SelectedVideoTransmitter,
    TransmissionImageResized, TransmitterKind, VideoTrackSource,
};
#[cfg(target_arch = "wasm32")]
use media::VideoData;
#[cfg(not(target_arch = "wasm32"))]
use {
    bevy::ecs::world::OnDespawn,
    kira::sound::streaming::StreamingSoundData,
    livekit::{
        track::{RemoteTrack, TrackKind, TrackSource},
        webrtc::video_frame::VideoBuffer,
    },
    tokio::sync::{mpsc, oneshot},
};

#[cfg(not(target_arch = "wasm32"))]
use crate::livekit::{
    kira_bridge::kira_thread,
    livekit_bridge::{livekit_video_thread, AudioTrackKiraBridge, I420BufferExt},
    track::{AudioStreamingHandle, LivekitTrackTask, OpenAudioSender, VideoFrameReceiver},
    LivekitAudioManager,
};
#[cfg(target_arch = "wasm32")]
use crate::livekit::{
    track::{
        handover_step, hands_over, recovery_timeout, video_recovery, AutomaticVideoWatchdog,
        HandingOver, HandoverStep, HtmlMediaEntity, SelectedHtmlMediaEntity, StartVideoOutputs,
        VideoRecovery, MAX_VIDEO_RECOVERIES, SLOW_RECOVERY_SECS,
    },
    web::{RemoteTrack, TrackKind, TrackSource},
};
#[cfg(not(target_arch = "wasm32"))]
use crate::voice_chat::VoiceRoom;
#[cfg(target_arch = "wasm32")]
use crate::voice_chat::VoiceRoomTrack;
use crate::{
    global_crdt::{PlayerMessage, PlayerUpdate},
    livekit::{
        participant::{ActiveSpeaker, HostedBy, LivekitParticipant},
        plugin::{PlayerUpdateTask, PlayerUpdateTasksMut},
        track::{
            Audio, Camera, LivekitTrack, Microphone, PublishedBy, ScreenshareAudio,
            ScreenshareVideo, SubscribeToAudioTrack, SubscribeToTrack, Subscribed, Subscribing,
            TrackPublished, TrackSubscribed, TrackUnpublished, TrackUnsubscribed,
            UnsubscribeToTrack, Unsubscribed, Unsubscribing, Video,
        },
        LivekitRuntimeRes,
    },
};

pub struct LivekitTrackPlugin;

impl Plugin for LivekitTrackPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(track_published);
        app.add_observer(track_unpublished);
        app.add_observer(track_subscribed);
        app.add_observer(track_unsubscribed);
        app.add_observer(subscribe_to_audio_track);
        app.add_observer(subscribe_to_track);
        app.add_observer(unsubscribe_to_track);

        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(Update, subscribed_audio_track_with_open_sender);
        // a headless app has no LivekitAudioManager (see LivekitPlugin)
        #[cfg(not(target_arch = "wasm32"))]
        if app
            .world()
            .get_resource::<common::structs::NoRenderApp>()
            .is_none()
        {
            app.add_observer(audio_track_is_now_subscribed);
        }
        #[cfg(not(target_arch = "wasm32"))]
        app.add_observer(audio_track_unpublished);
        #[cfg(not(target_arch = "wasm32"))]
        app.add_observer(audio_track_unsubscribed);
        app.add_observer(video_track_is_now_subscribed);
        app.add_observer(video_track_is_now_unsubscribed);
        app.add_observer(resubscribe_demanded_video_track);
        #[cfg(target_arch = "wasm32")]
        app.add_observer(start_video_outputs);
        app.add_observer(video_output_demanded::<SelectedVideoTransmitter>);
        app.add_observer(selected_transmitter_removed);
        app.add_observer(video_output_demanded::<AutomaticVideoShown>);
        app.add_observer(automatic_video_hidden);
        #[cfg(target_arch = "wasm32")]
        {
            app.add_observer(start_automatic_video_watchdog);
            app.add_observer(stop_automatic_video_watchdog);
        }

        app.add_observer(active_transmitter_added);
        app.add_observer(active_transmitter_removed);

        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(Update, copy_frame);
        // a headless app shows no video
        #[cfg(target_arch = "wasm32")]
        if app
            .world()
            .get_resource::<common::structs::NoRenderApp>()
            .is_none()
        {
            app.add_systems(
                Update,
                (
                    queue_frame_copy,
                    finish_automatic_handovers,
                    recover_stalled_automatic_video,
                )
                    .chain(),
            );
        }

        app.add_observer(on_active_audio_transmitter_add);
        app.add_observer(on_active_audio_transmitter_remove);

        app.add_systems(Update, update_track_volume);
    }
}

fn track_published(
    trigger: Trigger<TrackPublished>,
    mut commands: Commands,
    participants: Query<(Entity, &LivekitParticipant, &HostedBy, Has<ActiveSpeaker>)>,
    scene_rooms: Query<&crate::SceneRoom>,
    transport_senders: crate::global_crdt::TransportSenders,
    mut player_update_tasks: PlayerUpdateTasksMut,
    livekit_runtime: LivekitRuntimeRes,
) {
    let TrackPublished { participant, track } = trigger.event();

    let Some((participant_entity, _, hosted_by, has_active_speaker)) = participants
        .iter()
        .find(|(_, livekit_participant, _, _)| livekit_participant.sid() == participant.sid())
    else {
        debug_panic!("No participant entity with sid {}.", participant.sid());
    };

    let room_entity = hosted_by.get();

    let identity = participant.identity();
    let identity_str = identity.as_str();

    debug!(
        "{} ({}) published {:?} ({:?}) track {}.",
        participant.sid(),
        identity,
        track.kind(),
        track.source(),
        track.sid(),
    );
    let mut entity_cmd = commands.spawn((
        LivekitTrack {
            track: track.clone(),
        },
        PublishedBy(participant_entity),
        Unsubscribed,
    ));
    match track.kind() {
        TrackKind::Audio => {
            entity_cmd.try_insert(Audio);
        }
        TrackKind::Video => {
            entity_cmd.try_insert(Video);
            if let Ok(scene_room) = scene_rooms.get(room_entity) {
                entity_cmd.try_insert(VideoTrackSource {
                    scene_hash: scene_room.0.to_string(),
                    identity: identity_str.to_owned(),
                    track_sid: track.sid().to_string(),
                });
            }
        }
    }
    match track.source() {
        TrackSource::Microphone => {
            entity_cmd.try_insert(Microphone);
            if identity_str.starts_with("presentation-bot:") || identity_str.starts_with("stream:")
            {
                entity_cmd.insert(AudioTransmitterKind::Cast);
            } else if identity_str.ends_with("-streamer") {
                entity_cmd.insert(AudioTransmitterKind::Stream);
            }
        }
        TrackSource::Camera => {
            entity_cmd.try_insert(Camera);
            if identity_str.starts_with("stream:") {
                entity_cmd.try_insert(TransmitterKind::VideoCast);
                if has_active_speaker {
                    entity_cmd.try_insert(ActiveVideoCast);
                }
            } else if identity_str.ends_with("-streamer") {
                entity_cmd.try_insert(TransmitterKind::Stream);
            }
        }
        TrackSource::ScreenshareAudio => {
            entity_cmd.try_insert(ScreenshareAudio);
            if identity_str.starts_with("presentation-bot:") || identity_str.starts_with("stream:")
            {
                entity_cmd.insert(AudioTransmitterKind::Cast);
            } else if identity_str.ends_with("-streamer") {
                entity_cmd.insert(AudioTransmitterKind::Stream);
            }
        }
        TrackSource::Screenshare => {
            entity_cmd.try_insert(ScreenshareVideo);
            if identity_str.starts_with("presentation-bot:") {
                entity_cmd.try_insert(TransmitterKind::Presentation);
            } else {
                entity_cmd.try_insert(TransmitterKind::Screenshare);
            }
        }
        source => warn!("Track {} had {:?} source.", track.sid(), source),
    }
    if track.kind() == TrackKind::Video {
        // The publisher's kind, never its identity: player identities are wallets.
        let publisher = if identity_str.starts_with("presentation-bot:") {
            "presentation-bot"
        } else if identity_str.starts_with("stream:") {
            "cast"
        } else if identity_str.ends_with("-streamer") {
            "stream"
        } else {
            "other"
        };
        info!(
            "cast-switch: {publisher} published {:?} video track {} as {}",
            track.source(),
            track.sid(),
            entity_cmd.id()
        );
    }

    let maybe_address = identity_str.as_h160();
    if track.kind() == TrackKind::Audio && maybe_address.is_some() {
        #[expect(
            clippy::unnecessary_unwrap,
            reason = "No let chains in current version."
        )]
        let address = maybe_address.unwrap();

        let Some(sender) = transport_senders.get(room_entity) else {
            return;
        };
        #[cfg(target_arch = "wasm32")]
        if track.source() == TrackSource::Microphone {
            entity_cmd.try_insert(ProximityMicrophone);
        }
        let task = livekit_runtime.spawn(async move {
            sender
                .send(
                    PlayerUpdate {
                        transport_id: room_entity,
                        message: PlayerMessage::AudioStreamAvailable {
                            transport: room_entity,
                        },
                        address,
                    }
                    .into(),
                )
                .await
        });
        player_update_tasks.push(PlayerUpdateTask {
            runtime: (*livekit_runtime).clone(),
            task,
        });
    }
}

fn track_unpublished(
    trigger: Trigger<TrackUnpublished>,
    mut commands: Commands,
    tracks: Query<(Entity, &LivekitTrack, &PublishedBy)>,
    participants: Query<(Entity, &LivekitParticipant, &HostedBy)>,
    transport_senders: crate::global_crdt::TransportSenders,
    mut player_update_tasks: PlayerUpdateTasksMut,
    livekit_runtime: LivekitRuntimeRes,
) {
    let TrackUnpublished { participant, track } = trigger.event();

    let Some((participant_entity, _, hosted_by)) = participants
        .iter()
        .find(|(_, livekit_participant, _)| livekit_participant.sid() == participant.sid())
    else {
        debug_panic!("No participant entity with sid {}.", participant.sid());
    };
    let room_entity = hosted_by.get();

    let Some((entity, published_by)) =
        tracks
            .iter()
            .find_map(|(entity, livekit_track, published_by)| {
                if livekit_track.sid() == track.sid() {
                    Some((entity, published_by))
                } else {
                    None
                }
            })
    else {
        debug_panic!("No track entity with sid {}.", track.sid());
    };

    if published_by.get() != participant_entity {
        debug_panic!(
            "Unpublished track {} was not published by {}.",
            track.sid(),
            participant.sid()
        );
    }

    debug!(
        "{} ({}) unpublished {:?} track {}.",
        participant.sid(),
        participant.identity(),
        track.kind(),
        track.sid(),
    );
    commands.entity(entity).despawn();

    let maybe_address = participant.identity().as_str().as_h160();
    if maybe_address.is_some() && track.kind() == TrackKind::Audio {
        #[expect(
            clippy::unnecessary_unwrap,
            reason = "No let chains in current version."
        )]
        let address = maybe_address.unwrap();

        let Some(sender) = transport_senders.get(room_entity) else {
            return;
        };
        let task = livekit_runtime.spawn(async move {
            sender
                .send(
                    PlayerUpdate {
                        transport_id: room_entity,
                        message: PlayerMessage::AudioStreamUnavailable {
                            transport: room_entity,
                        },
                        address,
                    }
                    .into(),
                )
                .await
        });

        player_update_tasks.push(PlayerUpdateTask {
            runtime: (*livekit_runtime).clone(),
            task,
        });
    }
}

fn track_subscribed(
    trigger: Trigger<TrackSubscribed>,
    mut commands: Commands,
    tracks: Query<(Entity, &LivekitTrack)>,
) {
    let TrackSubscribed { track } = trigger.event();

    let Some((entity, _)) = tracks
        .iter()
        .find(|(_, subscribing)| subscribing.sid() == track.sid())
    else {
        debug_panic!("No subscribing track with sid {}.", track.sid());
    };

    debug!("Subscribed to track {}.", track.sid());
    // the page's snapshot now carries the subscribed RemoteTrack
    #[cfg(target_arch = "wasm32")]
    commands.entity(entity).try_insert(LivekitTrack {
        track: track.clone(),
    });
    commands.entity(entity).try_insert(Subscribed);
}

fn track_unsubscribed(
    trigger: Trigger<TrackUnsubscribed>,
    mut commands: Commands,
    tracks: Query<(Entity, &LivekitTrack)>,
) {
    let TrackUnsubscribed { track } = trigger.event();

    let Some((entity, _)) = tracks
        .iter()
        .find(|(_, unsubscribing)| unsubscribing.sid() == track.sid())
    else {
        debug_panic!("No unsubscribing track with sid {}.", track.sid());
    };

    debug!("Unsubscribed to track {}.", track.sid());
    #[cfg(target_arch = "wasm32")]
    commands.entity(entity).try_insert(LivekitTrack {
        track: track.clone(),
    });
    commands.entity(entity).try_insert(Unsubscribed);
}

fn subscribe_to_audio_track(
    mut trigger: Trigger<SubscribeToAudioTrack>,
    mut commands: Commands,
    tracks: Query<(&LivekitTrack, &PublishedBy), With<Audio>>,
    participants: Query<&HostedBy>,
    data_only_rooms: Query<(), With<crate::private_chat::PrivateChatRoom>>,
    livekit_runtime: LivekitRuntimeRes,
) {
    let entity = trigger.target();
    let SubscribeToAudioTrack {
        #[cfg(not(target_arch = "wasm32"))]
        sender,
    } = trigger.event_mut();

    if entity == Entity::PLACEHOLDER {
        error!(
            "SubscribeToAudioTrack is an entity event. Call it with 'Commands::trigger_targets'."
        );
        return;
    }
    let Ok((track, publisher)) = tracks.get(entity) else {
        error!(
            "Can't subscribe to audio track {} because it is not a track.",
            entity
        );
        return;
    };
    if participants
        .get(publisher.get())
        .is_ok_and(|room| data_only_rooms.contains(room.get()))
    {
        return;
    }

    debug!("Subscribing to audio track {}", track.sid());
    let track = track.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let snatcher_sender = {
        let (mut snatcher_sender, _) = oneshot::channel();
        std::mem::swap(&mut snatcher_sender, sender);
        snatcher_sender
    };

    let task = livekit_runtime.spawn(async move {
        track.set_subscribed(true);
    });
    commands.entity(entity).try_insert((
        Subscribing { task },
        #[cfg(not(target_arch = "wasm32"))]
        OpenAudioSender {
            sender: snatcher_sender,
        },
    ));
}

fn subscribe_to_track(
    trigger: Trigger<SubscribeToTrack>,
    mut commands: Commands,
    tracks: Query<(&LivekitTrack, &PublishedBy, AnyOf<(&Audio, &Video)>)>,
    participants: Query<&HostedBy>,
    data_only_rooms: Query<(), With<crate::private_chat::PrivateChatRoom>>,
    livekit_runtime: LivekitRuntimeRes,
) {
    let entity = trigger.target();

    if entity == Entity::PLACEHOLDER {
        error!("SubscribeToTrack is an entity event. Call it with 'Commands::trigger_targets'.");
        return;
    }
    let Ok((track, publisher, audio_or_video)) = tracks.get(entity) else {
        error!("Can't subscribe to {} because it is not a track.", entity);
        return;
    };
    if participants
        .get(publisher.get())
        .is_ok_and(|room| data_only_rooms.contains(room.get()))
    {
        return;
    }

    let track = track.clone();

    let kind = match audio_or_video {
        (Some(_), None) => "audio",
        (None, Some(_)) => "video",
        _ => panic!("Track must have either Audio or Video."),
    };

    if kind == "video" {
        info!(
            "cast-switch: subscribing to video track {} ({entity})",
            track.sid()
        );
    } else {
        debug!("Subscribing to {kind} track {}", track.sid());
    }
    let task = livekit_runtime.spawn(async move {
        track.set_subscribed(true);
    });
    commands.entity(entity).try_insert(Subscribing { task });
}

fn unsubscribe_to_track(
    trigger: Trigger<UnsubscribeToTrack>,
    mut commands: Commands,
    tracks: Query<&LivekitTrack>,
    video_tracks: Query<(), With<Video>>,
    livekit_runtime: LivekitRuntimeRes,
) {
    let entity = trigger.target();

    if entity == Entity::PLACEHOLDER {
        error!("UnsubscribeToTrack is an entity event. Call it with 'Commands::trigger_targets'.");
        return;
    }
    let Ok(track) = tracks.get(entity) else {
        error!("Can't unsubscribe to {} because it is not a track. This may happen when changing scenes.", entity);
        return;
    };

    let track = track.clone();

    if video_tracks.contains(entity) {
        info!(
            "cast-switch: unsubscribing from video track {} ({entity})",
            track.sid()
        );
    } else {
        debug!("Unsubscribing to track {}", track.sid());
    }
    let task = livekit_runtime.spawn(async move {
        track.set_subscribed(false);
    });
    commands.entity(entity).try_insert(Unsubscribing { task });
}

#[cfg(not(target_arch = "wasm32"))]
fn subscribed_audio_track_with_open_sender(
    mut commands: Commands,
    mut tracks: Populated<
        (Entity, &LivekitTrack, &mut OpenAudioSender),
        (With<Audio>, With<Subscribed>),
    >,
    livekit_runtime: LivekitRuntimeRes,
) {
    for (entity, track, mut sender) in tracks.iter_mut() {
        let runtime = livekit_runtime.clone();
        let publication = track.track.clone();

        let Some(RemoteTrack::Audio(audio)) = track.track() else {
            debug_panic!("A subscribed audio track did not have a audio RemoteTrack.");
        };

        let (mut snatcher_sender, _) = oneshot::channel();
        std::mem::swap(&mut snatcher_sender, &mut sender.sender);

        let handle = runtime.spawn(kira_thread(audio, publication, snatcher_sender));
        commands
            .entity(entity)
            .try_insert(LivekitTrackTask(handle))
            .remove::<OpenAudioSender>();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn audio_track_is_now_subscribed(
    trigger: Trigger<OnAdd, Subscribed>,
    mut commands: Commands,
    tracks: Query<
        (
            &LivekitTrack,
            Has<Audio>,
            Has<AudioStreamingHandle>,
            Has<OpenAudioSender>,
            Option<&AudioTransmitterVolume>,
        ),
        With<Subscribed>,
    >,
    published_by: Query<&PublishedBy>,
    participants: Query<&HostedBy>,
    voice_rooms: Query<(), With<VoiceRoom>>,
    mut livekit_audio_manager: ResMut<LivekitAudioManager>,
) {
    let entity = trigger.target();
    let Ok((track, is_audio, has_audio_streaming_sound, has_open_audio_sender, multiplier)) =
        tracks.get(entity)
    else {
        debug_panic!("Subscribed track did not have LivekitTrack.");
    };
    if !is_audio {
        trace!("Subscribed track was not an audio track.");
        return;
    }
    if has_audio_streaming_sound {
        // Creation of [`AudioStreamingSound`] only needs to be done once
        // for a track
        return;
    }
    if has_open_audio_sender {
        // Spatial audio track
        return;
    }

    let Some(RemoteTrack::Audio(audio)) = track.track() else {
        debug_panic!("A subscribed audio track did not have a audio RemoteTrack.");
    };

    let decoder = AudioTrackKiraBridge::new(audio, 48_000);

    // a call's voices follow the voice chat volume, casts and streams the streaming volume
    let in_voice_room = published_by
        .get(entity)
        .ok()
        .and_then(|published_by| participants.get(published_by.get()).ok())
        .is_some_and(|hosted_by| voice_rooms.contains(hosted_by.get()));
    let destination: kira::OutputDestination = if in_voice_room {
        (&livekit_audio_manager.voice_track).into()
    } else {
        (&livekit_audio_manager.streaming_track).into()
    };
    let sound = StreamingSoundData::from_decoder(decoder)
        .output_destination(destination)
        .volume(super::transmitter_volume(multiplier.map(|volume| **volume)) as f64);
    let Ok(handle) = livekit_audio_manager.play(sound) else {
        error!("Failed to play track audio in LivekitAudioManager.");
        return;
    };

    commands
        .entity(entity)
        .try_insert(AudioStreamingHandle { handle });
}

#[cfg(not(target_arch = "wasm32"))]
fn audio_track_unsubscribed(
    trigger: Trigger<OnRemove, Subscribed>,
    mut commands: Commands,
    mut tracks: Query<&mut AudioStreamingHandle>,
) {
    if let Ok(mut handle) = tracks.get_mut(trigger.target()) {
        handle.stop(Default::default());
        commands
            .entity(trigger.target())
            .try_remove::<AudioStreamingHandle>();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn audio_track_unpublished(
    trigger: Trigger<OnDespawn, Audio>,
    mut tracks: Query<(&LivekitTrack, Option<&mut AudioStreamingHandle>), With<Audio>>,
) {
    let entity = trigger.target();
    let Ok((livekit_track, maybe_audio_streaming_handle)) = tracks.get_mut(entity) else {
        debug_panic!("Audio track did not have LivekitTrack.");
    };

    let Some(mut audio_streaming_sound) = maybe_audio_streaming_handle else {
        trace!(
            "Audio track {} did not have AudioStreamingHandle.",
            livekit_track.sid()
        );
        return;
    };

    debug!("Stopping audio track {}.", livekit_track.sid());
    audio_streaming_sound.stop(Default::default());
}

fn reset_video_error(
    automatic: Option<&ActiveTransmitter>,
    selected: Option<&SelectedVideoTransmitter>,
) {
    for transmitter in [automatic, selected.map(|selected| &selected.0)]
        .into_iter()
        .flatten()
    {
        if *transmitter.state.borrow() == VideoState::VsError {
            transmitter.send_if_modified(VideoState::VsLoading);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn video_track_is_now_subscribed(
    trigger: Trigger<OnAdd, Subscribed>,
    mut commands: Commands,
    tracks: Query<
        (
            &LivekitTrack,
            Has<Video>,
            Option<&ActiveTransmitter>,
            Option<&SelectedVideoTransmitter>,
        ),
        With<Subscribed>,
    >,
    livekit_runtime: LivekitRuntimeRes,
) {
    let entity = trigger.target();
    let Ok((track, is_video, automatic, selected)) = tracks.get(entity) else {
        debug_panic!("Subscribed track did not have LivekitTrack.");
    };
    if !is_video {
        trace!("Subscribed track was not a video track.");
        return;
    }

    reset_video_error(automatic, selected);

    let runtime = livekit_runtime.clone();
    let publication = track.track.clone();

    let Some(RemoteTrack::Video(video)) = track.track() else {
        debug_panic!("A subscribed video track did not have a video RemoteTrack.");
    };

    let (sender, receiver) = mpsc::channel(60);
    let handle = runtime.spawn(livekit_video_thread(video, publication, sender));
    commands.entity(entity).try_insert((
        LivekitTrackTask(handle),
        VideoFrameReceiver {
            receiver,
            last_automatic: None,
            last_selected: None,
        },
    ));
}

#[cfg(target_arch = "wasm32")]
fn video_track_is_now_subscribed(
    trigger: Trigger<OnAdd, Subscribed>,
    mut commands: Commands,
    video_tracks: Query<(), With<Video>>,
) {
    if video_tracks.contains(trigger.target()) {
        commands.entity(trigger.target()).trigger(StartVideoOutputs);
    }
}

#[cfg(target_arch = "wasm32")]
fn start_video_outputs(
    trigger: Trigger<StartVideoOutputs>,
    mut commands: Commands,
    tracks: Query<
        (
            &LivekitTrack,
            Option<&ActiveTransmitter>,
            Has<AutomaticVideoShown>,
            Option<&SelectedVideoTransmitter>,
            Has<HtmlMediaEntity>,
            Has<SelectedHtmlMediaEntity>,
        ),
        (With<Subscribed>, With<Video>),
    >,
) {
    let entity = trigger.target();
    let Ok((track, automatic, shown, selected, has_automatic, has_selected)) = tracks.get(entity)
    else {
        warn!("cast-switch: no video output started for {entity}: not a subscribed video track");
        return;
    };
    let Some(RemoteTrack::Video(video)) = track.track() else {
        warn!(
            "cast-switch: no video output started for track {} ({entity}): no remote video track",
            track.sid()
        );
        return;
    };
    let adopt = |output: &ActiveTransmitter| {
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (video_sender, video_receiver) = tokio::sync::mpsc::channel(10);
        let (state_sender, state_receiver) = tokio::sync::watch::channel(VideoState::VsLoading);
        let media_id =
            media::adopt_video(command_receiver, video_sender, state_sender, &output.image);
        info!(
            "cast-switch: attaching video track {} ({entity}) to media {media_id}",
            track.sid()
        );
        video.attach(media_id);
        HtmlMediaEntity {
            _commands: command_sender,
            video: video_receiver,
            element_state: state_receiver,
            image: output.image.clone(),
            got_frame: false,
            last_frame: None,
        }
    };
    let start_automatic = automatic.filter(|_| shown && !has_automatic);
    let start_selected = selected.filter(|_| !has_selected);
    reset_video_error(start_automatic, start_selected);
    if let Some(output) = start_automatic {
        commands.entity(entity).try_insert(adopt(output));
    }
    if let Some(output) = start_selected {
        commands
            .entity(entity)
            .try_insert(SelectedHtmlMediaEntity(adopt(&output.0)));
    }
    if start_automatic.is_none() && start_selected.is_none() {
        info!(
            "cast-switch: nothing to attach for track {} ({entity}): active={} shown={shown} has_automatic={has_automatic} selected={} has_selected={has_selected}",
            track.sid(),
            automatic.is_some(),
            selected.is_some()
        );
    }
}

fn video_track_is_now_unsubscribed(
    trigger: Trigger<OnRemove, Subscribed>,
    mut commands: Commands,
    video_tracks: Query<
        (
            Option<&ActiveTransmitter>,
            Option<&SelectedVideoTransmitter>,
        ),
        With<Video>,
    >,
) {
    let entity = trigger.target();
    let Ok((automatic, selected)) = video_tracks.get(entity) else {
        return;
    };
    if let Some(automatic) = automatic {
        automatic.send_if_modified(VideoState::VsLoading);
    }
    if let Some(selected) = selected {
        selected.send_if_modified(VideoState::VsLoading);
    }
    info!(
        "cast-switch: video track {} no longer subscribed",
        trigger.target()
    );
    #[cfg(target_arch = "wasm32")]
    commands
        .entity(entity)
        .try_remove::<(HtmlMediaEntity, SelectedHtmlMediaEntity)>();
    #[cfg(not(target_arch = "wasm32"))]
    commands
        .entity(entity)
        .try_remove::<(VideoFrameReceiver, LivekitTrackTask)>();
}

fn resubscribe_demanded_video_track(
    trigger: Trigger<OnAdd, Unsubscribed>,
    mut commands: Commands,
    tracks: Query<
        (),
        (
            With<Video>,
            Or<(With<AutomaticVideoShown>, With<SelectedVideoTransmitter>)>,
        ),
    >,
) {
    let entity = trigger.target();
    if tracks.contains(entity) {
        info!("cast-switch: video track {entity} unsubscribed while shown; subscribing again");
        commands
            .entity(entity)
            .queue_handled(entity_command::trigger(SubscribeToTrack), debug);
    }
}

#[cfg(any(target_arch = "wasm32", test))]
fn apply_element_state(transmitter: &ActiveTransmitter, element_state: VideoState) {
    // A late browser `canplay` must not bounce an already-playing stream back to `VsReady`.
    if element_state == VideoState::VsReady && *transmitter.state.borrow() == VideoState::VsPlaying
    {
        return;
    }
    transmitter.send_if_modified(element_state);
}

#[cfg(target_arch = "wasm32")]
fn queue_frame_copy(
    mut automatic: Query<
        (
            &mut HtmlMediaEntity,
            Option<&ActiveTransmitter>,
            Has<AutomaticVideoShown>,
            Has<HandingOver>,
        ),
        (With<Video>, With<Subscribed>),
    >,
    mut selected: Query<
        (
            &mut SelectedHtmlMediaEntity,
            Option<&SelectedVideoTransmitter>,
        ),
        (With<Video>, With<Subscribed>),
    >,
    mut images: ResMut<Assets<Image>>,
    mut resized: EventWriter<TransmissionImageResized>,
    time: Res<Time<Real>>,
) {
    let now = time.elapsed_secs_f64();
    // a track handing over no longer sizes the image the shown track draws into
    let mut update = |output: &mut HtmlMediaEntity,
                      transmitter: Option<&ActiveTransmitter>,
                      sizes_image: bool| {
        if let Some(transmitter) = transmitter {
            if output.element_state.has_changed().unwrap_or(false) {
                let element_state = *output.element_state.borrow_and_update();
                apply_element_state(transmitter, element_state);
            }
        }
        let mut frame = false;
        while let Ok(data) = output.video.try_recv() {
            // the render world copies the frames into the image itself; only its size is
            // followed here
            let info = match data {
                VideoData::Info(info) if sizes_image => info,
                VideoData::Info(_) => continue,
                VideoData::Frame(..) => {
                    output.got_frame = true;
                    frame = true;
                    continue;
                }
            };
            let Some(image) = images.get_mut(output.image.id()) else {
                continue;
            };
            image.data = None;
            image.texture_descriptor.size = Extent3d {
                width: info.width,
                height: info.height,
                depth_or_array_layers: 1,
            };
            resized.write(TransmissionImageResized);
        }
        // the element can start playing before the page adopts it, and then reports no state
        if let Some(transmitter) = transmitter {
            transmitter.report_frames(frame, &mut output.last_frame, now);
        } else {
            output.last_frame = None;
        }
    };
    for (mut output, transmitter, shown, handing_over) in &mut automatic {
        let active = transmitter.filter(|_| shown);
        update(&mut output, active, !handing_over);
    }
    for (mut output, transmitter) in &mut selected {
        update(&mut output.0, transmitter.map(|t| &t.0), true);
    }
}

fn video_output_demanded<T: Component>(
    trigger: Trigger<OnAdd, T>,
    mut commands: Commands,
    tracks: Query<(Has<Subscribed>, Has<Subscribing>)>,
) {
    let entity = trigger.target();
    let Ok((subscribed, subscribing)) = tracks.get(entity) else {
        return;
    };
    debug!(
        "cast-switch: {} demands video output of {} (subscribed={subscribed}, subscribing={subscribing})",
        std::any::type_name::<T>()
            .rsplit("::")
            .next()
            .unwrap_or_default(),
        entity
    );
    if subscribed {
        #[cfg(target_arch = "wasm32")]
        commands.entity(entity).trigger(StartVideoOutputs);
    } else if !subscribing {
        commands.entity(entity).trigger(SubscribeToTrack);
    }
}

fn selected_transmitter_removed(
    trigger: Trigger<OnRemove, SelectedVideoTransmitter>,
    mut commands: Commands,
    tracks: Query<Has<AutomaticVideoShown>>,
) {
    #[cfg(target_arch = "wasm32")]
    commands
        .entity(trigger.target())
        .try_remove::<SelectedHtmlMediaEntity>();
    if !tracks.get(trigger.target()).unwrap_or(false) {
        commands.entity(trigger.target()).queue_handled(
            entity_command::trigger(UnsubscribeToTrack),
            bevy::ecs::error::debug,
        );
    }
}

fn active_transmitter_added(
    trigger: Trigger<OnAdd, ActiveTransmitter>,
    active_transmitters: Query<&ActiveTransmitter>,
) {
    let entity = trigger.target();
    let Ok(active_transmitter) = active_transmitters.get(entity) else {
        unreachable!("Infallible query.");
    };
    active_transmitter.send_if_modified(VideoState::VsLoading);
}

fn active_transmitter_removed(
    trigger: Trigger<OnRemove, ActiveTransmitter>,
    active_transmitters: Query<&ActiveTransmitter>,
) {
    let entity = trigger.target();
    let Ok(active_transmitter) = active_transmitters.get(entity) else {
        unreachable!("Infallible query.");
    };
    active_transmitter.send_if_modified(VideoState::VsLoading);
}

fn automatic_video_hidden(
    trigger: Trigger<OnRemove, AutomaticVideoShown>,
    mut commands: Commands,
    tracks: Query<Has<SelectedVideoTransmitter>>,
    #[cfg(target_arch = "wasm32")] outputs: Query<(Has<ActiveTransmitter>, Has<HtmlMediaEntity>)>,
    #[cfg(target_arch = "wasm32")] time: Res<Time>,
) {
    let entity = trigger.target();
    #[cfg(target_arch = "wasm32")]
    {
        let (active, has_output) = outputs.get(entity).unwrap_or_default();
        if hands_over(active, has_output) {
            info!(
                "cast-switch: automatic video of {entity} hidden; it hands over to the next source"
            );
            commands.entity(entity).try_insert(HandingOver {
                since: time.elapsed_secs_f64(),
            });
            return;
        }
        commands.entity(entity).try_remove::<HtmlMediaEntity>();
    }
    debug!("cast-switch: automatic video of {entity} hidden");
    if !tracks.get(entity).unwrap_or(false) {
        commands.entity(entity).queue_handled(
            entity_command::trigger(UnsubscribeToTrack),
            bevy::ecs::error::debug,
        );
    }
}

/// Releases the outputs of hidden tracks once the shown track drew a frame (see
/// [`HandingOver`]).
#[cfg(target_arch = "wasm32")]
fn finish_automatic_handovers(
    mut commands: Commands,
    handovers: Query<(
        Entity,
        &HandingOver,
        Has<HtmlMediaEntity>,
        Has<AutomaticVideoShown>,
        Has<SelectedVideoTransmitter>,
    )>,
    shown: Query<&HtmlMediaEntity, With<AutomaticVideoShown>>,
    time: Res<Time>,
) {
    if handovers.is_empty() {
        return;
    }
    let shown_has_frame = shown.iter().any(|output| output.got_frame);
    let now = time.elapsed_secs_f64();
    for (entity, handover, has_output, reshown, selected) in &handovers {
        let elapsed = now - handover.since;
        match handover_step(reshown, has_output, shown_has_frame, elapsed) {
            HandoverStep::Keep => continue,
            HandoverStep::End => {
                commands.entity(entity).try_remove::<HandingOver>();
                continue;
            }
            HandoverStep::Release => (),
        }
        info!(
            "cast-switch: hidden track {entity} released its output after {elapsed:.1}s (next source drew a frame: {shown_has_frame})"
        );
        commands
            .entity(entity)
            .try_remove::<(HtmlMediaEntity, HandingOver)>();
        if !selected {
            commands.entity(entity).queue_handled(
                entity_command::trigger(UnsubscribeToTrack),
                bevy::ecs::error::debug,
            );
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn start_automatic_video_watchdog(
    trigger: Trigger<OnAdd, AutomaticVideoShown>,
    mut commands: Commands,
    time: Res<Time>,
) {
    commands
        .entity(trigger.target())
        .try_insert(AutomaticVideoWatchdog {
            since: time.elapsed_secs_f64(),
            attempts: 0,
        });
}

#[cfg(target_arch = "wasm32")]
fn stop_automatic_video_watchdog(
    trigger: Trigger<OnRemove, AutomaticVideoShown>,
    mut commands: Commands,
) {
    commands
        .entity(trigger.target())
        .try_remove::<AutomaticVideoWatchdog>();
}

/// A shown automatic track that drew no frame within [`recovery_timeout`] gets its element
/// adopted again, then a new subscription, so the screen does not stay black until a reload.
/// After [`MAX_VIDEO_RECOVERIES`] it keeps getting a new element every [`SLOW_RECOVERY_SECS`].
/// Once a frame was drawn it is left alone: a camera turned off sends no frames.
#[cfg(target_arch = "wasm32")]
fn recover_stalled_automatic_video(
    mut commands: Commands,
    mut tracks: Query<
        (
            Entity,
            &LivekitTrack,
            &mut AutomaticVideoWatchdog,
            Option<&HtmlMediaEntity>,
            Has<Subscribed>,
        ),
        (With<AutomaticVideoShown>, With<Video>),
    >,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    for (entity, track, mut watchdog, output, subscribed) in &mut tracks {
        let waited = now - watchdog.since;
        if output.is_some_and(|output| output.got_frame)
            || waited < recovery_timeout(watchdog.attempts)
        {
            continue;
        }
        let recovery = video_recovery(watchdog.attempts, subscribed, output.is_some());
        // a camera that is off draws nothing either, so each attempt is only a debug line
        debug!(
            "cast-switch: video track {} ({entity}) drew no frame in {waited:.0}s (subscribed={subscribed}, attached={}); {recovery:?}",
            track.sid(),
            output.is_some()
        );
        // warned once per showing
        if watchdog.attempts == MAX_VIDEO_RECOVERIES {
            warn!(
                "cast-switch: video track {} ({entity}) drew no frame after {MAX_VIDEO_RECOVERIES} recoveries; trying again every {SLOW_RECOVERY_SECS}s",
                track.sid()
            );
        }
        watchdog.attempts = watchdog.attempts.saturating_add(1);
        watchdog.since = now;
        let mut track_commands = commands.entity(entity);
        track_commands.try_remove::<HtmlMediaEntity>();
        match recovery {
            VideoRecovery::Reattach => track_commands.trigger(StartVideoOutputs),
            // still shown, so `resubscribe_demanded_video_track` subscribes again once it lands
            VideoRecovery::Resubscribe if subscribed => track_commands.trigger(UnsubscribeToTrack),
            VideoRecovery::Resubscribe => track_commands.trigger(SubscribeToTrack),
        };
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn copy_frame(
    mut commands: Commands,
    mut tracks: Query<(
        Entity,
        Option<&ActiveTransmitter>,
        Has<AutomaticVideoShown>,
        Option<&SelectedVideoTransmitter>,
        &mut VideoFrameReceiver,
    )>,
    mut images: ResMut<Assets<Image>>,
    time: Res<Time<Real>>,
) {
    for (entity, automatic, shown, selected, mut receiver) in &mut tracks {
        let auto_output = automatic.filter(|_| shown);
        let sel_output = selected.map(|s| &s.0);
        if auto_output.is_none() {
            receiver.last_automatic = None;
        }
        if sel_output.is_none() {
            receiver.last_selected = None;
        }
        let outputs = [auto_output, sel_output];
        if outputs.iter().all(Option::is_none) {
            continue;
        }
        let mut frame = None;
        loop {
            match receiver.receiver.try_recv() {
                Ok(new_frame) => frame = Some(new_frame),
                Err(mpsc::error::TryRecvError::Empty) => {
                    let now = time.elapsed_secs_f64();
                    if let Some(output) = auto_output {
                        output.report_frames(frame.is_some(), &mut receiver.last_automatic, now);
                    }
                    if let Some(output) = sel_output {
                        output.report_frames(frame.is_some(), &mut receiver.last_selected, now);
                    }
                    break;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    for output in outputs.into_iter().flatten() {
                        output.send_if_modified(VideoState::VsError);
                    }
                    commands.entity(entity).try_remove::<VideoFrameReceiver>();
                    break;
                }
            }
        }
        if let Some(frame) = frame {
            for output in outputs.into_iter().flatten() {
                let Some(image) = images.get_mut(output.image.id()) else {
                    continue;
                };
                if image.width() != frame.width() || image.height() != frame.height() {
                    image.resize(Extent3d {
                        width: frame.width(),
                        height: frame.height(),
                        depth_or_array_layers: 1,
                    });
                    commands.send_event(TransmissionImageResized);
                }
                if let Some(data) = &mut image.data {
                    image.transfer_priority =
                        bevy::asset::RenderAssetTransferPriority::Priority(-2);
                    frame.rgba_data_into_slice(data.as_mut_slice());
                } else {
                    image.data = Some(frame.rgba_data());
                }
            }
        }
    }
}

fn on_active_audio_transmitter_add(
    trigger: Trigger<OnAdd, ActiveAudioTransmitter>,
    mut commands: Commands,
    tracks: Query<(), (With<LivekitTrack>, With<Audio>)>,
) {
    let entity = trigger.target();
    if !tracks.contains(entity) {
        debug!("ActiveAudioTransmitter added to something that is not an LivekitTrack.");
        return;
    }

    commands.entity(entity).trigger(SubscribeToTrack);
}

fn on_active_audio_transmitter_remove(
    trigger: Trigger<OnRemove, ActiveAudioTransmitter>,
    mut commands: Commands,
    tracks: Query<(), (With<LivekitTrack>, With<Audio>)>,
) {
    let entity = trigger.target();
    if !tracks.contains(entity) {
        return;
    }

    commands
        .entity(entity)
        .queue_handled(entity_command::trigger(UnsubscribeToTrack), debug);
}

#[cfg(not(target_arch = "wasm32"))]
fn update_track_volume(
    tracks: Populated<(
        &mut AudioStreamingHandle,
        Option<&AudioTransmitterVolume>,
        Has<Subscribed>,
    )>,
) {
    use kira::tween::Tween;
    for (mut audio_streaming_handle, multiplier, subscribed) in tracks.into_inner() {
        let volume = if subscribed {
            super::transmitter_volume(multiplier.map(|volume| **volume))
        } else {
            0.0
        };
        audio_streaming_handle
            .handle
            .set_volume(volume as f64, Tween::default());
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Component)]
pub(in crate::livekit) struct ProximityMicrophone;

#[cfg(target_arch = "wasm32")]
fn update_track_volume(
    tracks: Populated<
        (
            &LivekitTrack,
            Option<&AudioTransmitterVolume>,
            Has<ProximityMicrophone>,
            Has<VoiceRoomTrack>,
        ),
        (With<Audio>, With<Subscribed>),
    >,
    audio_settings: Res<AudioSettings>,
) {
    for (livekit_track, multiplier, proximity_microphone, voice_room) in tracks.into_inner() {
        let Some(volume) = streaming_track_volume(
            proximity_microphone,
            voice_room,
            multiplier.map(|volume| **volume),
            audio_settings.streaming(),
        ) else {
            continue;
        };
        let Some(RemoteTrack::Audio(audio)) = livekit_track.track() else {
            debug_panic!("A subscribed audio track did not have an audio RemoteTrack.");
        };
        audio.set_volume(volume);
    }
}

#[cfg(any(target_arch = "wasm32", test))]
fn streaming_track_volume(
    proximity_microphone: bool,
    voice_room: bool,
    multiplier: Option<f32>,
    streaming_volume: f32,
) -> Option<f32> {
    // Nearby and call microphone gains are owned by their respective panning systems.
    if proximity_microphone || voice_room {
        return None;
    }
    Some(super::finite_gain(
        super::transmitter_volume(multiplier) * streaming_volume,
    ))
}

#[cfg(test)]
mod browser_volume_tests {
    use super::*;

    #[test]
    fn proximity_microphone_gain_is_never_written_by_the_streaming_volume_system() {
        assert_eq!(streaming_track_volume(true, false, None, 0.5), None);
        assert_eq!(streaming_track_volume(true, false, Some(0.25), 0.5), None);
        assert_eq!(
            streaming_track_volume(false, false, Some(0.25), 0.5),
            Some(0.125)
        );
    }

    #[test]
    fn streaming_volume_is_finite_and_within_unit_range() {
        assert_eq!(
            streaming_track_volume(false, false, Some(4.0), 0.5),
            Some(0.5)
        );
        assert_eq!(
            streaming_track_volume(false, false, Some(-1.0), 0.5),
            Some(0.0)
        );
        assert_eq!(
            streaming_track_volume(false, false, Some(f32::NAN), 0.5),
            Some(0.0)
        );
        assert_eq!(
            streaming_track_volume(false, false, Some(f32::INFINITY), 0.5),
            Some(0.0)
        );
        assert_eq!(
            streaming_track_volume(false, false, None, f32::NAN),
            Some(0.0)
        );
        assert_eq!(streaming_track_volume(false, false, None, 2.0), Some(1.0));
    }

    #[test]
    fn call_microphone_gain_is_never_written_by_the_streaming_volume_system() {
        assert_eq!(streaming_track_volume(false, true, None, 0.5), None);
        assert_eq!(streaming_track_volume(false, true, Some(0.25), 0.0), None);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod selected_video_tests {
    use super::*;

    fn transmitter(state: VideoState) -> ActiveTransmitter {
        ActiveTransmitter {
            image: Handle::default(),
            state: tokio::sync::watch::channel(state).0,
        }
    }

    #[test]
    fn repeated_subscription_keeps_frames_until_actual_unsubscribe() {
        let mut app = App::new();
        app.add_observer(video_track_is_now_unsubscribed);
        let (_sender, receiver) = mpsc::channel(1);
        let track = app
            .world_mut()
            .spawn((
                Video,
                Subscribed,
                VideoFrameReceiver {
                    receiver,
                    last_automatic: None,
                    last_selected: None,
                },
            ))
            .id();
        app.world_mut().entity_mut(track).insert(Subscribed);
        assert!(app.world().get::<VideoFrameReceiver>(track).is_some());
        app.world_mut().entity_mut(track).remove::<Subscribed>();
        assert!(app.world().get::<VideoFrameReceiver>(track).is_none());
    }

    #[test]
    fn unsubscribe_resets_playing_transmitters_to_loading() {
        let mut app = App::new();
        app.add_observer(video_track_is_now_unsubscribed);
        let automatic = transmitter(VideoState::VsPlaying);
        let automatic_state = automatic.state.clone();
        let selected = SelectedVideoTransmitter(transmitter(VideoState::VsPlaying));
        let selected_state = selected.state.clone();
        let track = app
            .world_mut()
            .spawn((Video, Subscribed, automatic, selected))
            .id();

        app.world_mut().entity_mut(track).remove::<Subscribed>();
        assert_eq!(*automatic_state.borrow(), VideoState::VsLoading);
        assert_eq!(*selected_state.borrow(), VideoState::VsLoading);
    }

    #[test]
    fn reset_video_error_clears_error_so_resumed_frames_play() {
        let automatic = transmitter(VideoState::VsError);
        let selected = SelectedVideoTransmitter(transmitter(VideoState::VsError));
        reset_video_error(Some(&automatic), Some(&selected));
        assert_eq!(*automatic.state.borrow(), VideoState::VsLoading);
        assert_eq!(*selected.state.borrow(), VideoState::VsLoading);

        let mut last_frame = None;
        automatic.report_frames(true, &mut last_frame, 1.0);
        assert_eq!(*automatic.state.borrow(), VideoState::VsPlaying);

        reset_video_error(Some(&automatic), None);
        assert_eq!(*automatic.state.borrow(), VideoState::VsPlaying);
    }

    #[test]
    fn unsubscribed_while_demanded_resubscribes_without_looping_when_undemanded() {
        #[derive(Resource, Default)]
        struct SubscribeCount(usize);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut app = App::new();
        app.init_resource::<SubscribeCount>();
        app.add_observer(resubscribe_demanded_video_track);
        app.add_observer(
            |_trigger: Trigger<SubscribeToTrack>, mut count: ResMut<SubscribeCount>| {
                count.0 += 1;
            },
        );

        let auto_track = app
            .world_mut()
            .spawn((Video, Subscribed, AutomaticVideoShown))
            .id();
        app.world_mut().entity_mut(auto_track).insert(Unsubscribed);
        assert_eq!(app.world().resource::<SubscribeCount>().0, 1);
        assert!(app.world().get::<Subscribed>(auto_track).is_none());

        let selected_track = app
            .world_mut()
            .spawn((
                Video,
                Subscribing {
                    task: runtime.spawn(std::future::pending()),
                },
                SelectedVideoTransmitter(transmitter(VideoState::VsLoading)),
            ))
            .id();
        app.world_mut()
            .entity_mut(selected_track)
            .insert(Unsubscribed);
        assert_eq!(app.world().resource::<SubscribeCount>().0, 2);
        assert!(app.world().get::<Subscribing>(selected_track).is_none());

        let idle_track = app.world_mut().spawn((Video, Subscribed)).id();
        app.world_mut().entity_mut(idle_track).insert(Unsubscribed);
        assert_eq!(app.world().resource::<SubscribeCount>().0, 2);

        let despawning = app
            .world_mut()
            .spawn((Video, Subscribed, AutomaticVideoShown))
            .id();
        app.world_mut().entity_mut(despawning).despawn();
        assert_eq!(app.world().resource::<SubscribeCount>().0, 2);
    }

    #[test]
    fn demanding_second_output_while_subscribing_does_not_resubscribe() {
        #[derive(Resource, Default)]
        struct SubscribeCount(usize);

        #[derive(Resource)]
        struct TestRuntime(tokio::runtime::Runtime);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut app = App::new();
        app.init_resource::<SubscribeCount>();
        app.insert_resource(TestRuntime(runtime));
        app.add_observer(video_output_demanded::<SelectedVideoTransmitter>);
        app.add_observer(video_output_demanded::<AutomaticVideoShown>);
        app.add_observer(
            |trigger: Trigger<SubscribeToTrack>,
             mut commands: Commands,
             runtime: Res<TestRuntime>,
             mut count: ResMut<SubscribeCount>| {
                count.0 += 1;
                commands.entity(trigger.target()).try_insert(Subscribing {
                    task: runtime.0.spawn(std::future::pending()),
                });
            },
        );

        let track = app.world_mut().spawn((Video, Unsubscribed)).id();
        app.world_mut()
            .entity_mut(track)
            .insert(SelectedVideoTransmitter(transmitter(VideoState::VsLoading)));
        assert_eq!(app.world().resource::<SubscribeCount>().0, 1);
        assert!(app.world().get::<Subscribing>(track).is_some());

        app.world_mut()
            .entity_mut(track)
            .insert(AutomaticVideoShown);
        assert_eq!(app.world().resource::<SubscribeCount>().0, 1);

        let subscribed = app.world_mut().spawn((Video, Subscribed)).id();
        app.world_mut()
            .entity_mut(subscribed)
            .insert(AutomaticVideoShown);
        assert_eq!(app.world().resource::<SubscribeCount>().0, 1);
    }

    #[test]
    fn late_canplay_does_not_bounce_playing_state_to_ready() {
        let active = transmitter(VideoState::VsLoading);
        apply_element_state(&active, VideoState::VsReady);
        assert_eq!(*active.state.borrow(), VideoState::VsReady);

        active.report_frames(true, &mut None, 1.0);
        assert_eq!(*active.state.borrow(), VideoState::VsPlaying);

        apply_element_state(&active, VideoState::VsReady);
        assert_eq!(*active.state.borrow(), VideoState::VsPlaying);

        apply_element_state(&active, VideoState::VsBuffering);
        assert_eq!(*active.state.borrow(), VideoState::VsBuffering);

        apply_element_state(&active, VideoState::VsReady);
        assert_eq!(*active.state.borrow(), VideoState::VsReady);

        active.report_frames(true, &mut None, 2.0);
        assert_eq!(*active.state.borrow(), VideoState::VsPlaying);

        apply_element_state(&active, VideoState::VsError);
        assert_eq!(*active.state.borrow(), VideoState::VsError);
    }
}
