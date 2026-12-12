use std::{collections::BTreeMap, sync::LazyLock};

use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::{Uuid, Variant, Version};

const SOURCE: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/library/explorer-core/features/shop/commerceWire.json"
));

#[derive(Deserialize)]
struct Contract {
    events: BTreeMap<String, Receipt>,
    fields: BTreeMap<String, FieldRule>,
}

static CONTRACT: LazyLock<Contract> =
    LazyLock::new(|| serde_json::from_str(SOURCE).expect("invalid commerce wire contract"));

#[derive(Deserialize)]
pub(crate) struct Receipt {
    fields: Vec<String>,
    #[serde(default)]
    pub(crate) omit_platform: bool,
}

impl Receipt {
    pub(crate) fn project(&self, properties: &mut Map<String, Value>) {
        properties.retain(|key, value| {
            self.fields.contains(key)
                && CONTRACT
                    .fields
                    .get(key)
                    .is_some_and(|rule| rule.accepts(value))
        });
    }
}

#[derive(Deserialize)]
struct FieldRule {
    #[serde(rename = "type")]
    kind: FieldKind,
    #[serde(default)]
    nullable: bool,
    #[serde(default)]
    values: Vec<String>,
    #[serde(default)]
    http_code: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FieldKind {
    Number,
    Boolean,
    Label,
}

impl FieldRule {
    fn accepts(&self, value: &Value) -> bool {
        if value.is_null() {
            return self.nullable;
        }
        match self.kind {
            FieldKind::Number => value
                .as_f64()
                .is_some_and(|amount| amount.is_finite() && amount >= 0.0),
            FieldKind::Boolean => value.is_boolean(),
            FieldKind::Label => value.as_str().is_some_and(|label| {
                self.values.iter().any(|allowed| allowed == label)
                    || self.http_code
                        && label.strip_prefix("http_").is_some_and(|status| {
                            status.len() == 3 && status.bytes().all(|byte| byte.is_ascii_digit())
                        })
            }),
        }
    }
}

pub(crate) fn payment_event(name: &str) -> Option<&'static Receipt> {
    CONTRACT.events.get(name)
}

// A misspelled payment event must never fall through to the identified track path.
pub(crate) fn is_payment_alias(name: &str) -> bool {
    CONTRACT.events.keys().any(|canonical| {
        crate::normalized_wire_name(canonical).eq(crate::normalized_wire_name(name))
    })
}

// Preserve a browser UUIDv4 for handover deduplication. Use an event-scoped ID
// if the sender omitted the ID or used something other than a random UUID.
pub(crate) fn payment_message_id(candidate: Option<&str>) -> String {
    candidate
        .and_then(|candidate| {
            let id = Uuid::parse_str(candidate).ok()?;
            let canonical = id.to_string();
            (id.get_version() == Some(Version::Random)
                && id.get_variant() == Variant::RFC4122
                && candidate.eq_ignore_ascii_case(&canonical))
            .then_some(canonical)
        })
        .unwrap_or_else(|| Uuid::new_v4().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_fields_have_rules() {
        for event in CONTRACT.events.values() {
            assert!(event
                .fields
                .iter()
                .all(|key| CONTRACT.fields.contains_key(key)));
        }
    }
}
