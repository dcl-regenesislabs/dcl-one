use bevy::{
    asset::RenderAssetUsages,
    ecs::relationship::RelationshipSourceCollection,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
};
use dcl_component::proto_components::sdk::components::VideoState;

use crate::{states::*, *};

pub struct LivestreamManagerPlugin;

impl Plugin for LivestreamManagerPlugin {
    fn build(&self, app: &mut App) {
        app.init_state::<TransmissionKind>();
        app.init_state::<Transmitter>();
        app.init_state::<Receiver>();
        app.add_computed_state::<TransmissionState>();

        app.add_event::<TransmissionImageResized>();

        app.add_systems(Startup, setup_manager);

        app.add_observer(transmitter_kind_on_insert);
        app.add_observer(transmitter_kind_on_replace);
        app.add_observer(audio_transmitter_kind_on_insert);
        app.add_observer(audio_transmitter_kind_on_replace);
        app.add_observer(active_video_cast_on_add);
        app.add_observer(active_video_cast_on_remove);
        app.add_observer(transmitter_on);
        app.add_observer(transmitter_off);
        app.add_observer(receiver_on);
        app.add_observer(receiver_off);
        app.add_observer(clear_hidden_automatic_output);

        app.add_systems(
            Update,
            (
                selected_video_receivers,
                transmission_kind,
                manage_streams.run_if(in_state(TransmissionState::NeedStream)),
                manage_casts.run_if(in_state(TransmissionState::Cast)),
                automatic_video_shown,
                release_selected_video_transmitters,
            )
                .chain(),
        );
        app.add_systems(
            OnEnter(Receiver::Off),
            (drop_transmissions, clear_automatic_image).chain(),
        );
        app.add_systems(OnEnter(TransmissionKind::Off), clear_automatic_image);
        app.add_systems(
            OnEnter(TransmissionState::Cast),
            enter_transmission_kind::<ManagingAudioCasts>,
        );
        app.add_systems(
            OnExit(TransmissionState::Cast),
            exit_transmission_kind::<ManagingAudioCasts>,
        );
        app.add_systems(
            OnEnter(TransmissionState::Stream),
            enter_transmission_kind::<ManagingAudioStreams>,
        );
        app.add_systems(
            OnExit(TransmissionState::Stream),
            exit_transmission_kind::<ManagingAudioStreams>,
        );

        app.add_systems(
            Update,
            transfer_receiver_volume.run_if(not(in_state(TransmissionState::Off))),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TransmissionState {
    Off,
    NeedStream,
    Stream,
    Cast,
}

impl ComputedStates for TransmissionState {
    type SourceStates = (TransmissionKind, Transmitter, Receiver);

    fn compute(sources: Self::SourceStates) -> Option<Self> {
        match sources {
            (TransmissionKind::Off, _, _) | (_, _, Receiver::Off) => Some(TransmissionState::Off),
            (TransmissionKind::Stream, Transmitter::Off, _) => Some(TransmissionState::NeedStream),
            (TransmissionKind::Stream, Transmitter::On, _) => Some(TransmissionState::Stream),
            (TransmissionKind::Cast, _, _) => Some(TransmissionState::Cast),
        }
    }
}

#[derive(Component)]
struct LivestreamManager {
    image: Handle<Image>,
    state: tokio::sync::watch::Sender<VideoState>,
    selected_fallback: ActiveTransmitter,
}

#[derive(Component)]
#[relationship_target(relationship = PresentationCaster)]
struct ManagingPresentations(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingPresentations)]
struct PresentationCaster(Entity);

#[derive(Component)]
#[relationship_target(relationship = Screensharer)]
struct ManagingScreenshare(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingScreenshare)]
struct Screensharer(Entity);

#[derive(Component)]
#[relationship_target(relationship = ActiveVideoCaster)]
struct ManagingActiveCasts(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingActiveCasts)]
struct ActiveVideoCaster(Entity);

#[derive(Component)]
#[relationship_target(relationship = VideoCaster)]
struct ManagingCasts(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingCasts)]
struct VideoCaster(Entity);

#[derive(Component)]
#[relationship_target(relationship = VideoStreamer)]
struct ManagingVideoStreams(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingVideoStreams)]
struct VideoStreamer(Entity);

#[derive(Component)]
#[relationship_target(relationship = AudioCaster)]
struct ManagingAudioCasts(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingAudioCasts)]
struct AudioCaster(Entity);

#[derive(Component)]
#[relationship_target(relationship = AudioStreamer)]
struct ManagingAudioStreams(Vec<Entity>);

#[derive(Component)]
#[relationship(relationship_target = ManagingAudioStreams)]
struct AudioStreamer(Entity);

fn empty_output_image() -> Image {
    let mut image = Image::new_fill(
        Extent3d {
            width: 8,
            height: 8,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::all(),
    );
    image.texture_descriptor.usage = TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING;
    #[cfg(target_arch = "wasm32")]
    {
        image.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
    }
    image
}

fn setup_manager(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let handle = images.add(empty_output_image());
    let (state_sender, _) = tokio::sync::watch::channel(VideoState::VsLoading);

    commands.spawn(LivestreamManager {
        image: handle,
        state: state_sender,
        selected_fallback: selected_output(&mut images),
    });
    debug!("LivestreamManager setup");
}

fn transmitter_kind_on_insert(
    trigger: Trigger<OnInsert, TransmitterKind>,
    mut commands: Commands,
    livestream_manager: Single<Entity, With<LivestreamManager>>,
    transmitter: Query<&TransmitterKind>,
) {
    let entity = trigger.target();
    let Ok(transmitter_kind) = transmitter.get(entity) else {
        unreachable!("Infallible query");
    };

    debug!("New {:?} {}", transmitter_kind, entity);
    let mut entity_cmd = commands.entity(trigger.target());

    match transmitter_kind {
        TransmitterKind::Presentation => {
            entity_cmd.try_insert(PresentationCaster(*livestream_manager));
        }
        TransmitterKind::Screenshare => {
            entity_cmd.try_insert(Screensharer(*livestream_manager));
        }
        TransmitterKind::VideoCast => {
            entity_cmd.try_insert(VideoCaster(*livestream_manager));
        }
        TransmitterKind::Stream => {
            entity_cmd.try_insert(VideoStreamer(*livestream_manager));
        }
    }
}

fn transmitter_kind_on_replace(
    trigger: Trigger<OnReplace, TransmitterKind>,
    mut commands: Commands,
) {
    let entity = trigger.target();
    debug!("TransmitterKind replaced on {}", entity);
    commands.entity(entity).try_remove::<(
        PresentationCaster,
        Screensharer,
        ActiveVideoCaster,
        VideoCaster,
        VideoStreamer,
        ActiveVideoCast,
        ActiveTransmitter,
    )>();
}

fn audio_transmitter_kind_on_insert(
    trigger: Trigger<OnInsert, AudioTransmitterKind>,
    mut commands: Commands,
    livestream_manager: Single<Entity, With<LivestreamManager>>,
    transmitter: Query<&AudioTransmitterKind>,
    transmission_state: Res<State<TransmissionState>>,
) {
    let entity = trigger.target();
    let Ok(transmitter_kind) = transmitter.get(entity) else {
        unreachable!("Infallible query");
    };

    let mut entity_cmd = commands.entity(trigger.target());

    match transmitter_kind {
        AudioTransmitterKind::Cast => {
            entity_cmd.try_insert(AudioCaster(*livestream_manager));
            if *transmission_state == TransmissionState::Cast {
                entity_cmd.try_insert(ActiveAudioTransmitter);
            }
        }
        AudioTransmitterKind::Stream => {
            entity_cmd.try_insert(AudioStreamer(*livestream_manager));
            if matches!(
                **transmission_state,
                TransmissionState::NeedStream | TransmissionState::Stream
            ) {
                entity_cmd.try_insert(ActiveAudioTransmitter);
            }
        }
    }
}

fn audio_transmitter_kind_on_replace(
    trigger: Trigger<OnReplace, AudioTransmitterKind>,
    mut commands: Commands,
) {
    let entity = trigger.target();
    commands.entity(entity).try_remove::<(
        AudioCaster,
        AudioStreamer,
        ActiveAudioTransmitter,
        AudioTransmitterVolume,
    )>();
}

fn active_video_cast_on_add(
    trigger: Trigger<OnAdd, ActiveVideoCast>,
    mut commands: Commands,
    livestream_manager: Single<Entity, With<LivestreamManager>>,
) {
    commands
        .entity(trigger.target())
        .try_insert(ActiveVideoCaster(*livestream_manager));
}

fn active_video_cast_on_remove(
    trigger: Trigger<OnRemove, ActiveVideoCast>,
    mut commands: Commands,
) {
    commands
        .entity(trigger.target())
        .try_remove::<ActiveVideoCaster>();
}

fn transmitter_on(
    _trigger: Trigger<OnAdd, ActiveTransmitter>,
    mut next_state: ResMut<NextState<Transmitter>>,
) {
    debug!("New transmitter {}", _trigger.target());
    next_state.set(Transmitter::On);
}

fn transmitter_off(
    _trigger: Trigger<OnRemove, ActiveTransmitter>,
    mut commands: Commands,
    mut next_state: ResMut<NextState<Transmitter>>,
) {
    debug!(
        "Transmitter {} removed, transmitters are now Off",
        _trigger.target()
    );
    commands
        .entity(_trigger.target())
        .try_remove::<AutomaticVideoShown>();
    next_state.set(Transmitter::Off);
}

fn receiver_on(
    trigger: Trigger<OnAdd, ActiveReceiver>,
    mut commands: Commands,
    livestream_manager: Single<&LivestreamManager>,
    selected_receivers: Query<(), With<SelectedVideoReceiver>>,
    mut next_state: ResMut<NextState<Receiver>>,
) {
    let entity = trigger.target();
    debug!("New receiver {}", entity);
    if !selected_receivers.contains(entity) {
        commands.entity(entity).try_insert(ReceiverImage {
            image: livestream_manager.image.clone(),
            state: livestream_manager.state.subscribe(),
            sent_event: 0.,
            sent_state: VideoState::VsNone,
        });
    }
    next_state.set(Receiver::On);
}

fn receiver_off(
    trigger: Trigger<OnRemove, ActiveReceiver>,
    mut commands: Commands,
    receivers: Query<(), With<ActiveReceiver>>,
    mut next_state: ResMut<NextState<Receiver>>,
) {
    let entity = trigger.target();
    debug!("Receiver {} removed", entity);
    commands
        .entity(entity)
        .try_remove::<(ReceiverImage, ReceiverVolume)>();
    if receivers.iter().len() == 1 {
        debug!("cast-switch: last receiver {entity} removed, receivers are now Off");
        next_state.set(Receiver::Off);
    }
}

/// A Cast is on while any of its video tracks is published and, with no video at all (not
/// even a stream's), while one of its audio tracks is: a streamer with only a microphone, or
/// one whose screen share or slides ended, is still heard.
fn transmission_kind(
    livestream_manager: Single<
        (
            Option<&ManagingPresentations>,
            Option<&ManagingScreenshare>,
            Option<&ManagingActiveCasts>,
            Option<&ManagingCasts>,
            Option<&ManagingVideoStreams>,
            Option<&ManagingAudioCasts>,
        ),
        With<LivestreamManager>,
    >,
    transmission_kind: Res<State<TransmissionKind>>,
    mut next_transmission_kind: ResMut<NextState<TransmissionKind>>,
) {
    let has_presentations = livestream_manager.0.is_some();
    let has_screenshares = livestream_manager.1.is_some();
    let has_active_casts = livestream_manager.2.is_some();
    let has_casts = livestream_manager.3.is_some();
    let has_streams = livestream_manager.4.is_some();
    let has_audio_casts = livestream_manager.5.is_some();
    let new_transmission_kind =
        if has_presentations || has_screenshares || has_active_casts || has_casts {
            TransmissionKind::Cast
        } else if has_streams {
            TransmissionKind::Stream
        } else if has_audio_casts {
            TransmissionKind::Cast
        } else {
            TransmissionKind::Off
        };

    if new_transmission_kind != **transmission_kind {
        info!(
            "cast-switch: transmission kind {:?} -> {:?} (presentations={has_presentations} screenshares={has_screenshares} active_casts={has_active_casts} casts={has_casts} streams={has_streams} audio_casts={has_audio_casts})",
            **transmission_kind, new_transmission_kind
        );
        next_transmission_kind.set(new_transmission_kind);
    }
}

/// Skipped while the Cast has audio only: there is no video track to show.
fn manage_casts(
    mut commands: Commands,
    livestream_manager: Single<(
        &LivestreamManager,
        AnyOf<(
            &ManagingPresentations,
            &ManagingScreenshare,
            &ManagingActiveCasts,
            &ManagingCasts,
            &ManagingVideoStreams,
        )>,
    )>,
    active_transmission: Option<Single<Entity, With<ActiveTransmitter>>>,
) {
    let (livestream_manager, any_streamer) = livestream_manager.into_inner();
    let collection = match any_streamer {
        (Some(presentations), _, _, _, _) => presentations.collection(),
        (_, Some(screenshares), _, _, _) => screenshares.collection(),
        (_, _, Some(active_casts), _, _) => active_casts.collection(),
        (_, _, _, Some(casts), _) => casts.collection(),
        (_, _, _, _, Some(videos)) => videos.collection(),
        _ => unreachable!("Infallible"),
    };

    let highest_priority = collection.iter().next();

    let old_active = active_transmission.as_deref().copied();

    if highest_priority != old_active {
        let highest_priority = highest_priority
            .expect("Entity is available if any of the relationships are populated");
        info!("cast-switch: automatic source {old_active:?} -> {highest_priority}");
        if let Some(old_active) = old_active {
            commands
                .entity(old_active)
                .try_remove::<ActiveTransmitter>();
        }
        commands
            .entity(highest_priority)
            .try_insert(ActiveTransmitter {
                image: livestream_manager.image.clone(),
                state: livestream_manager.state.clone(),
            });
    }
}

fn drop_transmissions(
    mut commands: Commands,
    transmission: Single<Entity, With<ActiveTransmitter>>,
) {
    commands
        .entity(*transmission)
        .try_remove::<ActiveTransmitter>();
}

fn clear_automatic_image(
    manager: Single<&LivestreamManager>,
    mut images: ResMut<Assets<Image>>,
    mut resized: EventWriter<TransmissionImageResized>,
) {
    clear_automatic_output(&manager, &mut images, &mut resized);
}

fn clear_automatic_output(
    manager: &LivestreamManager,
    images: &mut Assets<Image>,
    resized: &mut EventWriter<TransmissionImageResized>,
) {
    let Some(image) = images.get_mut(&manager.image) else {
        return;
    };
    *image = empty_output_image();
    manager.state.send_replace(VideoState::VsLoading);
    resized.write(TransmissionImageResized);
}

fn manage_streams(
    mut commands: Commands,
    livestream_manager: Single<(&LivestreamManager, &ManagingVideoStreams)>,
    maybe_active_transmitter: Option<Single<Entity, With<ActiveTransmitter>>>,
) {
    let (livestream_manager, managing_video_streams) = livestream_manager.into_inner();
    let Some(stream) = managing_video_streams.collection().first() else {
        // It is possible to be in TransmissionKind::Stream an not
        // have a stream because states changes happen on the start of
        // the next frame
        trace!("No available streams");
        return;
    };

    if let Some(active_transmitter) = maybe_active_transmitter {
        debug!(
            "{} replaced by {} as ActiveTransmitter",
            *active_transmitter, *stream
        );
        commands
            .entity(*active_transmitter)
            .try_remove::<ActiveTransmitter>();
    }
    debug!("{} now ActiveTransmitter", *stream);
    commands.entity(*stream).try_insert(ActiveTransmitter {
        image: livestream_manager.image.clone(),
        state: livestream_manager.state.clone(),
    });
}

fn enter_transmission_kind<'w, R: RelationshipTarget>(
    mut commands: Commands,
    livestream_manager: Single<'w, &R, With<LivestreamManager>>,
) {
    for entity in livestream_manager.collection().iter() {
        commands.entity(entity).try_insert(ActiveAudioTransmitter);
    }
}

fn exit_transmission_kind<'w, R: RelationshipTarget>(
    mut commands: Commands,
    livestream_manager: Single<'w, &R, With<LivestreamManager>>,
) {
    for entity in livestream_manager.collection().iter() {
        commands
            .entity(entity)
            .try_remove::<(ActiveAudioTransmitter, AudioTransmitterVolume)>();
    }
}

fn transfer_receiver_volume(
    receivers: Populated<&ReceiverVolume>,
    audio_transmitters: Populated<&mut AudioTransmitterVolume>,
) {
    let mut global_volume = 0.0_f32;
    for receiver_volume in receivers.into_inner() {
        global_volume = global_volume.max(**receiver_volume);
    }

    for mut audio_transmitter_volume in audio_transmitters.into_inner() {
        audio_transmitter_volume.0 = global_volume;
    }
}

fn selected_output(images: &mut Assets<Image>) -> ActiveTransmitter {
    ActiveTransmitter {
        image: images.add(empty_output_image()),
        state: tokio::sync::watch::channel(VideoState::VsLoading).0,
    }
}

fn selected_video_receivers(
    mut commands: Commands,
    manager: Single<&LivestreamManager>,
    receivers: Query<
        (Entity, &SelectedVideoReceiver, Option<&ReceiverImage>),
        With<ActiveReceiver>,
    >,
    tracks: Query<(Entity, &VideoTrackSource, Option<&SelectedVideoTransmitter>)>,
    changed: Query<
        (),
        Or<(
            Added<ActiveReceiver>,
            Changed<SelectedVideoReceiver>,
            Changed<VideoTrackSource>,
        )>,
    >,
    mut removed_receivers: RemovedComponents<ActiveReceiver>,
    mut removed_selections: RemovedComponents<SelectedVideoReceiver>,
    mut removed_tracks: RemovedComponents<VideoTrackSource>,
    mut images: ResMut<Assets<Image>>,
) {
    let removed_receivers = removed_receivers.read().count();
    let removed_selections = removed_selections.read().count();
    let removed_tracks = removed_tracks.read().count();
    if changed.is_empty() && removed_receivers + removed_selections + removed_tracks == 0 {
        return;
    }
    // One image and subscription per requested track, shared by all its screens.
    let mut requested =
        bevy::platform::collections::HashMap::<Entity, ActiveTransmitter>::default();
    for (receiver, selected, previous) in &receivers {
        let output = if let Some((track, _, existing)) =
            tracks.iter().find(|(_, source, _)| **source == selected.0)
        {
            requested.entry(track).or_insert_with(|| {
                if let Some(existing) = existing {
                    ActiveTransmitter {
                        image: existing.image.clone(),
                        state: existing.state.clone(),
                    }
                } else {
                    let output = selected_output(&mut images);
                    commands.entity(track).try_insert(SelectedVideoTransmitter(
                        ActiveTransmitter {
                            image: output.image.clone(),
                            state: output.state.clone(),
                        },
                    ));
                    output
                }
            })
        } else {
            &manager.selected_fallback
        };
        if previous.is_none_or(|previous| previous.image != output.image) {
            commands.entity(receiver).try_insert(ReceiverImage {
                image: output.image.clone(),
                state: output.state.subscribe(),
                sent_event: 0.,
                sent_state: VideoState::VsNone,
            });
        }
    }
}

/// Receivers keep [`Receiver::On`] for the cast audio whichever video they show; the automatic
/// video is only marked as needed while a receiver shows it.
fn automatic_video_shown(
    mut commands: Commands,
    automatic_receivers: Query<(), (With<ActiveReceiver>, Without<SelectedVideoReceiver>)>,
    transmitters: Query<(Entity, Has<AutomaticVideoShown>), With<ActiveTransmitter>>,
) {
    let shown = !automatic_receivers.is_empty();
    for (transmitter, has_shown) in &transmitters {
        if shown && !has_shown {
            commands.entity(transmitter).try_insert(AutomaticVideoShown);
        } else if !shown && has_shown {
            commands
                .entity(transmitter)
                .try_remove::<AutomaticVideoShown>();
        }
    }
}

/// The next screen to show the automatic output must not start from the hidden track's last
/// frame or state. Cleared as the marker goes, so no frame is copied in after it.
fn clear_hidden_automatic_output(
    trigger: Trigger<OnRemove, AutomaticVideoShown>,
    transmitters: Query<(), With<ActiveTransmitter>>,
    manager: Single<&LivestreamManager>,
    mut images: ResMut<Assets<Image>>,
    mut resized: EventWriter<TransmissionImageResized>,
) {
    if transmitters.contains(trigger.target()) {
        debug!(
            "cast-switch: automatic output cleared as {} stopped being shown",
            trigger.target()
        );
        clear_automatic_output(&manager, &mut images, &mut resized);
    }
}

/// Runs after the automatic demand is updated, so a track that a screen moves between its
/// selected and automatic outputs is never released while it is still shown.
fn release_selected_video_transmitters(
    mut commands: Commands,
    receivers: Query<&SelectedVideoReceiver, With<ActiveReceiver>>,
    tracks: Query<(Entity, &VideoTrackSource), With<SelectedVideoTransmitter>>,
) {
    for (track, source) in &tracks {
        if !receivers.iter().any(|selected| selected.0 == *source) {
            commands
                .entity(track)
                .try_remove::<SelectedVideoTransmitter>();
        }
    }
}
