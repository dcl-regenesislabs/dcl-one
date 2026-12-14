//! A provider of the third-party registry, approved or not, with its
//! managers, merkle root, item allowance, approval, programmatic flag and
//! metadata, as builder-server's `thirdPartyFragment` reads them. Every
//! record of the published index ([`crate::third_party_index`]) is
//! validated before use: one whose id is a string but whose other fields
//! break the shape stands for a provider nobody manages, reported once; one
//! without a string id is left out.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};

use crate::shared::identity::is_valid_eth_address;

/// A contract a provider links its items to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedContract {
    pub address: String,
    pub network: String,
}

/// One provider of the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: String,
    pub root: Option<String>,
    /// Lowercased addresses.
    pub managers: Vec<String>,
    /// A decimal integer.
    pub max_items: String,
    pub is_approved: bool,
    pub is_programmatic: bool,
    pub name: String,
    pub description: String,
    pub contracts: Vec<LinkedContract>,
}

impl Provider {
    /// Whether `address` is one of its managers, compared case-insensitively.
    pub fn managed_by(&self, address: &str) -> bool {
        self.managers
            .iter()
            .any(|m| m.eq_ignore_ascii_case(address))
    }
}

/// Whether `id` is a provider id: `urn:decentraland:<network>:collections-thirdparty:<name>`,
/// the network lowercase letters and digits and the name free of `:`, `|`
/// and whitespace.
pub fn is_provider_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split(':').collect();
    let [
        "urn",
        "decentraland",
        network,
        "collections-thirdparty",
        name,
    ] = parts.as_slice()
    else {
        return false;
    };
    !network.is_empty()
        && network
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && !name.is_empty()
        && !name
            .chars()
            .any(|c| c == '|' || c.is_whitespace() || c == '\u{FEFF}')
}

/// A registry record under the shape rule: a provider nobody manages when
/// it breaks the shape, none when it has no string id.
fn read(record: &Value) -> Option<Provider> {
    match (parse(record), record.get("id").and_then(Value::as_str)) {
        (Ok(provider), _) => Some(provider),
        (Err(error), Some(id)) => {
            if first_report(id) {
                tracing::warn!(%error, "third-party registry record unreadable; nobody manages it");
            }
            Some(nobody_manages(id))
        }
        (Err(error), None) => {
            if first_report("") {
                tracing::warn!(%error, "third-party registry record without an id left out");
            }
            None
        }
    }
}

/// The published index's record of a provider, under the shape rule the
/// subgraph's records pass.
impl From<crate::third_party_index::Provider> for Provider {
    fn from(indexed: crate::third_party_index::Provider) -> Self {
        let id = indexed.id.clone();
        read(&json!({
            "id": indexed.id,
            "root": indexed.root,
            "managers": indexed.managers,
            "maxItems": indexed.max_items,
            "isApproved": indexed.approved,
            "isProgrammatic": indexed.programmatic,
            "metadata": { "thirdParty": indexed.metadata },
        }))
        .unwrap_or_else(|| nobody_manages(&id))
    }
}

fn first_report(id: &str) -> bool {
    static REPORTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    REPORTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.to_string())
}

fn nobody_manages(id: &str) -> Provider {
    Provider {
        id: id.to_string(),
        root: None,
        managers: Vec::new(),
        max_items: "0".into(),
        is_approved: false,
        is_programmatic: false,
        name: String::new(),
        description: String::new(),
        contracts: Vec::new(),
    }
}

fn text(v: Option<&Value>) -> Result<String, String> {
    match v {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err("registry answered a text field that is not a string".into()),
    }
}

fn parse(record: &Value) -> Result<Provider, String> {
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| is_provider_id(id))
        .ok_or("registry answered a provider without a valid id")?;
    let root = match record.get("root") {
        None | Some(Value::Null) => None,
        Some(Value::String(root)) if root.is_empty() => None,
        Some(Value::String(root))
            if root.len() == 66
                && root.starts_with("0x")
                && root[2..].bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Some(root.clone())
        }
        Some(_) => return Err(format!("registry answered an invalid root for {id}")),
    };
    let managers = record
        .get("managers")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("registry answered no managers for {id}"))?
        .iter()
        .map(|m| {
            m.as_str()
                .filter(|m| is_valid_eth_address(m))
                .map(str::to_ascii_lowercase)
                .ok_or_else(|| {
                    format!("registry answered a manager of {id} that is not an address")
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let max_items = record
        .get("maxItems")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty() && n.len() <= 78 && n.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| format!("registry answered an invalid maxItems for {id}"))?
        .to_string();
    let is_approved = record
        .get("isApproved")
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("registry answered no isApproved for {id}"))?;
    let is_programmatic = match record.get("isProgrammatic") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(format!(
                "registry answered an invalid isProgrammatic for {id}"
            ));
        }
    };
    let metadata = record
        .get("metadata")
        .and_then(|m| m.get("thirdParty"))
        .filter(|m| !m.is_null());
    let contracts = match metadata.and_then(|m| m.get("contracts")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(contracts)) => contracts
            .iter()
            .map(|c| {
                let address = c.get("address").and_then(Value::as_str);
                let network = c.get("network").and_then(Value::as_str);
                match (address, network) {
                    (Some(address), Some(network))
                        if is_valid_eth_address(address)
                            && !network.is_empty()
                            && network.len() <= 64
                            && network
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
                    {
                        Ok(LinkedContract {
                            address: address.to_string(),
                            network: network.to_string(),
                        })
                    }
                    _ => Err(format!("registry answered an invalid contract for {id}")),
                }
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(format!("registry answered invalid contracts for {id}")),
    };
    Ok(Provider {
        id: id.to_string(),
        root,
        managers,
        max_items,
        is_approved,
        is_programmatic,
        name: text(metadata.and_then(|m| m.get("name")))?,
        description: text(metadata.and_then(|m| m.get("description")))?,
        contracts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const P1: &str = "urn:decentraland:matic:collections-thirdparty:alpha";
    const P2: &str = "urn:decentraland:amoy:collections-thirdparty:beta";
    const M1: &str = "0x00000000000000000000000000000000000000a1";

    fn record(id: &str) -> Value {
        json!({
            "id": id,
            "root": format!("0x{}", "ab".repeat(32)),
            "managers": [M1.to_uppercase().replace("0X", "0x")],
            "maxItems": "100",
            "isApproved": true,
            "isProgrammatic": false,
            "metadata": { "type": "third_party_v2", "thirdParty": {
                "name": "Alpha", "description": "d", "contracts": [{ "address": "0x00000000000000000000000000000000000000c0", "network": "amoy" }]
            } }
        })
    }

    fn nobody_manages(id: &str) -> Provider {
        Provider {
            id: id.into(),
            root: None,
            managers: vec![],
            max_items: "0".into(),
            is_approved: false,
            is_programmatic: false,
            name: String::new(),
            description: String::new(),
            contracts: vec![],
        }
    }

    #[test]
    fn every_provider_is_read_with_its_fields_and_lowercased_managers() {
        let mut unapproved = record(P2);
        unapproved["isApproved"] = json!(false);
        unapproved["root"] = Value::Null;
        unapproved["isProgrammatic"] = json!(true);
        unapproved["metadata"] = Value::Null;
        assert_eq!(
            read(&record(P1)),
            Some(Provider {
                id: P1.into(),
                root: Some(format!("0x{}", "ab".repeat(32))),
                managers: vec![M1.into()],
                max_items: "100".into(),
                is_approved: true,
                is_programmatic: false,
                name: "Alpha".into(),
                description: "d".into(),
                contracts: vec![LinkedContract {
                    address: "0x00000000000000000000000000000000000000c0".into(),
                    network: "amoy".into(),
                }],
            })
        );
        assert_eq!(
            read(&unapproved),
            Some(Provider {
                id: P2.into(),
                root: None,
                managers: vec![M1.into()],
                max_items: "100".into(),
                is_approved: false,
                is_programmatic: true,
                name: String::new(),
                description: String::new(),
                contracts: vec![],
            })
        );
        assert!(
            read(&record(P1))
                .unwrap()
                .managed_by(&M1.to_uppercase().replace("0X", "0x"))
        );
    }

    #[test]
    fn the_record_variants_the_live_registry_holds_are_read() {
        let mut rootless = record(P1);
        rootless["root"] = json!("");
        rootless["isApproved"] = json!(false);
        rootless["metadata"]["type"] = json!("third_party_v1");
        let rootless = read(&rootless).unwrap();
        assert_eq!(rootless.root, None);
        assert_eq!(rootless.managers, vec![M1.to_string()]);
        assert!(!rootless.is_approved);
        let polygon = read(&record(
            "urn:decentraland:polygon:collections-thirdparty:gamma",
        ))
        .unwrap();
        assert_eq!(polygon.managers, vec![M1.to_string()]);
    }

    #[test]
    fn a_record_that_breaks_the_shape_stands_for_a_provider_nobody_manages() {
        let mut bad_contract = record(P1);
        bad_contract["metadata"]["thirdParty"]["contracts"] =
            json!([{ "address": "0x1", "network": "amoy" }]);
        let broken: Vec<(&str, Value)> = vec![
            ("root", json!("0x12")),
            ("root", json!(format!("0x{}", "zz".repeat(32)))),
            ("root", json!(7)),
            ("managers", json!(["not-an-address", M1])),
            ("managers", Value::Null),
            ("maxItems", json!("-1")),
            ("maxItems", json!(100)),
            ("isApproved", Value::Null),
            ("isProgrammatic", json!("yes")),
            ("metadata", bad_contract["metadata"].clone()),
        ];
        for (field, value) in broken {
            let mut bad = record(P1);
            bad[field] = value.clone();
            assert_eq!(read(&bad), Some(nobody_manages(P1)), "{field} = {value}");
        }
        for id in [
            "urn:decentraland:matic:collections-thirdparty:al pha",
            "urn:decentraland:matic:collections-thirdparty:a:b",
            "urn:decentraland:matic:collections-thirdparty:a\u{FEFF}",
            "not a provider",
        ] {
            assert_eq!(read(&record(id)), Some(nobody_manages(id)), "{id:?}");
        }
    }

    #[test]
    fn a_record_without_a_string_id_is_left_out() {
        for id in [json!(7), Value::Null, json!(["x"])] {
            let mut bad = record(P1);
            bad["id"] = id.clone();
            assert_eq!(read(&bad), None, "{id}");
        }
    }

    #[test]
    fn an_indexed_record_passes_the_same_shape_rule() {
        use crate::third_party_index as index;
        let indexed = |id: &str, contract: &str| index::Provider {
            id: id.into(),
            approved: true,
            root: Some(format!("0x{}", "ab".repeat(32))),
            resolver: None,
            raw_metadata: String::new(),
            metadata: Some(index::Metadata {
                name: "Alpha".into(),
                description: "d".into(),
                contracts: vec![index::Contract {
                    network: "matic".into(),
                    address: contract.into(),
                }],
            }),
            managers: [M1.to_string()].into(),
            programmatic: true,
            max_items: "100".into(),
            consumed_slots: "3".into(),
        };
        let contract = "0x00000000000000000000000000000000000000c0";
        assert_eq!(
            Provider::from(indexed(P1, contract)),
            Provider {
                id: P1.into(),
                root: Some(format!("0x{}", "ab".repeat(32))),
                managers: vec![M1.into()],
                max_items: "100".into(),
                is_approved: true,
                is_programmatic: true,
                name: "Alpha".into(),
                description: "d".into(),
                contracts: vec![LinkedContract {
                    address: contract.into(),
                    network: "matic".into(),
                }],
            }
        );
        let unparsed = index::Provider {
            metadata: None,
            ..indexed(P2, contract)
        };
        let provider = Provider::from(unparsed);
        assert_eq!((provider.name.as_str(), provider.managers.len()), ("", 1));
        for (id, contract) in [
            (P1, "0xabc"),
            (
                "urn:decentraland:matic:collections-linked-wearables:alpha",
                contract,
            ),
        ] {
            assert_eq!(
                Provider::from(indexed(id, contract)),
                nobody_manages(id),
                "{id} {contract}"
            );
        }
    }

    #[test]
    fn an_unreadable_record_is_reported_once() {
        let id = "urn:decentraland:matic:collections-thirdparty:reported-once";
        assert!(first_report(id));
        assert!(!first_report(id));
        assert!(first_report(
            "urn:decentraland:matic:collections-thirdparty:another"
        ));
    }

    #[test]
    fn a_provider_id_has_builder_servers_shape() {
        for id in [
            P1,
            P2,
            "urn:decentraland:mainnet:collections-thirdparty:x",
            "urn:decentraland:polygon:collections-thirdparty:x",
        ] {
            assert!(is_provider_id(id), "{id}");
        }
        for id in [
            "",
            "urn:decentraland:matic:collections-thirdparty:",
            "urn:decentraland:matic:collections-thirdparty:a:b",
            "urn:decentraland::collections-thirdparty:a",
            "urn:decentraland:Matic:collections-thirdparty:a",
            "urn:decentraland:ma tic:collections-thirdparty:a",
            "urn:decentraland:matic:collections-v2:a",
            "URN:decentraland:matic:collections-thirdparty:a",
            "urn:decentraland:matic:collections-thirdparty:a|b",
            "urn:decentraland:matic:collections-thirdparty:a\u{FEFF}",
            "urn:decentraland:matic:collections-thirdparty:a\n",
        ] {
            assert!(!is_provider_id(id), "{id:?}");
        }
    }
}
