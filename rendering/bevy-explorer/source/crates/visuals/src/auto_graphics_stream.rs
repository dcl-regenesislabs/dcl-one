//! `GetAutoGraphicsStream`: when Auto Graphics starts lowering graphics, and when it stops on
//! lower graphics, the streams get an `AutoGraphicsNotice`. The notice is a one-time event: unlike a state stream, nothing is
//! sent on subscribe, and a notice raised before a stream opened is not replayed.

use bevy::{
    app::{App, Plugin, Update},
    ecs::{
        event::{Event, EventReader},
        resource::Resource,
        schedule::{common_conditions::on_event, Condition, IntoScheduleConfigs},
        system::ResMut,
    },
};
use common::{
    rpc::RpcStreamSender,
    structs::{BloomSetting, ShadowSetting},
};
use system_bridge::{AutoGraphicsNotice, SystemApi};

use crate::auto_graphics::AutoGraphics;

/// Auto Graphics is lowering graphics (`lowering`) or has stopped on lower graphics than it has
/// told the player about; carries what is lowered. `sample`: raised by the console to check the HUD, not by the controller.
#[derive(Event, Clone, Copy)]
pub(crate) struct AutoGraphicsRaised {
    pub adjusted: AutoGraphics,
    pub lowering: bool,
    pub sample: bool,
}

/// What the HUD is told about lowered graphics.
fn notice(adjusted: &AutoGraphics, lowering: bool) -> AutoGraphicsNotice {
    AutoGraphicsNotice {
        lowering,
        shadows_off: adjusted.shadows == Some(ShadowSetting::Off),
        render_scale_percent: adjusted
            .render_scale
            .map(|scale| (scale * 100.0).round() as u32),
        bloom_off: adjusted.bloom == Some(BloomSetting::Off),
    }
}

/// The open streams, and the number of notices the controller raised this session.
#[derive(Resource, Default)]
pub(crate) struct AutoGraphicsStreams {
    streams: Vec<RpcStreamSender<AutoGraphicsNotice>>,
    pub raised: u32,
}

/// Keeps new streams, and sends every open stream each notice raised.
fn publish_auto_graphics(
    mut system_api: EventReader<SystemApi>,
    mut raised: EventReader<AutoGraphicsRaised>,
    mut streams: ResMut<AutoGraphicsStreams>,
) {
    for ev in system_api.read() {
        if let SystemApi::GetAutoGraphicsStream(stream) = ev {
            streams.streams.push(stream.clone());
        }
    }
    streams.streams.retain(|stream| !stream.is_closed());
    for AutoGraphicsRaised {
        adjusted,
        lowering,
        sample,
    } in raised.read()
    {
        if !sample {
            streams.raised = streams.raised.wrapping_add(1);
        }
        let notice = notice(adjusted, *lowering);
        for stream in &streams.streams {
            let _ = stream.send(notice.clone());
        }
    }
}

pub(crate) struct AutoGraphicsStreamPlugin;

impl Plugin for AutoGraphicsStreamPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<AutoGraphicsRaised>()
            .init_resource::<AutoGraphicsStreams>()
            .add_systems(
                Update,
                publish_auto_graphics
                    .run_if(on_event::<AutoGraphicsRaised>.or(on_event::<SystemApi>)),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lowered() -> AutoGraphics {
        AutoGraphics {
            shadows: Some(ShadowSetting::Off),
            render_scale: Some(0.7),
            bloom: None,
        }
    }

    #[test]
    fn an_open_stream_gets_each_notice_and_only_controller_notices_are_counted() {
        let mut app = App::new();
        app.add_event::<SystemApi>()
            .add_plugins(AutoGraphicsStreamPlugin);
        let (sender, mut receiver) = RpcStreamSender::channel();
        app.world_mut()
            .send_event(SystemApi::GetAutoGraphicsStream(sender));
        app.world_mut().send_event(AutoGraphicsRaised {
            adjusted: lowered(),
            lowering: false,
            sample: false,
        });
        app.update();
        let expected = AutoGraphicsNotice {
            lowering: false,
            shadows_off: true,
            render_scale_percent: Some(70),
            bloom_off: false,
        };
        assert_eq!(receiver.try_recv().unwrap(), expected);
        assert_eq!(app.world().resource::<AutoGraphicsStreams>().raised, 1);

        // a sample notice is delivered, not counted
        app.world_mut().send_event(AutoGraphicsRaised {
            adjusted: lowered(),
            lowering: false,
            sample: true,
        });
        app.update();
        assert_eq!(receiver.try_recv().unwrap(), expected);
        assert_eq!(app.world().resource::<AutoGraphicsStreams>().raised, 1);
    }
}
