//! `/track <base64>`: the host page's analytics events, queued into the engine's Segment batch
//! with the common fields. The payload is one base64 token (the console splits on whitespace) of
//! a JSON array of `{ event, properties, timestamp, messageId, preAuth?, restored? }`, stamped by the page when each
//! happened.

use base64::Engine;
use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::DoAddConsoleCommand;
use serde::Deserialize;
use uuid::Uuid;

use wallet::Wallet;

use crate::{
    commerce_wire::{is_payment_alias, payment_event, payment_message_id},
    data_definition::{
        is_client_event, is_engine_only_page_event, SegmentEvent, SegmentEventCommonExplorerFields,
    },
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};

pub struct PageEventsPlugin;

impl Plugin for PageEventsPlugin {
    fn build(&self, app: &mut App) {
        app.add_console_command::<TrackCommand, _>(track_cmd);
    }
}

/// Queue analytics events from the host page: base64 of a JSON array of
/// `{event, properties, timestamp, messageId, preAuth?, restored?}`
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/track")]
struct TrackCommand {
    payload: String,
}

#[derive(Deserialize)]
struct TrackItem {
    event: String,
    properties: serde_json::Map<String, serde_json::Value>,
    timestamp: String,
    /// The page's, so a batch it sends again after a failed hand-over keeps its ids.
    #[serde(rename = "messageId", default)]
    message_id: Option<String>,
    /// The page captured this action before sign-in. This flag stays off the Segment wire.
    #[serde(rename = "preAuth", default)]
    pre_auth: bool,
    /// A replay from the page's persisted queue cannot establish deployment eligibility.
    #[serde(default)]
    restored: bool,
}

// Always an ok reply: the page takes a failed command as "the engine never got it" and re-sends
// the same batch, which would never get better.
fn track_cmd(
    mut input: ConsoleCommand<TrackCommand>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    config: Res<SegmentConfig>,
    wallet: Option<Res<Wallet>>,
) {
    if let Some(Ok(command)) = input.take() {
        match decode(&command.payload) {
            Ok(items) => {
                let count = items.len();
                for item in items {
                    if old_session(page_session(&item), &config.common().session_id).is_some()
                        && is_client_event(&item.event)
                    {
                        // A restored badge action cannot use the delegation of the next login.
                        continue;
                    }
                    // a client event goes with the chain of now, or not at all
                    let mut common = if is_client_event(&item.event) {
                        match wallet.as_ref().and_then(|w| config.client_event_common(w)) {
                            Some(common) => common,
                            None => continue,
                        }
                    } else {
                        config.common().clone()
                    };
                    attribute_page_event(&item, &mut common);
                    queue_item(&mut metrics, item, &common);
                }
                input.reply_ok(format!("queued {count}"));
            }
            Err(e) => {
                warn!("/track: {e}");
                input.reply_ok(format!("rejected: {e}"));
            }
        }
    }
}

fn queue_item(
    metrics: &mut SegmentMetricsEvents,
    mut item: TrackItem,
    common: &SegmentEventCommonExplorerFields,
) {
    if is_engine_only_page_event(&item.event) {
        return;
    }
    let message_id = if let Some(receipt) = payment_event(&item.event) {
        receipt.project(&mut item.properties);
        payment_message_id(item.message_id.as_deref())
    } else {
        if is_payment_alias(&item.event) {
            return;
        }
        item.message_id
            .unwrap_or_else(|| Uuid::new_v4().to_string())
    };
    metrics.add_event_with_id(
        SegmentEvent::Page {
            name: item.event,
            properties: item.properties,
            timestamp: item.timestamp,
        },
        common,
        message_id,
    );
}

fn page_session(item: &TrackItem) -> Option<&str> {
    item.properties.get("session_id").and_then(|v| v.as_str())
}

fn old_session<'a>(session: Option<&'a str>, current: &str) -> Option<&'a str> {
    session.filter(|session| *session != current)
}

fn attribute_page_event(item: &TrackItem, common: &mut SegmentEventCommonExplorerFields) {
    let session = page_session(item);
    let previous_session = old_session(session, &common.session_id);
    if item.restored || session.is_none() || previous_session.is_some() {
        common.dcl_dev_deployment = false;
    }
    if let Some(session) = previous_session {
        common.reset_identity();
        common.campaign_anon_user_id = None;
        common.realm = "no-realm".into();
        common.realm_name = None;
        common.position = "no-position".into();
        common.session_id = session.to_owned();
    } else if item.pre_auth {
        // These screens/actions happened before the engine knew who would sign in.
        common.reset_identity();
    }
}

fn decode(payload: &str) -> Result<Vec<TrackItem>, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|_| "not base64".to_owned())?;
    let items = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)
        .map_err(|_| "not a JSON array of events".to_owned())?;
    Ok(items
        .into_iter()
        .filter_map(|item| serde_json::from_value(item).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payment_queue_keeps_uuidv4_and_retries_replaced_ids_unchanged() {
        let valid = "5420c1a7-6e45-4408-900a-53bd4dcc2e26";
        let inputs = [
            "order-reference",
            "018d400e-dfe4-7bc0-a6c6-0083fa54d519",
            "5420c1a7-6e45-4408-100a-53bd4dcc2e26",
            valid,
        ];
        let common =
            SegmentEventCommonExplorerFields::new("engine".into(), "build".into(), None, "dev");
        let mut metrics = SegmentMetricsEvents::default();
        let now = chrono::Utc::now();
        for id in inputs {
            queue_item(
                &mut metrics,
                TrackItem {
                    event: "Shop Started Purchase".into(),
                    properties: serde_json::json!({ "payment_type": "mana" })
                        .as_object()
                        .unwrap()
                        .clone(),
                    timestamp: now.to_rfc3339(),
                    message_id: Some(id.into()),
                    pre_auth: false,
                    restored: false,
                },
                &common,
            );
        }

        let batch = metrics.next_batch("user", now);
        assert_eq!(batch.len(), inputs.len());
        assert_eq!(metrics.next_batch("user", now), batch);
        for (item, requested) in batch.iter().zip(inputs) {
            let wire: serde_json::Value = serde_json::from_str(item).unwrap();
            let actual = wire["messageId"].as_str().unwrap();
            let id = Uuid::parse_str(actual).unwrap();
            assert_eq!(id.get_version(), Some(uuid::Version::Random));
            assert_eq!(id.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(wire["anonymousId"], actual);
            assert_eq!(wire["event"], "Shop Started Purchase");
            assert_eq!(wire["properties"]["payment_type"], "mana");
            if requested == valid {
                assert_eq!(actual, requested);
            } else {
                assert_ne!(actual, requested);
            }
        }
    }

    #[test]
    fn queued_login_attempts_do_not_inherit_the_next_wallet() {
        let mut common = SegmentEventCommonExplorerFields::new(
            "engine".into(),
            "build".into(),
            Some("campaign".into()),
            "dev",
        );
        common.dcl_eth_address = "signed-in-later".into();
        common.auth_chain = Some("later-delegation".into());
        common.dcl_dev_deployment = true;
        let mut item = TrackItem {
            event: "otp_verification_success".into(),
            properties: serde_json::Map::from_iter([("session_id".into(), "engine".into())]),
            timestamp: String::new(),
            message_id: None,
            pre_auth: true,
            restored: false,
        };
        let mut otp = common.clone();
        attribute_page_event(&item, &mut otp);
        assert_eq!(otp.dcl_eth_address, crate::data_definition::UNAUTHENTICATED);
        assert!(otp.auth_chain.is_none());
        assert_eq!(otp.session_id, "engine");
        assert_eq!(otp.deployment(), Some("dcl_dev"));
        item.event = "profile_opened".into();
        item.pre_auth = false;
        item.properties
            .insert("session_id".into(), "previous".into());
        assert_eq!(
            old_session(page_session(&item), &common.session_id),
            Some("previous")
        );
        attribute_page_event(&item, &mut common);
        assert_eq!(common.session_id, "previous");
        assert_eq!(common.realm, "no-realm");
        assert_eq!(common.position, "no-position");
        assert!(common.auth_chain.is_none());
        assert!(common.campaign_anon_user_id.is_none());
        assert_eq!(common.deployment(), None);
    }

    #[test]
    fn restored_or_sessionless_hud_events_stay_out_of_qa() {
        let payload = base64::engine::general_purpose::STANDARD.encode(
            r#"[{"event":"places_section_opened","properties":{"session_id":"engine"},"timestamp":"2026-07-02T13:38:08.243Z","restored":true},{"event":"places_section_opened","properties":{},"timestamp":"2026-07-02T13:38:08.243Z"},{"event":"places_section_opened","properties":{"session_id":"engine"},"timestamp":"2026-07-02T13:38:08.243Z"}]"#,
        );
        let mut common =
            SegmentEventCommonExplorerFields::new("engine".into(), "build".into(), None, "dev");
        common.dcl_dev_deployment = true;
        let items = decode(&payload).unwrap();
        assert_eq!(items.len(), 3);
        for (item, expected) in items.into_iter().zip([None, None, Some("dcl_dev")]) {
            let mut attributed = common.clone();
            attribute_page_event(&item, &mut attributed);
            assert_eq!(attributed.deployment(), expected);
            let event = SegmentEvent::Page {
                name: item.event,
                properties: item.properties,
                timestamp: item.timestamp,
            };
            let body = crate::data_definition::build_segment_event_batch_item(
                "user".into(),
                &attributed,
                &event,
                chrono::Utc::now(),
                "id".into(),
            )
            .unwrap();
            let wire = serde_json::to_value(body).unwrap();
            assert_eq!(wire["properties"]["deployment"].as_str(), expected);
            assert!(wire.get("restored").is_none());
            assert!(wire["properties"].get("restored").is_none());
        }
    }

    #[test]
    fn delayed_startup_support_does_not_inherit_the_next_wallet() {
        let payload = base64::engine::general_purpose::STANDARD.encode(
            r#"[{"event":"open_support","preAuth":true,"properties":{"session_id":"engine"},"timestamp":"2026-07-02T13:38:08.243Z"},{"event":"open_support","properties":{"session_id":"engine"},"timestamp":"2026-07-02T13:38:09.243Z"}]"#,
        );
        let mut common =
            SegmentEventCommonExplorerFields::new("engine".into(), "build".into(), None, "dev");
        common.dcl_eth_address = "signed-in-later".into();
        common.auth_chain = Some("later-delegation".into());
        let mut metrics = SegmentMetricsEvents::default();
        for item in decode(&payload).unwrap() {
            let mut attributed = common.clone();
            attribute_page_event(&item, &mut attributed);
            queue_item(&mut metrics, item, &attributed);
        }

        let that_day = chrono::DateTime::parse_from_rfc3339("2026-07-02T14:00:00Z")
            .unwrap()
            .to_utc();
        let events: Vec<serde_json::Value> = metrics
            .next_batch("user", that_day)
            .iter()
            .map(|wire| serde_json::from_str(wire).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0]["properties"]["dcl_eth_address"],
            crate::data_definition::UNAUTHENTICATED
        );
        assert_eq!(
            events[1]["properties"]["dcl_eth_address"],
            "signed-in-later"
        );
        for event in events {
            assert_eq!(event["event"], "open_support");
            assert!(event.get("preAuth").is_none());
            assert!(event["properties"].get("preAuth").is_none());
            assert!(event["context"].get("auth_chain").is_none());
        }
    }

    #[test]
    fn page_cannot_queue_engine_observed_badge_events() {
        let mut common =
            SegmentEventCommonExplorerFields::new("engine".into(), "build".into(), None, "dev");
        common.dcl_eth_address = "signed-in".into();
        common.auth_chain = Some("delegation".into());
        let mut metrics = SegmentMetricsEvents::default();
        let now = chrono::Utc::now();
        for event in [
            "used_emote",
            "move_to_parcel",
            "walked_distance",
            "vertical_height_reached",
        ] {
            queue_item(
                &mut metrics,
                TrackItem {
                    event: event.into(),
                    properties: Default::default(),
                    timestamp: now.to_rfc3339(),
                    message_id: None,
                    pre_auth: false,
                    restored: false,
                },
                &common,
            );
        }
        assert!(metrics.next_batch("user", now).is_empty());
    }

    #[test]
    fn malformed_receipts_are_discarded_without_losing_other_delayed_events() {
        let payload = base64::engine::general_purpose::STANDARD.encode(
            r#"[{"event":"Shop Started Purchase","properties":["private"],"timestamp":"2026-07-02T13:38:08.243Z"},{"event":"Shop--Started_PURCHASE ","properties":{"wallet":"private"},"timestamp":"2026-07-02T13:38:08.243Z"},{"event":"donation_ended","properties":{"outcome":"sent","email":"private"},"timestamp":"2026-07-02T13:38:08.243Z"},{"event":"Screen Viewed","properties":{"screen_name":"LOBBY"},"timestamp":"2026-07-02T13:38:08.243Z"}]"#,
        );
        let common =
            SegmentEventCommonExplorerFields::new("engine".into(), "build".into(), None, "dev");
        let mut metrics = SegmentMetricsEvents::default();
        for item in decode(&payload).unwrap() {
            queue_item(&mut metrics, item, &common);
        }
        let now = chrono::DateTime::parse_from_rfc3339("2026-07-02T14:00:00Z")
            .unwrap()
            .to_utc();
        let events: Vec<serde_json::Value> = metrics
            .next_batch("user", now)
            .iter()
            .map(|wire| serde_json::from_str(wire).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["event"], "donation_ended");
        assert_eq!(events[0]["properties"]["outcome"], "sent");
        assert!(events[0]["properties"].get("email").is_none());
        assert!(events[0].get("userId").is_none());
        assert_eq!(events[1]["event"], "Screen Viewed");
        assert_eq!(events[1]["userId"], "user");
    }

    // The payload exactly as react-web/src/lib/analytics.ts encodes it, and the batch item
    // Segment receives for it: the page's time and messageId, the common fields, the event's own
    // on top (its session over the engine's).
    #[test]
    fn a_page_event_keeps_its_time_and_id_and_gets_the_common_fields() {
        let payload = base64::engine::general_purpose::STANDARD.encode(
            r#"[{"event":"Screen Viewed","properties":{"screen_name":"LOBBY","session_id":"page"},"timestamp":"2026-07-02T13:38:08.243Z","messageId":"m-page"}]"#,
        );
        let items = decode(&payload).unwrap();
        assert_eq!(items.len(), 1);
        let item = items.into_iter().next().unwrap();
        let common = SegmentEventCommonExplorerFields::new(
            "engine".into(),
            "1.0.0".into(),
            Some("landing-visitor".into()),
            "dev",
        );
        let mut metrics = SegmentMetricsEvents::default();
        queue_item(&mut metrics, item, &common);
        // built the day it happened: a page event is pruned by its own time
        let that_day = chrono::DateTime::parse_from_rfc3339("2026-07-02T14:00:00Z")
            .unwrap()
            .to_utc();
        let batch = metrics.next_batch("user", that_day);
        let json: serde_json::Value = serde_json::from_str(&batch[0]).unwrap();
        assert_eq!(json["event"], "Screen Viewed");
        assert_eq!(json["timestamp"], "2026-07-02T13:38:08.243Z");
        assert_eq!(json["messageId"], "m-page");
        assert_eq!(json["properties"]["screen_name"], "LOBBY");
        assert_eq!(json["properties"]["session_id"], "page");
        assert_eq!(
            json["properties"]["campaign_anon_user_id"],
            "landing-visitor"
        );
        assert!(json["properties"]["dcl_renderer_type"]
            .as_str()
            .is_some_and(|t| t.starts_with("dao-bevy-")));

        assert!(decode("not base64!").is_err());
        assert!(decode(&base64::engine::general_purpose::STANDARD.encode("{}")).is_err());
    }
}
