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
pub use containment::{ContainmentError, check_within_root, is_within_root, normalize_script_path};
pub mod crdt_gen;
pub mod entity_names;
pub mod jsjson;
pub mod prebuilt;
pub use prebuilt::SMART_REGISTRY_KEYS;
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
    /// Detailed containment check returning the reason a path was rejected
    /// (path escape, I/O error, etc.). Defaults to delegating to
    /// [`Self::is_contained`].
    fn check_contained(&self, rel: &str) -> Result<(), ContainmentError> {
        if self.is_contained(rel) {
            Ok(())
        } else {
            Err(ContainmentError::EscapesRoot)
        }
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

/// A file path as the quoted module specifier of generated code: forward slashes, JSON quoting.
/// Every path that the build writes into an `import` or `export` goes through it.
pub fn module_literal(path: &str) -> String {
    serde_json::Value::from(path.replace('\\', "/")).to_string()
}

/// What the generated entrypoint needs to start the scene's scripts.
#[derive(Default)]
pub struct Scripts {
    /// `import * as script_<path> from "<root>/<path>"`, one line for each script file.
    pub imports: String,
    /// The second argument of `_initializeScripts`, with its comma: the
    /// instances to start. Empty when the scene has no script.
    pub argument: String,
    /// Normalized scene-relative paths of every valid script entry referenced
    /// across composites (including any skipped by filesystem containment),
    /// sorted and deduplicated.
    pub script_paths: Vec<String>,
    /// Warnings for composites or script entries that could not be instanced.
    pub skipped: Vec<String>,
}

impl Scripts {
    /// Whether the scene has no script to start.
    pub fn is_empty(&self) -> bool {
        self.imports.is_empty()
    }
}

fn script_rejection_message(path: &str, rel: &str, err: &ContainmentError) -> String {
    match err {
        ContainmentError::Empty => format!("empty script path in {rel} is ignored"),
        ContainmentError::NulByte => {
            format!("script path {path:?} in {rel} contains a NUL byte and is ignored")
        }
        ContainmentError::QueryString => {
            format!("script path {path:?} in {rel} contains a query string ('?') and is ignored")
        }
        ContainmentError::EscapesRoot => {
            format!("script path {path:?} in {rel} escapes the scene directory and is ignored")
        }
        ContainmentError::Io(detail) => {
            format!("script path {path:?} in {rel} could not be accessed ({detail}) and is ignored")
        }
    }
}

fn write_script_instance(script: &jsjson::JsValue, entity: u64, out: &mut String) {
    use std::fmt::Write as _;
    let jsjson::JsValue::Object(entries) = script else {
        composite_norm::write_json(script, out);
        return;
    };
    let mut has_indexed = false;
    for (k, _) in entries {
        if jsjson::array_index(k).is_some() {
            has_indexed = true;
            break;
        }
    }
    out.push('{');
    let mut wrote_entity = false;
    let mut first = true;
    let mut emit_field = |k: &str, val: &jsjson::JsValue| {
        if !first {
            out.push(',');
        }
        first = false;
        jsjson::write_string(k, out);
        out.push(':');
        if k == "entity" {
            let _ = write!(out, "{entity}");
            wrote_entity = true;
        } else {
            composite_norm::write_json(val, out);
        }
    };
    if !has_indexed {
        for (k, val) in entries {
            emit_field(k, val);
        }
    } else {
        for (k, val) in jsjson::ordered_entries(entries) {
            emit_field(k, val);
        }
    }
    if !wrote_entity {
        if !first {
            out.push(',');
        }
        out.push_str("\"entity\":");
        let _ = write!(out, "{entity}");
    }
    out.push('}');
}

/// `@dcl/sdk-commands` `getAllComposites` and `collectScriptData`: each entry
/// of an `asset-packs::Script` value is one instance of that file's module on
/// its entity, and the instances of one file stay together. `root` is the
/// scene folder as the bundler sees it.
pub fn scripts(files: &dyn SceneFiles, root: &str) -> Scripts {
    use crate::jsjson::JsValue;
    use std::collections::HashMap;

    let mut normalizer = composite_norm::CompositeNormalizer::new();
    let mut out = Scripts::default();
    let mut modules: Vec<(String, Vec<(u64, JsValue)>)> = Vec::new();
    let mut module_index: HashMap<String, usize> = HashMap::new();
    let mut contained_cache: HashMap<String, Result<(), ContainmentError>> = HashMap::new();
    for rel in find_composites(files) {
        let composite = read_composite_text(files, &rel)
            .map_err(anyhow::Error::msg)
            .and_then(|raw| normalizer.normalize_value(&raw));
        let composite = match composite {
            Ok(composite) => composite,
            Err(err) => {
                out.skipped.push(format!(
                    "composite {rel} can't be instanced, so its components are ignored: {err:#}"
                ));
                continue;
            }
        };
        let JsValue::Object(root_fields) = composite else {
            continue;
        };
        let Some(JsValue::Array(components)) = root_fields
            .into_iter()
            .find_map(|(k, v)| (k == "components").then_some(v))
        else {
            continue;
        };
        for component in components {
            let JsValue::Object(comp_fields) = component else {
                continue;
            };
            let mut is_script = false;
            let mut data = None;
            for (k, v) in comp_fields {
                if k == "name" {
                    is_script = v.as_str() == Some("asset-packs::Script");
                } else if k == "data" {
                    data = Some(v);
                }
            }
            if !is_script {
                continue;
            }
            let Some(JsValue::Object(entries)) = data else {
                continue;
            };
            for (entity_key, entry) in entries {
                let JsValue::Object(entry_fields) = entry else {
                    continue;
                };
                let mut has_binary = false;
                let mut json_val = None;
                for (k, v) in entry_fields {
                    if k == "binary" {
                        has_binary = !matches!(v, JsValue::Null);
                    } else if k == "json" && !matches!(v, JsValue::Null) {
                        json_val = Some(v);
                    }
                }
                if has_binary && json_val.is_none() {
                    out.skipped.push(format!(
                        "binary asset-packs::Script entry for entity {entity_key} in {rel} is not started by the Rust scene builder and is ignored"
                    ));
                    continue;
                }
                let Ok(entity) = entity_key.parse::<u64>() else {
                    out.skipped.push(format!(
                        "asset-packs::Script entry for non-numeric entity {entity_key:?} in {rel} is ignored"
                    ));
                    continue;
                };
                let Some(JsValue::Object(json_fields)) = json_val else {
                    continue;
                };
                let Some(JsValue::Array(items)) = json_fields
                    .into_iter()
                    .find_map(|(k, v)| (k == "value").then_some(v))
                else {
                    continue;
                };
                for script in items {
                    let Some(path) = script.get("path").and_then(JsValue::as_str) else {
                        out.skipped.push(format!(
                            "asset-packs::Script entry for entity {entity} in {rel} has a non-string path and is ignored"
                        ));
                        continue;
                    };
                    let safe_path = match normalize_script_path(path) {
                        Ok(safe_path) => safe_path,
                        Err(err) => {
                            out.skipped.push(script_rejection_message(path, &rel, &err));
                            continue;
                        }
                    };
                    out.script_paths.push(safe_path.clone());
                    let check = contained_cache
                        .entry(safe_path.clone())
                        .or_insert_with(|| files.check_contained(&safe_path));
                    if let Err(err) = check {
                        out.skipped.push(script_rejection_message(path, &rel, err));
                        continue;
                    }
                    if let Some(&idx) = module_index.get(&safe_path) {
                        modules[idx].1.push((entity, script));
                    } else {
                        let idx = modules.len();
                        module_index.insert(safe_path.clone(), idx);
                        modules.push((safe_path, vec![(entity, script)]));
                    }
                }
            }
        }
    }
    out.script_paths.sort();
    out.script_paths.dedup();
    let root = root.trim_end_matches(['/', '\\']);
    let mut lines = Vec::new();
    let mut inst_buf = String::new();
    for (index, (path, instances)) in modules.iter().enumerate() {
        let stem = path.strip_suffix(".tsx").or(path.strip_suffix(".ts"));
        let name = stem
            .unwrap_or(path)
            .replace(|c: char| !c.is_ascii_alphanumeric(), "_");
        let ident = format!("script_{index}_{name}");
        let file = module_literal(&format!("{root}/{path}"));
        out.imports += &format!("import * as {ident} from {file}\n");
        for (entity, instance) in instances {
            inst_buf.clear();
            write_script_instance(instance, *entity, &mut inst_buf);
            lines.push(format!("  {{ ...{inst_buf}, module: {ident} }}"));
        }
    }
    if !lines.is_empty() {
        out.argument = format!(", [\n{}\n]", lines.join(",\n"));
    }
    out
}

/// `.dcl-one/sdk-boot.js`, which the generated entrypoint imports before the scene.
///
/// It registers the composite provider. A scene that calls `initAssetPacks()` at module scope
/// reads that provider while its own module body runs, and the bundler emits the body of
/// `@dcl/sdk` at the end of the chunk. It is a separate module because the statements of the
/// entrypoint run after every import, and the bundler does not keep an earlier side-effect
/// import of `@dcl/sdk` in its place.
pub const SDK_BOOT: &str = "import { engine, setCompositeProvider } from '@dcl/sdk/ecs'\n\
                        import { compositeProvider } from '@dcl/sdk/composite-provider'\n\
                        setCompositeProvider(engine, compositeProvider)\n";

fn indent_lines(text: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    text.lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{pad}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn startup_block(scripts: &Scripts) -> String {
    let main_call = "const maybePromise = (entrypoint as any).main()\n\
                     if (maybePromise && typeof maybePromise === 'object' && typeof (maybePromise as unknown as Promise<unknown>).then === 'function') {\n  \
                       maybePromise.catch(__reportSceneError)\n\
                     }";
    let call_main = if scripts.is_empty() {
        indent_lines(main_call, 4)
    } else {
        format!(
            "    if ((entrypoint as any).main !== undefined) {{\n{}\n    }}",
            indent_lines(main_call, 6)
        )
    };
    let system = format!(
        "function _INTERNAL_startup_system() {{\n  \
           try {{\n    \
             _initializeScripts(engine{})\n\n\
             {call_main}\n  \
           }} catch (e) {{\n    \
             __reportSceneError(e)\n  \
           }} finally {{\n    \
             engine.removeSystem(_INTERNAL_startup_system)\n  \
           }}\n\
         }}\n\
         engine.addSystem(_INTERNAL_startup_system, Infinity)",
        scripts.argument
    );
    if scripts.is_empty() {
        format!(
            "if ((entrypoint as any).main !== undefined) {{\n{}\n}}",
            indent_lines(&system, 2)
        )
    } else {
        system
    }
}

/// Generated `.dcl-one/entrypoint.ts` shared by `dcl-scene-cli` and
/// `dcl-scene-build`. `entry` is the path of the scene's own entry file, not
/// quoted. Comments are part of the output because development builds inline
/// this file's source into the scene chunk's sourcemap.
pub fn entrypoint_code(entry: &str, editor_scene: bool, scripts: &Scripts) -> String {
    let safe_entry = module_literal(entry);
    // The scene chunk holds the script modules: `~sdk/script-utils` is in a
    // chunk that no scene owns, so the scene gives it the instances to start.
    let composite_fill = format!(
        "import {{ compositeFromLoader as __sceneComposites }} from './all-composites.js'\nObject.assign(compositeFromLoader, __sceneComposites)\n{}",
        scripts.imports
    );
    let startup_block = startup_block(scripts);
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
/// staged scene chunk, `sdk-smart-items.js`, `scene.js`, the loader stub, and
/// `main.crdt`. On `wasm32` (single-threaded) or filesystems where advisory
/// locks are unavailable (`Unsupported`, `ENOLCK`, `ENOSYS`, `EOPNOTSUPP`),
/// the guard degrades to a no-op.
pub struct BuildLock {
    #[cfg(not(target_arch = "wasm32"))]
    _file: Option<std::fs::File>,
}

#[cfg(not(target_arch = "wasm32"))]
fn is_lock_unsupported(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        // POSIX/Linux/macOS errnos where advisory locks are unavailable (for
        // example NFS without lockd or restricted filesystems): ENOLCK, ENOSYS,
        // EOPNOTSUPP / ENOTSUP.
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        const UNSUPPORTED_RAW: &[i32] = &[37, 38, 95];
        #[cfg(target_os = "macos")]
        const UNSUPPORTED_RAW: &[i32] = &[77, 78, 45];
        #[cfg(not(any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ),
            target_os = "macos"
        )))]
        const UNSUPPORTED_RAW: &[i32] = &[];
        if err
            .raw_os_error()
            .is_some_and(|code| UNSUPPORTED_RAW.contains(&code))
        {
            return true;
        }
    }
    false
}

impl BuildLock {
    #[allow(
        clippy::print_stderr,
        reason = "informs the user on stderr when waiting for a concurrent build lock"
    )]
    pub fn acquire(root: &std::path::Path) -> anyhow::Result<Self> {
        Self::acquire_with_wait_notice(root, || {
            eprintln!("waiting for another build to finish\u{2026}");
        })
    }

    /// Like [`Self::acquire`], invoking `on_wait` once before blocking when
    /// another build already holds the lock.
    pub fn acquire_with_wait_notice(
        root: &std::path::Path,
        on_wait: impl FnOnce(),
    ) -> anyhow::Result<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (root, on_wait);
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
            match file.try_lock() {
                Ok(()) => Ok(Self { _file: Some(file) }),
                Err(std::fs::TryLockError::Error(e)) if is_lock_unsupported(&e) => {
                    Ok(Self { _file: None })
                }
                Err(std::fs::TryLockError::Error(e)) => {
                    Err(e).with_context(|| format!("locking {}", path.display()))
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    on_wait();
                    match file.lock() {
                        Ok(()) => Ok(Self { _file: Some(file) }),
                        Err(e) if is_lock_unsupported(&e) => Ok(Self { _file: None }),
                        Err(e) => Err(e).with_context(|| format!("locking {}", path.display())),
                    }
                }
            }
        }
    }
}

/// Writes the updated loader stub BEFORE removing any stale smart-item chunk so
/// no reader ever fetches a loader pointing at a deleted `sdk-smart-items.js`.
/// When `write_loader` fails, `stale_smart_chunk` is left intact.
#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
pub fn write_loader_then_cleanup(
    write_loader: impl FnOnce() -> anyhow::Result<()>,
    stale_smart_chunk: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    write_loader()?;
    if let Some(path) = stale_smart_chunk {
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

/// RAII dot-prefixed staging path `.<name>.staging` in the exact same
/// directory as `final_scene` (same filesystem for atomic rename, same
/// directory depth for exact relative dev source-map paths, skipped by dotfile
/// deployment/watch walkers, automatically removed on `Drop` on failure).
#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
pub struct StagedScene {
    path: std::path::PathBuf,
    committed: bool,
}

#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
impl StagedScene {
    pub fn new(final_scene: &std::path::Path) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        if let Some(parent) = final_scene.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let name = final_scene
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("scene.js");
        let path = final_scene.with_file_name(format!(".{name}.staging"));
        // A leftover at this path, such as a symlink the scene ships, is not written through.
        let _ = std::fs::remove_file(&path);
        Ok(Self {
            path,
            committed: false,
        })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn commit(self, final_scene: &std::path::Path) -> anyhow::Result<()> {
        self.commit_with_sourcemap(final_scene, true)
    }

    /// Commits the staged scene bundle to `final_scene`. When `check_sourcemap`
    /// is `false` (production builds emitted without an inline source map),
    /// skips reading the bundle back from disk before renaming.
    pub fn commit_with_sourcemap(
        mut self,
        final_scene: &std::path::Path,
        check_sourcemap: bool,
    ) -> anyhow::Result<()> {
        use anyhow::Context as _;
        if check_sourcemap
            && let Some(final_name) = final_scene.file_name().and_then(|n| n.to_str())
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
        })?;
        self.committed = true;
        Ok(())
    }
}

#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
impl Drop for StagedScene {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.path);
        }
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
                {"path": "s/in\0valid.ts", "priority": 0},
                {"path": "", "priority": 0},
                {"path": 42, "priority": 0},
                {"path": "s/file#1.ts", "priority": 0},
                {"path": "s/foo-bar.ts", "priority": 0},
                {"path": "s/foo_bar.ts", "priority": 0},
                {"path": "s/foo_bar.tsx", "priority": 0}
            ]}},
            "not-a-number": {"json": {"value": [{"path": "s/ignored.ts", "priority": 0}]}}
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
        assert_eq!(found.skipped.len(), 9, "{:?}", found.skipped);
        assert_eq!(
            found
                .skipped
                .iter()
                .filter(|m| m.contains("escapes the scene directory"))
                .count(),
            4
        );
        assert!(
            found
                .skipped
                .iter()
                .any(|m| m.contains("contains a query string ('?')"))
        );
        assert!(
            found
                .skipped
                .iter()
                .any(|m| m.contains("contains a NUL byte"))
        );
        assert!(
            found
                .skipped
                .iter()
                .any(|m| m.contains("empty script path"))
        );
        assert!(found.skipped.iter().any(|m| m.contains("non-string path")));
        assert!(
            found
                .skipped
                .iter()
                .any(|m| m.contains("non-numeric entity"))
        );
        assert_eq!(
            found.imports,
            concat!(
                "import * as script_0_s_file_1 from \"/scene/s/file#1.ts\"\n",
                "import * as script_1_s_foo_bar from \"/scene/s/foo-bar.ts\"\n",
                "import * as script_2_s_foo_bar from \"/scene/s/foo_bar.ts\"\n",
                "import * as script_3_s_foo_bar from \"/scene/s/foo_bar.tsx\"\n",
            )
        );
    }

    #[test]
    fn scripts_caches_containment_per_normalized_path_and_surfaces_io_errors() {
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingFiles {
            inner: BTreeMap<String, Vec<u8>>,
            checks: AtomicUsize,
        }

        impl SceneFiles for CountingFiles {
            fn list(&self) -> Vec<String> {
                self.inner.list()
            }
            fn read(&self, rel: &str) -> Option<Vec<u8>> {
                self.inner.read(rel)
            }
            fn check_contained(&self, rel: &str) -> Result<(), ContainmentError> {
                self.checks.fetch_add(1, Ordering::Relaxed);
                if rel == "s/denied.ts" {
                    Err(ContainmentError::Io("permission denied".to_string()))
                } else {
                    Ok(())
                }
            }
        }

        let comp = json!({
            "version": 1,
            "components": [
                {"name": "core::Transform", "data": {}},
                {
                    "name": "asset-packs::Script",
                    "jsonSchema": {"type": "object"},
                    "data": {
                        "512": {"json": {"value": [{"path": "s/shared.ts", "priority": 0}]}},
                        "513": {"json": {"value": [{"path": "./s/shared.ts", "priority": 1}]}},
                        "514": {"json": {"value": [{"path": "s\\shared.ts", "priority": 2}]}},
                        "515": {"json": {"value": [{"path": "s/denied.ts", "priority": 0}]}}
                    }
                }
            ]
        })
        .to_string();
        let files = CountingFiles {
            inner: [("main.composite".to_string(), comp.into())].into(),
            checks: AtomicUsize::new(0),
        };
        let found = scripts(&files, "/scene");
        assert_eq!(
            files.checks.load(Ordering::Relaxed),
            2,
            "expected one containment check per unique normalized path"
        );
        assert_eq!(found.skipped.len(), 1);
        assert!(
            found.skipped[0].contains("could not be accessed (permission denied)"),
            "{:?}",
            found.skipped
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
    fn build_lock_serializes_concurrent_acquisitions_and_notifies_when_contended() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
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

        let uncontended_waits = AtomicUsize::new(0);
        let first = BuildLock::acquire_with_wait_notice(&dir, || {
            uncontended_waits.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        assert_eq!(uncontended_waits.load(Ordering::SeqCst), 0);

        let acquired_second = Arc::new(AtomicBool::new(false));
        let wait_notices = Arc::new(AtomicUsize::new(0));
        let flag = acquired_second.clone();
        let notices = wait_notices.clone();
        let dir_clone = dir.clone();
        let handle = std::thread::spawn(move || {
            let _second = BuildLock::acquire_with_wait_notice(&dir_clone, || {
                notices.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
            flag.store(true, Ordering::SeqCst);
        });

        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !acquired_second.load(Ordering::SeqCst),
            "second BuildLock::acquire must wait while first lock is held"
        );
        assert_eq!(
            wait_notices.load(Ordering::SeqCst),
            1,
            "contended BuildLock must emit wait notice before blocking"
        );
        drop(first);
        handle.join().unwrap();
        assert!(
            acquired_second.load(Ordering::SeqCst),
            "second BuildLock::acquire must proceed after first lock drops"
        );

        assert!(is_lock_unsupported(&std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "unsupported"
        )));
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        assert!(is_lock_unsupported(&std::io::Error::from_raw_os_error(37)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
    #[test]
    fn write_loader_then_cleanup_preserves_stale_smart_chunk_on_error() {
        let dir = std::env::temp_dir().join(format!(
            "dcl-loader-cleanup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let smart = dir.join("sdk-smart-items.js");
        std::fs::write(&smart, "// smart").unwrap();

        let err = write_loader_then_cleanup(|| anyhow::bail!("disk full"), Some(&smart));
        assert!(err.is_err());
        assert!(
            smart.exists(),
            "failed loader write must leave stale smart chunk intact"
        );

        write_loader_then_cleanup(|| Ok(()), Some(&smart)).unwrap();
        assert!(
            !smart.exists(),
            "successful loader write must remove stale smart chunk"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn staged_scene_replaces_a_symlink_at_its_path() {
        let dir = std::env::temp_dir().join(format!(
            "dcl-staged-symlink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let target = dir.join("target.txt");
        std::fs::write(&target, "kept").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("bin/.scene.js.staging")).unwrap();

        let staging = StagedScene::new(&dir.join("bin/scene.js")).unwrap();
        std::fs::write(staging.path(), "bundle").unwrap();
        staging.commit(&dir.join("bin/scene.js")).unwrap();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
        assert_eq!(
            std::fs::read_to_string(dir.join("bin/scene.js")).unwrap(),
            "bundle"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_trims_trailing_root_slashes() {
        use serde_json::json;
        let comp = json!({
            "version": 1,
            "components": [
                {"name": "core::Transform", "data": {}},
                {
                    "name": "asset-packs::Script",
                    "jsonSchema": {"type": "object"},
                    "data": {"512": {"json": {"value": [{"path": "s/A.ts", "priority": 0}]}}}
                }
            ]
        })
        .to_string();
        let files: BTreeMap<String, Vec<u8>> = [("main.composite".to_string(), comp.into())].into();
        assert_eq!(
            scripts(&files, "/scene/").imports,
            "import * as script_0_s_A from \"/scene/s/A.ts\"\n"
        );
        assert_eq!(
            scripts(&files, "/").imports,
            "import * as script_0_s_A from \"/s/A.ts\"\n"
        );
        assert_eq!(
            scripts(&files, r"C:\scene\").imports,
            "import * as script_0_s_A from \"C:/scene/s/A.ts\"\n"
        );
    }
}
