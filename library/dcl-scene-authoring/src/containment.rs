//! Filesystem containment checks for composite script paths and generated
//! entrypoint imports.
//!
//! Two complementary layers keep both `dcl-scene-cli` and `dcl-scene-build`
//! safe without re-implementing Rolldown's module resolver:
//!
//! 1. [`normalize_script_path`] and [`check_within_root`] reject empty,
//!    absolute, drive-prefixed, query-string, NUL-containing, `..`-escaping,
//!    and out-of-root symlinked script paths before generating imports.
//! 2. [`EntryBoundary`] (wrapped by [`define_script_boundary_plugin!`]) runs
//!    inside Rolldown's `resolve_id` hook on every generated script import so
//!    the actual path resolved by `oxc_resolver` — including extensions,
//!    directory indices, symlinks, and `package.json` `main`/`exports`/`browser`
//!    aliases — is verified inside the scene root.
//!
//! On platforms where `std::fs::canonicalize` returns `Unsupported` (such as
//! in-memory WASI filesystems), containment falls back to lexical path
//! normalization with `std::fs::read_link` resolution (accepting symlinks that
//! stay within the scene root and failing closed when a link escapes, loops, or
//! cannot be read).

use std::path::{Component, Path, PathBuf};

const MAX_SYMLINK_HOPS: usize = 16;

/// Why a composite script path was rejected before bundling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContainmentError {
    /// Empty path or refers only to the scene root itself (e.g. `.`).
    Empty,
    /// Contains a NUL byte (`\0`).
    NulByte,
    /// Contains a `?` query string.
    QueryString,
    /// Absolute path, drive-prefixed path, `..` traversal, or symlink escaping
    /// the scene directory.
    EscapesRoot,
    /// Filesystem I/O or permission error while verifying containment.
    Io(String),
}

/// Normalizes a composite script path and rejects empty, NUL, query-string,
/// absolute, drive-prefixed, or `..`-escaping paths. Filenames containing `#`
/// are permitted (matching Rolldown and `@dcl/sdk-commands`).
pub fn normalize_script_path(rel: &str) -> Result<String, ContainmentError> {
    if rel.is_empty() {
        return Err(ContainmentError::Empty);
    }
    if rel.contains('\0') {
        return Err(ContainmentError::NulByte);
    }
    if rel.contains('?') {
        return Err(ContainmentError::QueryString);
    }
    let normalized = rel.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(ContainmentError::EscapesRoot);
    }
    if normalized.as_bytes().get(1) == Some(&b':') && normalized.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err(ContainmentError::EscapesRoot);
    }
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => return Err(ContainmentError::EscapesRoot),
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(ContainmentError::Empty);
    }
    Ok(parts.join("/"))
}

fn normalize_lexical_path(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 || !out.pop() {
                    return None;
                }
                depth -= 1;
            }
            Component::Normal(part) => {
                out.push(part);
                depth += 1;
            }
        }
    }
    if out.as_os_str().is_empty() {
        return None;
    }
    Some(out)
}

/// Resolves `rel` under `norm_root` lexically while following any symlink
/// components via `std::fs::read_link`, enforcing that every resolved target
/// remains inside `norm_root`. Fails closed if `read_link` is unsupported,
/// loops past [`MAX_SYMLINK_HOPS`], or points outside `norm_root`.
fn check_within_lexical_root(
    norm_root: &Path,
    rel: &str,
    hops_left: usize,
) -> Result<(), ContainmentError> {
    let mut cur = norm_root.to_path_buf();
    let parts: Vec<&str> = rel
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    for (idx, part) in parts.iter().enumerate() {
        if *part == ".." {
            return Err(ContainmentError::EscapesRoot);
        }
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if hops_left == 0 {
                    return Err(ContainmentError::EscapesRoot);
                }
                let target = match std::fs::read_link(&cur) {
                    Ok(target) => target,
                    Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                        return Err(ContainmentError::EscapesRoot);
                    }
                    Err(e) => return Err(ContainmentError::Io(e.to_string())),
                };
                let joined = if target.is_absolute() {
                    target
                } else {
                    cur.parent().unwrap_or(norm_root).join(target)
                };
                let Some(mut resolved) = normalize_lexical_path(&joined) else {
                    return Err(ContainmentError::EscapesRoot);
                };
                for tail in &parts[idx + 1..] {
                    resolved.push(tail);
                }
                let Some(resolved) = normalize_lexical_path(&resolved) else {
                    return Err(ContainmentError::EscapesRoot);
                };
                let Ok(next_rel) = resolved.strip_prefix(norm_root) else {
                    return Err(ContainmentError::EscapesRoot);
                };
                let next_rel_str = next_rel.to_string_lossy().replace('\\', "/");
                if next_rel_str.is_empty() {
                    return Ok(());
                }
                return check_within_lexical_root(norm_root, &next_rel_str, hops_left - 1);
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::Unsupported
                ) =>
            {
                break;
            }
            Err(e) => return Err(ContainmentError::Io(e.to_string())),
        }
    }
    Ok(())
}

/// Validates that `rel` is a safe relative script path and does not escape
/// `root` directly via symlinks. Returns the normalized forward-slash relative
/// path on success.
///
/// Module resolution nuances (extensions, directory indices, `package.json`
/// `main`/`exports`/`browser` aliases) are verified against Rolldown's actual
/// resolved path by [`EntryBoundary::verify_resolved`].
pub fn check_within_root(root: &Path, rel: &str) -> Result<String, ContainmentError> {
    let normalized = normalize_script_path(rel)?;
    let canon_root = match std::fs::canonicalize(root) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            let Some(norm_root) = normalize_lexical_path(root) else {
                return Err(ContainmentError::EscapesRoot);
            };
            check_within_lexical_root(&norm_root, &normalized, MAX_SYMLINK_HOPS)?;
            return Ok(normalized);
        }
        Err(e) => return Err(ContainmentError::Io(e.to_string())),
    };

    let mut cur = canon_root.clone();
    for part in normalized.split('/') {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if !meta.file_type().is_symlink() => {}
            Ok(_) => match std::fs::canonicalize(&cur) {
                Ok(resolved) if resolved.starts_with(&canon_root) => {
                    cur = resolved;
                }
                Ok(_) => return Err(ContainmentError::EscapesRoot),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // Dangling symlink (or vanished entry): verify its link
                    // target stays within root when readable, otherwise fail closed.
                    let Ok(target) = std::fs::read_link(&cur) else {
                        return Err(ContainmentError::EscapesRoot);
                    };
                    let joined = if target.is_absolute() {
                        target
                    } else {
                        cur.parent().unwrap_or(&canon_root).join(target)
                    };
                    let Some(resolved) = normalize_lexical_path(&joined) else {
                        return Err(ContainmentError::EscapesRoot);
                    };
                    if !resolved.starts_with(&canon_root) {
                        return Err(ContainmentError::EscapesRoot);
                    }
                    // Dangling link inside root: let the bundler report missing file.
                    break;
                }
                Err(e) => return Err(ContainmentError::Io(e.to_string())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(ContainmentError::Io(e.to_string())),
        }
    }
    Ok(normalized)
}

/// Convenience boolean wrapper around [`check_within_root`].
pub fn is_within_root(root: &Path, rel: &str) -> bool {
    check_within_root(root, rel).is_ok()
}

fn strip_final_component_query_fragment(raw_id: &str) -> &str {
    let sep_end = raw_id.rfind(['/', '\\']).map_or(0, |i| i + 1);
    match raw_id[sep_end..].find(['?', '#']) {
        Some(offset) if offset > 0 => &raw_id[..sep_end + offset],
        _ => raw_id,
    }
}

#[derive(Debug)]
enum RootBound {
    Canonical(PathBuf),
    LexicalOnly(PathBuf),
    Invalid,
}

/// Shared boundary checker used by both `dcl-scene-cli` and `dcl-scene-build`'s
/// Rolldown resolve hooks to verify that generated script imports in
/// `.dcl-one/entrypoint.ts` resolve inside the scene root.
///
/// The scene's own entry (`src/index.ts`) is deliberately excluded so monorepo
/// scenes that symlink `src/index.ts` keep building.
#[derive(Debug)]
pub struct EntryBoundary {
    entrypoint: PathBuf,
    entrypoint_str: Option<String>,
    entrypoint_file_name: Option<std::ffi::OsString>,
    norm_entrypoint: Option<PathBuf>,
    norm_entrypoint_str: Option<String>,
    canon_entrypoint: Option<PathBuf>,
    canon_entrypoint_str: Option<String>,
    scene_entry_specifier: Option<String>,
    has_script_imports: bool,
    root_bound: RootBound,
}

impl EntryBoundary {
    pub fn new(entrypoint: PathBuf, scene_root: PathBuf) -> Self {
        let root_bound = match std::fs::canonicalize(&scene_root) {
            Ok(canon) => RootBound::Canonical(canon),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                match normalize_lexical_path(&scene_root) {
                    Some(norm) => RootBound::LexicalOnly(norm),
                    None => RootBound::Invalid,
                }
            }
            Err(_) => RootBound::Invalid,
        };
        let entrypoint_str = entrypoint.to_str().map(str::to_owned);
        let entrypoint_file_name = entrypoint.file_name().map(std::ffi::OsStr::to_os_string);
        let norm_entrypoint = normalize_lexical_path(&entrypoint);
        let norm_entrypoint_str = norm_entrypoint
            .as_deref()
            .and_then(Path::to_str)
            .map(str::to_owned);
        let canon_entrypoint = std::fs::canonicalize(&entrypoint).ok();
        let canon_entrypoint_str = canon_entrypoint
            .as_deref()
            .and_then(Path::to_str)
            .map(str::to_owned);
        let (scene_entry_specifier, has_script_imports) = inspect_entrypoint(&entrypoint);
        Self {
            entrypoint,
            entrypoint_str,
            entrypoint_file_name,
            norm_entrypoint,
            norm_entrypoint_str,
            canon_entrypoint,
            canon_entrypoint_str,
            scene_entry_specifier,
            has_script_imports,
            root_bound,
        }
    }

    #[cfg(test)]
    fn new_lexical_only(entrypoint: PathBuf, scene_root: PathBuf) -> Self {
        let root_bound = match normalize_lexical_path(&scene_root) {
            Some(norm) => RootBound::LexicalOnly(norm),
            None => RootBound::Invalid,
        };
        let entrypoint_str = entrypoint.to_str().map(str::to_owned);
        let entrypoint_file_name = entrypoint.file_name().map(std::ffi::OsStr::to_os_string);
        let norm_entrypoint = normalize_lexical_path(&entrypoint);
        let norm_entrypoint_str = norm_entrypoint
            .as_deref()
            .and_then(Path::to_str)
            .map(str::to_owned);
        let (scene_entry_specifier, has_script_imports) = inspect_entrypoint(&entrypoint);
        Self {
            entrypoint,
            entrypoint_str,
            entrypoint_file_name,
            norm_entrypoint,
            norm_entrypoint_str,
            canon_entrypoint: None,
            canon_entrypoint_str: None,
            scene_entry_specifier,
            has_script_imports,
            root_bound,
        }
    }

    /// Whether the generated entrypoint contains any composite script import
    /// that requires boundary enforcement in Rolldown's `resolve_id` hook.
    pub fn has_script_imports(&self) -> bool {
        self.has_script_imports
    }

    /// Returns `true` only for generated script imports emitted into
    /// `.dcl-one/entrypoint.ts` (never for SDK/internal modules or the scene's
    /// own entry specifier).
    pub fn should_check(&self, importer: Option<&str>, specifier: &str) -> bool {
        if !self.is_generated_entrypoint(importer) {
            return false;
        }
        if self.scene_entry_specifier.as_deref() == Some(specifier) {
            return false;
        }
        !is_internal_specifier(specifier)
    }

    pub fn verify_resolved(&self, specifier: &str, raw_id: &str) -> anyhow::Result<()> {
        // Virtual modules (such as Rolldown's empty stub for `"browser": false`)
        // do not read a host file outside the scene.
        if raw_id.starts_with('\0') {
            return Ok(());
        }
        if raw_id.contains('\0') {
            return Err(anyhow::anyhow!(
                "script import {:?} resolved outside the scene directory ({raw_id})",
                specifier
            ));
        }
        let stripped = strip_final_component_query_fragment(raw_id);
        match &self.root_bound {
            RootBound::Canonical(canon_root) => {
                // Canonicalize the full id first so filenames containing `#` work;
                // only strip a `?query` / `#fragment` suffix on the final path
                // component if that fails.
                let resolved_canon = std::fs::canonicalize(raw_id)
                    .or_else(|e| {
                        if stripped != raw_id {
                            std::fs::canonicalize(stripped)
                        } else {
                            Err(e)
                        }
                    })
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "script import {:?} resolved to {:?}, which cannot be verified inside {}: {e}",
                            specifier,
                            raw_id,
                            canon_root.display()
                        )
                    })?;
                if !resolved_canon.starts_with(canon_root) {
                    return Err(anyhow::anyhow!(
                        "script import {:?} resolved outside the scene directory ({})",
                        specifier,
                        resolved_canon.display()
                    ));
                }
            }
            RootBound::LexicalOnly(scene_root) => {
                let target_norm = if stripped != raw_id {
                    match normalize_lexical_path(Path::new(raw_id)) {
                        Some(norm_raw) => match std::fs::symlink_metadata(&norm_raw) {
                            Ok(_) => norm_raw,
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::NotFound
                                        | std::io::ErrorKind::Unsupported
                                ) =>
                            {
                                normalize_lexical_path(Path::new(stripped)).ok_or_else(|| {
                                    anyhow::anyhow!(
                                        "script import {:?} resolved outside the scene directory ({raw_id})",
                                        specifier
                                    )
                                })?
                            }
                            Err(_) => {
                                return Err(anyhow::anyhow!(
                                    "script import {:?} resolved outside the scene directory ({raw_id})",
                                    specifier
                                ));
                            }
                        },
                        None => {
                            return Err(anyhow::anyhow!(
                                "script import {:?} resolved outside the scene directory ({raw_id})",
                                specifier
                            ));
                        }
                    }
                } else {
                    normalize_lexical_path(Path::new(raw_id)).ok_or_else(|| {
                        anyhow::anyhow!(
                            "script import {:?} resolved outside the scene directory ({raw_id})",
                            specifier
                        )
                    })?
                };
                let Ok(rel) = target_norm.strip_prefix(scene_root) else {
                    return Err(anyhow::anyhow!(
                        "script import {:?} resolved outside the scene directory ({raw_id})",
                        specifier
                    ));
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if check_within_lexical_root(scene_root, &rel_str, MAX_SYMLINK_HOPS).is_err() {
                    return Err(anyhow::anyhow!(
                        "script import {:?} resolved outside the scene directory ({raw_id})",
                        specifier
                    ));
                }
            }
            RootBound::Invalid => {
                return Err(anyhow::anyhow!(
                    "script import {:?} refused: scene root could not be canonicalized",
                    specifier
                ));
            }
        }
        Ok(())
    }

    fn is_generated_entrypoint(&self, importer: Option<&str>) -> bool {
        let Some(importer) = importer else {
            return false;
        };
        if self.entrypoint_str.as_deref() == Some(importer)
            || self.canon_entrypoint_str.as_deref() == Some(importer)
            || self.norm_entrypoint_str.as_deref() == Some(importer)
        {
            return true;
        }
        let path = Path::new(importer);
        if path == self.entrypoint {
            return true;
        }
        // Only canonicalize importers whose basename matches the generated
        // entrypoint (e.g. symlinked parent directories like `/var` ->
        // `/private/var`), avoiding a `realpath` syscall on every scene import.
        if self.entrypoint_file_name.is_some()
            && path.file_name() != self.entrypoint_file_name.as_deref()
        {
            return false;
        }
        if let (Some(norm_ep), Some(norm_imp)) =
            (&self.norm_entrypoint, normalize_lexical_path(path))
            && norm_imp == *norm_ep
        {
            return true;
        }
        self.canon_entrypoint
            .as_ref()
            .is_some_and(|c| std::fs::canonicalize(path).ok().as_ref() == Some(c))
    }
}

fn is_internal_specifier(specifier: &str) -> bool {
    specifier.starts_with("@dcl/")
        || specifier.starts_with("~sdk/")
        || specifier.starts_with("~system/")
        || matches!(specifier, "./sdk-boot.js" | "./all-composites.js")
}

fn inspect_entrypoint(entrypoint: &Path) -> (Option<String>, bool) {
    let Ok(text) = std::fs::read_to_string(entrypoint) else {
        return (None, false);
    };
    let mut scene_entry_specifier: Option<String> = None;
    let mut has_script_imports = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if scene_entry_specifier.is_none()
            && let Some(rest) = trimmed
                .strip_prefix("import * as entrypoint from ")
                .or_else(|| trimmed.split_once("export * from ").map(|(_, r)| r))
            && let Ok(spec) = serde_json::from_str::<String>(rest.trim().trim_end_matches(';'))
        {
            scene_entry_specifier = Some(spec);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("import * as script_")
            && let Some((_, spec_part)) = rest.split_once(" from ")
            && let Ok(spec) = serde_json::from_str::<String>(spec_part.trim().trim_end_matches(';'))
            && !is_internal_specifier(&spec)
        {
            has_script_imports = true;
        }
    }
    (scene_entry_specifier, has_script_imports)
}

/// Defines the Rolldown `Plugin` wrapper around [`EntryBoundary`] inside crates
/// that depend on `rolldown` (`dcl-scene-cli` and `dcl-scene-build`), keeping
/// `dcl-scene-authoring` free of a `rolldown` dependency while guaranteeing
/// both builders run the exact same resolve hook.
#[macro_export]
macro_rules! define_script_boundary_plugin {
    ($vis:vis struct $name:ident) => {
        #[derive(Debug)]
        $vis struct $name {
            boundary: $crate::containment::EntryBoundary,
        }

        impl $name {
            $vis fn new(entrypoint: ::std::path::PathBuf, scene_root: ::std::path::PathBuf) -> Self {
                Self {
                    boundary: $crate::containment::EntryBoundary::new(entrypoint, scene_root),
                }
            }

            $vis fn has_script_imports(&self) -> bool {
                self.boundary.has_script_imports()
            }
        }

        impl ::rolldown::plugin::Plugin for $name {
            fn name(&self) -> ::std::borrow::Cow<'static, str> {
                ::std::borrow::Cow::Borrowed("dcl-script-boundary")
            }

            fn register_hook_usage(&self) -> ::rolldown::plugin::HookUsage {
                ::rolldown::plugin::HookUsage::ResolveId
            }

            async fn resolve_id(
                &self,
                ctx: &::rolldown::plugin::PluginContext,
                args: &::rolldown::plugin::HookResolveIdArgs<'_>,
            ) -> ::rolldown::plugin::HookResolveIdReturn {
                if !self.boundary.should_check(args.importer, args.specifier) {
                    return Ok(None);
                }
                let resolved = ctx
                    .resolve(
                        args.specifier,
                        args.importer,
                        Some(::rolldown::plugin::PluginContextResolveOptions {
                            import_kind: args.kind,
                            is_entry: args.is_entry,
                            skip_self: true,
                            custom: ::std::sync::Arc::clone(&args.custom),
                            attributes: args.attributes.clone(),
                        }),
                    )
                    .await?;
                let Ok(resolved) = resolved else {
                    return Ok(None);
                };
                if resolved.external.is_external() {
                    return Ok(None);
                }
                self.boundary
                    .verify_resolved(args.specifier, resolved.id.as_str())?;
                Ok(None)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::{
        ContainmentError, EntryBoundary, MAX_SYMLINK_HOPS, check_within_lexical_root,
        check_within_root, is_within_root, normalize_script_path,
    };
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dcl-containment-{label}-{}-{id}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn normalize_script_path_allows_hash_and_distinguishes_rejection_reasons() {
        assert_eq!(
            normalize_script_path(r"assets\scene\Scripts\Counter#1.ts"),
            Ok("assets/scene/Scripts/Counter#1.ts".to_string())
        );
        assert_eq!(
            normalize_script_path("./src/a.ts"),
            Ok("src/a.ts".to_string())
        );
        assert_eq!(normalize_script_path(""), Err(ContainmentError::Empty));
        assert_eq!(normalize_script_path("."), Err(ContainmentError::Empty));
        assert_eq!(normalize_script_path("./."), Err(ContainmentError::Empty));
        assert_eq!(
            normalize_script_path("src/a.ts?v=1"),
            Err(ContainmentError::QueryString)
        );
        assert_eq!(
            normalize_script_path("src/in\0side.ts"),
            Err(ContainmentError::NulByte)
        );
        for escape in [
            "../outside.ts",
            "missing/../../outside.ts",
            r"missing\..\..\outside.ts",
            "/etc/passwd",
            r"\etc\passwd",
            r"\\server\share\file.ts",
            r"C:\foo",
            "c:foo",
        ] {
            assert_eq!(
                normalize_script_path(escape),
                Err(ContainmentError::EscapesRoot),
                "expected EscapesRoot for {escape:?}"
            );
        }
    }

    #[test]
    fn entry_boundary_skips_scene_entry_and_checks_script_imports() {
        let dir = test_temp_dir("classify");
        let outside = dir.join("outside.ts");
        let scene = dir.join("scene");
        std::fs::create_dir_all(scene.join(".dcl-one")).unwrap();
        std::fs::create_dir_all(scene.join("src")).unwrap();
        std::fs::write(&outside, "export const secret = 1;\n").unwrap();
        let entry_spec = scene
            .join("src/index.ts")
            .to_string_lossy()
            .replace('\\', "/");
        let ep = scene.join(".dcl-one/entrypoint.ts");
        std::fs::write(
            &ep,
            format!(
                "import * as entrypoint from {}\nimport * as script_0 from \"other.ts\"\n",
                serde_json::Value::from(entry_spec.clone())
            ),
        )
        .unwrap();

        let boundary = EntryBoundary::new(ep.clone(), scene.clone());
        // Scene's own entry is NOT checked so monorepo symlinked src/index.ts works.
        assert!(!boundary.should_check(Some(ep.to_str().unwrap()), &entry_spec));
        assert!(!boundary.should_check(Some(ep.to_str().unwrap()), "@dcl/sdk"));
        for generated in ["./sdk-boot.js", "./all-composites.js"] {
            assert!(!boundary.should_check(Some(ep.to_str().unwrap()), generated));
        }
        assert!(boundary.should_check(Some(ep.to_str().unwrap()), "./Scripts/Other.ts"));

        let script_err = boundary
            .verify_resolved("other.ts", outside.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(script_err.contains("script import"), "{script_err}");
        assert!(
            script_err.contains("resolved outside the scene directory"),
            "{script_err}"
        );

        std::fs::write(scene.join("src/inside.ts"), "export const ok = 1;\n").unwrap();
        assert!(is_within_root(&scene, "src/inside.ts"));
        assert!(!is_within_root(&scene, "../outside.ts"));

        let custom_ep = scene.join(".dcl-one/custom-entry.ts");
        std::fs::write(
            &custom_ep,
            format!(
                ";\"use strict\";export * from {}\n",
                serde_json::Value::from(entry_spec.clone())
            ),
        )
        .unwrap();
        let custom_boundary = EntryBoundary::new(custom_ep.clone(), scene.clone());
        assert!(!custom_boundary.should_check(Some(custom_ep.to_str().unwrap()), &entry_spec));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_resolved_strips_query_and_fragment_only_in_final_component() {
        let dir = test_temp_dir("hash-strip");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.ts"), "export const secret = 1;\n").unwrap();

        let hash_scene = dir.join("#1-hash-scene");
        std::fs::create_dir_all(hash_scene.join(".dcl-one")).unwrap();
        std::fs::create_dir_all(hash_scene.join("src")).unwrap();
        std::fs::create_dir_all(hash_scene.join("sub")).unwrap();
        let in_scene = hash_scene.join("src/a.ts");
        let hash_file = hash_scene.join("src/script#1.ts");
        std::fs::write(&in_scene, "export const ok = 1;\n").unwrap();
        std::fs::write(&hash_file, "export const hashOk = 1;\n").unwrap();
        let ep = hash_scene.join(".dcl-one/entrypoint.ts");
        std::fs::write(&ep, "").unwrap();

        let boundary = EntryBoundary::new(ep.clone(), hash_scene.clone());
        let query_id = format!("{}?v=1", in_scene.display());
        let frag_id = format!("{}#frag", in_scene.display());
        assert!(boundary.verify_resolved("src/a.ts", &query_id).is_ok());
        assert!(boundary.verify_resolved("src/a.ts", &frag_id).is_ok());
        assert!(
            boundary
                .verify_resolved("src/script#1.ts", hash_file.to_str().unwrap())
                .is_ok()
        );
        assert!(is_within_root(&hash_scene, "src/script#1.ts"));

        // Bypass attempt: `/scene/sub#escape/secret.ts?v=1` must NOT truncate
        // at `#` in `sub#escape` to `/scene/sub`.
        let nonexistent_bypass =
            format!("{}?v=1", hash_scene.join("sub#escape/secret.ts").display());
        assert!(
            boundary
                .verify_resolved("bypass", &nonexistent_bypass)
                .is_err()
        );

        let leading_hash = hash_scene.join("src/#nonexistent").display().to_string();
        assert!(boundary.verify_resolved("lead", &leading_hash).is_err());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, hash_scene.join("sub#escape")).unwrap();
            let symlink_bypass =
                format!("{}?v=1", hash_scene.join("sub#escape/secret.ts").display());
            assert!(
                boundary
                    .verify_resolved("bypass-link", &symlink_bypass)
                    .is_err()
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lexical_only_mode_accepts_in_root_symlinks_and_rejects_escapes() {
        let dir = test_temp_dir("lexical-only");
        let outside = dir.join("outside.ts");
        let scene = dir.join("#1-hash-scene");
        std::fs::create_dir_all(scene.join(".dcl-one")).unwrap();
        std::fs::create_dir_all(scene.join("src")).unwrap();
        std::fs::write(&outside, "export const secret = 1;\n").unwrap();
        let inside = scene.join("src/a.ts");
        std::fs::write(&inside, "export const ok = 1;\n").unwrap();
        let ep = scene.join(".dcl-one/entrypoint.ts");
        std::fs::write(&ep, "").unwrap();

        let boundary = EntryBoundary::new_lexical_only(
            scene.join("./.dcl-one/entrypoint.ts"),
            scene.join("."),
        );

        let alt_ep = scene.join("src/../.dcl-one/entrypoint.ts");
        assert!(boundary.should_check(Some(alt_ep.to_str().unwrap()), "./Scripts/a.ts"));

        let norm_inside = format!("{}?v=1", scene.join("src/../src/a.ts").display());
        assert!(boundary.verify_resolved("a.ts", &norm_inside).is_ok());

        let dotdot_escape = scene.join("src/../../outside.ts");
        assert!(
            boundary
                .verify_resolved("escape", dotdot_escape.to_str().unwrap())
                .is_err()
        );
        let frag_dotdot = format!("{}#frag", scene.join("..").display());
        assert!(boundary.verify_resolved("escape", &frag_dotdot).is_err());

        assert!(
            boundary
                .verify_resolved("virtual", "\0virtual:empty")
                .is_ok()
        );
        let interior_nul = format!("{}\0evil", inside.display());
        assert!(boundary.verify_resolved("nul", &interior_nul).is_err());

        #[cfg(unix)]
        {
            // In-root symlink is accepted in lexical-only (WASI) mode too, matching desktop.
            let local_link = scene.join("src/local.ts");
            std::os::unix::fs::symlink("./a.ts", &local_link).unwrap();
            assert!(
                check_within_lexical_root(&scene, "src/local.ts", MAX_SYMLINK_HOPS).is_ok(),
                "in-root relative symlink should be accepted in lexical mode"
            );
            assert!(
                boundary
                    .verify_resolved("local", local_link.to_str().unwrap())
                    .is_ok()
            );

            // Escaping symlink and symlink loop are rejected.
            let link = scene.join("src/link.ts");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert_eq!(
                check_within_lexical_root(&scene, "src/link.ts", MAX_SYMLINK_HOPS),
                Err(ContainmentError::EscapesRoot)
            );
            assert!(
                boundary
                    .verify_resolved("link", link.to_str().unwrap())
                    .is_err()
            );
            let link_query = format!("{}?v=1", link.display());
            assert!(boundary.verify_resolved("link-q", &link_query).is_err());

            let dir_link = scene.join("sub#escape");
            std::os::unix::fs::symlink(&dir, &dir_link).unwrap();
            let dir_link_query = format!("{}?v=1", dir_link.join("outside.ts").display());
            assert!(
                boundary
                    .verify_resolved("dir-link", &dir_link_query)
                    .is_err()
            );

            let loop_a = scene.join("src/loop_a.ts");
            let loop_b = scene.join("src/loop_b.ts");
            std::os::unix::fs::symlink(&loop_b, &loop_a).unwrap();
            std::os::unix::fs::symlink(&loop_a, &loop_b).unwrap();
            assert_eq!(
                check_within_lexical_root(&scene, "src/loop_a.ts", MAX_SYMLINK_HOPS),
                Err(ContainmentError::EscapesRoot)
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn check_within_root_handles_symlinks_and_dangling_links() {
        let dir = test_temp_dir("symlinks");
        let outside = dir.join("outside");
        let scene = dir.join("scene");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(scene.join("src")).unwrap();
        std::fs::write(outside.join("secret.ts"), "export const s = 1;").unwrap();
        std::fs::write(scene.join("src/ok.ts"), "export const ok = 1;").unwrap();

        std::os::unix::fs::symlink(scene.join("src/ok.ts"), scene.join("src/local.ts")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.ts"), scene.join("src/escape.ts")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("missing.ts"),
            scene.join("src/dangling_out.ts"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, scene.join("src/link_dir")).unwrap();

        assert_eq!(
            check_within_root(&scene, "src/ok.ts"),
            Ok("src/ok.ts".to_string())
        );
        assert_eq!(
            check_within_root(&scene, "src/local.ts"),
            Ok("src/local.ts".to_string())
        );
        assert_eq!(
            check_within_root(&scene, "src/escape.ts"),
            Err(ContainmentError::EscapesRoot)
        );
        assert_eq!(
            check_within_root(&scene, "src/dangling_out.ts"),
            Err(ContainmentError::EscapesRoot)
        );
        assert_eq!(
            check_within_root(&scene, "src/link_dir/secret.ts"),
            Err(ContainmentError::EscapesRoot)
        );
        assert_eq!(
            check_within_root(&scene, "src/link_dir/missing.ts"),
            Err(ContainmentError::EscapesRoot)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
