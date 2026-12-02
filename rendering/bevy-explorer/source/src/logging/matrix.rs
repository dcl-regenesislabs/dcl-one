//! The log level of each category, composed over the startup filter into one `EnvFilter`
//! directive string.

use std::collections::BTreeMap;

use tracing::level_filters::LevelFilter;

/// A category's name, its debug panel label and the target prefixes it covers. Filter
/// directives match a target by string prefix, and the longest matching prefix wins.
pub(super) const CATEGORIES: &[(&str, &str, &[&str])] = &[
    ("engine", "Engine", &["bevy", "wgpu", "naga"]),
    ("explorer", "Explorer", &["webgpu_build", "decentra_bevy"]),
    (
        "scene",
        "Scenes",
        &["scene_runner", "dcl", "restricted_actions"],
    ),
    (
        "assets",
        "Assets",
        &["ipfs", "scene_material", "imposters", "nft"],
    ),
    (
        "rendering",
        "Rendering",
        &[
            "visuals",
            "image_processing",
            "texture_camera",
            "particle_system",
        ],
    ),
    ("avatar", "Avatars", &["avatar", "collectibles"]),
    ("comms", "Comms", &["comms", "livekit", "social"]),
    (
        "media",
        "Media",
        &[
            "av",
            "media",
            "livestream_manager",
            "symphonia",
            "kira",
            "bevy_kira_audio",
        ],
    ),
    (
        "ui",
        "UI",
        &[
            "system_ui",
            "ui_core",
            "system_bridge",
            "world_ui",
            "camera_reel",
        ],
    ),
    ("input", "Input", &["input_manager", "user_input"]),
    ("wallet", "Wallet", &["wallet"]),
];

/// The level of targets no directive names.
pub(super) const DEFAULT_CATEGORY: &str = "default";

/// What a filter without a bare level gives unnamed targets: `EnvFilter` disables them.
const UNNAMED_TARGET_LEVEL: LevelFilter = LevelFilter::OFF;

/// The startup filter, split into its bare level and its target directives in order.
/// Anything that is not `target=level` (a span or field directive) is kept verbatim.
#[derive(Debug, Clone)]
pub(super) struct Directives {
    default: Option<String>,
    targets: Vec<(String, String)>,
}

impl Directives {
    pub(super) fn parse(filter: &str) -> Self {
        let mut directives = Self {
            default: None,
            targets: Vec::new(),
        };
        for directive in filter.split(',').map(str::trim).filter(|d| !d.is_empty()) {
            match directive.rsplit_once('=') {
                Some((target, level)) if !target.contains(['[', '{']) => {
                    directives.insert(target, level)
                }
                Some(_) => directives.insert(directive, ""),
                None if directive.parse::<LevelFilter>().is_ok() => {
                    directives.default = Some(directive.to_owned())
                }
                // a plain target enables it at every level
                None if !directive.contains(['[', '{']) => {
                    directives.insert(directive, &LevelFilter::TRACE.to_string())
                }
                None => directives.insert(directive, ""),
            }
        }
        directives
    }

    /// A later directive for the same target replaces the earlier one.
    fn insert(&mut self, target: &str, level: &str) {
        self.targets.retain(|(t, _)| t != target);
        self.targets.push((target.to_owned(), level.to_owned()));
    }

    /// The level the filter gives `target`: its longest matching directive's, or the bare
    /// level's.
    fn level_of(&self, target: &str) -> String {
        self.targets
            .iter()
            .filter(|(t, level)| !level.is_empty() && target.starts_with(t.as_str()))
            .max_by_key(|(t, _)| t.len())
            .map(|(_, level)| level.clone())
            .or_else(|| self.default.clone())
            .unwrap_or_else(|| UNNAMED_TARGET_LEVEL.to_string())
    }

    fn compose(&self) -> String {
        self.default
            .iter()
            .cloned()
            .chain(self.targets.iter().map(|(target, level)| {
                if level.is_empty() {
                    target.clone()
                } else {
                    format!("{target}={level}")
                }
            }))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The startup filter and the categories set since. An unset category keeps what the startup
/// filter gives its targets: a directive that names them, or else the bare level, which
/// `default` replaces.
#[derive(Debug, Clone)]
pub(super) struct LevelMatrix {
    startup: Directives,
    default: Option<LevelFilter>,
    categories: BTreeMap<&'static str, LevelFilter>,
}

impl LevelMatrix {
    pub(super) fn new(startup_filter: &str) -> Self {
        Self {
            startup: Directives::parse(startup_filter),
            default: None,
            categories: BTreeMap::new(),
        }
    }

    /// Sets a category's level, or with `None` returns it to the startup filter's. Refuses an
    /// unknown category.
    pub(super) fn set(&mut self, category: &str, level: Option<LevelFilter>) -> Result<(), String> {
        if category == DEFAULT_CATEGORY {
            self.default = level;
            return Ok(());
        }
        let Some((name, _, _)) = CATEGORIES.iter().find(|(name, _, _)| *name == category) else {
            return Err(format!(
                "unknown category `{category}`: use {DEFAULT_CATEGORY} or {}",
                CATEGORIES
                    .iter()
                    .map(|(name, _, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        match level {
            Some(level) => self.categories.insert(*name, level),
            None => self.categories.remove(*name),
        };
        Ok(())
    }

    /// The category's level, `None` while it follows the startup filter.
    pub(super) fn level(&self, category: &str) -> Option<LevelFilter> {
        if category == DEFAULT_CATEGORY {
            self.default
        } else {
            self.categories.get(category).copied()
        }
    }

    /// The `EnvFilter` directives: the startup filter, without its directives inside a set
    /// category, then each set category's prefixes at its level.
    pub(super) fn filter(&self) -> String {
        let set: Vec<(&str, LevelFilter)> = CATEGORIES
            .iter()
            .filter_map(|(name, _, prefixes)| {
                let level = self.categories.get(name)?;
                Some(prefixes.iter().map(move |prefix| (*prefix, *level)))
            })
            .flatten()
            .collect();
        // the category prefix a target falls under, the longest one
        let owner = |target: &str| {
            CATEGORIES
                .iter()
                .flat_map(|(_, _, prefixes)| prefixes.iter())
                .filter(|prefix| target.starts_with(**prefix))
                .max_by_key(|prefix| prefix.len())
                .copied()
        };
        let is_set = |prefix: &str| set.iter().any(|(p, _)| *p == prefix);

        let mut directives = self.startup.clone();
        if let Some(level) = self.default {
            directives.default = Some(level.to_string());
        }
        // an unset category's prefix that extends a set one (`avatar` under `av`) keeps the level
        // it had rather than the shorter prefix's: resolved before the set prefixes' directives go
        let shadowed: Vec<(&str, String)> = CATEGORIES
            .iter()
            .flat_map(|(_, _, prefixes)| prefixes.iter())
            .filter(|prefix| !is_set(prefix))
            .filter(|prefix| {
                set.iter()
                    .any(|(p, _)| prefix.len() > p.len() && prefix.starts_with(p))
            })
            .filter(|prefix| {
                !directives
                    .targets
                    .iter()
                    .any(|(t, _)| t.as_str() == **prefix)
            })
            .map(|prefix| (*prefix, directives.level_of(prefix)))
            .collect();
        directives
            .targets
            .retain(|(target, _)| !owner(target).is_some_and(is_set));
        for (prefix, level) in shadowed {
            directives.insert(prefix, &level);
        }
        for (prefix, level) in set {
            directives.insert(prefix, &level.to_string());
        }
        directives.compose()
    }
}

#[cfg(test)]
mod tests {
    use bevy::log::tracing_subscriber::{EnvFilter, Layer, Registry};
    use tracing::{
        callsite::{Callsite, Identifier},
        field::FieldSet,
        metadata::Kind,
        subscriber::Interest,
        Level, Metadata,
    };

    use super::*;

    struct TestCallsite;

    static TEST_CALLSITE: TestCallsite = TestCallsite;

    impl Callsite for TestCallsite {
        fn set_interest(&self, _: Interest) {}

        fn metadata(&self) -> &Metadata<'_> {
            unreachable!("the tests ask the filter directly")
        }
    }

    /// Whether the matrix's composed filter enables an event at `level` from `target`.
    fn enables(matrix: &LevelMatrix, target: &'static str, level: Level) -> bool {
        let metadata: &'static Metadata<'static> = Box::leak(Box::new(Metadata::new(
            "event",
            target,
            level,
            None,
            None,
            None,
            FieldSet::new(&[], Identifier(&TEST_CALLSITE)),
            Kind::EVENT,
        )));
        let filter = EnvFilter::builder().parse_lossy(matrix.filter());
        <EnvFilter as Layer<Registry>>::register_callsite(&filter, metadata).is_always()
    }

    #[test]
    fn unset_matrix_follows_the_startup_filter() {
        let matrix = LevelMatrix::new("info,wgpu=error");
        assert!(enables(&matrix, "scene_runner", Level::INFO));
        assert!(!enables(&matrix, "scene_runner", Level::DEBUG));
        assert!(enables(&matrix, "wgpu::device", Level::ERROR));
        assert!(!enables(&matrix, "wgpu::device", Level::WARN));
    }

    #[test]
    fn a_set_category_overrides_the_startup_directives_under_it() {
        let mut matrix = LevelMatrix::new("info,wgpu=error,bevy_animation=error,matrix=error");
        matrix.set("engine", Some(LevelFilter::DEBUG)).unwrap();
        assert!(enables(&matrix, "wgpu::device", Level::DEBUG));
        assert!(enables(&matrix, "bevy_animation::graph", Level::DEBUG));
        assert!(!enables(&matrix, "bevy_render", Level::TRACE));
        // outside the category: unchanged
        assert!(!enables(&matrix, "matrix", Level::WARN));
        assert!(enables(&matrix, "bevy_kira_audio", Level::INFO));
        assert!(!enables(&matrix, "bevy_kira_audio", Level::DEBUG));
    }

    #[test]
    fn resetting_a_category_restores_the_startup_filter() {
        let mut matrix = LevelMatrix::new("info,wgpu=error");
        matrix.set("engine", Some(LevelFilter::TRACE)).unwrap();
        matrix.set("engine", None).unwrap();
        assert_eq!(matrix.level("engine"), None);
        assert!(!enables(&matrix, "wgpu", Level::WARN));
        assert!(enables(&matrix, "bevy_render", Level::INFO));
        assert!(!enables(&matrix, "bevy_render", Level::DEBUG));
    }

    #[test]
    fn the_default_category_sets_unnamed_targets() {
        let mut matrix = LevelMatrix::new("info,symphonia=warn");
        matrix
            .set(DEFAULT_CATEGORY, Some(LevelFilter::WARN))
            .unwrap();
        assert_eq!(matrix.level(DEFAULT_CATEGORY), Some(LevelFilter::WARN));
        assert!(!enables(&matrix, "platform", Level::INFO));
        assert!(enables(&matrix, "platform", Level::WARN));
        // an unset category the startup filter doesn't name follows it
        assert!(!enables(&matrix, "scene_runner", Level::INFO));
        assert!(!enables(&matrix, "symphonia", Level::INFO));
    }

    #[test]
    fn a_longer_prefix_of_an_unset_category_keeps_its_level() {
        let mut matrix = LevelMatrix::new("info");
        matrix.set("media", Some(LevelFilter::TRACE)).unwrap();
        assert!(enables(&matrix, "av::video", Level::TRACE));
        assert!(enables(&matrix, "avatar", Level::INFO));
        assert!(!enables(&matrix, "avatar", Level::DEBUG));
    }

    #[test]
    fn a_longer_prefix_keeps_the_runtime_default() {
        let mut matrix = LevelMatrix::new("info");
        matrix
            .set(DEFAULT_CATEGORY, Some(LevelFilter::WARN))
            .unwrap();
        matrix.set("media", Some(LevelFilter::TRACE)).unwrap();
        assert!(!enables(&matrix, "avatar", Level::INFO));
        assert!(enables(&matrix, "avatar", Level::WARN));
    }

    #[test]
    fn a_longer_prefix_keeps_a_startup_directive_of_the_set_category() {
        let mut matrix = LevelMatrix::new("info,bevy=warn");
        matrix.set("engine", Some(LevelFilter::DEBUG)).unwrap();
        assert!(enables(&matrix, "bevy_render", Level::DEBUG));
        assert!(enables(&matrix, "bevy_kira_audio", Level::WARN));
        assert!(!enables(&matrix, "bevy_kira_audio", Level::INFO));
    }

    #[test]
    fn a_plain_target_counts_as_trace_for_a_longer_prefix() {
        let mut matrix = LevelMatrix::new("info,bevy");
        matrix.set("engine", Some(LevelFilter::WARN)).unwrap();
        assert!(!enables(&matrix, "bevy_render", Level::INFO));
        assert!(enables(&matrix, "bevy_kira_audio", Level::TRACE));
    }

    #[test]
    fn a_filter_without_a_bare_level_keeps_unnamed_targets_off() {
        let mut matrix = LevelMatrix::new("scene_runner=debug");
        matrix.set("media", Some(LevelFilter::INFO)).unwrap();
        assert!(!enables(&matrix, "avatar", Level::ERROR));
        assert!(enables(&matrix, "av", Level::INFO));
        assert!(enables(&matrix, "scene_runner", Level::DEBUG));
    }

    #[test]
    fn span_directives_are_kept_verbatim() {
        let matrix = LevelMatrix::new("info,comms[connect{realm=x}]=debug");
        assert_eq!(matrix.filter(), "info,comms[connect{realm=x}]=debug");
    }

    #[test]
    fn an_unknown_category_is_refused() {
        let mut matrix = LevelMatrix::new("info");
        assert!(matrix.set("nope", Some(LevelFilter::INFO)).is_err());
        assert_eq!(matrix.filter(), "info");
    }
}
