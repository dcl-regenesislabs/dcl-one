//! The engine's control channel (`rendering/bevy-explorer/source/src/bin/headless.rs` and
//! `multiplayer-hosting-channels.md`, "Engine control channel additions"): one JSON command per
//! stdin line, and stdout lines prefixed `@bevy-ctl `, `@scene-log ` or `@scene-stats `.
//! Everything on stdout comes from an untrusted engine.

use serde::Serialize;
use serde_json::Value;

pub const CTL_PREFIX: &str = "@bevy-ctl ";
pub const LOG_PREFIX: &str = "@scene-log ";
pub const STATS_PREFIX: &str = "@scene-stats ";

/// One stdout line, by prefix.
#[derive(Debug, PartialEq)]
pub enum Line<'a> {
    Control(&'a str),
    SceneLog(&'a str),
    SceneStats(&'a str),
    Other(&'a str),
}

pub fn classify(line: &str) -> Line<'_> {
    if let Some(rest) = line.strip_prefix(CTL_PREFIX) {
        Line::Control(rest)
    } else if let Some(rest) = line.strip_prefix(LOG_PREFIX) {
        Line::SceneLog(rest)
    } else if let Some(rest) = line.strip_prefix(STATS_PREFIX) {
        Line::SceneStats(rest)
    } else {
        Line::Other(line)
    }
}

/// A control event the supervisor acts on.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `starting`; `address` is absent on engines without the contract's addition.
    Starting {
        address: Option<String>,
    },
    SceneLive {
        scene: String,
    },
    SceneBroken {
        scene: String,
    },
    SceneFailed {
        scene: String,
        error: String,
    },
    RoomDisconnected {
        scene: String,
    },
    StorageRequest {
        scene: String,
    },
    CreditsRequest {
        scene: String,
        assignment: String,
    },
    GrantRequest {
        scene: String,
    },
    GrantRejected {
        scene: String,
    },
    Error {
        scene: Option<String>,
        error: String,
    },
    /// Informational (`scene-added`, `scene-status`, `stdin-closed`, ...).
    Other {
        kind: String,
    },
}

impl Event {
    /// Parses one `@bevy-ctl` payload; `None` for anything that is not an object with a type.
    pub fn parse(raw: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(raw).ok()?;
        let object = value.as_object()?;
        let kind = object.get("type")?.as_str()?;
        let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
        let scene = || text("scene");
        Some(match kind {
            "starting" => Event::Starting {
                address: text("address").and_then(|a| normalize_address(&a)),
            },
            "scene-live" => Event::SceneLive { scene: scene()? },
            "scene-broken" => Event::SceneBroken { scene: scene()? },
            "scene-failed" => Event::SceneFailed {
                scene: scene()?,
                error: sanitize(text("error").as_deref().unwrap_or("unknown")),
            },
            "scene-room-disconnected" => Event::RoomDisconnected { scene: scene()? },
            "storage-delegation-request" => Event::StorageRequest { scene: scene()? },
            "credits-delegation-request" => Event::CreditsRequest {
                scene: scene()?,
                assignment: text("assignment")?,
            },
            "pulse-grant-request" => Event::GrantRequest { scene: scene()? },
            "pulse-grant-rejected" => Event::GrantRejected { scene: scene()? },
            "error" => Event::Error {
                scene: scene(),
                error: sanitize(text("error").as_deref().unwrap_or("unknown")),
            },
            other => Event::Other {
                kind: sanitize(other),
            },
        })
    }
}

/// `0x` plus 40 hex digits, lowercased; anything else is treated as absent.
fn normalize_address(address: &str) -> Option<String> {
    let hex = address.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("0x{}", hex.to_ascii_lowercase()))
}

/// Engine text bound for local logs: control characters become spaces, at most 500 chars.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .take(500)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Bounds the supervisor's own logs of engine output at one site: at most
/// [`LogGate::PER_MINUTE`] a minute, the rest counted, so an engine cannot flood stdout.
pub struct LogGate {
    site: &'static str,
    window: std::sync::Mutex<Option<(std::time::Instant, u32)>>,
}

impl LogGate {
    pub const PER_MINUTE: u32 = 10;

    pub const fn new(site: &'static str) -> Self {
        Self {
            site,
            window: std::sync::Mutex::new(None),
        }
    }

    /// True when this line may be logged.
    pub fn allow(&self) -> bool {
        let now = std::time::Instant::now();
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (start, count) = match *window {
            Some((start, count)) if now.duration_since(start).as_secs() < 60 => (start, count),
            _ => (now, 0),
        };
        let allowed = count < Self::PER_MINUTE;
        *window = Some((start, count.saturating_add(1)));
        if !allowed {
            crate::metrics::engine_log_suppressed(self.site);
        }
        allowed
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct Grant {
    pub payload: String,
    pub signature: String,
}

/// A command written to the engine's stdin.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Command {
    #[serde(rename_all = "camelCase")]
    AddScene {
        scene_id: String,
        urn: String,
        realm: String,
        adapter: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        storage_delegation: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        credits_assignment: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        credits_delegation: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pulse_grant: Option<Grant>,
    },
    #[serde(rename_all = "camelCase")]
    RemoveScene { scene_id: String },
    #[serde(rename_all = "camelCase")]
    StorageDelegationResponse {
        scene_id: String,
        delegation: String,
    },
    #[serde(rename_all = "camelCase")]
    CreditsDelegationResponse {
        scene_id: String,
        assignment: String,
        delegation: String,
    },
    #[serde(rename_all = "camelCase")]
    PulseGrantResponse { scene_id: String, grant: Grant },
}

impl Command {
    /// The stdin line, newline included.
    pub fn line(&self) -> String {
        let mut line = serde_json::to_string(self).unwrap_or_default();
        line.push('\n');
        line
    }

    /// The command's type, for logs (never its credentials).
    pub fn kind(&self) -> &'static str {
        match self {
            Command::AddScene { .. } => "add-scene",
            Command::RemoveScene { .. } => "remove-scene",
            Command::StorageDelegationResponse { .. } => "storage-delegation-response",
            Command::CreditsDelegationResponse { .. } => "credits-delegation-response",
            Command::PulseGrantResponse { .. } => "pulse-grant-response",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_gate_lets_a_bounded_number_through() {
        let gate = LogGate::new("test");
        let allowed = (0..LogGate::PER_MINUTE * 3)
            .filter(|_| gate.allow())
            .count();
        assert_eq!(allowed, LogGate::PER_MINUTE as usize);
    }

    #[test]
    fn classifies_by_prefix() {
        assert_eq!(classify("@bevy-ctl {}"), Line::Control("{}"));
        assert_eq!(classify("@scene-log {}"), Line::SceneLog("{}"));
        assert_eq!(classify("@scene-stats {}"), Line::SceneStats("{}"));
        assert_eq!(classify("[headless] hi"), Line::Other("[headless] hi"));
    }

    #[test]
    fn parses_events_and_tolerates_junk() {
        assert_eq!(
            Event::parse(r#"{"type":"starting","realm":"x"}"#),
            Some(Event::Starting { address: None })
        );
        assert_eq!(
            Event::parse(
                r#"{"type":"starting","address":"0xABCDEFabcdef0123456789012345678901234567"}"#
            ),
            Some(Event::Starting {
                address: Some("0xabcdefabcdef0123456789012345678901234567".into())
            })
        );
        assert_eq!(
            Event::parse(r#"{"type":"starting","address":"nope"}"#),
            Some(Event::Starting { address: None })
        );
        assert_eq!(
            Event::parse(r#"{"type":"credits-delegation-request","scene":"h","assignment":"e:0"}"#),
            Some(Event::CreditsRequest {
                scene: "h".into(),
                assignment: "e:0".into()
            })
        );
        assert_eq!(
            Event::parse(r#"{"type":"scene-failed","scene":"h","error":"a\nb"}"#),
            Some(Event::SceneFailed {
                scene: "h".into(),
                error: "a b".into()
            })
        );
        for junk in [
            "null",
            "5",
            "\"x\"",
            "{}",
            "{\"type\":5}",
            "{\"type\":\"scene-live\"}",
            "not json",
        ] {
            assert_eq!(Event::parse(junk), None, "{junk}");
        }
    }

    #[test]
    fn writes_the_contract_field_names() {
        let add = Command::AddScene {
            scene_id: "h".into(),
            urn: "u".into(),
            realm: "r".into(),
            adapter: "a".into(),
            storage_delegation: Some("s".into()),
            credits_assignment: Some("e:0".into()),
            credits_delegation: Some("c".into()),
            pulse_grant: Some(Grant {
                payload: "p".into(),
                signature: "0x1".into(),
            }),
        };
        let value: Value = serde_json::from_str(&add.line()).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "type": "add-scene", "sceneId": "h", "urn": "u", "realm": "r", "adapter": "a",
                "storageDelegation": "s", "creditsAssignment": "e:0", "creditsDelegation": "c",
                "pulseGrant": {"payload": "p", "signature": "0x1"}
            })
        );
        let redial = Command::AddScene {
            scene_id: "h".into(),
            urn: "u".into(),
            realm: "r".into(),
            adapter: "a".into(),
            storage_delegation: None,
            credits_assignment: None,
            credits_delegation: None,
            pulse_grant: None,
        };
        assert_eq!(
            serde_json::from_str::<Value>(&redial.line()).unwrap(),
            serde_json::json!({"type": "add-scene", "sceneId": "h", "urn": "u", "realm": "r", "adapter": "a"})
        );
        let credits = Command::CreditsDelegationResponse {
            scene_id: "h".into(),
            assignment: "e:0".into(),
            delegation: "d".into(),
        };
        assert_eq!(
            serde_json::from_str::<Value>(&credits.line()).unwrap(),
            serde_json::json!({"type": "credits-delegation-response", "sceneId": "h", "assignment": "e:0", "delegation": "d"})
        );
        let grant = Command::PulseGrantResponse {
            scene_id: "h".into(),
            grant: Grant {
                payload: "p".into(),
                signature: "s".into(),
            },
        };
        assert_eq!(
            serde_json::from_str::<Value>(&grant.line()).unwrap(),
            serde_json::json!({"type": "pulse-grant-response", "sceneId": "h", "grant": {"payload": "p", "signature": "s"}})
        );
    }
}
