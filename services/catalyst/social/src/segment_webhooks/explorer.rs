//! Explorer event ingestion: Segment signature, context parsing, login-chain
//! verification, event persistence and delay metrics. Login events have no
//! onboarding side effects.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::store::{ClientEventRow, insert_client_event};
use super::{Settings, SharedState, gate, identity, object, parse_time, refused, reply, text};
use crate::auth::{AuthChain, AuthLinkType, is_eth_address, parse_ephemeral_payload};

const LOGGED_IN: &str = "logged_in";
const LOGGED_IN_CACHED: &str = "logged_in_cached";

/// The explorer event ids and the stored sub-types (`Events.SubType.Client`).
const SUB_TYPES: [(&str, &str); 7] = [
    ("move_to_parcel", "move-to-parcel"),
    ("used_emote", "used-emote"),
    ("passport_opened", "passport-opened"),
    ("walked_distance", "walked-distance"),
    ("vertical_height_reached", "vertical-height-reached"),
    (LOGGED_IN, "logged-in"),
    (LOGGED_IN_CACHED, "logged-in-cached"),
];

pub(super) async fn forward(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = gate(&state, &headers, &body) {
        return response;
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return refused(StatusCode::BAD_REQUEST, "Invalid event");
    };
    let Some(parsed) = parse_client_event(&event, &state.settings) else {
        tracing::warn!(key = ?event.get("messageId"), "Segment explorer event: invalid event");
        return refused(StatusCode::BAD_REQUEST, "Invalid event");
    };
    if !auth_chain_is_valid(parsed.auth_chain.as_ref(), &parsed.row.address) {
        tracing::warn!(
            address = parsed.row.address,
            key = parsed.row.key,
            "Segment explorer event: invalid auth chain"
        );
        return refused(StatusCode::UNAUTHORIZED, "Invalid AuthChain");
    }
    if let Err(error) = insert_client_event(&state.pool, &parsed.row).await {
        tracing::error!(%error, key = parsed.row.key, "Segment explorer event: insert failed");
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    }
    let row = &parsed.row;
    if row.reported_at < row.received_at {
        let sub_type = row.sub_type;
        let explorer_to_segment =
            crate::casts::approx_f64((row.received_at - row.reported_at).num_milliseconds())
                / 1000.0;
        let segment_to_webhook =
            crate::casts::approx_f64((chrono::Utc::now() - row.received_at).num_milliseconds())
                / 1000.0;
        dcl_metrics::counter!("handled_explorer_events_count", "event_type" => sub_type)
            .increment(1);
        dcl_metrics::histogram!("explorer_segment_event_delay_in_seconds", "event_type" => sub_type)
            .record(explorer_to_segment);
        dcl_metrics::histogram!("segment_webhook_event_delay_in_seconds", "event_type" => sub_type)
            .record(segment_to_webhook);
    }
    reply(StatusCode::OK, json!({ "ok": true }))
}

struct Parsed {
    row: ClientEventRow,
    /// `None` when `context.auth_chain` parses as JSON but not as a chain.
    auth_chain: Option<AuthChain>,
}

/// `parseExplorerClientEvent` (`event-parser.ts:333-450`): `None` is the 400.
fn parse_client_event(event: &Value, settings: &Settings) -> Option<Parsed> {
    let name = text(event, "event")?;
    let context = event.get("context")?;
    context.as_object()?;
    let address = text(context, "dcl_eth_address").filter(|a| *a != "NOT CONFIGURED")?;
    if !validate_context(event, context, address, settings) {
        tracing::warn!(key = ?event.get("messageId"), "Invalid explorer context, discarding event");
        return None;
    }
    let (_, sub_type) = SUB_TYPES
        .iter()
        .find(|(id, _)| name.eq_ignore_ascii_case(id))?;
    let chain_json: Value = serde_json::from_str(context.get("auth_chain")?.as_str()?).ok()?;
    let auth_chain = serde_json::from_value::<AuthChain>(chain_json).ok();
    let received_at = parse_time(event.get("receivedAt"))?;
    let reported_at = parse_time(event.get("timestamp"))?;
    let key = identity(event, "messageId")?.to_string();
    let properties = event.get("properties");
    let metadata = match *sub_type {
        "move-to-parcel" => {
            let p = properties?;
            json!({ "parcel": object(&[
                ("isEmptyParcel", p.get("is_empty_parcel")),
                ("newParcel", p.get("new_parcel")),
                ("oldParcel", p.get("old_parcel")),
                ("sceneHash", p.get("scene_hash")),
            ]) })
        }
        "used-emote" => {
            let p = properties?;
            json!({ "emote": object(&[
                ("emoteIndex", p.get("emote_index")),
                ("isBase", p.get("is_base")),
                ("itemId", p.get("item_id")),
                ("source", p.get("source")),
            ]) })
        }
        "passport-opened" => {
            json!({ "passport": object(&[("receiver", properties?.get("receiver_id"))]) })
        }
        "walked-distance" => {
            let p = properties?;
            object(&[
                ("distance", p.get("distance")),
                ("stepCount", p.get("step_count")),
            ])
        }
        "vertical-height-reached" => object(&[("height", properties?.get("height"))]),
        _ => object(&[("contextRuntime", context.get("runtime"))]),
    };
    let string = |key: &str| identity(context, key).map(str::to_string);
    Some(Parsed {
        row: ClientEventRow {
            key,
            source: "client",
            sub_type,
            address: address.to_lowercase(),
            session_id: string("session_id"),
            anonymous_id: string("launcher_anonymous_id"),
            realm: string("realm"),
            ip: string("ip"),
            reported_at,
            received_at,
            metadata,
        },
        auth_chain,
    })
}

/// `validateExplorerContext` (`event-parser.ts:181-299`) without its cluster
/// writes and the anonymous-id denylist: every check refuses only when forced.
fn validate_context(event: &Value, context: &Value, address: &str, settings: &Settings) -> bool {
    let soft = || !settings.force_context_validation;
    let bevy = match text(context, "dcl_renderer_type") {
        Some("Desktop") => false,
        Some("dao-bevy-web" | "dao-bevy-windows" | "dao-bevy-macos" | "dao-bevy-linux") => true,
        _ => {
            tracing::warn!("Unknown explorer renderer");
            return soft();
        }
    };
    // Bevy's userId identifies the installation. Before recording state, forward() checks
    // that the wallet delegated to the ephemeral key. The delegation does not sign this event.
    let valid_user = if bevy {
        text(event, "userId").is_some_and(|id| uuid::Uuid::try_parse(id).is_ok())
    } else {
        match event.get("userId") {
            None | Some(Value::Null) => true,
            Some(Value::String(id)) => id.is_empty() || id.eq_ignore_ascii_case(address),
            _ => false,
        }
    };
    if !valid_user {
        tracing::warn!("Unexpected explorer userId for renderer");
        return soft();
    }
    if text(event, "type") != Some("track") {
        tracing::warn!("Invalid event type");
        return soft();
    }
    if !is_eth_address(address) {
        tracing::warn!("Invalid Ethereum address format");
        return soft();
    }
    if !chain_shape_is_valid(context, address) {
        tracing::warn!(address, "Invalid auth_chain structure or signer");
        return soft();
    }
    if let Some(reason) = settings.expected_realm.as_deref().and_then(|expected| {
        realm_context_mismatch(
            context,
            bevy,
            expected,
            settings.expected_realm_url.as_deref(),
        )
    }) {
        tracing::warn!(reason, "Unexpected explorer realm");
        return soft();
    }
    true
}

fn realm_context_mismatch(
    context: &Value,
    bevy: bool,
    expected: &str,
    expected_url: Option<&str>,
) -> Option<&'static str> {
    let realm = text(context, if bevy { "realm_name" } else { "realm" });
    if !realm.is_some_and(|name| name.eq_ignore_ascii_case(expected)) {
        return Some("name_mismatch");
    }

    let url_matches = expected_url.is_none_or(|url| {
        if bevy {
            text(context, "realm")
                .is_some_and(|root| root.trim_end_matches('/') == url.trim_end_matches('/'))
        } else {
            text(context, "realm_url") == Some(url)
        }
    });
    (!url_matches).then_some("url_mismatch")
}

/// The notifier's shape check, narrowed to the chain [`auth_chain_is_valid`]
/// takes: a JSON array of exactly two links, `[0]` the SIGNER of `address`,
/// `[1]` an ECDSA_EPHEMERAL link with a `0x` signature.
fn chain_shape_is_valid(context: &Value, address: &str) -> bool {
    let Some(chain) = context
        .get("auth_chain")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
    else {
        return false;
    };
    let Some(links) = chain.as_array().filter(|links| links.len() == 2) else {
        return false;
    };
    text(&links[0], "type") == Some("SIGNER")
        && text(&links[0], "payload").is_some_and(|p| p.eq_ignore_ascii_case(address))
        && text(&links[1], "type") == Some("ECDSA_EPHEMERAL")
        && text(&links[1], "signature").is_some_and(|s| s.starts_with("0x"))
}

/// Check the wallet owner's signature and expiry on the Explorer login delegation
/// (`[SIGNER, ECDSA_EPHEMERAL]`). The signature authorizes the ephemeral key for the login.
/// It does not bind that authorization to this event. Entity chains are excluded because
/// content servers publish them with profile and scene deployments.
fn auth_chain_is_valid(chain: Option<&AuthChain>, address: &str) -> bool {
    let Some(chain) = chain else {
        return false;
    };
    let [owner, delegation] = chain.as_slice() else {
        return false;
    };
    if owner.link_type != AuthLinkType::SIGNER
        || !owner.payload.eq_ignore_ascii_case(address)
        || delegation.link_type != AuthLinkType::EcdsaEphemeral
    {
        return false;
    }
    let Ok((_, ephemeral, _)) = parse_ephemeral_payload(&delegation.payload) else {
        return false;
    };
    crate::auth::verify_login_chain(chain, &ephemeral, None).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Wallet;

    #[test]
    fn strict_context_understands_bevy_visitor_identity_and_realm_fields() {
        let (owner, mut context) = signed_context();
        let settings = Settings {
            force_context_validation: true,
            expected_realm: Some("main".into()),
            expected_realm_url: Some("https://realm.example".into()),
            ..Default::default()
        };
        context["dcl_renderer_type"] = json!("dao-bevy-web");
        context["realm_name"] = json!("main");
        context["realm"] = json!("https://realm.example/");
        let event = json!({"userId": "f83d3fbb-79be-46c3-85ce-bc05b4dc4a32", "type": "track"});
        assert!(validate_context(&event, &context, &owner, &settings));
        context["realm_name"] = json!("another");
        assert_eq!(
            realm_context_mismatch(&context, true, "main", Some("https://realm.example")),
            Some("name_mismatch")
        );
        assert!(!validate_context(&event, &context, &owner, &settings));
        context["realm_name"] = json!("main");
        context["realm"] = json!("https://other.example/");
        assert_eq!(
            realm_context_mismatch(&context, true, "main", Some("https://realm.example")),
            Some("url_mismatch")
        );
        assert!(!validate_context(&event, &context, &owner, &settings));
        context["realm"] = json!("https://realm.example/");
        let malformed = json!({"userId": "different-wallet", "type": "track"});
        assert!(!validate_context(&malformed, &context, &owner, &settings));
        context["dcl_renderer_type"] = json!("unknown");
        assert!(!validate_context(&event, &context, &owner, &settings));
    }

    /// A context signed now by a fresh owner, as the explorer's.
    fn signed_context() -> (String, Value) {
        let owner = Wallet::random().unwrap();
        let ephemeral = Wallet::random().unwrap();
        let expiration = (chrono::Utc::now() + chrono::Duration::days(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let payload = format!(
            "Decentraland Login\nEphemeral address: {}\nExpiration: {expiration}",
            ephemeral.address()
        );
        let signature = owner.sign_message(payload.as_bytes()).unwrap();
        let chain = json!([
            { "payload": owner.address(), "signature": "", "type": "SIGNER" },
            { "payload": payload, "signature": signature, "type": "ECDSA_EPHEMERAL" },
        ]);
        let context = json!({
            "dcl_eth_address": owner.address(),
            "auth_chain": chain.to_string(),
            "session_id": "s-1",
            "launcher_anonymous_id": "anon-1",
        });
        (owner.address().to_lowercase(), context)
    }

    /// The chains a content server publishes with every deployment: the
    /// owner's delegation and the entity signed by the ephemeral key, or the
    /// entity signed by the owner. Both verify as deployment chains and
    /// neither is the explorer's login chain, so both are 401.
    #[test]
    fn a_published_deployment_chain_is_refused() {
        let owner = Wallet::random().unwrap();
        let ephemeral = Wallet::random().unwrap();
        let expiration = (chrono::Utc::now() + chrono::Duration::days(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let delegation = format!(
            "Decentraland Login\nEphemeral address: {}\nExpiration: {expiration}",
            ephemeral.address()
        );
        let entity = "bafkreiexampleprofileentity";
        let signer = json!({ "payload": owner.address(), "signature": "", "type": "SIGNER" });
        let chains = [
            json!([
                signer.clone(),
                { "payload": delegation, "signature": owner.sign_message(delegation.as_bytes()).unwrap(), "type": "ECDSA_EPHEMERAL" },
                { "payload": entity, "signature": ephemeral.sign_message(entity.as_bytes()).unwrap(), "type": "ECDSA_SIGNED_ENTITY" },
            ]),
            json!([
                signer.clone(),
                { "payload": entity, "signature": owner.sign_message(entity.as_bytes()).unwrap(), "type": "ECDSA_SIGNED_ENTITY" },
            ]),
        ];
        for chain in chains {
            let parsed: AuthChain = serde_json::from_value(chain.clone()).unwrap();
            assert!(
                crate::auth::verify_auth_chain(&parsed, entity, None).is_ok(),
                "a genuine deployment chain"
            );
            assert!(!auth_chain_is_valid(Some(&parsed), &owner.address()));
        }
    }

    /// A `[SIGNER, ECDSA_EPHEMERAL]` chain whose delegation starts with
    /// `first_line`, and its owner.
    fn delegated_with(first_line: &str) -> (String, AuthChain) {
        let owner = Wallet::random().unwrap();
        let ephemeral = Wallet::random().unwrap();
        let expiration = (chrono::Utc::now() + chrono::Duration::days(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let payload = format!(
            "{first_line}\nEphemeral address: {}\nExpiration: {expiration}",
            ephemeral.address()
        );
        let chain = json!([
            { "payload": owner.address(), "signature": "", "type": "SIGNER" },
            { "payload": payload, "signature": owner.sign_message(payload.as_bytes()).unwrap(), "type": "ECDSA_EPHEMERAL" },
        ]);
        (owner.address(), serde_json::from_value(chain).unwrap())
    }

    #[test]
    fn only_a_login_delegation_proves_the_owner() {
        let (owner, chain) = delegated_with("Decentraland Login");
        assert!(auth_chain_is_valid(Some(&chain), &owner));

        let (owner, chain) = delegated_with("Decentraland Storage Delegation");
        let ephemeral = parse_ephemeral_payload(&chain[1].payload).unwrap().1;
        assert!(
            crate::auth::verify_auth_chain(&chain, &ephemeral, None).is_ok(),
            "otherwise a valid chain"
        );
        assert!(!auth_chain_is_valid(Some(&chain), &owner));
    }

    #[test]
    fn an_identity_column_past_its_bound_is_absent() {
        let long = "x".repeat(super::super::MAX_IDENTITY_BYTES + 1);
        let context = json!({ "session_id": long, "messageId": long, "realm": "main\u{1}", "ip": "10.0.0.1" });
        assert_eq!(identity(&context, "session_id"), None);
        assert_eq!(identity(&context, "messageId"), None);
        assert_eq!(
            identity(&context, "realm"),
            None,
            "a control character escapes to six bytes"
        );
        assert_eq!(identity(&context, "ip"), Some("10.0.0.1"));
    }
}
