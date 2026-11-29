//! The orchestrator's side of the Pulse scene-listener grant: the control events an engine emits
//! for it. Contract: `services/catalyst/docs/comms/multiplayer-hosting-channels.md`, "Pulse grant
//! renewal".

use comms::pulse::grant::GrantEvent;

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
}
