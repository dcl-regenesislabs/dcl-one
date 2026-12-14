use crate::{
    badges::report_badge_events, crash::refresh_crash_snapshot, frame::FrameMetricPlugin,
    in_world::report_in_world, loading::report_loading_screen,
    primary_player_parcel_position::report_parcel_changes, reactions::ReactionReportsPlugin,
    segment_system::SegmentMetricPlugin, startup::report_startup,
};
use bevy::prelude::*;
use common::runtime_analytics::{AvatarLoadReport, LoadingEvent};
use common::structs::{
    EngineMovementControl, PlayerEmoteTriggered, PlayerParcelChanged, PlayerReacted,
    PlayerTeleported,
};
pub struct MetricsPlugin;

impl Plugin for MetricsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((FrameMetricPlugin, SegmentMetricPlugin));
        // written by restricted_actions, avatar and scene_runner; registered here too so the readers
        // never depend on them
        app.add_event::<LoadingEvent>();
        app.add_event::<PlayerEmoteTriggered>();
        app.add_event::<PlayerReacted>();
        app.add_event::<PlayerTeleported>();
        app.add_event::<PlayerParcelChanged>();
        // read by `report_in_world`; the input crate initialises it too
        app.init_resource::<EngineMovementControl>();
        crate::runtime::add_runtime_reader(app);
        app.add_event::<AvatarLoadReport>();
        app.add_systems(Startup, report_startup);
        app.add_systems(
            Update,
            (
                report_parcel_changes,
                report_in_world,
                report_loading_screen,
                refresh_crash_snapshot,
                report_badge_events,
                crate::runtime::report_home,
                crate::runtime::report_avatar,
            ),
        );
        app.add_plugins((
            ReactionReportsPlugin,
            crate::page_events::PageEventsPlugin,
            crate::feature_flags::FeatureFlagsReportPlugin,
            crate::settings_snapshot::SettingsSnapshotPlugin,
        ));
    }
}
