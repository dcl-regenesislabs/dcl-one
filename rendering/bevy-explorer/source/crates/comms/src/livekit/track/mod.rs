pub(super) mod plugin;

use bevy::{
    ecs::{component::HookContext, world::DeferredWorld},
    prelude::*,
};
#[cfg(not(target_arch = "wasm32"))]
use common::structs::AudioDecoderError;
#[cfg(target_arch = "wasm32")]
use dcl_component::proto_components::sdk::components::VideoState;
#[cfg(not(target_arch = "wasm32"))]
use livekit::webrtc::prelude::I420Buffer;
#[cfg(target_arch = "wasm32")]
use media::{AVCommand, VideoData};
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
#[cfg(not(target_arch = "wasm32"))]
use {
    kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle},
    livekit::prelude::{Participant, RemoteTrackPublication},
};

#[cfg(target_arch = "wasm32")]
use crate::livekit::web::{Participant, RemoteTrackPublication};
use crate::make_hooks;

/// A scene-set transmitter volume as a playback gain: unset is full, non-finite is silent.
pub(crate) fn transmitter_volume(multiplier: Option<f32>) -> f32 {
    finite_gain(multiplier.unwrap_or(1.0))
}

/// Non-finite is silent, the rest is clamped to 0..=1.
pub(crate) fn finite_gain(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Clone, Component, Deref, DerefMut)]
pub struct LivekitTrack {
    track: RemoteTrackPublication,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component)]
#[component(on_replace=Self::on_replace)]
struct LivekitTrackTask(JoinHandle<()>);

#[cfg(not(target_arch = "wasm32"))]
impl LivekitTrackTask {
    fn on_replace(mut deferred_world: DeferredWorld, hook_context: HookContext) {
        let entity = hook_context.entity;

        let mut entity_mut = deferred_world.entity_mut(entity);
        let task = entity_mut
            .get_mut::<LivekitTrackTask>()
            .expect("LivekitTrackTask must be valid inside its own hook.");
        task.0.abort();
    }
}

#[derive(Component)]
#[relationship(relationship_target=Publishing)]
pub struct PublishedBy(Entity);

#[derive(Component)]
#[relationship_target(relationship=PublishedBy, linked_spawn)]
pub struct Publishing(Vec<Entity>);

#[derive(Component)]
#[component(on_add=Self::on_add)]
pub struct Subscribed;
make_hooks!(Subscribed, (Unsubscribed, Subscribing, Unsubscribing));

#[derive(Component)]
#[component(on_add=Self::on_add)]
pub struct Unsubscribed;
make_hooks!(Unsubscribed, (Subscribed, Subscribing, Unsubscribing));

#[derive(Component)]
#[component(on_add=Self::on_add, on_replace=Self::on_replace)]
pub struct Subscribing {
    task: JoinHandle<()>,
}
make_hooks!(Subscribing, (Subscribed, Unsubscribed, Unsubscribing));

impl Subscribing {
    fn on_replace(mut deferred_world: DeferredWorld, hook_context: HookContext) {
        let entity = hook_context.entity;

        let mut entity_mut = deferred_world.entity_mut(entity);
        let task = entity_mut
            .get_mut::<Subscribing>()
            .expect("Subscribing must be valid inside its own hook.");
        task.task.abort();
    }
}

#[derive(Component)]
#[component(on_add=Self::on_add, on_replace=Self::on_replace)]
pub struct Unsubscribing {
    task: JoinHandle<()>,
}
make_hooks!(Unsubscribing, (Subscribed, Unsubscribed, Subscribing));

impl Unsubscribing {
    fn on_replace(mut deferred_world: DeferredWorld, hook_context: HookContext) {
        let entity = hook_context.entity;

        let mut entity_mut = deferred_world.entity_mut(entity);
        let task = entity_mut
            .get_mut::<Unsubscribing>()
            .expect("Unsubscribing must be valid inside its own hook.");
        task.task.abort();
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component)]
struct OpenAudioSender {
    sender: oneshot::Sender<StreamingSoundData<AudioDecoderError>>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component, Deref, DerefMut)]
struct AudioStreamingHandle {
    handle: StreamingSoundHandle<AudioDecoderError>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component)]
struct VideoFrameReceiver {
    receiver: mpsc::Receiver<I420Buffer>,
    last_automatic: Option<f64>,
    last_selected: Option<f64>,
}

/// A track's page video element, adopted into the media host; dropping this releases it.
#[cfg(target_arch = "wasm32")]
#[derive(Component)]
struct HtmlMediaEntity {
    _commands: tokio::sync::mpsc::UnboundedSender<AVCommand>,
    video: tokio::sync::mpsc::Receiver<VideoData>,
    element_state: tokio::sync::watch::Receiver<VideoState>,
    image: Handle<Image>,
    /// Whether the page has copied a frame of this element into the image.
    got_frame: bool,
    last_frame: Option<f64>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Component, Deref, DerefMut)]
struct SelectedHtmlMediaEntity(HtmlMediaEntity);

#[cfg(target_arch = "wasm32")]
#[derive(Event)]
struct StartVideoOutputs;

/// A track the automatic output switched away from. Its output keeps drawing into the shared
/// image until the newly shown track draws its first frame, or [`HANDOVER_TIMEOUT_SECS`] pass,
/// so a source switch never shows a cleared screen in between.
#[cfg(target_arch = "wasm32")]
#[derive(Component)]
struct HandingOver {
    since: f64,
}

/// Recovers the shown automatic track while it has drawn no frame (see [`video_recovery`]).
#[cfg(target_arch = "wasm32")]
#[derive(Component)]
struct AutomaticVideoWatchdog {
    since: f64,
    attempts: u8,
}

/// How long a hidden track's output waits for the newly shown track's first frame.
#[cfg(any(target_arch = "wasm32", test))]
const HANDOVER_TIMEOUT_SECS: f64 = 3.0;
/// How long the shown automatic track may go without its first frame before it is recovered.
#[cfg(any(target_arch = "wasm32", test))]
const FIRST_FRAME_TIMEOUT_SECS: f64 = 8.0;
/// Recoveries of one showing of a track before they slow down to one every
/// [`SLOW_RECOVERY_SECS`]; a camera that is off draws no frame at all.
#[cfg(any(target_arch = "wasm32", test))]
const MAX_VIDEO_RECOVERIES: u8 = 3;
/// How long a track that drew no frame after [`MAX_VIDEO_RECOVERIES`] waits between recoveries.
#[cfg(any(target_arch = "wasm32", test))]
const SLOW_RECOVERY_SECS: f64 = 30.0;

/// Whether a track the automatic output stopped showing hands over (see [`HandingOver`]):
/// only when the output switched away from it and it has an output to keep. When no screen
/// shows the automatic output any more, it is still the active transmitter and is released.
#[cfg(any(target_arch = "wasm32", test))]
fn hands_over(active: bool, has_output: bool) -> bool {
    !active && has_output
}

/// What a frame does with a track that is handing over.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug, PartialEq, Eq)]
enum HandoverStep {
    /// It keeps drawing: the shown track has drawn no frame yet.
    Keep,
    /// Its output is released and the track unsubscribed, unless a screen selected it.
    Release,
    /// The handover ends and the output is left as it is: the track is shown again and keeps
    /// it, or the output is already gone (the track was unsubscribed).
    End,
}

#[cfg(any(target_arch = "wasm32", test))]
fn handover_step(
    reshown: bool,
    has_output: bool,
    shown_has_frame: bool,
    elapsed: f64,
) -> HandoverStep {
    if reshown || !has_output {
        HandoverStep::End
    } else if shown_has_frame || elapsed >= HANDOVER_TIMEOUT_SECS {
        HandoverStep::Release
    } else {
        HandoverStep::Keep
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug, PartialEq, Eq)]
enum VideoRecovery {
    /// Adopt the track's video element again.
    Reattach,
    /// Subscribe to the track again, which builds a new video element.
    Resubscribe,
}

/// The next recovery of a shown track with no frame: a fresh element first, then fresh
/// subscriptions, which is also what a track with no output or no subscription needs. After
/// [`MAX_VIDEO_RECOVERIES`] only the element is renewed, so a camera that is off does not have
/// its subscription dropped again and again.
#[cfg(any(target_arch = "wasm32", test))]
fn video_recovery(attempts: u8, subscribed: bool, attached: bool) -> VideoRecovery {
    let renews_element = attempts == 0 || attempts >= MAX_VIDEO_RECOVERIES;
    if renews_element && subscribed && attached {
        VideoRecovery::Reattach
    } else {
        VideoRecovery::Resubscribe
    }
}

/// How long a shown track with no frame waits for its next recovery.
#[cfg(any(target_arch = "wasm32", test))]
fn recovery_timeout(attempts: u8) -> f64 {
    if attempts <= MAX_VIDEO_RECOVERIES {
        FIRST_FRAME_TIMEOUT_SECS
    } else {
        SLOW_RECOVERY_SECS
    }
}

#[derive(Component)]
pub struct Audio;

#[derive(Component)]
pub struct Video;

#[derive(Component)]
pub struct Microphone;

#[derive(Component)]
pub struct Camera;

#[derive(Component)]
pub struct ScreenshareAudio;

#[derive(Component)]
pub struct ScreenshareVideo;

#[derive(Event)]
pub struct TrackPublished {
    pub participant: Participant,
    pub track: RemoteTrackPublication,
}

#[derive(Event)]
pub struct TrackUnpublished {
    pub participant: Participant,
    pub track: RemoteTrackPublication,
}

#[derive(Event)]
pub struct TrackSubscribed {
    pub track: RemoteTrackPublication,
}

#[derive(Event)]
pub struct TrackUnsubscribed {
    pub track: RemoteTrackPublication,
}

#[derive(Event)]
pub struct SubscribeToAudioTrack {
    #[cfg(not(target_arch = "wasm32"))]
    pub sender: oneshot::Sender<StreamingSoundData<AudioDecoderError>>,
}

#[derive(Event)]
pub struct SubscribeToTrack;

#[derive(Event)]
pub struct UnsubscribeToTrack;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_switched_away_from_hands_over_its_output() {
        assert!(hands_over(false, true));
        // no screen shows the automatic output any more: it is still active
        assert!(!hands_over(true, true));
        // nothing to keep
        assert!(!hands_over(false, false));
    }

    #[test]
    fn a_handover_keeps_the_output_until_the_shown_track_draws() {
        assert_eq!(handover_step(false, true, false, 0.0), HandoverStep::Keep);
        assert_eq!(handover_step(false, true, true, 0.0), HandoverStep::Release);
    }

    #[test]
    fn a_handover_ends_on_the_timeout_when_the_shown_track_never_draws() {
        // the new track failed to subscribe, or was unpublished: no shown output draws
        assert_eq!(
            handover_step(false, true, false, HANDOVER_TIMEOUT_SECS - 0.1),
            HandoverStep::Keep
        );
        assert_eq!(
            handover_step(false, true, false, HANDOVER_TIMEOUT_SECS),
            HandoverStep::Release
        );
    }

    #[test]
    fn a_track_shown_again_during_its_handover_keeps_its_output() {
        assert_eq!(handover_step(true, true, false, 0.0), HandoverStep::End);
        assert_eq!(
            handover_step(true, true, true, HANDOVER_TIMEOUT_SECS),
            HandoverStep::End
        );
    }

    #[test]
    fn a_track_unsubscribed_during_its_handover_ends_it_without_a_second_unsubscribe() {
        assert_eq!(handover_step(false, false, true, 0.0), HandoverStep::End);
        assert_eq!(
            handover_step(false, false, false, HANDOVER_TIMEOUT_SECS),
            HandoverStep::End
        );
    }

    #[test]
    fn a_stalled_video_is_reattached_then_resubscribed_then_only_reattached() {
        assert_eq!(video_recovery(0, true, true), VideoRecovery::Reattach);
        assert_eq!(video_recovery(1, true, true), VideoRecovery::Resubscribe);
        assert_eq!(
            video_recovery(MAX_VIDEO_RECOVERIES - 1, true, true),
            VideoRecovery::Resubscribe
        );
        assert_eq!(
            video_recovery(MAX_VIDEO_RECOVERIES, true, true),
            VideoRecovery::Reattach
        );
        assert_eq!(video_recovery(u8::MAX, true, true), VideoRecovery::Reattach);
    }

    #[test]
    fn recoveries_slow_down_after_the_first_ones() {
        assert_eq!(recovery_timeout(0), FIRST_FRAME_TIMEOUT_SECS);
        assert_eq!(
            recovery_timeout(MAX_VIDEO_RECOVERIES),
            FIRST_FRAME_TIMEOUT_SECS
        );
        assert_eq!(
            recovery_timeout(MAX_VIDEO_RECOVERIES + 1),
            SLOW_RECOVERY_SECS
        );
    }

    #[test]
    fn a_video_with_no_output_or_subscription_is_resubscribed_first() {
        assert_eq!(video_recovery(0, true, false), VideoRecovery::Resubscribe);
        assert_eq!(video_recovery(0, false, false), VideoRecovery::Resubscribe);
        assert_eq!(
            video_recovery(MAX_VIDEO_RECOVERIES, false, false),
            VideoRecovery::Resubscribe
        );
    }
}
