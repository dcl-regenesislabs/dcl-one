use bevy::prelude::*;
use common::runtime_analytics::{MediaSourceType, RuntimeAnalytics};
use serde_json::{json, Value};

use crate::{
    data_definition::SegmentEvent,
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};

pub(crate) fn report(
    mut events: EventReader<RuntimeAnalytics>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
) {
    for event in events.read() {
        metrics.add_event(SegmentEvent::Runtime(event.clone()), config.common());
    }
}

pub(crate) fn name_and_properties(event: &RuntimeAnalytics) -> (&'static str, Value) {
    match event {
        RuntimeAnalytics::NearbyVoicePtt => ("nearby_voice_speak_ptt", json!({})),
        RuntimeAnalytics::HomePositionSet { home } => {
            let (world, coordinates) = home
                .as_ref()
                .map(|(realm, location)| {
                    // Private server URLs are never included in the world-name property.
                    let world = if realm.ends_with(".eth") && !realm.contains('/') {
                        realm.as_str()
                    } else {
                        ""
                    };
                    (world, *location)
                })
                .unwrap_or_default();
            (
                "home_position_set",
                json!({
                    "is_home_set": home.is_some(),
                    "coordinates": format!("({}, {})", coordinates.x, coordinates.y),
                    "world_name": world,
                }),
            )
        }
        RuntimeAnalytics::MediaStreamOpened { video, source_type } => (
            "media_stream_opened",
            json!({
                "media_kind": if *video { "video" } else { "audio" },
                "source_type": match source_type {
                    MediaSourceType::Http => "http",
                    MediaSourceType::Https => "https",
                    MediaSourceType::SceneContent => "scene_content",
                    MediaSourceType::Other => "other",
                },
            }),
        ),
        RuntimeAnalytics::SceneLoadFinished {
            scene_hash,
            elapsed,
            success,
        } => (
            "Explorer Scene Load Times",
            json!({ "scene_hash": scene_hash, "elapsed": elapsed.as_secs_f64(), "success": success }),
        ),
        RuntimeAnalytics::TeleportFinished {
            source,
            destination,
            elapsed,
        } => (
            "teleport_operation_duration",
            json!({
                "source": format!("({}, {})", source.x, source.y),
                "destination": format!("({}, {})", destination.x, destination.y),
                "loading_time": elapsed.as_secs_f64(),
            }),
        ),
        RuntimeAnalytics::RealmChangeFailed => (
            "loading_error",
            json!({ "type": "teleportation", "message": "realm_change_failed" }),
        ),
        RuntimeAnalytics::ProfileFetched {
            compact,
            elapsed,
            found,
        } => (
            if *found {
                "profile_retrieved"
            } else {
                "profile_retrieval_failed"
            },
            json!({
                "tier": if *compact { "compact" } else { "full" },
                "duration": elapsed.as_millis(),
            }),
        ),
        RuntimeAnalytics::SceneEntitiesRetrieved {
            count,
            failed_count,
            elapsed,
            success,
        }
        | RuntimeAnalytics::AvatarAttachmentRetrieved {
            count,
            failed_count,
            elapsed,
            success,
        } => (
            if matches!(event, RuntimeAnalytics::SceneEntitiesRetrieved { .. }) {
                "scene_entities_retrieved"
            } else {
                "avatar_attachment_retrieved"
            },
            json!({
                "duration": elapsed.as_millis(),
                "count": count,
                "failed_count": failed_count,
                "success": success,
            }),
        ),
        RuntimeAnalytics::AvatarResolved {
            wearables_count,
            visible_wearables_count,
            wearables_resolved,
            instantiated,
        } => (
            "avatar_resolved",
            json!({
                "wearables_count": wearables_count,
                "visible_wearables_count": visible_wearables_count,
                "wearables_resolution_duration": wearables_resolved.as_millis(),
                "instantiation_duration": instantiated.as_millis(),
                "total_duration": (*wearables_resolved + *instantiated).as_millis(),
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn engine_measurements_keep_units_and_omit_sensitive_fields() {
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::MediaStreamOpened {
                video: false,
                source_type: MediaSourceType::Https,
            }),
            (
                "media_stream_opened",
                json!({ "media_kind": "audio", "source_type": "https" })
            )
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::ProfileFetched {
                compact: true,
                elapsed: Duration::from_millis(17),
                found: false,
            }),
            (
                "profile_retrieval_failed",
                json!({ "tier": "compact", "duration": 17 })
            )
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::SceneLoadFinished {
                scene_hash: "bafk".into(),
                elapsed: Duration::from_millis(250),
                success: true,
            }),
            (
                "Explorer Scene Load Times",
                json!({ "scene_hash": "bafk", "elapsed": 0.25, "success": true })
            )
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::SceneEntitiesRetrieved {
                count: 10,
                failed_count: 2,
                elapsed: Duration::from_millis(123),
                success: true,
            }),
            (
                "scene_entities_retrieved",
                json!({ "count": 10, "failed_count": 2, "duration": 123, "success": true })
            )
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::TeleportFinished {
                source: IVec2::new(-1, 2),
                destination: IVec2::new(3, -4),
                elapsed: Duration::from_millis(1250),
            }),
            (
                "teleport_operation_duration",
                json!({ "source": "(-1, 2)", "destination": "(3, -4)", "loading_time": 1.25 })
            )
        );
    }
}
