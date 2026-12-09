//! The self-preview session: launch options that list chosen items in the Backpack. Fixed when
//! the client starts; a wearable or emote list keeps every profile and outfits change of the
//! session local, so a look made of items nobody else can load is never published.

use bevy::prelude::Resource;

/// The most values each launch list keeps.
const MAX_ENTRIES: usize = 50;

/// The session's self-preview lists, checked once at launch.
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct SelfPreview {
    /// A launch list named a value, valid or not: the session saves nothing.
    pub active: bool,
    /// Builder collection ids, lowercase hyphenated UUIDs, in launch order.
    pub builder_collections: Vec<String>,
    /// Wearable URNs that passed the launch check, normalised.
    pub wearables: Vec<String>,
    /// Emote URNs that passed the launch check, normalised.
    pub emotes: Vec<String>,
    /// Launch values left out, for `getSelfPreview` and the debug panel's count.
    pub skipped: Vec<String>,
}

/// `value` as a lowercase hyphenated UUID, or `None` if it is not one.
pub fn lowercase_uuid(value: &str) -> Option<String> {
    uuid::Uuid::try_parse(value)
        .ok()
        .map(|id| id.hyphenated().to_string())
}

/// Checks one launch value, returning its normal form, or `None` to skip it.
type Check<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The lists from the three launch options, each capped at [`MAX_ENTRIES`], with a warning for each
/// value left out. A list of only invalid values still makes the session active.
pub fn parse(
    collections: Option<&str>,
    wearables: Option<&str>,
    emotes: Option<&str>,
    wearable: Check,
    emote: Check,
) -> (SelfPreview, Vec<String>) {
    let active = [collections, wearables, emotes]
        .into_iter()
        .flatten()
        .any(|raw| raw.split(',').any(|value| !value.trim().is_empty()));
    let mut warnings = Vec::new();
    let mut skipped = Vec::new();
    let mut split = |option: &str, raw: Option<&str>, check: &dyn Fn(&str) -> Option<String>| {
        let mut kept: Vec<String> = Vec::new();
        for value in raw.unwrap_or_default().split(',').map(str::trim) {
            if value.is_empty() {
                continue;
            }
            let Some(value) = check(value) else {
                warnings.push(format!("{option}: `{value}` is not valid, skipped"));
                skipped.push(value.to_owned());
                continue;
            };
            if kept.len() == MAX_ENTRIES {
                warnings.push(format!(
                    "{option}: more than {MAX_ENTRIES} values, `{value}` skipped"
                ));
                skipped.push(value);
                continue;
            }
            if !kept.contains(&value) {
                kept.push(value);
            }
        }
        kept
    };
    let builder_collections = split(
        "--self-preview-builder-collections",
        collections,
        &lowercase_uuid,
    );
    let wearables = split("--self-preview-wearables", wearables, wearable);
    let emotes = split("--self-preview-emotes", emotes, emote);
    (
        SelfPreview {
            active,
            builder_collections,
            wearables,
            emotes,
            skipped,
        },
        warnings,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn any(value: &str) -> Option<String> {
        Some(value.to_owned())
    }

    fn urn(value: &str) -> Option<String> {
        value.starts_with("urn:").then(|| value.to_lowercase())
    }

    fn lists(
        collections: Option<&str>,
        wearables: Option<&str>,
        emotes: Option<&str>,
    ) -> (SelfPreview, Vec<String>) {
        parse(collections, wearables, emotes, &urn, &any)
    }

    #[test]
    fn values_are_trimmed_ordered_and_empties_dropped() {
        let (preview, warnings) = lists(None, Some(" urn:b , ,urn:a,,urn:b"), Some(""));
        assert_eq!(preview.wearables, ["urn:b", "urn:a"]);
        assert!(preview.emotes.is_empty());
        assert!(warnings.is_empty());
        assert!(preview.active);
        assert!(!lists(None, None, Some(" , ")).0.active);
    }

    #[test]
    fn builder_collections_alone_make_a_session() {
        let (preview, warnings) = lists(Some("0f5e3c8a-1b2c-4d5e-8f90-a1b2c3d4e5f6"), None, None);
        assert!(preview.active);
        assert_eq!(preview.builder_collections.len(), 1);
        assert!(warnings.is_empty());
    }

    #[test]
    fn a_session_of_invalid_values_alone_is_still_active() {
        let (preview, warnings) = lists(Some("not-a-uuid"), Some("x,URN:"), None);
        assert!(preview.active);
        assert!(preview.builder_collections.is_empty() && preview.wearables.is_empty());
        assert_eq!(preview.skipped, ["not-a-uuid", "x", "URN:"]);
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn a_collection_id_that_is_not_a_uuid_is_skipped_and_the_rest_kept() {
        let (preview, warnings) = lists(
            Some("not-a-uuid,0F5E3C8A-1B2C-4D5E-8F90-A1B2C3D4E5F6"),
            None,
            None,
        );
        assert_eq!(
            preview.builder_collections,
            ["0f5e3c8a-1b2c-4d5e-8f90-a1b2c3d4e5f6"]
        );
        assert_eq!(preview.skipped, ["not-a-uuid"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("not-a-uuid"), "{warnings:?}");
    }

    #[test]
    fn each_list_is_capped() {
        let many = (0..MAX_ENTRIES + 2)
            .map(|i| format!("urn:{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let (preview, warnings) = lists(None, None, Some(&many));
        assert_eq!(preview.emotes.len(), MAX_ENTRIES);
        assert_eq!(preview.emotes[0], "urn:0");
        assert_eq!(preview.skipped.len(), 2);
        assert_eq!(warnings.len(), 2);
    }
}
