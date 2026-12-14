//! Native `assets/scene/entity-names.ts` generation from `.composite` files.
//!
//! Creator Hub rewrites this file on every save (`generateEntityNamesType`,
//! which lives behind the editor UI package the vendored inspector shim does
//! not implement) and Hub-authored scenes import it, so a build here must
//! regenerate it from the same composites as main.crdt or a renamed entity
//! silently desyncs the enum. Output is byte-identical to upstream's, trailing
//! `"} \n"` included, so a scene moving between the Hub and this toolchain
//! shows no diff. Writing the file is the caller's job (`dcl-scene-cli` does it
//! over `std::fs`); this module only collects and renders.

use crate::{SceneFiles, find_composites, read_composite_text};
use serde_json::Value;
use std::collections::BTreeMap;

const NAME_COMPONENT: &str = "core-schema::Name";

pub const OUTPUT_PATH: &str = "assets/scene/entity-names.ts";

const HEADER: &str = "// Auto-generated entity names from the scene\n\n\n/**\n * Object containing all entity names in the scene for autocomplete support.\n */\nexport enum EntityNames {\n";

/// A TypeScript enum key for `name`, or None when nothing usable survives.
/// Upstream replaces every non-alphanumeric character with `_` one for one
/// (existing underscores are left alone) and prefixes `_` to a leading digit.
fn enum_key(name: &str) -> Option<String> {
    let mut key: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if key.chars().all(|c| c == '_') {
        return None;
    }
    if key.starts_with(|c: char| c.is_ascii_digit()) {
        key.insert(0, '_');
    }
    Some(key)
}

/// The value as a string literal, quoted, as the Hub writes it: JSON escaping
/// (quotes, backslashes, control characters) plus U+2028 and U+2029, so a name
/// can neither end the literal nor break the line it sits on.
fn string_literal(value: &str) -> String {
    serde_json::to_string(value)
        .expect("a string always serializes")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Render the file for an already-collected key -> name map. Upstream emits
/// entries in ASCII order of the enum key, not entity order — hence a BTreeMap.
pub fn render(names: &BTreeMap<String, String>) -> String {
    let mut out = String::from(HEADER);
    for (key, value) in names {
        out.push_str(&format!("  {key} = {},\n", string_literal(value)));
    }
    out.push_str("} \n");
    out
}

/// Collect entity names from every composite the scene ships. Later composites
/// win, matching how `crdt_gen` instances them; two entities that sanitize to
/// the same key collapse into one, the later entity winning.
pub fn collect(scene: &dyn SceneFiles) -> BTreeMap<String, String> {
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for file in find_composites(scene) {
        let Ok(text) = read_composite_text(scene, &file) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(components) = doc.get("components").and_then(|c| c.as_array()) else {
            continue;
        };
        for comp in components {
            if comp.get("name").and_then(|n| n.as_str()) != Some(NAME_COMPONENT) {
                continue;
            }
            let Some(data) = comp.get("data").and_then(|d| d.as_object()) else {
                continue;
            };
            let mut entries: Vec<(u64, &Value)> = data
                .iter()
                .filter_map(|(k, v)| k.parse::<u64>().ok().map(|id| (id, v)))
                .collect();
            entries.sort_by_key(|(id, _)| *id);
            for (_, entry) in entries {
                let Some(value) = entry
                    .get("json")
                    .and_then(|j| j.get("value"))
                    .and_then(|v| v.as_str())
                else {
                    continue;
                };
                if value.is_empty() {
                    continue;
                }
                if let Some(key) = enum_key(value) {
                    names.insert(key, value.to_string());
                }
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crdt_gen::scene;

    fn composite_with(names: &[(u32, &str)]) -> String {
        let data: Vec<String> = names
            .iter()
            .map(|(id, n)| format!(r#""{id}":{{"json":{{"value":"{n}"}}}}"#))
            .collect();
        format!(
            r#"{{"version":1,"components":[{{"name":"core-schema::Name","data":{{{}}}}}]}}"#,
            data.join(",")
        )
    }

    /// The gather scene's committed file, produced by Creator Hub itself. If
    /// this drifts, a Hub save and a build here will fight over the file.
    #[test]
    fn matches_creator_hub_output_byte_for_byte() {
        let expected = "// Auto-generated entity names from the scene\n\n\n/**\n * Object containing all entity names in the scene for autocomplete support.\n */\nexport enum EntityNames {\n  Admin_Tools = \"Admin Tools\",\n  Fixed_View_Camera = \"Fixed View Camera\",\n  Labyrinthia_Teleporter = \"Labyrinthia Teleporter\",\n  Video_Screen = \"Video Screen\",\n  base_theatre_glb = \"base_theatre.glb\",\n} \n";

        let files = scene(&[(
            "assets/scene/main.composite",
            &composite_with(&[
                (513, "Admin Tools"),
                (514, "base_theatre.glb"),
                (515, "Fixed View Camera"),
                (516, "Video Screen"),
                (517, "Labyrinthia Teleporter"),
            ]),
        )]);

        assert_eq!(render(&collect(&files)), expected);
    }

    #[test]
    fn sanitises_keys_without_touching_values() {
        assert_eq!(enum_key("Admin Tools").as_deref(), Some("Admin_Tools"));
        assert_eq!(
            enum_key("base_theatre.glb").as_deref(),
            Some("base_theatre_glb")
        );
        assert_eq!(enum_key("2nd Floor").as_deref(), Some("_2nd_Floor"));
        assert_eq!(enum_key("---"), None);
    }

    #[test]
    fn escapes_quotes_in_the_value() {
        let mut names = BTreeMap::new();
        names.insert("The__Coil_".to_string(), "The \"Coil\"".to_string());
        assert!(render(&names).contains(r#"The__Coil_ = "The \"Coil\"","#));
    }

    #[test]
    fn escapes_backslashes_line_breaks_and_separators_as_the_hub_does() {
        let mut names = BTreeMap::new();
        names.insert(
            "a".to_string(),
            "back\\slash\nline\u{2028}para\u{2029}\u{1}".to_string(),
        );
        assert!(render(&names).contains(r#"  a = "back\\slash\nline\u2028para\u2029\u0001","#));
    }

    #[test]
    fn no_names_yields_an_empty_map() {
        let files = scene(&[(
            "assets/scene/main.composite",
            r#"{"version":1,"components":[]}"#,
        )]);
        assert!(collect(&files).is_empty());
    }
}
