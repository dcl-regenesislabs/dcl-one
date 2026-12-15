use std::collections::HashMap;

use super::types::*;

pub(super) fn should_validate_face_thumbnail(
    entity: &Entity,
    files: &HashMap<String, UploadedFile>,
) -> bool {
    validates_up_to_adr290_optionality(entity, files, adr_timestamps::ADR_45)
}

/// Upstream `validateUpToADR290OptionalityTimestamp(from, ..)`: from `from`
/// until ADR-290 is optional, then in the optional window only for profiles
/// that still carry content, uploads or snapshots.
pub(super) fn validates_up_to_adr290_optionality(
    entity: &Entity,
    files: &HashMap<String, UploadedFile>,
    from: Timestamp,
) -> bool {
    let ts = entity.timestamp;
    if (from..adr_timestamps::ADR_290_OPTIONAL).contains(&ts) {
        return true;
    }
    if (adr_timestamps::ADR_290_OPTIONAL..adr_timestamps::ADR_290_REJECTED).contains(&ts) {
        let has_content = !entity.content.is_empty();
        let has_files = files.len() > 1;
        // Truthy like upstream `a?.avatar?.snapshots`: `snapshots: null` does not opt in.
        let has_snapshots = entity
            .metadata
            .as_ref()
            .and_then(|m| m.get("avatars"))
            .and_then(|a| a.as_array())
            .is_some_and(|avatars| avatars.iter().any(avatar_has_snapshots));
        return has_content || has_files || has_snapshots;
    }
    false
}

pub(super) fn validate_profile_wearable_urns(
    metadata: &serde_json::Value,
    timestamp: Timestamp,
    synced: bool,
) -> Result<(), String> {
    if let Some(avatars) = metadata.get("avatars").and_then(|v| v.as_array()) {
        for avatar in avatars {
            if let Some(wearables) = avatar
                .get("avatar")
                .and_then(|a| a.get("wearables"))
                .and_then(|w| w.as_array())
            {
                for w in wearables {
                    if let Some(pointer) = w.as_str() {
                        if is_old_emote(pointer) {
                            continue;
                        }
                        let Some(parsed) = super::urn::parse(pointer) else {
                            return Err(format!(
                                "Each profile wearable pointer should be a urn, for example \
                                 (urn:decentraland:{{protocol}}:collections-v2:\
                                 {{contract(0x[a-fA-F0-9]+)}}:{{name}}). Invalid pointer: ({pointer})"
                            ));
                        };

                        if timestamp >= adr_timestamps::ADR_244 && parsed.is_collection_asset() {
                            return Err(format!(
                                "Wearable pointer {pointer} should be an item, not an asset. \
                                 The URN must include the tokenId."
                            ));
                        }
                        if !synced
                            && timestamp >= adr_timestamps::THIRD_PARTY_ITEM_URN
                            && parsed.is_third_party_without_nft()
                        {
                            return Err(format!(
                                "Wearable pointer {pointer} should be a third-party item linked \
                                 to an NFT. The URN must include the NFT network, contract and \
                                 tokenId."
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn validate_profile_emote_urns(
    metadata: &serde_json::Value,
    timestamp: Timestamp,
    synced: bool,
) -> Result<(), String> {
    if let Some(avatars) = metadata.get("avatars").and_then(|v| v.as_array()) {
        for avatar in avatars {
            if let Some(emotes) = avatar
                .get("avatar")
                .and_then(|a| a.get("emotes"))
                .and_then(|e| e.as_array())
            {
                for emote in emotes {
                    if let Some(urn) = emote.get("urn").and_then(|u| u.as_str()) {
                        if is_old_emote(urn) {
                            continue;
                        }
                        let Some(parsed) = super::urn::parse(urn) else {
                            return Err(format!(
                                "Each profile emote pointer should be a urn, for example \
                                 (urn:decentraland:{{protocol}}:collections-v2:\
                                 {{contract(0x[a-fA-F0-9]+)}}:{{name}}). Invalid pointer: ({urn})"
                            ));
                        };
                        if timestamp >= adr_timestamps::ADR_244 && parsed.is_collection_asset() {
                            return Err(format!(
                                "Emote pointer {urn} should be an item, not an asset. \
                                 The URN must include the tokenId."
                            ));
                        }
                        if !synced
                            && timestamp >= adr_timestamps::THIRD_PARTY_ITEM_URN
                            && parsed.is_third_party_without_nft()
                        {
                            return Err(format!(
                                "Emote pointer {urn} should be a third-party item linked to an \
                                 NFT. The URN must include the NFT network, contract and tokenId."
                            ));
                        }
                    }

                    if let Some(slot) = emote.get("slot").and_then(|s| s.as_f64())
                        && !(0.0..=9.0).contains(&slot)
                    {
                        return Err(format!(
                            "The slot {slot} of the emote must be a number between \
                             0 and 9 (inclusive)."
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// A slot's identity in a uniqueness set: `1`, `1.0` and `1e0` are one slot.
pub(super) fn slot_key(slot: f64) -> u64 {
    (slot + 0.0).to_bits()
}

/// Whether `avatar.snapshots` is truthy as the reference reads it
/// (`if (avatar.avatar?.snapshots)`): absent, `null`, `false`, `0` and `""`
/// are not snapshots, so a profile that serializes `"snapshots": null` passes.
pub(super) fn avatar_has_snapshots(avatar: &serde_json::Value) -> bool {
    is_truthy(avatar.get("avatar").and_then(|a| a.get("snapshots")))
}

/// Whether `avatar.snapshots.face256` and `.body` are both truthy.
pub(super) fn avatar_has_face_and_body(avatar: &serde_json::Value) -> bool {
    let snapshots = avatar.get("avatar").and_then(|a| a.get("snapshots"));
    ["face256", "body"]
        .into_iter()
        .all(|key| is_truthy(snapshots.and_then(|s| s.get(key))))
}

/// JS truthiness of an optional JSON value.
fn is_truthy(value: Option<&serde_json::Value>) -> bool {
    use serde_json::Value;
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Upstream `profileHasEmotes`: some avatar's `emotes` is truthy, so
/// `"emotes": null` on every avatar has none while `[]` counts.
pub(super) fn profile_has_emotes(metadata: &serde_json::Value) -> bool {
    metadata
        .get("avatars")
        .and_then(|v| v.as_array())
        .is_some_and(|avatars| {
            avatars
                .iter()
                .any(|avatar| is_truthy(avatar.get("avatar").and_then(|a| a.get("emotes"))))
        })
}

/// Upstream `correspondsToASnapshot`: the file name without its last
/// extension (`/\.[^/.]+$/`) is a snapshot key of some avatar whose value is
/// `hash`.
pub(super) fn corresponds_to_a_snapshot(
    file: &str,
    hash: &str,
    metadata: &serde_json::Value,
) -> bool {
    let name = match file.rfind('.') {
        Some(dot) if dot + 1 < file.len() && !file[dot + 1..].contains('/') => &file[..dot],
        _ => file,
    };
    metadata
        .get("avatars")
        .and_then(|v| v.as_array())
        .is_some_and(|avatars| {
            avatars.iter().any(|avatar| {
                avatar
                    .get("avatar")
                    .and_then(|a| a.get("snapshots"))
                    .and_then(|s| s.as_object())
                    .is_some_and(|snapshots| {
                        snapshots
                            .get(name)
                            .is_some_and(|v| v.as_str() == Some(hash))
                    })
            })
        })
}

fn is_old_emote(s: &str) -> bool {
    (1..=20).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphabetic())
}

/// The scene `display.navmapThumbnail` rule shared by Content and Worlds deploys:
/// a falsy value passes, anything else must be a relative path to a file the
/// deployment includes (`has_file`). Returns the refusal message.
pub fn navmap_thumbnail_error(
    metadata: &serde_json::Value,
    has_file: impl Fn(&str) -> bool,
) -> Option<String> {
    let value = metadata.get("display")?.get("navmapThumbnail")?;
    let thumbnail = match value {
        serde_json::Value::Null => return None,
        serde_json::Value::String(s) if s.is_empty() => return None,
        serde_json::Value::Bool(false) => return None,
        serde_json::Value::Number(n) if n.as_f64() == Some(0.0) => return None,
        serde_json::Value::String(s) => s.as_str(),
        other => {
            return Some(format!(
                "Scene thumbnail '{other}' must be a relative path to a \
                 file included in the deployment."
            ));
        }
    };
    if !is_relative_thumbnail_path(thumbnail) {
        return Some(format!(
            "Scene thumbnail '{thumbnail}' must be a relative path to a \
             file included in the deployment."
        ));
    }
    if !has_file(thumbnail) {
        return Some(format!(
            "Scene thumbnail '{thumbnail}' must be a file included in \
             the deployment."
        ));
    }
    None
}

pub fn is_relative_thumbnail_path(path: &str) -> bool {
    if path.starts_with('/') || has_uri_scheme(path) {
        return false;
    }
    let trimmed = path.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed != path || path.chars().any(char::is_control) {
        return false;
    }
    !path.contains(['<', '>', '"'])
}

fn has_uri_scheme(path: &str) -> bool {
    let mut chars = path.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        match c {
            ':' => return true,
            c if c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-') => {}
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        Entity, EntityType, adr_timestamps, avatar_has_snapshots, is_relative_thumbnail_path,
        should_validate_face_thumbnail,
    };

    #[test]
    fn optional_window_face_thumbnail_ignores_null_snapshots() {
        use serde_json::json;
        let profile = |snapshots| Entity {
            id: "bafkreiprofile".into(),
            entity_type: EntityType::Profile,
            pointers: vec!["0x0000000000000000000000000000000000000001".into()],
            timestamp: adr_timestamps::ADR_290_OPTIONAL + 1000,
            content: vec![],
            version: "v3".into(),
            metadata: Some(json!({ "avatars": [{ "avatar": { "snapshots": snapshots } }] })),
        };
        let files = HashMap::new();
        assert!(!should_validate_face_thumbnail(
            &profile(json!(null)),
            &files
        ));
        assert!(should_validate_face_thumbnail(
            &profile(json!({ "face256": "Qm1" })),
            &files
        ));
    }

    #[test]
    fn snapshots_count_only_when_truthy() {
        use serde_json::json;
        let with = |v| json!({ "avatar": { "snapshots": v } });
        assert!(!avatar_has_snapshots(&json!({ "avatar": {} })));
        assert!(!avatar_has_snapshots(&with(json!(null))));
        assert!(!avatar_has_snapshots(&with(json!(false))));
        assert!(!avatar_has_snapshots(&with(json!(0))));
        assert!(!avatar_has_snapshots(&with(json!(""))));
        assert!(avatar_has_snapshots(&with(json!({}))));
        assert!(avatar_has_snapshots(&with(
            json!({ "face256": "Qm1", "body": "Qm2" })
        )));
        assert!(avatar_has_snapshots(&with(json!([]))));
    }

    #[test]
    fn relative_thumbnail_accepts_plain_relative_paths() {
        assert!(is_relative_thumbnail_path("thumbnail.png"));
        assert!(is_relative_thumbnail_path("assets/thumbnail.png"));
        assert!(is_relative_thumbnail_path("./thumbnail.png"));
        assert!(is_relative_thumbnail_path("my thumbnail.png"));
    }

    #[test]
    fn relative_thumbnail_rejects_uri_schemes() {
        assert!(!is_relative_thumbnail_path("https://evil.com/x.png"));
        assert!(!is_relative_thumbnail_path("http://evil.com/x.png"));
        assert!(!is_relative_thumbnail_path(
            "data:text/html,<script>1</script>"
        ));
        assert!(!is_relative_thumbnail_path("javascript:alert(1)"));
        assert!(!is_relative_thumbnail_path("chrome-extension.v2:payload"));
        assert!(!is_relative_thumbnail_path("C:windows.png"));
    }

    #[test]
    fn relative_thumbnail_allows_colon_after_non_scheme_chars() {
        assert!(is_relative_thumbnail_path("a/b:c.png"));
    }

    #[test]
    fn relative_thumbnail_rejects_absolute_and_protocol_relative() {
        assert!(!is_relative_thumbnail_path("/etc/passwd"));
        assert!(!is_relative_thumbnail_path("//evil.com/x.png"));
    }

    #[test]
    fn relative_thumbnail_rejects_surrounding_whitespace_and_controls() {
        assert!(!is_relative_thumbnail_path(" thumbnail.png"));
        assert!(!is_relative_thumbnail_path("thumbnail.png "));
        assert!(!is_relative_thumbnail_path("thumbnail.png\n"));
        assert!(!is_relative_thumbnail_path("thumb\u{0}nail.png"));
        assert!(!is_relative_thumbnail_path("thumb\u{1b}nail.png"));
        assert!(!is_relative_thumbnail_path("\u{feff}thumbnail.png"));
        assert!(!is_relative_thumbnail_path("\u{a0}thumbnail.png"));
        assert!(!is_relative_thumbnail_path("thumbnail.png\u{3000}"));
    }

    #[test]
    fn relative_thumbnail_rejects_html_breakout_characters() {
        assert!(!is_relative_thumbnail_path(
            "x\"><script>alert(1)</script>.png"
        ));
        assert!(!is_relative_thumbnail_path("a<b.png"));
        assert!(!is_relative_thumbnail_path("a>b.png"));
        assert!(!is_relative_thumbnail_path("a\"b.png"));
    }

    #[test]
    fn relative_thumbnail_accepts_empty() {
        assert!(is_relative_thumbnail_path(""));
    }
}

#[cfg(test)]
mod schema_27_2_tests {
    use super::*;

    #[test]
    fn base_scene_emotes_pass_profile_validation() {
        let metadata = serde_json::json!({"avatars": [{"avatar": {"emotes": [
            {"slot": 0, "urn": "urn:decentraland:off-chain:base-scene-emotes:wave"}
        ]}}]});
        assert!(validate_profile_emote_urns(&metadata, 1_800_000_000_000, false).is_ok());
        let mut invalid = metadata;
        invalid["avatars"][0]["avatar"]["emotes"][0]["slot"] = serde_json::json!(10);
        assert!(validate_profile_emote_urns(&invalid, 1_800_000_000_000, false).is_err());
    }
}

#[cfg(test)]
mod urn_rule_tests {
    use super::*;

    const C: &str = "0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d";
    const AFTER_244: Timestamp = adr_timestamps::ADR_244 + 1;
    const BEFORE_244: Timestamp = adr_timestamps::ADR_244 - 1;

    fn wearing(urn: &str) -> serde_json::Value {
        serde_json::json!({"avatars": [{"avatar": {"wearables": [urn]}}]})
    }

    fn emoting(urn: &str) -> serde_json::Value {
        serde_json::json!({"avatars": [{"avatar": {"emotes": [{"slot": 0, "urn": urn}]}}]})
    }

    #[test]
    fn profile_urns_must_resolve() {
        for urn in [
            "urn:foo:bar",
            "",
            "urn:decentraland:matic:collections-v2:0x1:1:2:3",
            "dcl://base-avatars/a/b",
            "urn:decentraland:polygon:collections-v2:0x1:1:2",
        ] {
            assert!(
                validate_profile_wearable_urns(&wearing(urn), AFTER_244, false).is_err(),
                "{urn:?}"
            );
            assert!(
                validate_profile_emote_urns(&emoting(urn), AFTER_244, false).is_err(),
                "{urn:?}"
            );
        }
    }

    #[test]
    fn resolvable_forms_are_accepted() {
        for urn in [
            format!("URN:decentraland:matic:collections-v2:{C}:1:5"),
            format!("urn:decentraland:matic:collections-v2:{C}"),
            format!("urn:decentraland:matic:collections-thirdparty:tp:col:hat:matic:{C}:5"),
            "urn:decentraland:matic:collections-thirdparty:tp:col:hat".to_string(),
            "urn:decentraland:off-chain:base-avatars:BaseMale".to_string(),
            "dcl://base-avatars/f_sweater".to_string(),
            "hat".to_string(),
        ] {
            assert!(
                validate_profile_wearable_urns(&wearing(&urn), AFTER_244, false).is_ok(),
                "{urn}"
            );
            assert!(
                validate_profile_emote_urns(&emoting(&urn), AFTER_244, false).is_ok(),
                "{urn}"
            );
        }
    }

    #[test]
    fn assets_need_a_token_id_after_adr_244() {
        for urn in [
            format!("urn:decentraland:matic:collections-v2:{C}:1"),
            format!("urn:decentraland:matic:collections-v2:{C}:1?x:2"),
            format!("urn:decentraland:ethereum:collections-v1:{C}:hat"),
            "dcl://halloween_2019/bride_of_frankie_earring".to_string(),
        ] {
            assert!(
                validate_profile_wearable_urns(&wearing(&urn), AFTER_244, false).is_err(),
                "{urn}"
            );
            assert!(
                validate_profile_emote_urns(&emoting(&urn), AFTER_244, false).is_err(),
                "{urn}"
            );
            assert!(
                validate_profile_wearable_urns(&wearing(&urn), BEFORE_244, false).is_ok(),
                "{urn}"
            );
            assert!(
                validate_profile_emote_urns(&emoting(&urn), BEFORE_244, false).is_ok(),
                "{urn}"
            );
        }
    }

    #[test]
    fn third_party_items_need_their_nft_from_the_cutoff() {
        const FROM: Timestamp = adr_timestamps::THIRD_PARTY_ITEM_URN;
        for urn in [
            "urn:decentraland:matic:collections-thirdparty:tp:col:hat",
            "urn:decentraland:matic:collections-thirdparty:tp:col",
            "urn:decentraland:matic:collections-thirdparty:tp",
        ] {
            assert!(validate_profile_wearable_urns(&wearing(urn), FROM, true).is_ok());
            assert!(validate_profile_emote_urns(&emoting(urn), FROM, true).is_ok());
            assert_eq!(
                validate_profile_wearable_urns(&wearing(urn), FROM, false),
                Err(format!(
                    "Wearable pointer {urn} should be a third-party item linked to an NFT. \
                     The URN must include the NFT network, contract and tokenId."
                ))
            );
            assert_eq!(
                validate_profile_emote_urns(&emoting(urn), FROM, false),
                Err(format!(
                    "Emote pointer {urn} should be a third-party item linked to an NFT. \
                     The URN must include the NFT network, contract and tokenId."
                ))
            );
            assert!(
                validate_profile_wearable_urns(&wearing(urn), FROM - 1, false).is_ok(),
                "{urn}"
            );
            assert!(
                validate_profile_emote_urns(&emoting(urn), FROM - 1, false).is_ok(),
                "{urn}"
            );
        }
        let linked =
            format!("urn:decentraland:matic:collections-thirdparty:tp:col:hat:matic:{C}:5");
        assert!(validate_profile_wearable_urns(&wearing(&linked), FROM, false).is_ok());
        assert!(validate_profile_emote_urns(&emoting(&linked), FROM, false).is_ok());
    }
}
