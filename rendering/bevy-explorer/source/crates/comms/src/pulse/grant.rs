//! The scene-listener grant an orchestrated listener carries in its Pulse handshake: when it may
//! dial, when to ask for a new one, and what a refusal means. Pure state, no Bevy systems.
//! Contract: `services/catalyst/docs/comms/multiplayer-hosting-channels.md`, "Pulse grant
//! renewal" and "Pulse scene-listener grant".

use std::collections::BTreeMap;

use bevy::prelude::Resource;
use dcl_component::proto_components::pulse;

/// Ask for a new grant when the current one expires within this.
pub(crate) const RENEW_WITHIN_MS: i64 = 5 * 60 * 1000;
/// At most one request per scene in this many seconds, unless a refusal asks.
pub(crate) const REQUEST_THROTTLE_SECS: f64 = 30.0;

/// A grant's `Expiration` in unix milliseconds; `None` when the payload has no readable one.
pub(crate) fn expires_at_ms(grant: &pulse::SceneListenerGrant) -> Option<i64> {
    let value = grant
        .payload
        .split('\n')
        .find_map(|line| line.strip_prefix("Expiration: "))?;
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// What the supervisor must be told, by scene hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantEvent {
    /// Send a new grant for this scene.
    Request(String),
    /// Pulse refused this scene's grant; it is discarded.
    Rejected(String),
    /// A fresh grant was refused too: the scene cannot listen.
    Broken(String),
}

#[derive(Default)]
struct Slot {
    grant: Option<pulse::SceneListenerGrant>,
    /// Pulse refused this scene's grant since it last accepted one.
    refused: bool,
    /// The replacement was refused too and the scene reported broken: no more requests.
    broken: bool,
    last_request_at: Option<f64>,
}

/// The grants an engine's Pulse listener may carry, by scene hash. One handshake carries one
/// grant, so the listener observes only the first scene holding one (a scene pod hosts one).
#[derive(Resource, Default)]
pub struct PulseListenerGrants {
    /// Set by `--require-pulse-grant`: without a grant no listener session opens.
    required: bool,
    slots: BTreeMap<String, Slot>,
    events: Vec<GrantEvent>,
}

impl PulseListenerGrants {
    /// Grants a listener cannot open a session without.
    pub fn required() -> Self {
        Self {
            required: true,
            ..Self::default()
        }
    }

    pub fn is_required(&self) -> bool {
        self.required
    }

    /// Stores a new grant for `scene`; the session open at the time keeps the one it has. A grant
    /// whose `Expiration` cannot be read is refused, and `false` returned.
    pub fn set(&mut self, scene: &str, grant: pulse::SceneListenerGrant) -> bool {
        if expires_at_ms(&grant).is_none() {
            return false;
        }
        let slot = self.slots.entry(scene.to_owned()).or_default();
        slot.grant = Some(grant);
        slot.broken = false;
        true
    }

    pub fn remove(&mut self, scene: &str) {
        self.slots.remove(scene);
    }

    pub fn has(&self, scene: &str) -> bool {
        self.slots
            .get(scene)
            .is_some_and(|slot| slot.grant.is_some())
    }

    /// The scene the listener observes, and its grant.
    pub fn listened(&self) -> Option<(&str, &pulse::SceneListenerGrant)> {
        self.slots
            .iter()
            .find_map(|(scene, slot)| Some((scene.as_str(), slot.grant.as_ref()?)))
    }

    pub fn drain_events(&mut self) -> Vec<GrantEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    /// Whether a listener session may open now. A grant expiring within [`RENEW_WITHIN_MS`]
    /// asks for a new one; an expired one waits for it.
    pub(crate) fn ready_to_dial(&mut self, now_ms: i64, now: f64) -> bool {
        let Some((_, grant)) = self.listened() else {
            return !self.required;
        };
        let expires_at = expires_at_ms(grant).unwrap_or(i64::MIN);
        self.renew_if_due(now_ms, now);
        expires_at > now_ms
    }

    /// Asks for a new grant once the listened one expires within [`RENEW_WITHIN_MS`].
    pub(crate) fn renew_if_due(&mut self, now_ms: i64, now: f64) {
        let Some((scene, grant)) = self.listened() else {
            return;
        };
        let expires_at = expires_at_ms(grant).unwrap_or(i64::MIN);
        if expires_at.saturating_sub(now_ms) < RENEW_WITHIN_MS {
            let scene = scene.to_owned();
            self.request(&scene, now, false);
        }
    }

    /// Keeps asking, every [`REQUEST_THROTTLE_SECS`], for the grant of a required scene whose
    /// grant was refused and not yet replaced, so a lost response does not leave it waiting.
    pub(crate) fn poll(&mut self, now: f64) {
        if !self.required {
            return;
        }
        let waiting: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, slot)| slot.refused && !slot.broken && slot.grant.is_none())
            .map(|(scene, _)| scene.clone())
            .collect();
        for scene in waiting {
            self.request(&scene, now, false);
        }
    }

    /// Pulse accepted a handshake carrying `scene`'s grant.
    pub(crate) fn on_accepted(&mut self, scene: &str) {
        if let Some(slot) = self.slots.get_mut(scene) {
            slot.refused = false;
        }
    }

    /// Pulse refused the grant of `scene` carrying `signature` (disconnect 20). That grant is
    /// discarded; one that replaced it meanwhile is kept and tried next. A new one is asked for,
    /// unless this was already the replacement for a refused one.
    pub(crate) fn on_refused(&mut self, scene: &str, signature: &str, now: f64) {
        let Some(slot) = self.slots.get_mut(scene) else {
            return;
        };
        if slot
            .grant
            .as_ref()
            .is_some_and(|grant| grant.signature == signature)
        {
            slot.grant = None;
        }
        if slot.refused {
            slot.broken = true;
            self.events.push(GrantEvent::Broken(scene.to_owned()));
            return;
        }
        slot.refused = true;
        let replaced = slot.grant.is_some();
        self.events.push(GrantEvent::Rejected(scene.to_owned()));
        if !replaced {
            self.request(scene, now, true);
        }
    }

    fn request(&mut self, scene: &str, now: f64, force: bool) {
        let Some(slot) = self.slots.get_mut(scene) else {
            return;
        };
        let due = force
            || slot
                .last_request_at
                .is_none_or(|last| now - last >= REQUEST_THROTTLE_SECS);
        if due {
            slot.last_request_at = Some(now);
            self.events.push(GrantEvent::Request(scene.to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_MS: i64 = 1_800_000_000_000;

    fn grant(expires_at_ms: i64) -> pulse::SceneListenerGrant {
        let expiration = chrono::DateTime::from_timestamp_millis(expires_at_ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        pulse::SceneListenerGrant {
            payload: format!(
                "Decentraland scene listener grant\nVersion: 1\nRealm: r\nSceneId: s\nSession: 0x0000000000000000000000000000000000000001\nRects: 0,0,0,0\nExpiration: {expiration}"
            ),
            signature: "0x00".into(),
        }
    }

    #[test]
    fn a_required_listener_waits_for_a_grant() {
        let mut grants = PulseListenerGrants::required();
        assert!(!grants.ready_to_dial(NOW_MS, 0.0));
        grants.set("scene", grant(NOW_MS + 3_600_000));
        assert!(grants.ready_to_dial(NOW_MS, 0.0));
        assert!(grants.drain_events().is_empty());
        assert!(PulseListenerGrants::default().ready_to_dial(NOW_MS, 0.0));
    }

    #[test]
    fn a_grant_near_expiry_asks_for_a_new_one_at_most_every_30_s() {
        let mut grants = PulseListenerGrants::required();
        grants.set("scene", grant(NOW_MS + 60_000));
        assert!(grants.ready_to_dial(NOW_MS, 0.0));
        assert!(grants.ready_to_dial(NOW_MS, 10.0));
        assert_eq!(grants.drain_events(), [GrantEvent::Request("scene".into())]);
        grants.ready_to_dial(NOW_MS, 31.0);
        assert_eq!(grants.drain_events(), [GrantEvent::Request("scene".into())]);
    }

    #[test]
    fn an_expired_grant_does_not_dial() {
        let mut grants = PulseListenerGrants::required();
        grants.set("scene", grant(NOW_MS - 1));
        assert!(!grants.ready_to_dial(NOW_MS, 0.0));
        assert_eq!(grants.drain_events(), [GrantEvent::Request("scene".into())]);
    }

    #[test]
    fn a_refusal_discards_the_grant_and_a_second_one_breaks_the_scene() {
        let mut grants = PulseListenerGrants::required();
        grants.set("scene", grant(NOW_MS + 3_600_000));
        grants.on_refused("scene", "0x00", 0.0);
        assert!(!grants.has("scene"));
        assert!(!grants.ready_to_dial(NOW_MS, 1.0));
        assert_eq!(
            grants.drain_events(),
            [
                GrantEvent::Rejected("scene".into()),
                GrantEvent::Request("scene".into())
            ]
        );
        grants.set("scene", grant(NOW_MS + 3_600_000));
        grants.on_refused("scene", "0x00", 2.0);
        assert_eq!(grants.drain_events(), [GrantEvent::Broken("scene".into())]);
    }

    #[test]
    fn an_accepted_grant_clears_the_refusal() {
        let mut grants = PulseListenerGrants::required();
        grants.set("scene", grant(NOW_MS + 3_600_000));
        grants.on_refused("scene", "0x00", 0.0);
        grants.set("scene", grant(NOW_MS + 3_600_000));
        grants.on_accepted("scene");
        grants.drain_events();
        grants.on_refused("scene", "0x00", 100.0);
        assert_eq!(
            grants.drain_events(),
            [
                GrantEvent::Rejected("scene".into()),
                GrantEvent::Request("scene".into())
            ]
        );
    }

    #[test]
    fn the_first_granted_scene_is_listened() {
        let mut grants = PulseListenerGrants::required();
        grants.set("b", grant(NOW_MS + 3_600_000));
        grants.set("a", grant(NOW_MS + 3_600_000));
        assert_eq!(grants.listened().map(|(scene, _)| scene), Some("a"));
        grants.remove("a");
        assert_eq!(grants.listened().map(|(scene, _)| scene), Some("b"));
        assert_eq!(expires_at_ms(&grant(NOW_MS)), Some(NOW_MS - NOW_MS % 1000));
    }

    #[test]
    fn a_refused_scene_keeps_asking_until_a_grant_arrives() {
        let mut grants = PulseListenerGrants::required();
        grants.set("scene", grant(NOW_MS + 3_600_000));
        grants.on_refused("scene", "0x00", 0.0);
        grants.drain_events();
        grants.poll(10.0);
        assert!(grants.drain_events().is_empty(), "throttled");
        grants.poll(30.0);
        assert_eq!(grants.drain_events(), [GrantEvent::Request("scene".into())]);
        grants.poll(61.0);
        assert_eq!(grants.drain_events(), [GrantEvent::Request("scene".into())]);
        grants.set("scene", grant(NOW_MS + 3_600_000));
        grants.poll(200.0);
        assert!(grants.drain_events().is_empty(), "a grant arrived");

        // nothing more once the scene is reported broken
        grants.on_refused("scene", "0x00", 300.0);
        assert_eq!(grants.drain_events(), [GrantEvent::Broken("scene".into())]);
        grants.poll(400.0);
        assert!(grants.drain_events().is_empty());

        let mut optional = PulseListenerGrants::default();
        optional.set("scene", grant(NOW_MS + 3_600_000));
        optional.on_refused("scene", "0x00", 0.0);
        optional.drain_events();
        optional.poll(100.0);
        assert!(
            optional.drain_events().is_empty(),
            "only a required listener polls"
        );
    }

    #[test]
    fn an_unreadable_expiration_is_not_stored() {
        let mut grants = PulseListenerGrants::required();
        let mut unreadable = grant(NOW_MS + 3_600_000);
        unreadable.payload = unreadable
            .payload
            .replace("Expiration: ", "Expiration: soon ");
        assert!(!grants.set("scene", unreadable));
        assert!(!grants.has("scene"));
    }

    #[test]
    fn a_renewal_that_arrived_mid_handshake_survives_the_refusal() {
        let mut grants = PulseListenerGrants::required();
        grants.set("scene", grant(NOW_MS + 3_600_000));
        let mut renewal = grant(NOW_MS + 3_600_000);
        renewal.signature = "0x01".into();
        grants.set("scene", renewal.clone());
        grants.on_refused("scene", "0x00", 0.0);
        assert_eq!(grants.listened(), Some(("scene", &renewal)));
        assert_eq!(
            grants.drain_events(),
            [GrantEvent::Rejected("scene".into())]
        );
        grants.on_refused("scene", "0x01", 1.0);
        assert!(!grants.has("scene"));
        assert_eq!(grants.drain_events(), [GrantEvent::Broken("scene".into())]);
    }
}
