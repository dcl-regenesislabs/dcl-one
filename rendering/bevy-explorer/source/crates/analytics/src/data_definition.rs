use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use common::runtime_analytics::RuntimeAnalytics;
use common::structs::PinnedHome;
use serde::{ser::Error as _, Serialize};

use crate::commerce_wire::{is_payment_alias, payment_event, payment_message_id};

/// The os natively; wasm32-unknown-unknown has no os name (`std::env::consts::OS` is empty).
#[cfg(not(target_arch = "wasm32"))]
const PLATFORM: &str = std::env::consts::OS;
#[cfg(target_arch = "wasm32")]
const PLATFORM: &str = "web";

/// Mobile's wallet value before a sign-in, and after a sign-out.
pub(crate) const UNAUTHENTICATED: &str = "unauthenticated";

#[derive(Serialize)]
pub struct SegmentMetricEventBody {
    #[serde(rename = "type")]
    r#type: String,
    event: String,
    #[serde(rename = "userId", skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    #[serde(rename = "anonymousId", skip_serializing_if = "Option::is_none")]
    anonymous_id: Option<String>,
    // When it happened: the page's time for a page event (which can predate the engine), the
    // queue time for the engine's own, as a batch can leave long after behind the consent gate.
    timestamp: String,
    // Minted when the event is queued (by the page for its own), so Segment drops the duplicates
    // a resent batch makes.
    #[serde(rename = "messageId")]
    message_id: String,
    properties: serde_json::Value,
    // The identity the node's client-event webhook verifies (Segment `context`).
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<SegmentEventContext>,
}

/// Segment `context`: the identity the node's client-event webhook reads (`dcl_eth_address`,
/// `auth_chain`, `realm`, `session_id`, `dcl_renderer_type`).
#[derive(Serialize)]
pub struct SegmentEventContext {
    dcl_eth_address: String,
    // Only on the events the node stores; absent for a guest, which has no delegation.
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_chain: Option<String>,
    realm: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    realm_name: Option<String>,
    session_id: String,
    dcl_renderer_type: String,
}

/// The events the node's webhook turns into client-event rows for badges.
pub(crate) const CLIENT_EVENTS: [&str; 5] = [
    "move_to_parcel",
    "used_emote",
    "passport_opened",
    "walked_distance",
    "vertical_height_reached",
];

pub(crate) fn is_client_event(name: &str) -> bool {
    CLIENT_EVENTS.iter().any(|e| e.eq_ignore_ascii_case(name))
}

// The HUD can observe a passport opening. Movement and playback badge
// events require observations from the engine.
pub(crate) fn is_engine_only_page_event(name: &str) -> bool {
    is_client_event(name) && !name.eq_ignore_ascii_case("passport_opened")
}

#[derive(Serialize, Clone)]
// Same for all events sent from the explorer
pub struct SegmentEventCommonExplorerFields {
    // User’s wallet id, even for guests.
    pub dcl_eth_address: String,
    // If the user is a guest or not.
    pub dcl_is_guest: bool,
    // Realm where the user is connected.
    pub realm: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub realm_name: Option<String>,
    // Current user position.
    pub position: String,
    // What type of client was used to render the world (Web/Native/VR)
    pub dcl_renderer_type: String,
    // Explorer’s unique session id.
    pub session_id: String,
    // Explorer’s release used.
    pub renderer_version: String,
    // `prod` or `dev`; the data stack filters on it.
    pub environment: String,
    // Eligibility is captured from the engine's launch host. Each event also checks its scene.
    #[serde(skip)]
    pub(crate) dcl_dev_deployment: bool,
    // The landing page's Segment anonymous id, handed over by the host so the warehouse joins
    // this session to the web visit that led to it (as the launcher does for the desktop client).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub campaign_anon_user_id: Option<String>,
    // A scene being developed (the sdk's or an editor's preview, a local dev server's realm), as
    // the desktop client flags it: not a visit, the warehouse filters on it.
    pub is_local_scene: bool,
    // The login's `[SIGNER, ECDSA_EPHEMERAL]` chain as JSON, for `context` only.
    #[serde(skip)]
    pub auth_chain: Option<String>,
}

impl SegmentEventCommonExplorerFields {
    pub fn new(
        session_id: String,
        version: String,
        campaign_anon_user_id: Option<String>,
        environment: &str,
    ) -> Self {
        let dcl_renderer_type = format!("dao-bevy-{PLATFORM}");

        Self {
            // mobile's values until the engine knows better
            dcl_eth_address: UNAUTHENTICATED.into(),
            dcl_is_guest: false,
            realm: "no-realm".into(),
            realm_name: None,
            position: "no-position".into(),
            dcl_renderer_type,
            session_id,
            renderer_version: version,
            environment: environment.to_owned(),
            dcl_dev_deployment: false,
            campaign_anon_user_id,
            is_local_scene: false,
            auth_chain: None,
        }
    }

    pub fn reset_identity(&mut self) {
        self.dcl_eth_address = UNAUTHENTICATED.into();
        self.dcl_is_guest = false;
        self.auth_chain = None;
    }

    pub(crate) fn deployment(&self) -> Option<&'static str> {
        (self.dcl_dev_deployment && !self.is_local_scene).then_some("dcl_dev")
    }
}

pub enum SegmentEvent {
    PerformanceMetrics(SegmentEventPerformanceMetrics),
    ExplorerError(SegmentEventExplorerError),
    ExplorerMoveToParcel(String, SegmentEventExplorerMoveToParcel),
    SystemInfoReport(SegmentEventSystemInfoReport),
    ChatMessageSent(SegmentEventChatMessageSent),
    FirstMoveInWorld(SegmentEventFirstMoveInWorld),
    TimeSpentInWorld(SegmentEventTimeSpentInWorld),
    ScreenViewed(SegmentEventScreenViewed),
    OpenCamera(SegmentEventOpenCamera),
    TakePhoto(SegmentEventTakePhoto),
    MoveToParcel(SegmentEventMoveToParcel),
    UsedEmote(SegmentEventUsedEmote),
    WalkedDistance(SegmentEventWalkedDistance),
    VerticalHeightReached(SegmentEventVerticalHeightReached),
    FeatureFlagsResolved(SegmentEventFeatureFlagsResolved),
    ReactSituation(SegmentEventReactSituation),
    ReactChatMessage {
        emoji_id: i32,
        participated: Option<bool>,
    },
    ReactionVisualization(SegmentEventReactionVisualization),
    SettingsSnapshot(SegmentEventSettingsSnapshot),
    Runtime(RuntimeAnalytics),
    HomePositionSet(Option<PinnedHome>),
    TeleportFinished {
        source: bevy::math::IVec2,
        destination: bevy::math::IVec2,
        elapsed: Duration,
    },
    AvatarResolved {
        wearables_count: usize,
        visible_wearables_count: usize,
        wearables_resolved: Duration,
        instantiated: Duration,
    },
    PointerRequests {
        avatar_attachment: bool,
        success: bool,
        batch_count: u64,
        count: usize,
        failed_count: usize,
        duration_ms: u64,
    },
    ChatBubbleVisibilityChanged(&'static str),
    QualitySettings(crate::settings_snapshot::QualitySettings),
    InitialLoading {
        state: &'static str,
        result: Option<&'static str>,
    },
    LoadingError {
        kind: &'static str,
        reason: &'static str,
    },
    /// An event the host page reports through `/track`: its name, properties and time as sent.
    Page {
        name: String,
        properties: serde_json::Map<String, serde_json::Value>,
        timestamp: String,
    },
}

impl SegmentEvent {
    /// The engine's own events by their Segment name and properties, without the common fields;
    /// `None` for a page event, which arrives named.
    pub fn name_and_properties(&self) -> Option<(String, serde_json::Value)> {
        let (name, properties) = match self {
            SegmentEvent::PerformanceMetrics(event) => {
                ("Performance Metrics", serde_json::to_value(event))
            }
            SegmentEvent::ExplorerError(event) => ("Explorer Error", serde_json::to_value(event)),
            // the parcel moved to is the batch item's `position`; the stream gets it the same way
            SegmentEvent::ExplorerMoveToParcel(current_position, event) => (
                "Explorer Move To Parcel",
                serde_json::to_value(event).map(|mut properties| {
                    properties["position"] = current_position.clone().into();
                    properties
                }),
            ),
            SegmentEvent::SystemInfoReport(event) => {
                ("system_info_report", serde_json::to_value(event))
            }
            SegmentEvent::ChatMessageSent(event) => {
                ("Chat Message Sent", serde_json::to_value(event))
            }
            SegmentEvent::FirstMoveInWorld(event) => {
                ("First Move In World", serde_json::to_value(event))
            }
            SegmentEvent::TimeSpentInWorld(event) => {
                ("time_spent_in_world", serde_json::to_value(event))
            }
            SegmentEvent::ScreenViewed(event) => ("Screen Viewed", serde_json::to_value(event)),
            SegmentEvent::OpenCamera(event) => ("open_camera", serde_json::to_value(event)),
            SegmentEvent::TakePhoto(event) => ("take_photo", serde_json::to_value(event)),
            SegmentEvent::MoveToParcel(event) => ("move_to_parcel", serde_json::to_value(event)),
            SegmentEvent::UsedEmote(event) => ("used_emote", serde_json::to_value(event)),
            SegmentEvent::WalkedDistance(event) => ("walked_distance", serde_json::to_value(event)),
            SegmentEvent::VerticalHeightReached(event) => {
                ("vertical_height_reached", serde_json::to_value(event))
            }
            SegmentEvent::FeatureFlagsResolved(event) => {
                ("Feature Flags Resolved", serde_json::to_value(event))
            }
            SegmentEvent::ReactSituation(event) => ("react_situation", serde_json::to_value(event)),
            SegmentEvent::ReactChatMessage {
                emoji_id,
                participated,
            } => {
                let mut payload = serde_json::json!({ "emoji_id": emoji_id });
                if let Some(participated) = participated {
                    payload["source"] = serde_json::json!(if *participated {
                        "participated"
                    } else {
                        "generated"
                    });
                }
                ("react_chat_message", Ok(payload))
            }
            SegmentEvent::ReactionVisualization(event) => {
                ("reaction_visualization", serde_json::to_value(event))
            }
            SegmentEvent::SettingsSnapshot(event) => {
                ("Settings Snapshot", serde_json::to_value(event))
            }
            SegmentEvent::Runtime(event) => {
                return crate::runtime::name_and_properties(event)
                    .map(|(name, properties)| (name.to_owned(), properties));
            }
            SegmentEvent::HomePositionSet(home) => {
                let (world, coordinates) = home
                    .as_ref()
                    .map(|home| {
                        let realm = home.realm.as_str();
                        // Private server URLs are never included in the world-name property.
                        let world = if realm.ends_with(".eth")
                            && realm.split('.').all(|label| {
                                !label.is_empty()
                                    && label
                                        .bytes()
                                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                            }) {
                            realm
                        } else {
                            ""
                        };
                        (world, home.location)
                    })
                    .unwrap_or_default();
                (
                    "home_position_set",
                    Ok(serde_json::json!({
                        "is_home_set": home.is_some(),
                        "coordinates": parcel_text(coordinates),
                        "world_name": world,
                    })),
                )
            }
            SegmentEvent::TeleportFinished {
                source,
                destination,
                elapsed,
            } => (
                "teleport_operation_duration",
                Ok(serde_json::json!({
                    "source": parcel_text(*source),
                    "destination": parcel_text(*destination),
                    "loading_time": elapsed.as_secs_f64(),
                })),
            ),
            SegmentEvent::AvatarResolved {
                wearables_count,
                visible_wearables_count,
                wearables_resolved,
                instantiated,
            } => (
                "avatar_resolved",
                Ok(serde_json::json!({
                    "wearables_count": wearables_count,
                    "visible_wearables_count": visible_wearables_count,
                    "wearables_resolution_duration": wearables_resolved.as_millis(),
                    "instantiation_duration": instantiated.as_millis(),
                    "total_duration": (*wearables_resolved + *instantiated).as_millis(),
                })),
            ),
            SegmentEvent::PointerRequests {
                avatar_attachment,
                success,
                batch_count,
                count,
                failed_count,
                duration_ms,
            } => (
                if *avatar_attachment {
                    "avatar_attachment_retrieved"
                } else {
                    "scene_entities_retrieved"
                },
                Ok(serde_json::json!({
                    "success": success,
                    "batch_count": batch_count,
                    "count": count,
                    "failed_count": failed_count,
                    "duration": duration_ms,
                })),
            ),
            SegmentEvent::ChatBubbleVisibilityChanged(visibility) => (
                "chat-bubbles-visibility-changed",
                Ok(serde_json::json!({ "visibility": visibility })),
            ),
            SegmentEvent::QualitySettings(report) => {
                ("quality_settings_report", serde_json::to_value(report))
            }
            SegmentEvent::InitialLoading { state, result } => {
                let mut properties = serde_json::json!({ "state": state });
                if let Some(result) = result {
                    properties["result"] = (*result).into();
                }
                ("initial_loading", Ok(properties))
            }
            SegmentEvent::LoadingError { kind, reason } => (
                "loading_error",
                Ok(serde_json::json!({ "type": kind, "message": reason })),
            ),
            SegmentEvent::Page { .. } => return None,
        };
        Some((name.to_string(), properties.unwrap()))
    }
}

#[derive(Serialize)]
pub struct SegmentEventPerformanceMetrics {
    // Total number of frames measured for this event.
    pub samples: u32,
    // Total length of the performance report.
    pub total_time: f32,
    pub snapshot_duration_seconds: f64,
    pub cpu_frame_time_sum_ms: f32,
    pub entity_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_fps: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_js_heap: Option<common::perf::JsHeapDataPoint>,
    // Amount of hiccups in 1000 frames.
    pub hiccups_in_thousand_frames: u32,
    // Total time length of hiccups measured in seconds.
    pub hiccups_time: f32,
    // CPU frames whose duration strictly exceeds the threshold.
    pub hiccup_count: u32,
    // CPU frames measured in this snapshot, including frames below the threshold.
    pub hiccup_sample_count: u32,
    // CPU frame duration threshold in milliseconds.
    pub hiccup_threshold_ms: f32,
    // Sum of the full durations of CPU hiccups in milliseconds.
    pub hiccup_time_ms: f32,
    // Sum of the milliseconds CPU hiccups spent above the threshold.
    pub hiccup_excess_time_ms: f32,
    // GPU timing metrics are present only when the renderer supplied readings.
    #[serde(flatten)]
    pub gpu: Option<SegmentGpuFrameTimes>,
    // Minimum delta (difference) between frames in milliseconds
    pub min_frame_time: f32,
    // Maximum delta (difference) between frames in milliseconds
    pub max_frame_time: f32,
    // Average delta (difference) between frames in milliseconds
    pub mean_frame_time: f32,
    // Median delta (difference) between frames in milliseconds
    pub median_frame_time: f32,
    // Percentile 1 of the delta (difference) between frames in milliseconds
    pub p1_frame_time: f32,
    // Percentile 5 of the delta (difference) between frames in milliseconds
    pub p5_frame_time: f32,
    // Percentile 10 of the delta (difference) between frames in milliseconds
    pub p10_frame_time: f32,
    // Percentile 20 of the delta (difference) between frames in milliseconds
    pub p20_frame_time: f32,
    // Percentile 50 of the delta (difference) between frames in milliseconds
    pub p50_frame_time: f32,
    // Percentile 75 of the delta (difference) between frames in milliseconds
    pub p75_frame_time: f32,
    // Percentile 80 of the delta (difference) between frames in milliseconds
    pub p80_frame_time: f32,
    // Percentile 90 of the delta (difference) between frames in milliseconds
    pub p90_frame_time: f32,
    // Percentile 95 of the delta (difference) between frames in milliseconds
    pub p95_frame_time: f32,
    // Percentile 99 of the delta (difference) between frames in milliseconds
    pub p99_frame_time: f32,
    // How many users where nearby the current user
    pub player_count: i32,
    // Javascript heap memory used by the scenes in kilo bytes
    pub used_jsheap_size: i32,
    // Memory used only by the explorer in kilo bytes
    pub memory_usage: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_memory_used_bytes: Option<u64>,
}

#[derive(Serialize)]
pub struct SegmentGpuFrameTimes {
    pub gpu_hiccup_count: u32,
    pub gpu_hiccup_sample_count: u32,
    pub gpu_hiccup_threshold_ms: f32,
    pub gpu_hiccup_time_ms: f32,
    pub gpu_hiccup_excess_time_ms: f32,
    pub gpu_min_frame_time: f32,
    pub gpu_max_frame_time: f32,
    pub gpu_mean_frame_time: f32,
    pub gpu_p1_frame_time: f32,
    pub gpu_p5_frame_time: f32,
    pub gpu_p10_frame_time: f32,
    pub gpu_p20_frame_time: f32,
    pub gpu_p50_frame_time: f32,
    pub gpu_p75_frame_time: f32,
    pub gpu_p80_frame_time: f32,
    pub gpu_p90_frame_time: f32,
    pub gpu_p95_frame_time: f32,
    pub gpu_p99_frame_time: f32,
}

/// The session's rollout flags once the read settled.
#[derive(Serialize)]
pub struct SegmentEventFeatureFlagsResolved {
    /// The flags that are on, as an `--ff` / `?ff=` value that reproduces them.
    pub feature_flags: String,
    /// The launch option's own overrides, empty without any.
    pub feature_flags_override: String,
    /// `service`, `unavailable`, `ignored` or `other-domain`.
    pub feature_flags_source: String,
}

/// The player settings that differ from their defaults.
#[derive(Serialize)]
pub struct SegmentEventSettingsSnapshot {
    /// `startup` for the session's first snapshot, `changed` for one sent after the settings
    /// changed.
    pub reason: &'static str,
    /// The number of entries in `changed`; 0 when every setting is at its default.
    pub changed_count: u32,
    /// Each changed setting by its registry name: the variant's name for a named setting, else
    /// its number.
    pub changed: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize)]
pub struct SegmentEventExplorerError {
    // Generic or Fatal.
    pub error_type: String,
    // Error description.
    pub error_message: String,
    // Error’s stack
    pub error_stack: String,
}

// TODO: maybe important what realm?
#[derive(Serialize)]
pub struct SegmentEventExplorerMoveToParcel {
    // Parcel where the user is coming from.
    pub old_parcel: String,
}

#[derive(Default, Serialize)]
pub struct SegmentEventSystemInfoReport {
    pub(crate) platform: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) operating_system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) processor_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) processor_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) graphics_device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) graphics_device_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) graphics_device_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) system_memory_size: Option<u64>,
}

// Same shape as godot's event
#[derive(Serialize)]
pub struct SegmentEventChatMessageSent {
    // Length of the message sent.
    pub length: u32,
    // Whether it is Public or Private.
    pub channel: String,
    // Whether the message typed is a command or not (if applies).
    pub is_command: bool,
    // Whether the message is Private or not.
    pub is_private: bool,
    // ID of the Community the message was sent to. Otherwise NULL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub community_id: Option<String>,
    // Whether the message contains a mention from another User (i.e. @XYZ).
    pub is_mention: bool,
    pub origin: &'static str,
    // If the user is not in world, this is the screen where the event is fired.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_name: Option<String>,
}

impl SegmentEventChatMessageSent {
    pub fn new(message: &str, is_private: bool) -> Self {
        Self {
            length: message.chars().count() as u32,
            channel: if is_private { "private" } else { "nearby" }.to_owned(),
            is_command: message.starts_with('/'),
            is_private,
            community_id: None,
            is_mention: message.contains('@'),
            origin: "chat",
            screen_name: None,
        }
    }
}

/// The first frame of a login with the player moving in world; the common fields say where.
#[derive(Serialize)]
pub struct SegmentEventFirstMoveInWorld {}

/// A chunk of time in world (`in_world.rs`), named and shaped as the desktop client's so one
/// query sums the playtime of both.
#[derive(Serialize)]
pub struct SegmentEventTimeSpentInWorld {
    pub time_spent: f32,
    pub realm_name: String,
}

/// A screen of mobile's funnel the engine shows itself (the loading screen); the page reports
/// its own with the same shape through `/track`.
#[derive(Serialize)]
pub struct SegmentEventScreenViewed {
    pub screen_name: String,
    // JSON with extra payload, in case we need to track additional metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_properties: Option<String>,
}

impl SegmentEventScreenViewed {
    pub fn new(screen_name: &str, extra: serde_json::Value) -> Self {
        Self {
            screen_name: screen_name.to_owned(),
            extra_properties: Some(extra.to_string()),
        }
    }
}

pub fn build_segment_event_batch_item(
    user_id: String,
    common: &SegmentEventCommonExplorerFields,
    event_data: &SegmentEvent,
    queued_at: DateTime<Utc>,
    message_id: String,
) -> Result<SegmentMetricEventBody, serde_json::Error> {
    let mut timestamp = queued_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let deployment = common.deployment();
    let override_position = match event_data {
        SegmentEvent::ExplorerMoveToParcel(current_position, _) => Some(current_position.clone()),
        _ => None,
    };
    let (event_name, event_properties) = match event_data {
        SegmentEvent::Page {
            name,
            properties,
            timestamp: at,
        } => {
            if is_engine_only_page_event(name) {
                return Err(serde_json::Error::custom(
                    "page cannot report this engine event",
                ));
            }
            timestamp = at.clone();
            (name.clone(), serde_json::Value::Object(properties.clone()))
        }
        event => event
            .name_and_properties()
            .ok_or_else(|| serde_json::Error::custom("engine event has no wire representation"))?,
    };

    if let Some(receipt) = payment_event(&event_name) {
        let serde_json::Value::Object(mut properties) = event_properties else {
            return Err(serde_json::Error::custom(
                "commerce event requires an object",
            ));
        };
        receipt.project(&mut properties);
        properties.extend([
            (
                "dcl_renderer_type".into(),
                common.dcl_renderer_type.clone().into(),
            ),
            (
                "renderer_version".into(),
                common.renderer_version.clone().into(),
            ),
            ("environment".into(), common.environment.clone().into()),
            ("is_local_scene".into(), common.is_local_scene.into()),
        ]);
        if let Some(deployment) = deployment {
            properties.insert("deployment".into(), deployment.into());
        }
        if !receipt.omit_platform {
            properties.insert("platform".into(), "explorer".into());
        }
        let message_id = payment_message_id(Some(&message_id));
        let timestamp = DateTime::parse_from_rfc3339(&timestamp)
            .map(|at| at.to_utc())
            .unwrap_or(queued_at)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        return Ok(SegmentMetricEventBody {
            r#type: "track".into(),
            event: event_name,
            user_id: None,
            // Segment requires an identity; payment events carry only their deduplication ID.
            anonymous_id: Some(message_id.clone()),
            timestamp,
            message_id,
            properties: serde_json::Value::Object(properties),
            context: None,
        });
    }
    if is_payment_alias(&event_name) {
        return Err(serde_json::Error::custom(
            "noncanonical commerce event name",
        ));
    }

    let mut properties = serde_json::to_value(common)?;
    // The engine owns warehouse routing fields. Segment normalizes their names for storage.
    let routing_fields = [
        "deployment",
        "environment",
        "is_local_scene",
        "renderer_version",
    ];
    for (key, value) in event_properties.as_object().unwrap() {
        if !routing_fields
            .iter()
            .any(|field| crate::normalized_wire_name(field).eq(crate::normalized_wire_name(key)))
        {
            properties[key] = value.clone();
        }
    }
    if let Some(deployment) = deployment {
        properties["deployment"] = deployment.into();
    }

    if let Some(position) = override_position {
        properties["position"] = serde_json::Value::String(position);
    }

    let context = SegmentEventContext {
        dcl_eth_address: common.dcl_eth_address.clone(),
        auth_chain: common
            .auth_chain
            .clone()
            .filter(|_| is_client_event(&event_name)),
        realm: common.realm.clone(),
        realm_name: common.realm_name.clone(),
        session_id: common.session_id.clone(),
        dcl_renderer_type: common.dcl_renderer_type.clone(),
    };

    Ok(SegmentMetricEventBody {
        r#type: "track".to_string(),
        event: event_name,
        user_id: Some(user_id),
        anonymous_id: None,
        timestamp,
        message_id,
        properties,
        context: Some(context),
    })
}

/// A parcel as `(x, y)`, which the node strips to an `x,y` pointer.
fn parcel_text(parcel: bevy::math::IVec2) -> String {
    format!("({}, {})", parcel.x, parcel.y)
}

/// `move_to_parcel`; `is_empty_scene` and `is_empty_parcel` agree, the node's traveler reads the
/// latter.
#[derive(Serialize, Debug, PartialEq)]
pub struct SegmentEventMoveToParcel {
    pub old_parcel: String,
    pub new_parcel: String,
    // The scene's entity id; null while the parcel is unresolved or empty.
    pub scene_hash: Option<String>,
    pub is_empty_scene: Option<bool>,
    pub is_empty_parcel: Option<bool>,
}

impl SegmentEventMoveToParcel {
    /// `scene`: `None` unresolved, `Some(None)` an empty parcel, `Some(Some(hash))` a scene.
    pub fn new(
        old: Option<bevy::math::IVec2>,
        new: bevy::math::IVec2,
        scene: Option<Option<String>>,
    ) -> Self {
        let empty = scene.as_ref().map(Option::is_none);
        Self {
            old_parcel: old.map_or_else(|| "(NaN, NaN)".to_owned(), parcel_text),
            new_parcel: parcel_text(new),
            scene_hash: scene.flatten(),
            is_empty_scene: empty,
            is_empty_parcel: empty,
        }
    }
}

/// `used_emote`; `name` and `emote_index` are not known here and go empty and -1.
#[derive(Serialize, Debug, PartialEq)]
pub struct SegmentEventUsedEmote {
    pub item_id: String,
    pub is_base: bool,
    pub name: String,
    pub emote_index: i32,
    pub source: String,
}

impl SegmentEventUsedEmote {
    /// `source`: `self` for the player's own (HUD, console), `scene` for a scene's.
    pub fn new(urn: &str, source: &str) -> Self {
        let on_chain = urn.starts_with("urn:") && !urn.starts_with("urn:decentraland:off-chain:");
        Self {
            item_id: urn.to_owned(),
            is_base: !on_chain,
            name: String::new(),
            emote_index: -1,
            source: source.to_owned(),
        }
    }
}

/// `walked_distance`: the steps since the last report.
#[derive(Serialize, Debug, PartialEq)]
pub struct SegmentEventWalkedDistance {
    pub step_count: u64,
}

/// `vertical_height_reached`, once per login; `height` is the elevation gain in metres, which the
/// node's vertical voyager compares with its threshold.
#[derive(Serialize, Debug, PartialEq)]
pub struct SegmentEventVerticalHeightReached {
    pub height: f32,
}

/// The local user reacted with an emoji over their avatar: `reaction_id` is the emoji's index
/// on the wire. Named and shaped as the desktop client's.
#[derive(Serialize)]
pub struct SegmentEventReactSituation {
    pub reaction_id: i32,
}

/// The "Chat Reactions" setting changed: `state` is whether reactions now show on screen.
#[derive(Serialize)]
pub struct SegmentEventReactionVisualization {
    pub state: bool,
}

/// Photo mode opened, from the key or a button.
#[derive(Serialize)]
pub struct SegmentEventOpenCamera {
    pub source: String,
}

impl SegmentEventOpenCamera {
    pub fn new(source: impl ToString) -> Self {
        Self {
            source: source.to_string(),
        }
    }
}

/// A photo was uploaded, with the people in it.
#[derive(Serialize)]
pub struct SegmentEventTakePhoto {
    #[serde(rename = "Photo UUID")]
    pub photo_uuid: String,
    #[serde(rename = "Profiles Enhanced")]
    pub profiles_enhanced: Vec<SegmentEventPhotoProfile>,
    pub source: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentEventPhotoProfile {
    pub address: String,
    pub is_emoting: bool,
}

impl SegmentEventTakePhoto {
    pub fn new(photo_uuid: String, people: &[(String, bool)], source: impl ToString) -> Self {
        Self {
            photo_uuid,
            profiles_enhanced: people
                .iter()
                .map(|(address, is_emoting)| SegmentEventPhotoProfile {
                    address: address.clone(),
                    is_emoting: *is_emoting,
                })
                .collect(),
            source: source.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::IVec2;

    fn item(common: &SegmentEventCommonExplorerFields, event: SegmentEvent) -> serde_json::Value {
        let body =
            build_segment_event_batch_item("user".into(), common, &event, Utc::now(), "m".into())
                .unwrap();
        serde_json::to_value(body).unwrap()
    }

    fn signed_in() -> SegmentEventCommonExplorerFields {
        let mut common =
            SegmentEventCommonExplorerFields::new("s-1".into(), "1.0".into(), None, "dev");
        common.dcl_eth_address = "0xabc".into();
        common.realm = "https://peer.decentraland.org/".into();
        common.auth_chain = Some(r#"[{"type":"SIGNER","payload":"0xabc","signature":""}]"#.into());
        common
    }

    #[test]
    fn page_events_cannot_claim_a_deployment() {
        let mut common = signed_in();
        common.environment = "prod".into();
        let event = SegmentEvent::Page {
            name: "places_section_opened".into(),
            properties: serde_json::Map::from_iter([
                ("deployment".into(), "dcl_dev".into()),
                ("DEPLOYMENT".into(), "dcl_dev".into()),
                ("environment".into(), "dev".into()),
                ("is_local_scene".into(), true.into()),
                ("isLocalScene".into(), true.into()),
                ("is-local-scene".into(), true.into()),
                ("rendererVersion".into(), "page override".into()),
                ("screen_name".into(), "MAP".into()),
            ]),
            timestamp: "2026-07-02T13:38:08.243Z".into(),
        };
        let wire = item(&common, event);
        assert!(wire["properties"].get("deployment").is_none());
        assert!(wire["properties"].get("DEPLOYMENT").is_none());
        assert_eq!(wire["properties"]["environment"], "prod");
        assert_eq!(wire["properties"]["is_local_scene"], false);
        assert!(wire["properties"].get("isLocalScene").is_none());
        assert!(wire["properties"].get("is-local-scene").is_none());
        assert!(wire["properties"].get("rendererVersion").is_none());
        assert_eq!(wire["properties"]["renderer_version"], "1.0");
        assert_eq!(wire["properties"]["screen_name"], "MAP");
    }

    #[test]
    fn dcl_dev_deployment_is_engine_owned_on_engine_and_page_events() {
        let mut common =
            SegmentEventCommonExplorerFields::new("s".into(), "build".into(), None, "dev");
        common.dcl_dev_deployment = true;
        let engine = item(
            &common,
            SegmentEvent::InitialLoading {
                state: "started",
                result: None,
            },
        );
        assert_eq!(engine["properties"]["deployment"], "dcl_dev");
        assert_eq!(engine["properties"]["environment"], "dev");
        assert_eq!(engine["properties"]["dcl_eth_address"], UNAUTHENTICATED);

        let page = item(
            &common,
            SegmentEvent::Page {
                name: "places_section_opened".into(),
                properties: serde_json::Map::from_iter([
                    ("deployment".into(), "other".into()),
                    ("environment".into(), "prod".into()),
                    ("is_local_scene".into(), true.into()),
                    ("renderer_version".into(), "spoofed".into()),
                ]),
                timestamp: "2026-07-02T13:38:08.243Z".into(),
            },
        );
        assert_eq!(page["properties"]["deployment"], "dcl_dev");
        assert_eq!(page["properties"]["environment"], "dev");
        assert_eq!(page["properties"]["is_local_scene"], false);
        assert_eq!(page["properties"]["renderer_version"], "build");
    }

    #[test]
    fn system_info_only_serializes_observed_platform_fields() {
        let report = SegmentEvent::SystemInfoReport(SegmentEventSystemInfoReport {
            platform: "web",
            graphics_device_type: Some("BrowserWebGpu".into()),
            ..Default::default()
        });
        assert_eq!(
            report.name_and_properties(),
            Some((
                "system_info_report".to_owned(),
                serde_json::json!({ "platform": "web", "graphics_device_type": "BrowserWebGpu" }),
            ))
        );
    }

    #[test]
    fn payment_receipts_have_only_aggregate_fields_and_event_scoped_identity() {
        let mut common = signed_in();
        common.dcl_dev_deployment = true;
        let event = SegmentEvent::Page {
            name: "Shop Completed Purchase".into(),
            properties: serde_json::json!({
                "items_count": 2, "partial": false, "item_id": "private",
                "transaction_hash": "private", "session_id": "private", "payment_type": {"private": true},
                "deployment": "other", "environment": "prod", "is_local_scene": true
            }).as_object().unwrap().clone(),
            timestamp: "2026-07-02T13:38:08.243Z".into(),
        };
        let wire = item(&common, event);
        assert!(wire.get("userId").is_none());
        assert!(wire.get("context").is_none());
        assert_eq!(wire["anonymousId"], wire["messageId"]);
        assert_eq!(wire["properties"]["items_count"], 2);
        assert_eq!(wire["properties"]["partial"], false);
        assert_eq!(wire["properties"]["deployment"], "dcl_dev");
        assert_eq!(wire["properties"]["environment"], "dev");
        assert_eq!(wire["properties"]["is_local_scene"], false);
        for key in [
            "item_id",
            "transaction_hash",
            "session_id",
            "payment_type",
            "dcl_eth_address",
            "campaign_anon_user_id",
            "realm",
            "position",
        ] {
            assert!(wire["properties"].get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn payment_receipts_reject_scalar_identifiers() {
        let event = SegmentEvent::Page {
            name: "Shop Completed Purchase".into(),
            properties: serde_json::json!({
                "items_count": "financial-identifier",
                "payment_type": "financial-identifier",
                "partial": "financial-identifier",
                "no_crypto_step": true,
                "duration_sec": -5,
                "session_id": "caller-session",
            })
            .as_object()
            .unwrap()
            .clone(),
            timestamp: "financial-identifier".into(),
        };
        let wire = item(&signed_in(), event);
        assert_eq!(wire["event"], "Shop Completed Purchase");
        assert!(wire.get("userId").is_none());
        assert!(wire.get("context").is_none());
        assert_eq!(wire["anonymousId"], wire["messageId"]);
        let id = uuid::Uuid::parse_str(wire["messageId"].as_str().unwrap()).unwrap();
        assert_eq!(id.get_version(), Some(uuid::Version::Random));
        assert!(DateTime::parse_from_rfc3339(wire["timestamp"].as_str().unwrap()).is_ok());
        assert_eq!(wire["properties"]["no_crypto_step"], true);
        for field in [
            "items_count",
            "payment_type",
            "partial",
            "duration_sec",
            "session_id",
        ] {
            assert!(wire["properties"].get(field).is_none(), "{field}");
        }
    }

    #[test]
    fn payment_aliases_cannot_be_serialized_as_identified_events() {
        for name in [
            "  shoP--completed_PURCHASE ",
            "Donation Ended",
            "shopcompletedpurchase",
        ] {
            let result = build_segment_event_batch_item(
                "user".into(),
                &signed_in(),
                &SegmentEvent::Page {
                    name: name.into(),
                    properties: serde_json::json!({ "wallet": "financial-identifier" })
                        .as_object()
                        .unwrap()
                        .clone(),
                    timestamp: "2026-07-02T13:38:08.243Z".into(),
                },
                Utc::now(),
                "private-order-id".into(),
            );
            assert!(result.is_err());
        }
    }

    #[test]
    fn shell_payment_receipts_use_the_engine_field_contract() {
        #[derive(serde::Deserialize)]
        struct Case {
            event: String,
            input: serde_json::Map<String, serde_json::Value>,
            expected: serde_json::Map<String, serde_json::Value>,
        }

        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../tests/fixtures/commerce-wire.json")).unwrap();
        let mut common = signed_in();
        common.dcl_dev_deployment = true;
        for case in cases {
            let wire = item(
                &common,
                SegmentEvent::Page {
                    name: case.event.clone(),
                    properties: case.input,
                    timestamp: "2026-07-02T13:38:08.243Z".into(),
                },
            );
            assert_eq!(wire["event"], case.event);
            assert!(wire.get("userId").is_none());
            assert!(wire.get("context").is_none());

            let mut props = wire["properties"].as_object().unwrap().clone();
            assert_eq!(
                props.remove("deployment"),
                Some("dcl_dev".into()),
                "{}",
                case.event
            );
            for key in [
                "dcl_renderer_type",
                "renderer_version",
                "environment",
                "is_local_scene",
            ] {
                props.remove(key);
            }
            if !case.event.starts_with("donation_") {
                assert_eq!(props.remove("platform"), Some("explorer".into()));
            }
            assert_eq!(props, case.expected, "{}", case.event);
        }
    }

    #[test]
    fn aggregate_receipts_preserve_supported_fields_and_page_uuid() {
        let common = signed_in();
        let message_id = "5420c1a7-6e45-4408-900a-53bd4dcc2e26";
        for (name, payload) in [
            (
                "Shop Buy Credits Failed",
                serde_json::json!({ "step": "checkout", "error_code": "http_503", "pack_usd": 5.99 }),
            ),
            (
                "Shop Buy Credits Failed",
                serde_json::json!({ "step": "payment", "error_code": "payment_failed", "pack_usd": 5.99 }),
            ),
            (
                "Shop Buy Credits Pending",
                serde_json::json!({ "step": "poll_timeout", "pack_usd": 5.99 }),
            ),
            (
                "credits_buy_fallback_web",
                serde_json::json!({ "source": "shop", "reason": "checkout_unavailable" }),
            ),
            (
                "credits_topup_retry_clicked",
                serde_json::json!({ "pack_usd": null }),
            ),
            (
                "credits_purchase_retry_clicked",
                serde_json::json!({ "checkout_source": "cart" }),
            ),
            (
                "donation_ended",
                serde_json::json!({ "outcome": "unknown", "success": false }),
            ),
        ] {
            let event = SegmentEvent::Page {
                name: name.into(),
                properties: payload.as_object().unwrap().clone(),
                timestamp: "2026-07-02T13:38:08.243Z".into(),
            };
            let wire = serde_json::to_value(
                build_segment_event_batch_item(
                    "user".into(),
                    &common,
                    &event,
                    Utc::now(),
                    message_id.into(),
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(wire["messageId"], message_id);
            assert_eq!(wire["anonymousId"], message_id);
            for (field, value) in payload.as_object().unwrap() {
                assert_eq!(wire["properties"].get(field), Some(value), "{name}.{field}");
            }
        }
    }

    // The node reads the identity from `context`; the chain rides only on the events it stores,
    // and never in `properties`, which keep their warehouse shape.
    #[test]
    fn the_context_carries_the_identity_and_the_chain_only_for_client_events() {
        let common = signed_in();
        let moved = item(
            &common,
            SegmentEvent::WalkedDistance(SegmentEventWalkedDistance { step_count: 12 }),
        );
        assert_eq!(moved["type"], "track");
        assert_eq!(moved["event"], "walked_distance");
        assert_eq!(moved["context"]["dcl_eth_address"], "0xabc");
        assert_eq!(
            moved["context"]["auth_chain"],
            common.auth_chain.clone().unwrap()
        );
        assert_eq!(moved["context"]["realm"], "https://peer.decentraland.org/");
        assert_eq!(moved["context"]["session_id"], "s-1");
        assert!(moved["context"]["dcl_renderer_type"]
            .as_str()
            .is_some_and(|t| t.starts_with("dao-bevy-")));
        assert_eq!(moved["properties"]["step_count"], 12);
        assert!(moved["properties"].get("auth_chain").is_none());
        assert_eq!(moved["properties"]["dcl_eth_address"], "0xabc");

        let page = |name: &str| SegmentEvent::Page {
            name: name.into(),
            properties: serde_json::json!({ "receiver_id": "0xdef" })
                .as_object()
                .unwrap()
                .clone(),
            timestamp: "2026-07-02T13:38:08.243Z".into(),
        };
        let passport = item(&common, page("passport_opened"));
        assert_eq!(
            passport["context"]["auth_chain"],
            moved["context"]["auth_chain"]
        );
        assert_eq!(passport["properties"]["receiver_id"], "0xdef");
        let screen = item(&common, page("Screen Viewed"));
        assert_eq!(screen["context"]["dcl_eth_address"], "0xabc");
        assert!(screen["context"].get("auth_chain").is_none());

        let mut guest = common.clone();
        guest.auth_chain = None;
        let walked = item(
            &guest,
            SegmentEvent::WalkedDistance(SegmentEventWalkedDistance { step_count: 1 }),
        );
        assert!(walked["context"].get("auth_chain").is_none());
    }

    // Parcel text the node strips to a pointer; the first parcel of a run comes from nowhere, and
    // an unresolved parcel says nothing about its scene.
    #[test]
    fn move_to_parcel_names_the_parcels_and_the_scene() {
        let common = signed_in();
        let first = item(
            &common,
            SegmentEvent::MoveToParcel(SegmentEventMoveToParcel::new(
                None,
                IVec2::new(-10, 3),
                Some(Some("bafkscene".into())),
            )),
        );
        assert_eq!(first["event"], "move_to_parcel");
        let p = &first["properties"];
        assert_eq!(p["old_parcel"], "(NaN, NaN)");
        assert_eq!(p["new_parcel"], "(-10, 3)");
        assert_eq!(p["scene_hash"], "bafkscene");
        assert_eq!(p["is_empty_scene"], false);
        assert_eq!(p["is_empty_parcel"], false);
        assert!(first["context"]["auth_chain"].is_string());

        let empty =
            SegmentEventMoveToParcel::new(Some(IVec2::new(-10, 3)), IVec2::new(-11, 3), Some(None));
        assert_eq!(empty.old_parcel, "(-10, 3)");
        assert_eq!(empty.scene_hash, None);
        assert_eq!(empty.is_empty_parcel, Some(true));
        let unknown = SegmentEventMoveToParcel::new(None, IVec2::ZERO, None);
        assert_eq!(unknown.is_empty_scene, None);
        assert_eq!(unknown.scene_hash, None);
    }

    // Base and other off-chain emotes count as base; collection emotes do not.
    #[test]
    fn used_emote_tells_base_from_on_chain() {
        let common = signed_in();
        let base = item(
            &common,
            SegmentEvent::UsedEmote(SegmentEventUsedEmote::new(
                "urn:decentraland:off-chain:base-emotes:wave",
                "self",
            )),
        );
        assert_eq!(base["event"], "used_emote");
        assert_eq!(
            base["properties"]["item_id"],
            "urn:decentraland:off-chain:base-emotes:wave"
        );
        assert_eq!(base["properties"]["is_base"], true);
        assert_eq!(base["properties"]["name"], "");
        assert_eq!(base["properties"]["emote_index"], -1);
        assert_eq!(base["properties"]["source"], "self");
        assert!(SegmentEventUsedEmote::new("wave", "scene").is_base);
        assert!(
            !SegmentEventUsedEmote::new("urn:decentraland:matic:collections-v2:0xabc:0", "scene")
                .is_base
        );

        let height = item(
            &common,
            SegmentEvent::VerticalHeightReached(SegmentEventVerticalHeightReached {
                height: 500.5,
            }),
        );
        assert_eq!(height["event"], "vertical_height_reached");
        assert_eq!(height["properties"]["height"], 500.5);
    }
}
