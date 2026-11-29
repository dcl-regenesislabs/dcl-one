//! The orchestrator's side of the Pulse scene-listener grant: the control events an engine emits
//! for it. Contract: `services/catalyst/docs/comms/multiplayer-hosting-channels.md`, "Pulse grant
//! renewal".

use comms::pulse::grant::{GrantEvent, PulseListenerGrants};
use dcl_component::proto_components::pulse::SceneListenerGrant;

fn error(scene: Option<&str>, error: &str) -> serde_json::Value {
    serde_json::json!({"type": "error", "scene": scene, "error": error})
}

/// `add-scene`'s `pulseGrant`, and the event to emit for it. Ignored unless grants are required;
/// a re-sent `add-scene` without one keeps the stored grant.
pub fn add_scene_grant(
    grants: &mut PulseListenerGrants,
    scene: &str,
    grant: Option<SceneListenerGrant>,
) -> Option<serde_json::Value> {
    if !grants.is_required() {
        return None;
    }
    match grant {
        Some(grant) => {
            (!grants.set(scene, grant)).then(|| error(Some(scene), "pulse grant unreadable"))
        }
        None if !grants.has(scene) => Some(error(Some(scene), "pulse grant missing")),
        None => None,
    }
}

/// `pulse-grant-response`: stored only for a scene still hosted, when grants are required;
/// otherwise the `error` event to emit.
pub fn grant_response(
    grants: &mut PulseListenerGrants,
    scene: Option<String>,
    grant: Option<SceneListenerGrant>,
    hosted: impl Fn(&str) -> bool,
) -> Option<serde_json::Value> {
    let refusal = match (&scene, grant) {
        _ if !grants.is_required() => "pulse grant not required",
        (Some(scene), Some(grant)) if hosted(scene) => {
            if grants.set(scene, grant) {
                return None;
            }
            "pulse grant unreadable"
        }
        (Some(_), Some(_)) => "pulse grant for a scene not hosted",
        _ => "pulse grant response malformed",
    };
    Some(error(scene.as_deref(), refusal))
}

/// The `@bevy-ctl` event for `event`. A second refusal reports the scene broken.
pub fn grant_control_event(event: &GrantEvent) -> serde_json::Value {
    let (kind, scene) = match event {
        GrantEvent::Request(scene) => ("pulse-grant-request", scene),
        GrantEvent::Rejected(scene) => ("pulse-grant-rejected", scene),
        GrantEvent::Broken(scene) => ("scene-broken", scene),
    };
    serde_json::json!({"type": kind, "scene": scene})
}

/// The `starting` event: the realm and the address that signs the engine's Pulse auth chain,
/// lowercase as a grant's `Session` names it.
pub fn starting_event(realm: &str, wallet: &wallet::Wallet) -> serde_json::Value {
    serde_json::json!({
        "type": "starting",
        "realm": realm,
        "address": wallet.address().map(|address| format!("{address:#x}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_events_map_to_the_control_protocol() {
        assert_eq!(
            grant_control_event(&GrantEvent::Request("h".into())),
            serde_json::json!({"type": "pulse-grant-request", "scene": "h"})
        );
        assert_eq!(
            grant_control_event(&GrantEvent::Rejected("h".into())),
            serde_json::json!({"type": "pulse-grant-rejected", "scene": "h"})
        );
        assert_eq!(
            grant_control_event(&GrantEvent::Broken("h".into())),
            serde_json::json!({"type": "scene-broken", "scene": "h"})
        );
    }

    #[test]
    fn the_starting_address_is_the_lowercase_signing_address() {
        let mut wallet = wallet::Wallet::default();
        wallet.finalize_as_guest_with_seed([7; 32]);
        let event = starting_event("main", &wallet);
        assert_eq!(event["type"], "starting");
        assert_eq!(event["realm"], "main");
        let address = event["address"].as_str().unwrap();
        assert_eq!(address.len(), 42);
        assert!(address.starts_with("0x"));
        assert_eq!(address, address.to_ascii_lowercase());
        assert_eq!(
            address,
            format!("{:#x}", wallet.address().unwrap()),
            "the guest wallet signs its own chain"
        );
        assert!(wallet.is_guest(), "no delegation: the root address signs");
    }

    fn grant(signature: &str) -> SceneListenerGrant {
        SceneListenerGrant {
            payload: "Decentraland scene listener grant\nExpiration: 2030-01-01T00:00:00Z".into(),
            signature: signature.into(),
        }
    }

    #[test]
    fn add_scene_stores_the_grant_and_a_resend_keeps_it() {
        let mut grants = PulseListenerGrants::required();
        assert_eq!(add_scene_grant(&mut grants, "h", Some(grant("0x1"))), None);
        assert_eq!(
            add_scene_grant(&mut grants, "h", None),
            None,
            "re-sent without one"
        );
        assert_eq!(grants.listened(), Some(("h", &grant("0x1"))));
        assert_eq!(add_scene_grant(&mut grants, "h", Some(grant("0x2"))), None);
        assert_eq!(grants.listened(), Some(("h", &grant("0x2"))));
    }

    #[test]
    fn a_missing_required_grant_is_reported() {
        let mut grants = PulseListenerGrants::required();
        assert_eq!(
            add_scene_grant(&mut grants, "h", None),
            Some(
                serde_json::json!({"type": "error", "scene": "h", "error": "pulse grant missing"})
            )
        );
        assert!(!grants.has("h"));
    }

    #[test]
    fn the_control_channel_grant_is_the_proto_type() {
        let parsed: SceneListenerGrant =
            serde_json::from_value(serde_json::json!({"payload": "p", "signature": "0x1"}))
                .unwrap();
        assert_eq!(
            parsed,
            SceneListenerGrant {
                payload: "p".into(),
                signature: "0x1".into()
            }
        );
    }

    #[test]
    fn an_unreadable_grant_is_reported_and_not_stored() {
        let mut grants = PulseListenerGrants::required();
        let mut unreadable = grant("0x1");
        unreadable.payload = "grant".into();
        assert_eq!(
            add_scene_grant(&mut grants, "h", Some(unreadable.clone())),
            Some(
                serde_json::json!({"type": "error", "scene": "h", "error": "pulse grant unreadable"})
            )
        );
        assert_eq!(
            grant_response(&mut grants, Some("h".into()), Some(unreadable), |_| true),
            Some(
                serde_json::json!({"type": "error", "scene": "h", "error": "pulse grant unreadable"})
            )
        );
        assert!(!grants.has("h"));
    }

    #[test]
    fn without_the_flag_grants_are_ignored() {
        let mut grants = PulseListenerGrants::default();
        assert_eq!(add_scene_grant(&mut grants, "h", None), None);
        assert_eq!(add_scene_grant(&mut grants, "h", Some(grant("0x1"))), None);
        assert_eq!(
            grant_response(&mut grants, Some("h".into()), Some(grant("0x1")), |_| true),
            Some(
                serde_json::json!({"type": "error", "scene": "h", "error": "pulse grant not required"})
            )
        );
        assert!(!grants.has("h"));
    }

    #[test]
    fn a_response_is_stored_only_for_a_hosted_scene() {
        let mut grants = PulseListenerGrants::required();
        assert_eq!(
            grant_response(
                &mut grants,
                Some("gone".into()),
                Some(grant("0x1")),
                |scene| scene == "h",
            ),
            Some(
                serde_json::json!({"type": "error", "scene": "gone", "error": "pulse grant for a scene not hosted"})
            )
        );
        assert!(!grants.has("gone"));
        assert_eq!(
            grant_response(&mut grants, Some("h".into()), Some(grant("0x1")), |scene| {
                scene == "h"
            }),
            None
        );
        assert!(grants.has("h"));
        assert_eq!(
            grant_response(&mut grants, None, Some(grant("0x2")), |_| true),
            Some(
                serde_json::json!({"type": "error", "scene": null, "error": "pulse grant response malformed"})
            )
        );
        assert_eq!(
            grant_response(&mut grants, Some("h".into()), None, |_| true),
            Some(
                serde_json::json!({"type": "error", "scene": "h", "error": "pulse grant response malformed"})
            )
        );
        assert_eq!(grants.listened(), Some(("h", &grant("0x1"))));
    }
}
