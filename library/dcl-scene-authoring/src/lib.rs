//! Core of the SDK7 scene toolchain: composite normalization, jsonSchema
//! CRDT encoding, native `main.crdt` and `entity-names.ts` generation, and the
//! production form of the loader stub. The authoring core reads scene files
//! through [`SceneFiles`] without touching `std::fs` or the network so it
//! builds for `wasm32-unknown-unknown`; [`containment`], [`BuildLock`], and
//! [`StagedScene`] provide shared filesystem helpers for `dcl-scene-cli` and
//! `dcl-scene-build`.

// Shared with the scene CLI; not part of the documented API.
#[doc(hidden)]
pub mod casts;
pub mod composite_norm;
pub mod containment;
pub use containment::is_within_root;
pub mod crdt_gen;
pub mod entity_names;
pub mod jsjson;
pub mod schema_crdt;

use std::collections::BTreeMap;

/// A composite larger than this is refused rather than parsed; the native
/// walker applies the cap before a path ever reaches [`SceneFiles::list`].
pub const COMPOSITE_FILE_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// A scene's files as the authoring core sees them: relative, forward-slash
/// paths under the project root, and their bytes. Implementations prune what
/// the native walker prunes (see [`is_pruned_dir`]) and may drop files they
/// refuse to load; `find_composites` re-applies the name rules so an
/// in-memory map that ships `node_modules` still behaves like the disk walk.
pub trait SceneFiles {
    /// Every file under the root, in any order.
    fn list(&self) -> Vec<String>;
    /// The bytes of one listed file; None when it is missing or unreadable.
    fn read(&self, rel: &str) -> Option<Vec<u8>>;
    /// Whether a normalized relative path stays inside the scene root after
    /// following symlinks. In-memory file maps have no symlinks, so the
    /// default is `true`.
    fn is_contained(&self, _rel: &str) -> bool {
        true
    }
}

impl SceneFiles for BTreeMap<String, Vec<u8>> {
    fn list(&self) -> Vec<String> {
        self.keys().cloned().collect()
    }

    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        self.get(rel).cloned()
    }
}

/// Directories the composite walk never enters: dot-entries and the three
/// build/dependency trees.
pub fn is_pruned_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "bin" | "dist")
}

/// Is `rel` a composite the walk would have found: a `.composite` file, not
/// dot-prefixed, with no pruned directory on its path?
pub fn is_composite_path(rel: &str) -> bool {
    let mut segments = rel.split('/').peekable();
    while let Some(segment) = segments.next() {
        let is_file = segments.peek().is_none();
        if is_file {
            return segment.ends_with(".composite") && !segment.starts_with('.');
        }
        if is_pruned_dir(segment) {
            return false;
        }
    }
    false
}

/// Every composite the scene ships, ordered like the native walk sorted its
/// paths (component by component, so `a/x` sorts before `a-b/x`); later
/// entries override earlier ones wherever the core instances them.
pub fn find_composites(files: &dyn SceneFiles) -> Vec<String> {
    let mut out: Vec<String> = files
        .list()
        .into_iter()
        .filter(|rel| is_composite_path(rel))
        .collect();
    out.sort_by(|a, b| a.split('/').cmp(b.split('/')));
    out
}

/// A composite's text, or why it could not be loaded.
pub(crate) fn read_composite_text(files: &dyn SceneFiles, rel: &str) -> Result<String, String> {
    let bytes = files
        .read(rel)
        .ok_or_else(|| format!("reading {rel}: not readable"))?;
    String::from_utf8(bytes).map_err(|e| format!("reading {rel}: {e}"))
}

/// `.dcl-one/sdk-boot.js`, which the generated entrypoint imports before the scene.
pub const SDK_BOOT: &str = "import { engine, setCompositeProvider } from '@dcl/sdk/ecs'\n\
                        import { compositeProvider } from '@dcl/sdk/composite-provider'\n\
                        setCompositeProvider(engine, compositeProvider)\n";

/// What the generated entrypoint needs to start the scene's scripts.
#[derive(Default)]
pub struct Scripts {
    /// `import * as script_<path> from "<root>/<path>"`, one line for each script file.
    imports: String,
    /// The second argument of `_initializeScripts`, with its comma: the
    /// instances to start. Empty when the scene has no script.
    argument: String,
    /// The composites that cannot be instanced. Their components are ignored.
    pub skipped: Vec<String>,
}

impl Scripts {
    /// Whether the scene has no script to start.
    pub fn is_empty(&self) -> bool {
        self.imports.is_empty()
    }

    /// The generated entrypoint of a split build: the scene's `main`, after
    /// its scripts. Its comments are part of the output: a development build
    /// inlines this file's source into the scene chunk's sourcemap.
    pub fn entrypoint(&self, safe_entry: &str, editor_scene: bool) -> String {
        // The scene chunk holds the script modules: `~sdk/script-utils` is in a
        // chunk that no scene owns, so the scene gives it the instances to start.
        let composite_fill = format!(
            "import {{ compositeFromLoader as __sceneComposites }} from './all-composites.js'\nObject.assign(compositeFromLoader, __sceneComposites)\n{}",
            self.imports
        );
        let script_instances = &self.argument;
        let startup_block = if self.is_empty() {
            r#"if ((entrypoint as any).main !== undefined) {
  function _INTERNAL_startup_system() {
    try {
      _initializeScripts(engine)

      const maybePromise = (entrypoint as any).main()
      if (maybePromise && typeof maybePromise === 'object' && typeof (maybePromise as unknown as Promise<unknown>).then === 'function') {
        maybePromise.catch(__reportSceneError)
      }
    } catch (e) {
      __reportSceneError(e)
    } finally {
      engine.removeSystem(_INTERNAL_startup_system)
    }
  }
  engine.addSystem(_INTERNAL_startup_system, Infinity)
}"#
                .to_string()
        } else {
            format!(
                r#"function _INTERNAL_startup_system() {{
  try {{
    _initializeScripts(engine{script_instances})

    if ((entrypoint as any).main !== undefined) {{
      const maybePromise = (entrypoint as any).main()
      if (maybePromise && typeof maybePromise === 'object' && typeof (maybePromise as unknown as Promise<unknown>).then === 'function') {{
        maybePromise.catch(__reportSceneError)
      }}
    }}
  }} catch (e) {{
    __reportSceneError(e)
  }} finally {{
    engine.removeSystem(_INTERNAL_startup_system)
  }}
}}
engine.addSystem(_INTERNAL_startup_system, Infinity)"#
            )
        };
        let editor_block = if editor_scene {
            "\nimport { syncEntity } from '@dcl/sdk/network'\nimport players from '@dcl/sdk/players'\nimport { setCompositeProvider } from '@dcl/sdk/ecs'\nimport { initAssetPacks } from '@dcl/asset-packs/dist/scene-entrypoint'\nsetCompositeProvider(engine, compositeProvider)\ninitAssetPacks(engine, { syncEntity }, players)\n"
                .to_string()
        } else {
            "false".to_string()
        };
        format!(
            r#"// BEGIN AUTO GENERATED CODE "~sdk/scene-entrypoint"
"use strict";
import {{ engine, NetworkEntity }} from '@dcl/sdk/ecs'
import * as sdk from '@dcl/sdk'
import {{ compositeProvider }} from '@dcl/sdk/composite-provider'
import {{ compositeFromLoader }} from '~sdk/all-composites'
import {{ _initializeScripts }} from '~sdk/script-utils'
// Registers the composite provider before evaluating the scene module.
// Scene modules that call initAssetPacks() at module scope read this provider
// during evaluation; keeping registration in a separate module imported ahead
// of the scene ensures it runs before the scene body.
import './sdk-boot.js'
import * as entrypoint from {safe_entry}
{composite_fill}
{editor_block}

// `console.error(e)` drops the frames, and the host captures its own stack at
// the call site — this catch block. `e.stack` carries the throw site, so it is
// a superset of what upstream prints.
function __reportSceneError(e: any) {{
  console.error(e && e.stack ? e.stack : e)
}}

{startup_block}

export * from '@dcl/sdk'
export * from {safe_entry}
export * from '~sdk/script-utils'
"#
        )
    }
}

/// `@dcl/sdk-commands` `getAllComposites` and `collectScriptData`: each entry
/// of an `asset-packs::Script` value is one instance of that file's module on
/// its entity, and the instances of one file stay together. `root` is the
/// scene folder as the bundler sees it.
pub fn scripts(files: &dyn SceneFiles, root: &str) -> Scripts {
    use serde_json::Value;
    let mut normalizer = composite_norm::CompositeNormalizer::new();
    let mut out = Scripts::default();
    let mut modules: Vec<(String, Vec<Value>)> = Vec::new();
    for rel in find_composites(files) {
        let composite = read_composite_text(files, &rel)
            .map_err(anyhow::Error::msg)
            .and_then(|raw| normalizer.normalize(&raw))
            .and_then(|json| Ok(serde_json::from_str::<Value>(&json)?));
        let composite = match composite {
            Ok(composite) => composite,
            Err(err) => {
                out.skipped.push(format!(
                    "composite {rel} can't be instanced, so its components are ignored: {err:#}"
                ));
                continue;
            }
        };
        let components = composite["components"].as_array().into_iter().flatten();
        for component in components.filter(|c| c["name"] == "asset-packs::Script") {
            for (entity, entry) in component["data"].as_object().into_iter().flatten() {
                if entry.get("binary").is_some_and(|v| !v.is_null()) && entry["json"].is_null() {
                    out.skipped.push(format!(
                        "binary asset-packs::Script entry for entity {entity} in {rel} is not started by the Rust scene builder and is ignored"
                    ));
                    continue;
                }
                for script in entry["json"]["value"].as_array().into_iter().flatten() {
                    let (Some(path), Ok(entity)) = (script["path"].as_str(), entity.parse::<u64>())
                    else {
                        continue;
                    };
                    let Some(safe_path) = safe_script_path(path).filter(|p| files.is_contained(p))
                    else {
                        out.skipped.push(format!(
                            "script path {path:?} in {rel} escapes the scene directory and is ignored"
                        ));
                        continue;
                    };
                    let mut instance = script.clone();
                    instance["entity"] = entity.into();
                    match modules.iter_mut().find(|(file, _)| file == &safe_path) {
                        Some((_, instances)) => instances.push(instance),
                        None => modules.push((safe_path, vec![instance])),
                    }
                }
            }
        }
    }
    let mut lines = Vec::new();
    for (index, (path, instances)) in modules.iter().enumerate() {
        let stem = path.strip_suffix(".tsx").or(path.strip_suffix(".ts"));
        let name = stem
            .unwrap_or(path)
            .replace(|c: char| !c.is_ascii_alphanumeric(), "_");
        let ident = format!("script_{index}_{name}");
        let file = Value::from(format!("{root}/{path}").replace('\\', "/"));
        out.imports += &format!("import * as {ident} from {file}\n");
        for instance in instances {
            lines.push(format!("  {{ ...{instance}, module: {ident} }}"));
        }
    }
    if !lines.is_empty() {
        out.argument = format!(", [\n{}\n]", lines.join(",\n"));
    }
    out
}

/// Normalizes a composite script path and rejects absolute or parent-escaping paths.
fn safe_script_path(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let normalized = path.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(['?', '#', '\0']) {
        return None;
    }
    if normalized.as_bytes().get(1) == Some(&b':') && normalized.as_bytes()[0].is_ascii_alphabetic()
    {
        return None;
    }
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// The loader stub (`main` of a built scene) without its comment lines,
/// blank lines and indentation, for a production build. `dcl-scene-cli` and
/// `dcl-scene-build` both write it, so their outputs agree. Nothing is
/// renamed and no line is joined: the chunks are direct-eval'd inside this
/// scope, so its identifiers are part of the contract, and the statements
/// rely on their line ends.
pub fn compact_loader(stub: &str) -> String {
    let mut out = String::with_capacity(stub.len());
    for line in stub.lines().map(str::trim) {
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Rewrites the `"file"` property of a trailing inline base64 source map so a
/// bundle built into a staging path (e.g. `.scene.js.staging`) records its
/// final filename (`scene.js`) after atomic rename. Returns `None` when the
/// bundle has no inline base64 source map or `"file"` already matches.
pub fn rewrite_inline_sourcemap_file(content: &str, final_name: &str) -> Option<String> {
    let trimmed_end = content.trim_end_matches(['\r', '\n']);
    let trailing = &content[trimmed_end.len()..];
    let line_start = trimmed_end.rfind('\n').map_or(0, |i| i + 1);
    let last_line = &trimmed_end[line_start..];
    const PREFIXES: [&str; 2] = [
        "//# sourceMappingURL=data:application/json;charset=utf-8;base64,",
        "//# sourceMappingURL=data:application/json;base64,",
    ];
    let (prefix, encoded) = PREFIXES
        .iter()
        .find_map(|p| last_line.strip_prefix(p).map(|rest| (*p, rest)))?;
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let mut map: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&decoded).ok()?;
    if map.get("file").and_then(serde_json::Value::as_str) == Some(final_name) {
        return None;
    }
    map.insert(
        "file".to_string(),
        serde_json::Value::String(final_name.to_string()),
    );
    let updated_json = serde_json::to_vec(&map).ok()?;
    let reencoded = base64::engine::general_purpose::STANDARD.encode(updated_json);
    let mut out =
        String::with_capacity(line_start + prefix.len() + reencoded.len() + trailing.len());
    out.push_str(&trimmed_end[..line_start]);
    out.push_str(prefix);
    out.push_str(&reencoded);
    out.push_str(trailing);
    Some(out)
}

/// Process-wide exclusive lock at `<root>/.dcl-one/build.lock` serializing
/// concurrent scene builds that share `.dcl-one/*` generated inputs, the
/// staged scene chunk, `sdk-smart-items.js`, `scene.js`, and the loader stub.
/// On `wasm32` or filesystems where advisory locks return `Unsupported`, the
/// guard degrades to a no-op.
pub struct BuildLock {
    #[cfg(not(target_arch = "wasm32"))]
    _file: Option<std::fs::File>,
}

impl BuildLock {
    pub fn acquire(root: &std::path::Path) -> anyhow::Result<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = root;
            Ok(Self {})
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use anyhow::Context as _;
            let dir = root.join(".dcl-one");
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            let path = dir.join("build.lock");
            let file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&path)
                .with_context(|| format!("opening {}", path.display()))?;
            match file.lock() {
                Ok(()) => Ok(Self { _file: Some(file) }),
                Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Ok(Self { _file: None }),
                Err(e) => Err(e).with_context(|| format!("locking {}", path.display())),
            }
        }
    }
}

/// RAII dot-prefixed staging path `.<name>.staging` in the exact same
/// directory as `final_scene` (same filesystem for atomic rename, same
/// directory depth for exact relative dev source-map paths, skipped by dotfile
/// deployment/watch walkers, automatically removed on `Drop` on failure).
#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
pub struct StagedScene {
    path: std::path::PathBuf,
}

#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
impl StagedScene {
    pub fn new(final_scene: &std::path::Path) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        if let Some(parent) = final_scene.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let name = final_scene
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("scene.js");
        let path = final_scene.with_file_name(format!(".{name}.staging"));
        Ok(Self { path })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn commit(self, final_scene: &std::path::Path) -> anyhow::Result<()> {
        use anyhow::Context as _;
        if let Some(final_name) = final_scene.file_name().and_then(|n| n.to_str())
            && let Ok(content) = std::fs::read_to_string(&self.path)
            && let Some(updated) = rewrite_inline_sourcemap_file(&content, final_name)
        {
            std::fs::write(&self.path, updated).with_context(|| {
                format!("updating inline source map in {}", self.path.display())
            })?;
        }
        std::fs::rename(&self.path, final_scene).with_context(|| {
            format!(
                "moving staged scene chunk {} into {}",
                self.path.display(),
                final_scene.display()
            )
        })
    }
}

#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
impl Drop for StagedScene {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(paths: &[&str]) -> BTreeMap<String, Vec<u8>> {
        paths.iter().map(|p| (p.to_string(), Vec::new())).collect()
    }

    #[test]
    fn walk_rules_match_the_native_walker() {
        let files = scene(&[
            "main.composite",
            "assets/scene/main.composite",
            "assets/scene/.hidden.composite",
            "node_modules/pkg/x.composite",
            "bin/x.composite",
            "dist/x.composite",
            ".dcl-one/x.composite",
            "assets/other.json",
        ]);
        assert_eq!(
            find_composites(&files),
            vec!["assets/scene/main.composite", "main.composite"]
        );
    }

    #[test]
    fn scripts_keep_one_file_together_and_skip_a_bad_composite() {
        use serde_json::json;
        let none = scripts(&scene(&[]), "/scene");
        assert!(none.imports.is_empty() && none.argument.is_empty() && none.skipped.is_empty());

        let composite = |first: &str, data| {
            let script = json!({"name": "asset-packs::Script", "jsonSchema": {"type": "object"}, "data": data});
            json!({"version": 1, "components": [{"name": first, "data": {}}, script]}).to_string()
        };
        let a = json!({
            "513": {"json": {"value": [{"path": "s/B.ts", "priority": 1}]}},
            "512": {"json": {"value": [{"path": "s/A.tsx", "priority": 0}, {"path": "s/B.ts", "priority": 0}]}},
        });
        let b = json!({"514": {"json": {"value": [{"path": "s/C.ts", "priority": 0}]}}});
        let files: BTreeMap<String, Vec<u8>> = [
            (
                "a.composite".to_string(),
                composite("core::Transform", a).into(),
            ),
            (
                "b.composite".to_string(),
                composite("core::NotAThing", b).into(),
            ),
        ]
        .into();
        let found = scripts(&files, "/scene");
        assert_eq!(
            found.imports,
            "import * as script_0_s_A from \"/scene/s/A.tsx\"\nimport * as script_1_s_B from \"/scene/s/B.ts\"\n"
        );
        assert_eq!(
            found.argument,
            r#", [
  { ...{"path":"s/A.tsx","priority":0,"entity":512}, module: script_0_s_A },
  { ...{"path":"s/B.ts","priority":0,"entity":512}, module: script_1_s_B },
  { ...{"path":"s/B.ts","priority":1,"entity":513}, module: script_1_s_B }
]"#
        );
        assert_eq!(found.skipped.len(), 1);
        assert!(found.skipped[0].contains("b.composite can't be instanced"));
    }

    #[test]
    fn scripts_reject_escaping_paths_and_keep_colliding_names_unique() {
        use serde_json::json;
        let data = json!({
            "512": {"json": {"value": [
                {"path": "../outside.ts", "priority": 0},
                {"path": "/etc/passwd", "priority": 0},
                {"path": "a/../../escape.ts", "priority": 0},
                {"path": "C:\\evil.ts", "priority": 0},
                {"path": "s/link.ts?x=1", "priority": 0},
                {"path": "s/link.ts#frag", "priority": 0},
                {"path": "s/foo-bar.ts", "priority": 0},
                {"path": "s/foo_bar.ts", "priority": 0},
                {"path": "s/foo_bar.tsx", "priority": 0}
            ]}}
        });
        let comp = json!({
            "version": 1,
            "components": [
                {"name": "core::Transform", "data": {}},
                {"name": "asset-packs::Script", "jsonSchema": {"type": "object"}, "data": data}
            ]
        })
        .to_string();
        let files: BTreeMap<String, Vec<u8>> = [("main.composite".to_string(), comp.into())].into();
        let found = scripts(&files, "/scene");
        assert_eq!(found.skipped.len(), 6);
        assert!(
            found
                .skipped
                .iter()
                .all(|m| m.contains("escapes the scene directory"))
        );
        assert_eq!(
            found.imports,
            concat!(
                "import * as script_0_s_foo_bar from \"/scene/s/foo-bar.ts\"\n",
                "import * as script_1_s_foo_bar from \"/scene/s/foo_bar.ts\"\n",
                "import * as script_2_s_foo_bar from \"/scene/s/foo_bar.tsx\"\n",
            )
        );
    }

    #[test]
    fn ordering_is_per_path_component() {
        let files = scene(&["a-b/x.composite", "a/x.composite"]);
        assert_eq!(
            find_composites(&files),
            vec!["a/x.composite", "a-b/x.composite"]
        );
    }

    #[test]
    fn scripts_warn_on_binary_encoded_script_entries() {
        use serde_json::json;
        let comp = json!({
            "version": 1,
            "components": [
                {"name": "core::Transform", "data": {}},
                {
                    "name": "asset-packs::Script",
                    "jsonSchema": {"type": "object"},
                    "data": {"512": {"binary": "AQID"}}
                }
            ]
        })
        .to_string();
        let files: BTreeMap<String, Vec<u8>> = [("main.composite".to_string(), comp.into())].into();
        let found = scripts(&files, "/scene");
        assert!(found.is_empty());
        assert_eq!(found.skipped.len(), 1);
        assert!(found.skipped[0].contains("binary asset-packs::Script entry"));
    }

    #[test]
    fn rewrite_inline_sourcemap_file_updates_file_field_and_preserves_sources() {
        use base64::Engine as _;
        for prefix in [
            "//# sourceMappingURL=data:application/json;charset=utf-8;base64,",
            "//# sourceMappingURL=data:application/json;base64,",
        ] {
            let map = serde_json::json!({
                "version": 3,
                "file": ".scene.js.staging",
                "sources": ["src/index.ts"],
                "mappings": "AAAA"
            });
            let encoded = base64::engine::general_purpose::STANDARD.encode(map.to_string());
            let bundle = format!("console.log(1);\n{prefix}{encoded}\n");
            let updated = rewrite_inline_sourcemap_file(&bundle, "scene.js")
                .expect("inline source map should be rewritten");
            assert!(updated.ends_with('\n'));
            let b64 = updated.split(prefix).nth(1).unwrap().trim();
            let decoded: serde_json::Value = serde_json::from_slice(
                &base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(decoded["file"], "scene.js");
            assert_eq!(decoded["sources"], serde_json::json!(["src/index.ts"]));
            assert!(rewrite_inline_sourcemap_file(&updated, "scene.js").is_none());
        }
        assert!(rewrite_inline_sourcemap_file("console.log(1);\n", "scene.js").is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn build_lock_serializes_concurrent_acquisitions() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!(
            "dcl-build-lock-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let first = BuildLock::acquire(&dir).unwrap();
        let acquired_second = Arc::new(AtomicBool::new(false));
        let flag = acquired_second.clone();
        let dir_clone = dir.clone();
        let handle = std::thread::spawn(move || {
            let _second = BuildLock::acquire(&dir_clone).unwrap();
            flag.store(true, Ordering::SeqCst);
        });

        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !acquired_second.load(Ordering::SeqCst),
            "second BuildLock::acquire must wait while first lock is held"
        );
        drop(first);
        handle.join().unwrap();
        assert!(
            acquired_second.load(Ordering::SeqCst),
            "second BuildLock::acquire must proceed after first lock drops"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
