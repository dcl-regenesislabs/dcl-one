//! Filesystem containment checks for scene script imports and composite script paths.
//! Shared by `dcl-scene-cli` and `dcl-scene-build` so symlink, extension, and
//! `package.json` alias containment rules stay identical across desktop and WASI builds.

use std::path::Path;

const SCRIPT_EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mts", "mjs", "cts", "cjs", "json"];
const MAX_PACKAGE_DEPTH: usize = 8;

type SeenPkgs = std::collections::HashSet<(std::path::PathBuf, std::path::PathBuf, String)>;

enum EntryCheck {
    Inside,
    Outside,
    Missing,
}

fn check_entry_within(canon_root: &Path, path: &Path) -> EntryCheck {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return EntryCheck::Missing,
        Err(_) => return EntryCheck::Outside,
    }
    match std::fs::canonicalize(path) {
        Ok(resolved) if resolved.starts_with(canon_root) => EntryCheck::Inside,
        Ok(_) | Err(_) => EntryCheck::Outside,
    }
}

fn extension_candidates(path: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let base = path.as_os_str();
    for ext in SCRIPT_EXTS {
        let mut cand = base.to_os_string();
        cand.push(".");
        cand.push(ext);
        out.push(std::path::PathBuf::from(cand));
    }
    match path.extension().and_then(|e| e.to_str()) {
        Some("js") => {
            out.push(path.with_extension("ts"));
            out.push(path.with_extension("tsx"));
        }
        Some("jsx") => {
            out.push(path.with_extension("tsx"));
            out.push(path.with_extension("ts"));
        }
        Some("mjs") => out.push(path.with_extension("mts")),
        Some("cjs") => out.push(path.with_extension("cts")),
        _ => {}
    }
    out
}

fn collect_json_strings<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    match value {
        serde_json::Value::String(s) => out.push(s.as_str()),
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                collect_json_strings(val, out);
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

fn resolve_lexical_any(base_dir: &Path, rel: &str) -> Option<std::path::PathBuf> {
    let mut resolved = base_dir.to_path_buf();
    for part in rel.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                if !resolved.pop() {
                    return None;
                }
            }
            other => resolved.push(other),
        }
    }
    Some(resolved)
}

fn resolve_lexical_within(
    base_root: &Path,
    base_dir: &Path,
    static_part: &str,
) -> Option<std::path::PathBuf> {
    if !base_dir.starts_with(base_root) {
        let resolved = resolve_lexical_any(base_dir, static_part)?;
        return resolved.starts_with(base_root).then_some(resolved);
    }
    let mut resolved = base_dir.to_path_buf();
    for part in static_part.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                if !resolved.pop() || !resolved.starts_with(base_root) {
                    return None;
                }
            }
            other => resolved.push(other),
        }
    }
    resolved.starts_with(base_root).then_some(resolved)
}

fn static_target_part(target: &str) -> Option<String> {
    if target.is_empty() {
        return Some(String::new());
    }
    let normalized = target.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(['?', '#', '\0']) {
        return None;
    }
    if normalized.as_bytes().get(1) == Some(&b':') && normalized.as_bytes()[0].is_ascii_alphabetic()
    {
        return None;
    }
    // Wildcard export patterns (e.g. "./dist/*.js"): validate the static prefix
    // and refuse any `..` after the wildcard.
    match normalized.split_once('*') {
        Some((prefix, suffix)) => {
            if suffix.split('/').any(|seg| seg == "..") {
                return None;
            }
            Some(prefix.to_string())
        }
        None => Some(normalized),
    }
}

fn insert_path_and_canon(
    set: &mut std::collections::HashSet<std::path::PathBuf>,
    path: std::path::PathBuf,
) {
    if let Ok(canon) = std::fs::canonicalize(&path) {
        set.insert(canon);
    }
    set.insert(path);
}

fn file_candidate_paths_for(cur: &Path) -> std::collections::HashSet<std::path::PathBuf> {
    let mut set = std::collections::HashSet::new();
    insert_path_and_canon(&mut set, cur.to_path_buf());
    for cand in extension_candidates(cur) {
        insert_path_and_canon(&mut set, cand);
    }
    set
}

fn dir_candidate_paths_for(cur: &Path) -> std::collections::HashSet<std::path::PathBuf> {
    let mut set = std::collections::HashSet::new();
    insert_path_and_canon(&mut set, cur.to_path_buf());
    for ext in SCRIPT_EXTS {
        insert_path_and_canon(&mut set, cur.join(format!("index.{ext}")));
    }
    set
}

fn browser_key_matches(
    pkg_dir: &Path,
    canon_pkg_dir: Option<&Path>,
    key: &str,
    candidates: &std::collections::HashSet<std::path::PathBuf>,
) -> bool {
    let normalized = key.replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') {
        return false;
    }
    if normalized.as_bytes().get(1) == Some(&b':') && normalized.as_bytes()[0].is_ascii_alphabetic()
    {
        return false;
    }
    let mut bases = vec![pkg_dir];
    if let Some(c) = canon_pkg_dir
        && c != pkg_dir
    {
        bases.push(c);
    }
    for base in bases {
        let Some(resolved) = resolve_lexical_any(base, &normalized) else {
            continue;
        };
        let mut key_variants = vec![resolved.clone()];
        if let Ok(canon) = std::fs::canonicalize(&resolved) {
            key_variants.push(canon);
        }
        for variant in key_variants {
            // Match `oxc_resolver::load_browser_field`: compare exact normalized
            // browser keys against the resolved file/extension/index candidates
            // without expanding extensionless or `.js` keys onto explicit `.ts` paths.
            if candidates.contains(&variant) {
                return true;
            }
        }
    }
    false
}

#[allow(
    clippy::too_many_arguments,
    reason = "validates both lexical and canonical package bases against the scene root"
)]
fn package_target_within_root(
    canon_root: &Path,
    lexical_root: &Path,
    lexical_dir: &Path,
    canon_dir: &Path,
    target: &str,
    depth: usize,
    seen_pkgs: &mut SeenPkgs,
) -> bool {
    let Some(static_part) = static_target_part(target) else {
        return false;
    };
    if static_part.is_empty() {
        return true;
    }

    // Validate against BOTH the uncanonicalized lexical directory (matching
    // Rolldown's `load_as_directory` parent-relative normalization before
    // following symlinks) AND the canonicalized package directory.
    let Some(lexical_resolved) = resolve_lexical_within(lexical_root, lexical_dir, &static_part)
    else {
        return false;
    };
    let Some(canon_resolved) = resolve_lexical_within(canon_root, canon_dir, &static_part) else {
        return false;
    };

    if lexical_resolved != lexical_dir {
        if depth >= MAX_PACKAGE_DEPTH {
            return false;
        }
        let Ok(rel) = lexical_resolved.strip_prefix(lexical_root) else {
            return false;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !is_within_canon_root(canon_root, lexical_root, &rel_str, depth + 1, seen_pkgs) {
            return false;
        }
    }

    if canon_resolved != canon_dir {
        if depth >= MAX_PACKAGE_DEPTH {
            return false;
        }
        let Ok(rel) = canon_resolved.strip_prefix(canon_root) else {
            return false;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let lexical_rel = lexical_resolved
            .strip_prefix(lexical_root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        if (lexical_rel.as_deref() != Some(rel_str.as_str()) || lexical_root != canon_root)
            && !is_within_canon_root(canon_root, canon_root, &rel_str, depth + 1, seen_pkgs)
        {
            return false;
        }
    }

    true
}

fn validate_dir_package_json(
    canon_root: &Path,
    lexical_root: &Path,
    lexical_dir: &Path,
    depth: usize,
    seen_pkgs: &mut SeenPkgs,
) -> bool {
    let pkg_path = lexical_dir.join("package.json");
    match check_entry_within(canon_root, &pkg_path) {
        EntryCheck::Missing => return true,
        EntryCheck::Outside => return false,
        EntryCheck::Inside => {}
    }
    let Ok(canon_pkg) = std::fs::canonicalize(&pkg_path) else {
        return false;
    };
    let Ok(canon_dir) = std::fs::canonicalize(lexical_dir) else {
        return false;
    };
    if !canon_dir.starts_with(canon_root) {
        return false;
    }
    let key = (lexical_dir.to_path_buf(), canon_pkg, "*entry*".to_string());
    if !seen_pkgs.insert(key) {
        return true;
    }
    let Ok(raw) = std::fs::read(&pkg_path) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    let Some(obj) = json.as_object() else {
        return false;
    };
    let mut targets = Vec::new();
    for field in ["main", "module", "exports", "imports"] {
        if let Some(value) = obj.get(field) {
            collect_json_strings(value, &mut targets);
        }
    }
    // Top-level `"browser": "./entry.js"` is a package entry; object `"browser"`
    // mappings are matched selectively per candidate in `enclosing_browser_within_root`.
    if let Some(serde_json::Value::String(browser_entry)) = obj.get("browser") {
        targets.push(browser_entry.as_str());
    }
    for target in targets {
        if !package_target_within_root(
            canon_root,
            lexical_root,
            lexical_dir,
            &canon_dir,
            target,
            depth,
            seen_pkgs,
        ) {
            return false;
        }
    }
    true
}

#[allow(
    clippy::too_many_arguments,
    reason = "matches enclosing package.json browser aliases against lexical and canonical candidates"
)]
fn validate_nearest_enclosing_browser(
    canon_root: &Path,
    lexical_root: &Path,
    start_dir: &Path,
    candidates: &std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
    seen_pkgs: &mut SeenPkgs,
) -> bool {
    // Match `oxc_resolver::find_package_json_impl`: walk upward all the way to
    // the filesystem root and stop at the first enclosing `package.json`.
    let mut dir = Some(start_dir);
    while let Some(anc) = dir {
        let pkg_path = anc.join("package.json");
        let meta = match std::fs::symlink_metadata(&pkg_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                dir = anc.parent();
                continue;
            }
            Err(_) => return false,
        };
        let _ = meta;
        let Ok(canon_dir) = std::fs::canonicalize(anc) else {
            return false;
        };
        // A `package.json` located inside the scene root must not itself be an
        // escaping symlink.
        if (anc.starts_with(lexical_root) || canon_dir.starts_with(canon_root))
            && !matches!(
                check_entry_within(canon_root, &pkg_path),
                EntryCheck::Inside
            )
        {
            return false;
        }
        let Ok(canon_pkg) = std::fs::canonicalize(&pkg_path) else {
            return false;
        };
        let Ok(raw) = std::fs::read(&pkg_path) else {
            return false;
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            return false;
        };
        let Some(obj) = json.as_object() else {
            return false;
        };
        if let Some(serde_json::Value::Object(browser_map)) = obj.get("browser") {
            for (k, v) in browser_map {
                let Some(target) = v.as_str() else {
                    continue;
                };
                if !browser_key_matches(anc, Some(&canon_dir), k, candidates) {
                    continue;
                }
                let seen_key = (anc.to_path_buf(), canon_pkg.clone(), format!("browser:{k}"));
                if !seen_pkgs.insert(seen_key) {
                    continue;
                }
                if !package_target_within_root(
                    canon_root,
                    lexical_root,
                    anc,
                    &canon_dir,
                    target,
                    depth,
                    seen_pkgs,
                ) {
                    return false;
                }
            }
        }
        // Stop at the first enclosing `package.json`.
        break;
    }
    true
}

fn check_enclosing_browser_from(
    canon_root: &Path,
    lexical_root: &Path,
    start: &Path,
    candidates: &std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
    seen_pkgs: &mut SeenPkgs,
) -> bool {
    if !validate_nearest_enclosing_browser(
        canon_root,
        lexical_root,
        start,
        candidates,
        depth,
        seen_pkgs,
    ) {
        return false;
    }
    // Also check from the deepest existing ancestor's canonical path when a
    // symlink redirects into another directory tree.
    let mut anc = Some(start);
    while let Some(d) = anc {
        if let Ok(canon_anc) = std::fs::canonicalize(d) {
            if canon_anc != start
                && !validate_nearest_enclosing_browser(
                    canon_root, canon_root, &canon_anc, candidates, depth, seen_pkgs,
                )
            {
                return false;
            }
            break;
        }
        anc = d.parent();
    }
    true
}

fn enclosing_browser_within_root(
    canon_root: &Path,
    lexical_root: &Path,
    cur: &Path,
    depth: usize,
    seen_pkgs: &mut SeenPkgs,
) -> bool {
    // Always check file and sibling-extension candidates starting from
    // `cur.parent()` — even when `cur` is also a directory with its own
    // `package.json`, Rolldown tries sibling files (e.g. `src/folder.ts`)
    // under `src/` before descending into `src/folder/`.
    if let Some(parent) = cur.parent() {
        let file_candidates = file_candidate_paths_for(cur);
        if !check_enclosing_browser_from(
            canon_root,
            lexical_root,
            parent,
            &file_candidates,
            depth,
            seen_pkgs,
        ) {
            return false;
        }
    }
    if cur.is_dir() {
        let dir_candidates = dir_candidate_paths_for(cur);
        if !check_enclosing_browser_from(
            canon_root,
            lexical_root,
            cur,
            &dir_candidates,
            depth,
            seen_pkgs,
        ) {
            return false;
        }
    }
    true
}

fn validate_wasi_dir_package_json(root: &Path, dir: &Path) -> bool {
    let pkg_path = dir.join("package.json");
    let Ok(meta) = std::fs::symlink_metadata(&pkg_path) else {
        return true;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    let Ok(raw) = std::fs::read(&pkg_path) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    let Some(obj) = json.as_object() else {
        return false;
    };
    let mut targets = Vec::new();
    for field in ["main", "module", "exports", "imports"] {
        if let Some(value) = obj.get(field) {
            collect_json_strings(value, &mut targets);
        }
    }
    if let Some(serde_json::Value::String(browser_entry)) = obj.get("browser") {
        targets.push(browser_entry.as_str());
    }
    for target in targets {
        let Some(static_part) = static_target_part(target) else {
            return false;
        };
        if !static_part.is_empty() && resolve_lexical_within(root, dir, &static_part).is_none() {
            return false;
        }
    }
    true
}

fn validate_wasi_nearest_browser_from(
    root: &Path,
    start: &Path,
    candidates: &std::collections::HashSet<std::path::PathBuf>,
) -> bool {
    let mut dir = Some(start);
    while let Some(anc) = dir {
        let pkg_path = anc.join("package.json");
        let meta = match std::fs::symlink_metadata(&pkg_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                dir = anc.parent();
                continue;
            }
            Err(_) => return false,
        };
        if anc.starts_with(root) && meta.file_type().is_symlink() {
            return false;
        }
        let Ok(raw) = std::fs::read(&pkg_path) else {
            return false;
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            return false;
        };
        let Some(obj) = json.as_object() else {
            return false;
        };
        if let Some(serde_json::Value::Object(browser_map)) = obj.get("browser") {
            for (k, v) in browser_map {
                let Some(target) = v.as_str() else {
                    continue;
                };
                if !browser_key_matches(anc, None, k, candidates) {
                    continue;
                }
                let Some(static_part) = static_target_part(target) else {
                    return false;
                };
                if !static_part.is_empty()
                    && resolve_lexical_within(root, anc, &static_part).is_none()
                {
                    return false;
                }
            }
        }
        break;
    }
    true
}

fn validate_wasi_nearest_browser(root: &Path, cur: &Path) -> bool {
    if let Some(parent) = cur.parent() {
        let file_candidates = file_candidate_paths_for(cur);
        if !validate_wasi_nearest_browser_from(root, parent, &file_candidates) {
            return false;
        }
    }
    if cur.is_dir() {
        let dir_candidates = dir_candidate_paths_for(cur);
        if !validate_wasi_nearest_browser_from(root, cur, &dir_candidates) {
            return false;
        }
    }
    true
}

fn no_symlink_component(root: &Path, rel: &str) -> bool {
    let mut cur = root.to_path_buf();
    let mut reached_end = true;
    for part in rel.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return false;
        }
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => return false,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                reached_end = false;
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => return true,
            Err(_) => return false,
        }
    }
    if !validate_wasi_nearest_browser(root, &cur) {
        return false;
    }
    if reached_end || cur == root.join(rel) {
        for cand in extension_candidates(&cur) {
            if std::fs::symlink_metadata(&cand).is_ok_and(|m| m.file_type().is_symlink()) {
                return false;
            }
        }
        if cur.is_dir() {
            for ext in SCRIPT_EXTS {
                if std::fs::symlink_metadata(cur.join(format!("index.{ext}")))
                    .is_ok_and(|m| m.file_type().is_symlink())
                {
                    return false;
                }
            }
            if !validate_wasi_dir_package_json(root, &cur) {
                return false;
            }
        }
    }
    true
}

fn is_within_canon_root(
    canon_root: &Path,
    lexical_root: &Path,
    rel: &str,
    depth: usize,
    seen_pkgs: &mut SeenPkgs,
) -> bool {
    let mut cur = lexical_root.to_path_buf();
    let mut reached_end = true;
    for part in rel.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return false;
        }
        cur.push(part);
        match check_entry_within(canon_root, &cur) {
            EntryCheck::Inside => {}
            EntryCheck::Outside => return false,
            EntryCheck::Missing => {
                reached_end = false;
                break;
            }
        }
    }

    if !enclosing_browser_within_root(canon_root, lexical_root, &cur, depth, seen_pkgs) {
        return false;
    }

    if !reached_end && cur != lexical_root.join(rel) {
        return true;
    }

    // Always validate sibling extension candidates even when `cur` is also a
    // directory: Rolldown's Node-style resolver tries file extensions before
    // directory resolution.
    for cand in extension_candidates(&cur) {
        if matches!(check_entry_within(canon_root, &cand), EntryCheck::Outside) {
            return false;
        }
    }

    if cur.is_dir() {
        for ext in SCRIPT_EXTS {
            if matches!(
                check_entry_within(canon_root, &cur.join(format!("index.{ext}"))),
                EntryCheck::Outside
            ) {
                return false;
            }
        }
        if !validate_dir_package_json(canon_root, lexical_root, &cur, depth, seen_pkgs) {
            return false;
        }
    }

    true
}

/// Checks that `rel` (already lexically normalized) resolves inside `root`
/// after following symlinks, including directory prefixes, dangling symlinks,
/// bundler sibling/extension candidates, directory index files, nearest
/// enclosing `package.json` `browser` aliases (including above `root` when the
/// scene has no `package.json`), and `package.json` entry targets (checked
/// against both the uncanonicalized lexical directory and canonical directory).
pub fn is_within_root(root: &Path, rel: &str) -> bool {
    if rel.contains(['?', '#', '\0']) {
        return false;
    }
    let canon_root = match std::fs::canonicalize(root) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            return no_symlink_component(root, rel);
        }
        Err(_) => return false,
    };
    let mut seen_pkgs = SeenPkgs::new();
    is_within_canon_root(&canon_root, root, rel, 0, &mut seen_pkgs)
}

#[derive(Debug)]
enum RootBound {
    Canonical(std::path::PathBuf),
    LexicalOnly(std::path::PathBuf),
    Invalid,
}

/// Shared boundary checker used by both `dcl-scene-cli` and `dcl-scene-build`'s
/// Rolldown resolve hooks to verify that imports from the generated
/// `.dcl-one/entrypoint.ts` resolve inside the scene root.
#[derive(Debug)]
pub struct EntryBoundary {
    entrypoint: std::path::PathBuf,
    canon_entrypoint: Option<std::path::PathBuf>,
    scene_entry_specifier: Option<String>,
    root_bound: RootBound,
}

impl EntryBoundary {
    pub fn new(entrypoint: std::path::PathBuf, scene_root: std::path::PathBuf) -> Self {
        let root_bound = match std::fs::canonicalize(&scene_root) {
            Ok(canon) => RootBound::Canonical(canon),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                RootBound::LexicalOnly(scene_root)
            }
            Err(_) => RootBound::Invalid,
        };
        let canon_entrypoint = std::fs::canonicalize(&entrypoint).ok();
        let scene_entry_specifier = parse_scene_entry_specifier(&entrypoint);
        Self {
            entrypoint,
            canon_entrypoint,
            scene_entry_specifier,
            root_bound,
        }
    }

    pub fn should_check(&self, importer: Option<&str>, specifier: &str) -> bool {
        if !self.is_generated_entrypoint(importer) {
            return false;
        }
        !(specifier.starts_with("@dcl/")
            || specifier.starts_with("~sdk/")
            || specifier.starts_with("~system/")
            || specifier.starts_with("./"))
    }

    pub fn verify_resolved(&self, specifier: &str, raw_id: &str) -> anyhow::Result<()> {
        // Virtual modules (such as Rolldown's empty stub for `"browser": false`)
        // do not read a host file outside the scene.
        if raw_id.starts_with('\0') {
            return Ok(());
        }
        let stripped = raw_id.split(['?', '#']).next().unwrap_or(raw_id);
        let kind = if self.scene_entry_specifier.as_deref() == Some(specifier) {
            "scene entry"
        } else {
            "script import"
        };
        match &self.root_bound {
            RootBound::Canonical(canon_root) => {
                // Canonicalize the full id first so directories containing `#` work;
                // only strip a `?query` / `#fragment` suffix if that fails.
                let resolved_canon = std::fs::canonicalize(raw_id)
                    .or_else(|_| std::fs::canonicalize(stripped))
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "{kind} {:?} resolved to {:?}, which cannot be verified inside {}: {e}",
                            specifier,
                            raw_id,
                            canon_root.display()
                        )
                    })?;
                if !resolved_canon.starts_with(canon_root) {
                    return Err(anyhow::anyhow!(
                        "{kind} {:?} resolved outside the scene directory ({})",
                        specifier,
                        resolved_canon.display()
                    ));
                }
            }
            RootBound::LexicalOnly(scene_root) => {
                if !Path::new(raw_id).starts_with(scene_root)
                    && !Path::new(stripped).starts_with(scene_root)
                {
                    return Err(anyhow::anyhow!(
                        "{kind} {:?} resolved outside the scene directory ({raw_id})",
                        specifier
                    ));
                }
            }
            RootBound::Invalid => {
                return Err(anyhow::anyhow!(
                    "{kind} {:?} refused: scene root could not be canonicalized",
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
        let path = Path::new(importer);
        if path == self.entrypoint {
            return true;
        }
        self.canon_entrypoint
            .as_ref()
            .is_some_and(|c| std::fs::canonicalize(path).ok().as_ref() == Some(c))
    }
}

fn parse_scene_entry_specifier(entrypoint: &Path) -> Option<String> {
    let text = std::fs::read_to_string(entrypoint).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("import * as entrypoint from ")
            .or_else(|| trimmed.split_once("export * from ").map(|(_, r)| r));
        if let Some(rest) = rest {
            return serde_json::from_str::<String>(rest.trim().trim_end_matches(';')).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{EntryBoundary, is_within_root};

    #[test]
    fn entry_boundary_classifies_scene_entry_vs_script_import() {
        let dir = std::env::temp_dir().join(format!(
            "dcl-containment-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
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
        assert!(boundary.should_check(Some(ep.to_str().unwrap()), &entry_spec));
        assert!(!boundary.should_check(Some(ep.to_str().unwrap()), "@dcl/sdk"));
        let entry_err = boundary
            .verify_resolved(&entry_spec, outside.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(entry_err.contains("scene entry"), "{entry_err}");
        assert!(
            entry_err.contains("resolved outside the scene directory"),
            "{entry_err}"
        );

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
        let custom_err = custom_boundary
            .verify_resolved(&entry_spec, outside.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(custom_err.contains("scene entry"), "{custom_err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
