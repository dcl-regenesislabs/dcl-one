use bevy::{prelude::*, state::app::StatesPlugin};
use dcl_component::proto_components::sdk::components::VideoState;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::*;

use crate::{
    plugin::LivestreamManagerPlugin,
    states::{Receiver, TransmissionKind, Transmitter},
    ActiveAudioTransmitter, ActiveReceiver, ActiveTransmitter, ActiveVideoCast,
    AudioTransmitterKind, ReceiverImage, TransmissionImageResized, TransmitterKind,
};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

fn min_app() -> App {
    test_logging::init();
    let mut app = App::new();

    app.add_plugins((AssetPlugin::default(), StatesPlugin));

    app.init_asset::<Image>();

    app.add_plugins(LivestreamManagerPlugin);

    app.finish();

    app
}

fn test_states(
    app: &mut App,
    transmission_kind: TransmissionKind,
    transmitter: Transmitter,
    receiver: Receiver,
) {
    assert_eq!(
        **app.world().resource::<State<TransmissionKind>>(),
        transmission_kind
    );
    assert_eq!(**app.world().resource::<State<Transmitter>>(), transmitter);
    assert_eq!(**app.world().resource::<State<Receiver>>(), receiver);
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn automatic_receiver_clears_the_last_frame_when_the_cast_ends() {
    let mut app = min_app();
    app.update();
    let receiver = app.world_mut().spawn(ActiveReceiver).id();
    for _ in 0..3 {
        app.update();
    }
    let initial = app.world().get::<ReceiverImage>(receiver).unwrap();
    let initial_image = app
        .world()
        .resource::<Assets<Image>>()
        .get(&initial.image)
        .unwrap()
        .clone();
    let track = app.world_mut().spawn(TransmitterKind::VideoCast).id();
    for _ in 0..4 {
        app.update();
    }
    let handle = app
        .world()
        .get::<ReceiverImage>(receiver)
        .unwrap()
        .image
        .clone();
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&handle)
        .unwrap()
        .data = Some([12, 34, 56, 255].repeat(64));
    app.world()
        .get::<ActiveTransmitter>(track)
        .unwrap()
        .state
        .send_replace(dcl_component::proto_components::sdk::components::VideoState::VsPlaying);
    app.world_mut().entity_mut(track).despawn();
    assert_eq!(
        app.world()
            .resource::<Events<TransmissionImageResized>>()
            .len(),
        1
    );
    for _ in 0..4 {
        app.update();
    }
    let output = app.world().get::<ReceiverImage>(receiver).unwrap();
    assert_eq!(output.image, handle);
    assert_eq!(
        *output.state.borrow(),
        dcl_component::proto_components::sdk::components::VideoState::VsLoading
    );
    let image = app
        .world()
        .resource::<Assets<Image>>()
        .get(&handle)
        .unwrap();
    assert_eq!(image.data, initial_image.data);
    assert_eq!(image.data, Some([0, 0, 0, 255].repeat(64)));
    assert_eq!(
        image.texture_descriptor.size,
        initial_image.texture_descriptor.size
    );
    assert_eq!(
        image.texture_descriptor.usage,
        initial_image.texture_descriptor.usage
    );
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_receiver() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let receiver = app.world_mut().spawn(ActiveReceiver).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );

    assert!(app.world().entity(receiver).contains::<ReceiverImage>());
}

/// Runs the frames that an added or removed entity takes to change the states.
fn settle(app: &mut App) {
    for _ in 0..3 {
        app.update();
    }
}

/// The shown transmitter draws a white frame and reports it.
fn show_frame(app: &mut App, transmitter: Entity) {
    let active = app.world().get::<ActiveTransmitter>(transmitter).unwrap();
    active.send_if_modified(VideoState::VsPlaying);
    let image = active.image.clone();
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    images.get_mut(&image).unwrap().data = Some(vec![255; 8 * 8 * 4]);
}

/// The picture and the state that a receiver reads.
fn screen(app: &App, receiver: Entity) -> (Option<Vec<u8>>, VideoState) {
    let receiver = app.world().get::<ReceiverImage>(receiver).unwrap();
    let images = app.world().resource::<Assets<Image>>();
    let image = images.get(&receiver.image).unwrap();
    (image.data.clone(), *receiver.state.borrow())
}

fn no_stream() -> (Option<Vec<u8>>, VideoState) {
    (Some([0, 0, 0, 255].repeat(8 * 8)), VideoState::VsLoading)
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn a_publication_gone_with_no_receiver_is_not_shown_to_the_next_receiver() {
    let mut app = min_app();
    app.update();
    let receiver = app.world_mut().spawn(ActiveReceiver).id();
    let stream = app.world_mut().spawn(TransmitterKind::Stream).id();
    settle(&mut app);
    show_frame(&mut app, stream);

    app.world_mut().despawn(receiver);
    settle(&mut app);
    app.world_mut().despawn(stream);
    let receiver = app.world_mut().spawn(ActiveReceiver).id();
    settle(&mut app);

    assert_eq!(screen(&app, receiver), no_stream());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn despawning_the_last_receiver_clears_the_automatic_image_while_the_publication_stays_alive() {
    let mut app = min_app();
    app.update();
    let receiver = app.world_mut().spawn(ActiveReceiver).id();
    let stream = app.world_mut().spawn(TransmitterKind::Stream).id();
    settle(&mut app);
    show_frame(&mut app, stream);

    let image_handle = app
        .world()
        .get::<ReceiverImage>(receiver)
        .unwrap()
        .image
        .clone();
    let state = app
        .world()
        .get::<ActiveTransmitter>(stream)
        .unwrap()
        .state
        .clone();
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&image_handle)
        .unwrap()
        .resize(bevy::render::render_resource::Extent3d {
            width: 640,
            height: 360,
            depth_or_array_layers: 1,
        });

    app.world_mut().despawn(receiver);
    app.update();

    let cleared = app
        .world()
        .resource::<Assets<Image>>()
        .get(&image_handle)
        .unwrap();
    assert_eq!((cleared.width(), cleared.height()), (8, 8));
    assert_eq!(cleared.data, Some([0, 0, 0, 255].repeat(8 * 8)));
    assert_eq!(*state.borrow(), VideoState::VsLoading);
    assert!(!app.world().entity(stream).contains::<ActiveTransmitter>());

    let next_receiver = app.world_mut().spawn(ActiveReceiver).id();
    settle(&mut app);
    assert_eq!(screen(&app, next_receiver), no_stream());
    assert!(app.world().entity(stream).contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn a_source_change_keeps_the_picture_until_the_shown_publication_is_gone() {
    let mut app = min_app();
    app.update();
    let receiver = app.world_mut().spawn(ActiveReceiver).id();
    let stream = app.world_mut().spawn(TransmitterKind::Stream).id();
    settle(&mut app);
    show_frame(&mut app, stream);

    // a presentation takes the screen of a stream that is still published
    let presentation = app.world_mut().spawn(TransmitterKind::Presentation).id();
    settle(&mut app);
    assert!(app
        .world()
        .entity(presentation)
        .contains::<ActiveTransmitter>());
    assert_eq!(screen(&app, receiver).0.unwrap(), [255; 8 * 8 * 4]);

    // the end of a publication that is not shown changes nothing
    app.world_mut().despawn(stream);
    assert_eq!(screen(&app, receiver).0.unwrap(), [255; 8 * 8 * 4]);

    // the end of the shown one clears the screen, also when another publication is there
    let stream = app.world_mut().spawn(TransmitterKind::Stream).id();
    app.world_mut().despawn(presentation);
    assert_eq!(screen(&app, receiver), no_stream());
    settle(&mut app);
    assert!(app.world().entity(stream).contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_multiple_receivers() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let receiver1 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver2 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver3 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver4 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver5 = app.world_mut().spawn(ActiveReceiver).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );

    assert!(app.world().entity(receiver1).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver2).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver3).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver4).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver5).contains::<ReceiverImage>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_remove_a_receivers() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let receiver1 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver2 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver3 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver4 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver5 = app.world_mut().spawn(ActiveReceiver).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );

    assert!(app.world().entity(receiver1).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver2).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver3).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver4).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver5).contains::<ReceiverImage>());

    app.world_mut().entity_mut(receiver5).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );

    assert!(app.world().entity(receiver1).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver2).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver3).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver4).contains::<ReceiverImage>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_remove_all_receivers() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let receiver1 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver2 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver3 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver4 = app.world_mut().spawn(ActiveReceiver).id();
    let receiver5 = app.world_mut().spawn(ActiveReceiver).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );

    assert!(app.world().entity(receiver1).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver2).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver3).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver4).contains::<ReceiverImage>());
    assert!(app.world().entity(receiver5).contains::<ReceiverImage>());

    app.world_mut().entity_mut(receiver1).despawn();
    app.world_mut().entity_mut(receiver2).despawn();
    app.world_mut().entity_mut(receiver3).despawn();
    app.world_mut().entity_mut(receiver4).despawn();
    app.world_mut().entity_mut(receiver5).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_stream() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let video_stream = app.world_mut().spawn(TransmitterKind::Stream).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Stream,
        Transmitter::Off,
        Receiver::Off,
    );

    assert!(!app
        .world()
        .entity(video_stream)
        .contains::<ActiveTransmitter>());

    app.world_mut().spawn(ActiveReceiver);

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Stream,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_stream)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::Off,
        Receiver::Off,
    );

    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());

    app.world_mut().spawn(ActiveReceiver);

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_screenshare() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let video_cast = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::Off,
        Receiver::Off,
    );

    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());

    app.world_mut().spawn(ActiveReceiver);

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_presentation() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let video_cast = app.world_mut().spawn(TransmitterKind::Presentation).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::Off,
        Receiver::Off,
    );

    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());

    app.world_mut().spawn(ActiveReceiver);

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_stream_then_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let video_stream = app.world_mut().spawn(TransmitterKind::Stream).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Stream,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_stream)
        .contains::<ActiveTransmitter>());

    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app
        .world()
        .entity(video_stream)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_cast_then_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let video_cast1 = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());

    let video_cast2 = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast2)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_cast_then_active_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let video_cast1 = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());

    let video_cast2 = app
        .world_mut()
        .spawn((TransmitterKind::VideoCast, ActiveVideoCast))
        .id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(video_cast2)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_active_cast_then_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let video_cast1 = app
        .world_mut()
        .spawn((TransmitterKind::VideoCast, ActiveVideoCast))
        .id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());

    let video_cast2 = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast2)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_active_cast_then_active_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let video_cast1 = app
        .world_mut()
        .spawn((TransmitterKind::VideoCast, ActiveVideoCast))
        .id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());

    let video_cast2 = app
        .world_mut()
        .spawn((TransmitterKind::VideoCast, ActiveVideoCast))
        .id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast1)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast2)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_cast_then_screenshare() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());

    let screenshare = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_screenshare_then_cast() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let screenshare = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());

    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_screenshare_then_screenshare() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let screenshare1 = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(screenshare1)
        .contains::<ActiveTransmitter>());

    let screenshare2 = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(screenshare1)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(screenshare2)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_screenshare_then_presentation() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let screenshare = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());

    let presentation = app.world_mut().spawn(TransmitterKind::Presentation).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(presentation)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_presentation_then_screenshare() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let presentation = app.world_mut().spawn(TransmitterKind::Presentation).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(presentation)
        .contains::<ActiveTransmitter>());

    let screenshare = app.world_mut().spawn(TransmitterKind::Screenshare).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(presentation)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_add_presentation_then_presentation() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let presentation1 = app.world_mut().spawn(TransmitterKind::Presentation).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(presentation1)
        .contains::<ActiveTransmitter>());

    let presentation2 = app.world_mut().spawn(TransmitterKind::Presentation).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app
        .world()
        .entity(presentation1)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(presentation2)
        .contains::<ActiveTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_despawns() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(ActiveReceiver);
    let stream = app.world_mut().spawn(TransmitterKind::Stream).id();
    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();
    let active_video_cast = app
        .world_mut()
        .spawn((ActiveVideoCast, TransmitterKind::VideoCast))
        .id();
    let screenshare = app.world_mut().spawn(TransmitterKind::Screenshare).id();
    let presentation = app.world_mut().spawn(TransmitterKind::Presentation).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app.world().entity(stream).contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(active_video_cast)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(presentation)
        .contains::<ActiveTransmitter>());

    app.world_mut().entity_mut(presentation).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app.world().entity(stream).contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(active_video_cast)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());

    app.world_mut().entity_mut(screenshare).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app.world().entity(stream).contains::<ActiveTransmitter>());
    assert!(!app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(active_video_cast)
        .contains::<ActiveTransmitter>());

    app.world_mut().entity_mut(active_video_cast).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    assert!(!app.world().entity(stream).contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(video_cast)
        .contains::<ActiveTransmitter>());

    app.world_mut().entity_mut(video_cast).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Stream,
        Transmitter::On,
        Receiver::On,
    );

    assert!(app.world().entity(stream).contains::<ActiveTransmitter>());

    app.world_mut().entity_mut(stream).despawn();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_audios_without_receiver() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.update();

    let audio_casts = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Cast,
        ))
        .collect::<Vec<_>>();
    let audio_streams = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Stream,
        ))
        .collect::<Vec<_>>();

    for cast in &audio_casts {
        assert!(!app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_audios_with_stream_without_receiver() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(TransmitterKind::Stream);

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Stream,
        Transmitter::Off,
        Receiver::Off,
    );

    let audio_casts = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Cast,
        ))
        .collect::<Vec<_>>();
    let audio_streams = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Stream,
        ))
        .collect::<Vec<_>>();

    for cast in &audio_casts {
        assert!(!app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_audios_with_cast_without_receiver() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    app.world_mut().spawn(TransmitterKind::VideoCast);

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::Off,
        Receiver::Off,
    );

    let audio_casts = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Cast,
        ))
        .collect::<Vec<_>>();
    let audio_streams = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Stream,
        ))
        .collect::<Vec<_>>();

    for cast in &audio_casts {
        assert!(!app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn test_audios_on_transmission_kind_change() {
    let mut app = min_app();

    app.update();

    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::Off,
    );

    let audio_casts = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Cast,
        ))
        .collect::<Vec<_>>();
    let audio_streams = app
        .world_mut()
        .spawn_batch(std::array::repeat::<AudioTransmitterKind, 5>(
            AudioTransmitterKind::Stream,
        ))
        .collect::<Vec<_>>();

    app.world_mut().spawn(ActiveReceiver);

    // From Off to Cast
    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );

    for cast in &audio_casts {
        assert!(app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }

    // The Cast loses its only video: its audio stays on
    app.world_mut().entity_mut(video_cast).despawn();

    app.update();
    app.update();
    app.update();

    for cast in &audio_casts {
        assert!(app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }

    // From a Cast with audio only to Stream
    let stream = app.world_mut().spawn(TransmitterKind::Stream).id();

    app.update();
    app.update();
    app.update();

    for cast in &audio_casts {
        assert!(!app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }

    // From Stream to Cast
    let video_cast = app.world_mut().spawn(TransmitterKind::VideoCast).id();

    app.update();
    app.update();
    app.update();

    for cast in &audio_casts {
        assert!(app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }

    // From Cast to Stream
    app.world_mut().entity_mut(video_cast).despawn();

    app.update();
    app.update();
    app.update();

    for cast in &audio_casts {
        assert!(!app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }

    // The stream ends: the Cast's audio is all that is left, and is heard
    app.world_mut().entity_mut(stream).despawn();

    app.update();
    app.update();
    app.update();

    for cast in &audio_casts {
        assert!(app
            .world()
            .entity(*cast)
            .contains::<ActiveAudioTransmitter>());
    }
    for stream in &audio_streams {
        assert!(!app
            .world()
            .entity(*stream)
            .contains::<ActiveAudioTransmitter>());
    }
}

#[test]
fn selected_receivers_share_their_track_and_never_bind_another_room() {
    use crate::{SelectedVideoReceiver, SelectedVideoTransmitter, VideoTrackSource};
    let mut app = min_app();
    app.update();
    let source = VideoTrackSource {
        scene_hash: "scene-a".to_owned(),
        identity: "speaker".to_owned(),
        track_sid: "TR_camera".to_owned(),
    };
    let camera = app
        .world_mut()
        .spawn((source.clone(), TransmitterKind::Screenshare))
        .id();
    let automatic = app.world_mut().spawn(ActiveReceiver).id();
    let screen_source = VideoTrackSource {
        track_sid: "TR_screen".to_owned(),
        ..source.clone()
    };
    let screen = app.world_mut().spawn(screen_source.clone()).id();
    let first = app
        .world_mut()
        .spawn((ActiveReceiver, SelectedVideoReceiver(source.clone())))
        .id();
    let second = app
        .world_mut()
        .spawn((ActiveReceiver, SelectedVideoReceiver(source.clone())))
        .id();
    let other = app
        .world_mut()
        .spawn((ActiveReceiver, SelectedVideoReceiver(screen_source)))
        .id();
    let foreign = app
        .world_mut()
        .spawn((
            ActiveReceiver,
            SelectedVideoReceiver(VideoTrackSource {
                scene_hash: "scene-b".to_owned(),
                ..source.clone()
            }),
        ))
        .id();
    app.update();
    app.update();
    app.update();
    let camera_image = app
        .world()
        .get::<SelectedVideoTransmitter>(camera)
        .unwrap()
        .image
        .clone();
    let screen_image = app
        .world()
        .get::<SelectedVideoTransmitter>(screen)
        .unwrap()
        .image
        .clone();
    assert_ne!(camera_image, screen_image);
    assert!(app.world().get::<ActiveTransmitter>(camera).is_some());
    assert_ne!(
        app.world().get::<ReceiverImage>(automatic).unwrap().image,
        camera_image
    );
    assert_eq!(
        app.world().get::<ReceiverImage>(first).unwrap().image,
        camera_image
    );
    assert_eq!(
        app.world().get::<ReceiverImage>(second).unwrap().image,
        camera_image
    );
    assert_eq!(
        app.world().get::<ReceiverImage>(other).unwrap().image,
        screen_image
    );
    assert_ne!(
        app.world().get::<ReceiverImage>(foreign).unwrap().image,
        camera_image
    );
    app.world_mut().entity_mut(first).remove::<ActiveReceiver>();
    app.update();
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(camera)
        .is_some());
    app.world_mut()
        .entity_mut(second)
        .remove::<ActiveReceiver>();
    app.update();
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(camera)
        .is_none());
    assert!(app.world().get::<ActiveTransmitter>(camera).is_some());
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(screen)
        .is_some());
    app.world_mut().entity_mut(screen).despawn();
    app.update();
    assert_ne!(
        app.world().get::<ReceiverImage>(other).unwrap().image,
        screen_image
    );
    assert!(app.world().get::<ReceiverImage>(first).is_none());
}

#[test]
fn selected_receivers_rebind_on_late_arrival_and_source_change() {
    use crate::{SelectedVideoReceiver, SelectedVideoTransmitter, VideoTrackSource};
    let mut app = min_app();
    app.update();
    let source = VideoTrackSource {
        scene_hash: "scene".to_owned(),
        identity: "speaker".to_owned(),
        track_sid: "TR_camera".to_owned(),
    };
    let receiver = app
        .world_mut()
        .spawn((ActiveReceiver, SelectedVideoReceiver(source.clone())))
        .id();
    app.update();
    let fallback = app
        .world()
        .get::<ReceiverImage>(receiver)
        .unwrap()
        .image
        .clone();
    let camera = app.world_mut().spawn(source.clone()).id();
    app.update();
    let camera_image = app
        .world()
        .get::<ReceiverImage>(receiver)
        .unwrap()
        .image
        .clone();
    assert_ne!(fallback, camera_image);
    let screen_source = VideoTrackSource {
        track_sid: "TR_screen".to_owned(),
        ..source
    };
    let screen = app.world_mut().spawn(screen_source.clone()).id();
    app.world_mut()
        .entity_mut(receiver)
        .insert(SelectedVideoReceiver(screen_source));
    app.update();
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(camera)
        .is_none());
    assert_eq!(
        app.world().get::<ReceiverImage>(receiver).unwrap().image,
        app.world()
            .get::<SelectedVideoTransmitter>(screen)
            .unwrap()
            .image
    );
    assert_ne!(
        app.world().get::<ReceiverImage>(receiver).unwrap().image,
        camera_image
    );
    app.world_mut().entity_mut(receiver).despawn();
    app.update();
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(screen)
        .is_none());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn automatic_video_is_shown_only_while_an_automatic_receiver_exists() {
    use crate::{AutomaticVideoShown, SelectedVideoReceiver, VideoTrackSource};
    let mut app = min_app();
    app.update();
    let presentation = app.world_mut().spawn(TransmitterKind::Presentation).id();
    app.world_mut().spawn((
        ActiveReceiver,
        SelectedVideoReceiver(VideoTrackSource {
            scene_hash: "scene".to_owned(),
            identity: "stream:camera".to_owned(),
            track_sid: "TR_camera".to_owned(),
        }),
    ));
    app.update();
    app.update();
    app.update();
    // the cast stays on for its audio, but nothing shows its video
    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::On,
        Receiver::On,
    );
    assert!(app.world().get::<ActiveTransmitter>(presentation).is_some());
    assert!(app
        .world()
        .get::<AutomaticVideoShown>(presentation)
        .is_none());

    let automatic = app.world_mut().spawn(ActiveReceiver).id();
    app.update();
    assert!(app
        .world()
        .get::<AutomaticVideoShown>(presentation)
        .is_some());

    // a frame arrives, then the last automatic screen goes
    let image = app
        .world()
        .get::<ReceiverImage>(automatic)
        .unwrap()
        .image
        .clone();
    let state = app
        .world()
        .get::<ActiveTransmitter>(presentation)
        .unwrap()
        .state
        .clone();
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&image)
        .unwrap()
        .resize(bevy::render::render_resource::Extent3d {
            width: 640,
            height: 360,
            depth_or_array_layers: 1,
        });
    state.send_replace(dcl_component::proto_components::sdk::components::VideoState::VsPlaying);
    app.world_mut()
        .entity_mut(automatic)
        .remove::<ActiveReceiver>();
    app.update();
    assert!(app
        .world()
        .get::<AutomaticVideoShown>(presentation)
        .is_none());
    let cleared = app.world().resource::<Assets<Image>>().get(&image).unwrap();
    assert_eq!((cleared.width(), cleared.height()), (8, 8));
    assert_eq!(
        *state.borrow(),
        dcl_component::proto_components::sdk::components::VideoState::VsLoading
    );
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn track_urls_round_trip_and_reject_other_sources() {
    use crate::{is_livekit_video, livekit_track_url, VideoTrackSource, LIVEKIT_CURRENT_STREAM};
    let url = livekit_track_url("stream:camera", "TR_camera");
    assert_eq!(
        VideoTrackSource::from_url("scene", &url),
        Some(VideoTrackSource {
            scene_hash: "scene".to_owned(),
            identity: "stream:camera".to_owned(),
            track_sid: "TR_camera".to_owned(),
        })
    );
    assert!(is_livekit_video(&url));
    assert!(is_livekit_video(LIVEKIT_CURRENT_STREAM));
    for other in [
        LIVEKIT_CURRENT_STREAM,
        "livekit-video:///TR_camera",
        "livekit-video://speaker/",
        "livekit-video://speaker/TR/extra",
        "https://example.com/speaker/TR_camera",
    ] {
        assert_eq!(VideoTrackSource::from_url("scene", other), None, "{other}");
    }
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn a_screen_moving_between_outputs_of_one_track_never_leaves_it_undemanded() {
    use crate::{
        AutomaticVideoShown, SelectedVideoReceiver, SelectedVideoTransmitter, VideoTrackSource,
    };

    #[derive(Resource, Default)]
    struct OtherDemandAtRelease(Vec<bool>);

    let mut app = min_app();
    app.init_resource::<OtherDemandAtRelease>();
    app.add_observer(
        |trigger: Trigger<OnRemove, SelectedVideoTransmitter>,
         tracks: Query<Has<AutomaticVideoShown>>,
         mut log: ResMut<OtherDemandAtRelease>| {
            log.0.push(tracks.get(trigger.target()).unwrap_or(false));
        },
    );
    app.add_observer(
        |trigger: Trigger<OnRemove, AutomaticVideoShown>,
         tracks: Query<Has<SelectedVideoTransmitter>>,
         mut log: ResMut<OtherDemandAtRelease>| {
            log.0.push(tracks.get(trigger.target()).unwrap_or(false));
        },
    );
    app.update();
    let source = VideoTrackSource {
        scene_hash: "scene".to_owned(),
        identity: "presentation-bot:room".to_owned(),
        track_sid: "TR_presentation".to_owned(),
    };
    let presentation = app
        .world_mut()
        .spawn((source.clone(), TransmitterKind::Presentation))
        .id();
    let screen = app
        .world_mut()
        .spawn((ActiveReceiver, SelectedVideoReceiver(source.clone())))
        .id();
    app.update();
    app.update();
    app.update();
    assert!(app.world().get::<ActiveTransmitter>(presentation).is_some());
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(presentation)
        .is_some());

    // selected -> automatic, as a source change does it: the receiver is replaced
    app.world_mut()
        .entity_mut(screen)
        .remove::<(ActiveReceiver, SelectedVideoReceiver)>()
        .insert(ActiveReceiver);
    app.update();
    assert!(app
        .world()
        .get::<AutomaticVideoShown>(presentation)
        .is_some());
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(presentation)
        .is_none());

    // automatic -> selected
    app.world_mut()
        .entity_mut(screen)
        .remove::<ActiveReceiver>()
        .insert((SelectedVideoReceiver(source), ActiveReceiver));
    app.update();
    assert!(app
        .world()
        .get::<AutomaticVideoShown>(presentation)
        .is_none());
    assert!(app
        .world()
        .get::<SelectedVideoTransmitter>(presentation)
        .is_some());

    assert_eq!(
        app.world().resource::<OtherDemandAtRelease>().0,
        [true, true]
    );
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn a_cast_with_only_audio_is_heard() {
    let mut app = min_app();
    app.update();

    let microphone = app.world_mut().spawn(AudioTransmitterKind::Cast).id();
    app.world_mut().spawn(ActiveReceiver);
    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::Off,
        Receiver::On,
    );
    assert!(app
        .world()
        .entity(microphone)
        .contains::<ActiveAudioTransmitter>());

    // a microphone published later is heard as well
    let late = app.world_mut().spawn(AudioTransmitterKind::Cast).id();
    app.update();
    assert!(app
        .world()
        .entity(late)
        .contains::<ActiveAudioTransmitter>());

    app.world_mut().despawn(microphone);
    app.world_mut().despawn(late);
    app.update();
    app.update();
    test_states(
        &mut app,
        TransmissionKind::Off,
        Transmitter::Off,
        Receiver::On,
    );
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn cast_audio_outlives_the_last_cast_video() {
    let mut app = min_app();
    app.update();

    let microphone = app.world_mut().spawn(AudioTransmitterKind::Cast).id();
    let screenshare = app.world_mut().spawn(TransmitterKind::Screenshare).id();
    app.world_mut().spawn(ActiveReceiver);
    app.update();
    app.update();
    app.update();
    assert!(app
        .world()
        .entity(screenshare)
        .contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(microphone)
        .contains::<ActiveAudioTransmitter>());

    // the screen share ends; the streamer never had a camera
    app.world_mut().despawn(screenshare);
    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Cast,
        Transmitter::Off,
        Receiver::On,
    );
    assert!(app
        .world()
        .entity(microphone)
        .contains::<ActiveAudioTransmitter>());

    // a video published again is shown
    let camera = app.world_mut().spawn(TransmitterKind::VideoCast).id();
    app.update();
    app.update();
    assert!(app.world().entity(camera).contains::<ActiveTransmitter>());
    assert!(app
        .world()
        .entity(microphone)
        .contains::<ActiveAudioTransmitter>());
}

#[test]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn cast_audio_alone_does_not_take_over_a_stream() {
    let mut app = min_app();
    app.update();

    let microphone = app.world_mut().spawn(AudioTransmitterKind::Cast).id();
    app.world_mut().spawn(TransmitterKind::Stream);
    app.world_mut().spawn(ActiveReceiver);
    app.update();
    app.update();
    app.update();

    test_states(
        &mut app,
        TransmissionKind::Stream,
        Transmitter::On,
        Receiver::On,
    );
    assert!(!app
        .world()
        .entity(microphone)
        .contains::<ActiveAudioTransmitter>());
}
