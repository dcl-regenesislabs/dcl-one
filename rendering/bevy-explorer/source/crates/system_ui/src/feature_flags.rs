//! The system scene's read of the session's feature flags: the HUD asks for the flags it needs by
//! name and reads them as the engine does, after the `ff` launch overrides.

use bevy::prelude::*;
use common::{
    feature_flags::{FeatureFlags, FlagsSource},
    rpc::RpcResultSender,
};
use system_bridge::{FeatureFlag, SystemApi};

pub struct FeatureFlagsApiPlugin;

impl Plugin for FeatureFlagsApiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WaitingForFlags>()
            .add_systems(Update, answer_feature_flags);
    }
}

type Request = (Vec<String>, RpcResultSender<Vec<FeatureFlag>>);

/// The system scene's requests that came in while the feature flags were still being read.
#[derive(Resource, Default)]
struct WaitingForFlags(Vec<Request>);

/// Answers the system scene once the feature flags have been read.
fn answer_feature_flags(
    mut requests: EventReader<SystemApi>,
    flags: Res<FeatureFlags>,
    mut waiting: ResMut<WaitingForFlags>,
) {
    for request in requests.read() {
        if let SystemApi::GetFeatureFlags(names, sender) = request {
            waiting.0.push((names.clone(), sender.clone()));
        }
    }
    if waiting.0.is_empty() || flags.source() == FlagsSource::Pending {
        return;
    }
    for (names, sender) in waiting.0.drain(..) {
        sender.send(names.into_iter().map(|name| flag(&flags, name)).collect());
    }
}

fn flag(flags: &FeatureFlags, name: String) -> FeatureFlag {
    FeatureFlag {
        on: flags.is_on(&name),
        variant: flags.variant(&name),
        name,
    }
}

#[cfg(test)]
mod tests {
    use system_bridge::FeatureFlagVariant;

    use super::*;

    /// The flags as `ff` forces them once read: `-*` reads nothing and settles on the first frame.
    fn settled_flags(ff: &str) -> FeatureFlags {
        let mut app = App::new();
        app.init_resource::<common::structs::AppConfig>()
            .add_plugins(common::feature_flags::FeatureFlagsPlugin {
                overrides: Some(ff.to_owned()),
            });
        app.update();
        app.world_mut().remove_resource::<FeatureFlags>().unwrap()
    }

    fn ask(app: &mut App, names: &[&str]) -> common::rpc::RpcResultReceiver<Vec<FeatureFlag>> {
        let (sender, answer) = RpcResultSender::channel();
        app.world_mut().send_event(SystemApi::GetFeatureFlags(
            names.iter().map(|name| (*name).to_owned()).collect(),
            sender,
        ));
        answer
    }

    fn off(name: &str) -> FeatureFlag {
        FeatureFlag {
            name: name.to_owned(),
            on: false,
            variant: None,
        }
    }

    #[test]
    fn a_request_waits_for_the_flags_and_is_answered_once_in_the_order_asked() {
        let mut app = App::new();
        app.add_event::<SystemApi>()
            .insert_resource(FeatureFlags::default())
            .init_resource::<WaitingForFlags>()
            .add_systems(Update, answer_feature_flags);
        assert_eq!(
            app.world().resource::<FeatureFlags>().source(),
            FlagsSource::Pending
        );
        let known = common::feature_flags::FLAGS[0];
        let asked = ["not-a-flag", known];
        let mut early = ask(&mut app, &asked);
        app.update();
        app.update();
        assert!(early.try_recv().is_err());

        // the flags are read: the waiting request is answered in the order asked, a name the
        // client doesn't read is off, and nothing is left waiting
        app.world_mut()
            .insert_resource(settled_flags(&format!("-*,{known}:tips")));
        app.update();
        let forced = FeatureFlag {
            name: known.to_owned(),
            on: true,
            variant: Some(FeatureFlagVariant {
                name: "tips".to_owned(),
                enabled: true,
                payload: None,
            }),
        };
        assert_eq!(
            early.try_recv().ok(),
            Some(vec![off("not-a-flag"), forced.clone()])
        );
        assert!(app.world().resource::<WaitingForFlags>().0.is_empty());

        // once read, a request is answered on the frame it comes in
        let mut late = ask(&mut app, &[known]);
        app.update();
        assert_eq!(late.try_recv().ok(), Some(vec![forced]));
    }
}
