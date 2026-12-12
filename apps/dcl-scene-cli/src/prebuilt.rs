//! Prebuilt SDK runtime chunks: built once at blob-build time, not per scene.
//!
//! The SDK runtime chunk is scene-independent — keyed only on which `@dcl/*`
//! packages are installed, never on what the scene imports — so the 3.64 MB of
//! SDK source the blob used to ship existed only to let rolldown re-derive the
//! same bytes on every build.
//!
//! Two chunks, not one: **core** (always installed; the registry of
//! [`crate::split::core_registry_keys`]) and **smart** (installed only when the
//! scene uses smart items; `@dcl/asset-packs`, its scene entrypoint and the
//! real `~sdk/script-utils`, resolving everything else through core's
//! registry). `write_script_utils` inlines the smart-item runtime whenever
//! `@dcl/asset-packs` merely *resolves*, +30% on every bundle; the split makes
//! only smart-item scenes pay it.
//!
//! The chunks live inside the vendored `@dcl/sdk` (`node_modules/@dcl/sdk/
//! prebuilt/`) on purpose: they are valid only for the `@dcl/sdk` they were
//! built from, so an `npm install` that replaces the package removes them in
//! the same step and flips the build back to the source path atomically.

use crate::esbuild::EsbuildOptions;
use crate::scene::Project;
use crate::ux::{TrySteps, UserError};
use crate::{entrypoint, split};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub const DIR: &str = "@dcl/sdk/prebuilt";
pub const CORE_FILE: &str = "@dcl/sdk/prebuilt/core.js";
pub const SMART_FILE: &str = "@dcl/sdk/prebuilt/smart.js";
/// The keys each chunk publishes, written next to them so the blob's
/// unresolved-import scan can check the chunks against the registry that
/// actually resolves their imports instead of against `node_modules`.
pub const REGISTRY_FILE: &str = "@dcl/sdk/prebuilt/registry.json";

pub struct Prebuilt {
    pub core: PathBuf,
    pub smart: Option<PathBuf>,
    pub registry: Option<PathBuf>,
}

/// `None` means a source `node_modules` (an npm install, or an older blob):
/// the SDK chunk is bundled from source.
pub fn locate(project: &Project) -> Option<Prebuilt> {
    let core = project.node_module(CORE_FILE)?;
    Some(Prebuilt {
        core,
        smart: project.node_module(SMART_FILE),
        registry: project.node_module(REGISTRY_FILE),
    })
}

/// The smart chunk holds the runtime that starts a scene's scripts.
/// An editor scene's entrypoint calls `initAssetPacks`; a scene can also import
/// `@dcl/asset-packs/dist/scene-entrypoint` from its own source with no
/// composite at all (`0,0-cube-spawner` in sdk7-test-scenes), and since the
/// package is an external of the scene chunk the specifier survives into the
/// emitted bundle exactly when something reaches it.
/// Scene metadata used to decide whether the prebuilt smart-item chunk is needed.
#[derive(Copy, Clone, Default)]
pub struct SmartCheck {
    pub editor_scene: bool,
    pub has_scripts: bool,
    pub custom_entry: bool,
}

pub fn scene_needs_smart_chunk(scene_chunk: &Path, check: SmartCheck) -> bool {
    check.editor_scene
        || chunk_requires(scene_chunk, "@dcl/asset-packs")
        || scene_runs_scripts(scene_chunk, check)
}

/// Whether the scene starts scripts with the script runtime of the smart-item chunk: the
/// scripts of its composites, or a custom entry that asks for `~sdk/script-utils`.
pub fn scene_runs_scripts(scene_chunk: &Path, check: SmartCheck) -> bool {
    check.has_scripts || (check.custom_entry && chunk_requires(scene_chunk, "~sdk/script-utils"))
}

fn chunk_requires(chunk: &Path, package: &str) -> bool {
    let Ok(code) = std::fs::read_to_string(chunk) else {
        return false;
    };
    // The bundler writes every static and dynamic import of an external as `require`
    // (`dynamic_import_in_cjs` in `rolldown_backend::bundler_options`). An `import()` with a
    // second argument keeps its form, and fails in the scene runtime with or without this chunk.
    code.contains(&format!("require(\"{package}")) || code.contains(&format!("require('{package}"))
}

fn files_identical(src: &Path, dst: &Path) -> bool {
    let (Ok(src_meta), Ok(dst_meta)) = (std::fs::metadata(src), std::fs::symlink_metadata(dst))
    else {
        return false;
    };
    if !src_meta.is_file()
        || dst_meta.file_type().is_symlink()
        || !dst_meta.is_file()
        || src_meta.len() != dst_meta.len()
    {
        return false;
    }
    let (Ok(a), Ok(b)) = (std::fs::read(src), std::fs::read(dst)) else {
        return false;
    };
    a == b
}

/// Copies `src` to `dst` unless `dst` is already a regular file with identical
/// bytes. Returns `true` when `dst` was written.
pub fn install_if_changed(src: &Path, dst: &Path) -> Result<bool> {
    if files_identical(src, dst) {
        return Ok(false);
    }
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating the bundle directory {}", dir.display()))?;
    }
    std::fs::copy(src, dst).map_err(|e| {
        anyhow::Error::from(
            UserError::new(
                format!(
                    "cannot install the prebuilt SDK runtime chunk into {}",
                    dst.display()
                ),
                TrySteps::one("check write permission on the project directory").and(
                    "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
                ),
            )
            .caused_by(e),
        )
    })?;
    Ok(true)
}

pub fn install(src: &Path, dst: &Path) -> Result<()> {
    install_if_changed(src, dst).map(|_| ())
}

/// Deleting the last smart item would otherwise leave a stale
/// `sdk-smart-items.js` the loader no longer names but `deploy` still uploads.
pub fn remove_stale_smart_chunk(root: &Path, smart_rel: &str) {
    let _ = std::fs::remove_file(root.join(smart_rel));
}

/// Build both chunks from a scene whose `node_modules` is the full install tree
/// (what `scripts/build-base-blob.py` calls through the hidden `vendor-chunks`
/// subcommand). The passes differ in entry and externals: core aliases
/// `~sdk/script-utils` to the no-op stub with nothing external; smart makes
/// everything core owns external and aliases `~sdk/script-utils` to the *real*
/// `@dcl/sdk-commands` runtime, so exactly one copy is bundled and the registry
/// entry and asset-packs' own import land on the same module instance. Both are
/// then checked for requires the loader could not serve — `@dcl/sdk/platform`
/// and `@dcl/sdk/text-codec` were invisible while asset-packs shared the SDK's
/// chunk, and would have thrown "not in the sdk runtime registry" at scene start.
pub async fn build_chunks(dir: &Path, out_core: &Path, out_smart: &Path) -> Result<()> {
    let project = Project::load(dir)?;
    let tsconfig = project.tsconfig()?;
    let work = crate::scene::work_dir(&project.root)
        .with_context(|| format!("creating {}", project.root.join(".dcl-one").display()))?;
    let write = |name: &str, content: &str| -> Result<PathBuf> {
        let path = work.join(name);
        std::fs::write(&path, content)?;
        Ok(path)
    };

    let core_keys = split::core_registry_keys(&project);
    let smart_keys = split::smart_registry_keys();

    let slot = write(
        "composite-slot.js",
        "export const compositeFromLoader = {}\n",
    )?;
    let stub = write("script-utils-stub.js", entrypoint::SCRIPT_UTILS_STUB)?;
    let core_entry = write("core-registry.js", &split::registry_module(&core_keys))?;
    let mut core_aliases = crate::esbuild::resolve_aliases(&project)?;
    core_aliases.push(("~sdk/all-composites".to_string(), slot));
    core_aliases.push(("~sdk/script-utils".to_string(), stub));
    bundle_chunk(
        &project,
        core_entry,
        out_core,
        &tsconfig,
        core_aliases,
        vec![],
    )
    .await?;

    let script_utils = entrypoint::script_utils_source(&project).ok_or_else(|| {
        anyhow::Error::from(UserError::new(
            "cannot build the smart-item chunk: the real ~sdk/script-utils runtime is missing",
            TrySteps::one(
                "install @dcl/asset-packs and @dcl/sdk-commands in the blob work tree before building the chunks",
            ),
        )
        .why("@dcl/sdk-commands/dist/logic/runtime-script.js did not resolve"))
    })?;
    let real_utils = write("script-utils.js", &script_utils)?;
    let smart_entry = write("smart-registry.js", &split::registry_module(smart_keys))?;
    let mut smart_aliases = Vec::new();
    if let Some(ap) = project
        .node_module("@dcl/asset-packs")
        .or_else(|| project.node_module("@dcl/inspector/node_modules/@dcl/asset-packs"))
    {
        smart_aliases.push(("@dcl/asset-packs".to_string(), ap));
    }
    smart_aliases.push(("~sdk/script-utils".to_string(), real_utils));
    bundle_chunk(
        &project,
        smart_entry,
        out_smart,
        &tsconfig,
        smart_aliases,
        split::smart_externals(),
    )
    .await?;

    verify_requires(out_core, &[])?;
    verify_requires(out_smart, &core_keys)?;

    let core_crc32 = dcl_scene_authoring::prebuilt::chunk_crc32_hex(
        &std::fs::read(out_core).with_context(|| format!("reading {}", out_core.display()))?,
    );
    let smart_crc32 = dcl_scene_authoring::prebuilt::chunk_crc32_hex(
        &std::fs::read(out_smart).with_context(|| format!("reading {}", out_smart.display()))?,
    );
    let registry = serde_json::json!({
        "core": core_keys,
        "smart": smart_keys,
        "coreCrc32": core_crc32,
        "smartCrc32": smart_crc32,
    });
    let manifest = out_core.with_file_name("registry.json");
    std::fs::write(&manifest, serde_json::to_vec_pretty(&registry)?)
        .with_context(|| format!("writing {}", manifest.display()))?;
    Ok(())
}

async fn bundle_chunk(
    project: &Project,
    entrypoint: PathBuf,
    outfile: &Path,
    tsconfig: &Path,
    aliases: Vec<(String, PathBuf)>,
    externals: Vec<String>,
) -> Result<()> {
    crate::esbuild::bundle(
        project,
        &EsbuildOptions {
            production: true,
            entrypoint,
            outfile: outfile.to_path_buf(),
            tsconfig: tsconfig.to_path_buf(),
            aliases,
            externals,
        },
    )
    .await
}

/// Verify that the installed prebuilt SDK chunks match this CLI's contract and
/// publish every runtime registry key this CLI expects (`core`, plus `smart`
/// when `include_smart` is true). When `check_archive` is true (scenes with
/// composite scripts), also checks that `node_modules/.dcl-one-archive` matches
/// this CLI's vendored archive. Never scans emitted scene code.
pub fn verify_prebuilt(
    project: &Project,
    chunks: &Prebuilt,
    include_smart: bool,
    check_archive: bool,
) -> Result<()> {
    verify_prebuilt_parts(project, chunks, true, include_smart, check_archive)
}

/// Verify only the portions of the prebuilt contract not already covered by
/// `already`, returning the combined verified set.
pub(crate) fn verify_prebuilt_delta(
    project: &Project,
    chunks: &Prebuilt,
    already: crate::build::PrebuiltVerify,
    need: crate::build::PrebuiltVerify,
) -> Result<crate::build::PrebuiltVerify> {
    let check_core = need.core && !already.core;
    let check_smart = need.smart && !already.smart;
    let check_archive = need.archive && !already.archive;
    if check_core || check_smart || check_archive {
        verify_prebuilt_parts(project, chunks, check_core, check_smart, check_archive)?;
    }
    Ok(crate::build::PrebuiltVerify {
        core: already.core || need.core,
        smart: already.smart || need.smart,
        archive: already.archive || need.archive,
    })
}

fn verify_prebuilt_parts(
    project: &Project,
    chunks: &Prebuilt,
    check_core: bool,
    check_smart: bool,
    check_archive: bool,
) -> Result<()> {
    let marker = project.root.join(crate::init::ARCHIVE_MARKER);
    if marker.exists() {
        let record = std::fs::read_to_string(&marker).map_err(|e| {
            anyhow::Error::from(
                UserError::new(
                    "cannot read the vendored SDK archive record",
                    TrySteps::one(
                        "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
                    ),
                )
                .why(format!("{}: {e}", marker.display())),
            )
        })?;
        let trimmed = record.trim();
        if trimmed.is_empty() {
            return Err(UserError::new(
                "the installed vendored SDK toolchain extraction did not complete",
                TrySteps::one(
                    "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
                ),
            )
            .why(format!("{} is empty", crate::init::ARCHIVE_MARKER))
            .into());
        }
        if check_archive && trimmed != crate::init::vendored_archive_sha256() {
            return Err(UserError::new(
                "the installed vendored SDK toolchain is out of date for this version of dcl-scene-cli",
                TrySteps::one(
                    "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
                ),
            )
            .why(format!(
                "{} does not match this CLI's vendored SDK archive",
                crate::init::ARCHIVE_MARKER
            ))
            .into());
        }
    }

    let expected_core = if check_core {
        split::core_registry_keys(project)
    } else {
        Vec::new()
    };
    let expected_smart: &[&str] = if check_smart {
        split::smart_registry_keys()
    } else {
        &[]
    };

    let manifest_path = chunks.registry.clone().or_else(|| {
        let candidate = chunks.core.with_file_name("registry.json");
        candidate.is_file().then_some(candidate)
    });

    let manifest = if let Some(path) = manifest_path {
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            anyhow::Error::from(
                UserError::new(
                    "cannot read the installed prebuilt SDK registry manifest",
                    TrySteps::one(
                        "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
                    ),
                )
                .why(format!("{}: {e}", path.display())),
            )
        })?;
        let parsed = dcl_scene_authoring::prebuilt::RegistryManifest::parse(&raw).map_err(|e| {
            anyhow::Error::from(
                UserError::new(
                    "the installed prebuilt SDK registry manifest is invalid",
                    TrySteps::one(
                        "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
                    ),
                )
                .why(format!("{}: {e}", path.display())),
            )
        })?;
        Some(parsed)
    } else {
        None
    };

    let mut missing: Vec<String> = Vec::new();
    let mut mismatch_reason: Option<String> = None;

    if check_core {
        let core_bytes = std::fs::read(&chunks.core)
            .with_context(|| format!("reading prebuilt core chunk {}", chunks.core.display()))?;
        match dcl_scene_authoring::prebuilt::verify_chunk_bytes(
            manifest.as_ref().map(|m| m.core.as_slice()),
            manifest.as_ref().and_then(|m| m.core_crc32.as_deref()),
            &core_bytes,
            &expected_core,
        ) {
            Ok(()) => {}
            Err(dcl_scene_authoring::prebuilt::ChunkCheckError::MissingKeys(keys)) => {
                missing.extend(keys);
            }
            Err(dcl_scene_authoring::prebuilt::ChunkCheckError::ChecksumMismatch {
                expected,
                actual,
            }) => {
                mismatch_reason = Some(format!(
                    "core.js checksum mismatch (expected {expected}, got {actual})"
                ));
            }
        }
    }
    if check_smart {
        match &chunks.smart {
            Some(smart) => {
                let smart_bytes = std::fs::read(smart)
                    .with_context(|| format!("reading prebuilt smart chunk {}", smart.display()))?;
                match dcl_scene_authoring::prebuilt::verify_chunk_bytes(
                    manifest.as_ref().map(|m| m.smart.as_slice()),
                    manifest.as_ref().and_then(|m| m.smart_crc32.as_deref()),
                    &smart_bytes,
                    expected_smart,
                ) {
                    Ok(()) => {}
                    Err(dcl_scene_authoring::prebuilt::ChunkCheckError::MissingKeys(keys)) => {
                        missing.extend(keys);
                    }
                    Err(dcl_scene_authoring::prebuilt::ChunkCheckError::ChecksumMismatch {
                        expected,
                        actual,
                    }) => {
                        mismatch_reason = Some(format!(
                            "smart.js checksum mismatch (expected {expected}, got {actual})"
                        ));
                    }
                }
            }
            None => {
                missing.extend(expected_smart.iter().map(|k| (*k).to_string()));
            }
        }
    }

    if missing.is_empty() && mismatch_reason.is_none() {
        return Ok(());
    }
    let why = if !missing.is_empty() {
        missing.sort();
        missing.dedup();
        format!("missing from prebuilt registry: {}", missing.join(", "))
    } else {
        mismatch_reason.unwrap_or_default()
    };
    Err(UserError::new(
        "the installed prebuilt SDK runtime chunks are out of date for this version of dcl-scene-cli",
        TrySteps::one(
            "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
        ),
    )
    .why(why)
    .into())
}

/// Every `require()` literal in a built chunk must be `~system/*` (passed to
/// the host) or a key the loader's registry already holds.
fn verify_requires(chunk: &Path, allowed: &[&str]) -> Result<()> {
    let code = std::fs::read_to_string(chunk)
        .with_context(|| format!("reading the built chunk {}", chunk.display()))?;
    let mut bad: Vec<String> = Vec::new();
    for spec in require_specifiers(&code) {
        if spec.starts_with("~system/") || allowed.contains(&spec.as_str()) {
            continue;
        }
        if !bad.contains(&spec) {
            bad.push(spec);
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    bad.sort();
    Err(UserError::new(
        format!(
            "{} requires specifiers the sdk runtime registry does not publish",
            chunk.display()
        ),
        TrySteps::one("add each specifier below to REGISTRY_KEYS in src/split.rs")
            .and("or make it external of the chunk that should own it"),
    )
    .why(bad.join(", "))
    .into())
}

fn require_specifiers(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = code.as_bytes();
    let mut i = 0;
    while let Some(pos) = code[i..].find("require(") {
        let call_pos = i + pos;
        let start = call_pos + "require(".len();
        i = start;
        if call_pos > 0 {
            let prev = bytes[call_pos - 1];
            if prev.is_ascii_alphanumeric() || matches!(prev, b'_' | b'$' | b'.') {
                continue;
            }
        }
        let Some(&quote) = bytes.get(start) else {
            break;
        };
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        let Some(end) = code[start + 1..].find(quote as char) else {
            break;
        };
        let spec = &code[start + 1..start + 1 + end];
        if code.as_bytes().get(start + 2 + end) == Some(&b')') {
            out.push(spec.to_string());
        }
        i = start + 1 + end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Tmp;

    #[test]
    fn require_specifiers_reads_both_quote_styles_and_ignores_calls() {
        let code = r#"var a=require("@dcl/sdk/ecs"),b=require('~system/Runtime');require(x);"#;
        assert_eq!(
            require_specifiers(code),
            vec!["@dcl/sdk/ecs".to_string(), "~system/Runtime".to_string()]
        );
    }

    #[test]
    fn verify_requires_accepts_system_and_registry_keys_only() {
        let t = Tmp::new("prebuilt");
        t.write(
            "smart.js",
            r#"require("~system/EngineApi");require("@dcl/sdk/ecs")"#,
        );
        let chunk = t.0.join("smart.js");
        assert!(verify_requires(&chunk, &["@dcl/sdk/ecs"]).is_ok());
        assert!(verify_requires(&chunk, &[]).is_err());
    }

    #[test]
    fn chunk_requires_matches_only_a_real_specifier() {
        let t = Tmp::new("prebuilt-cr");
        let chunk = t.0.join("scene.js");
        t.write(
            "scene.js",
            "var x = 1 // @dcl/asset-packs is only a comment\n",
        );
        assert!(!chunk_requires(&chunk, "@dcl/asset-packs"));
        t.write(
            "scene.js",
            r#"var e=require("@dcl/asset-packs/dist/scene-entrypoint");"#,
        );
        assert!(chunk_requires(&chunk, "@dcl/asset-packs"));
    }

    #[test]
    fn smart_chunk_follows_generated_flags_and_explicit_asset_packs_imports() {
        let t = Tmp::new("prebuilt-ignore-composite");
        let chunk = t.0.join("scene.js");
        t.write("scene.js", "module.exports = {};");
        assert!(scene_needs_smart_chunk(
            &chunk,
            SmartCheck {
                editor_scene: true,
                ..Default::default()
            }
        ));
        assert!(scene_needs_smart_chunk(
            &chunk,
            SmartCheck {
                has_scripts: true,
                ..Default::default()
            }
        ));
        assert!(!scene_needs_smart_chunk(&chunk, SmartCheck::default()));

        t.write(
            "scene.js",
            r#"var e=require("@dcl/asset-packs/dist/scene-entrypoint");"#,
        );
        assert!(scene_needs_smart_chunk(&chunk, SmartCheck::default()));
    }

    #[test]
    fn custom_entry_requiring_script_utils_needs_smart_chunk() {
        let t = Tmp::new("prebuilt-custom-su");
        let chunk = t.0.join("scene.js");
        t.write("scene.js", r#"var su=require("~sdk/script-utils");"#);
        assert!(!scene_needs_smart_chunk(&chunk, SmartCheck::default()));
        assert!(!scene_runs_scripts(&chunk, SmartCheck::default()));
        let custom = SmartCheck {
            custom_entry: true,
            ..Default::default()
        };
        assert!(scene_needs_smart_chunk(&chunk, custom));
        assert!(scene_runs_scripts(&chunk, custom));
    }

    #[test]
    fn install_smart_chunk_checks_prebuilt_contract_without_scanning_scene_code() {
        let t = Tmp::new("prebuilt-contract");
        t.write(
            "scene.json",
            r#"{"ecs7":true,"runtimeVersion":"7","main":"bin/index.js","scene":{"base":"0,0","parcels":["0,0"]}}"#,
        );
        t.write("package.json", r#"{"name":"prebuilt-contract-test"}"#);
        let project = Project::load(&t.0).unwrap();
        let core_keys = split::core_registry_keys(&project);
        let smart_keys = split::smart_registry_keys();

        let core_entries: String = core_keys
            .iter()
            .map(|k| format!("\"{k}\":function(){{}}"))
            .collect::<Vec<_>>()
            .join(",");
        t.write(
            "node_modules/@dcl/sdk/prebuilt/core.js",
            format!("var c={{{core_entries}}};module.exports=c;"),
        );
        t.write(
            "node_modules/@dcl/sdk/prebuilt/smart.js",
            r#"var s={"@dcl/asset-packs":function(){},"@dcl/asset-packs/dist/scene-entrypoint":function(){},"~sdk/script-utils":function(){}};module.exports=s;"#,
        );
        // Base-style older registry.json: lacks the new @dcl/asset-packs/* keys.
        let stale_manifest = serde_json::json!({
            "core": core_keys,
            "smart": [
                "@dcl/asset-packs",
                "@dcl/asset-packs/dist/scene-entrypoint",
                "~sdk/script-utils",
            ],
        });
        t.write(
            "node_modules/@dcl/sdk/prebuilt/registry.json",
            serde_json::to_string(&stale_manifest).unwrap(),
        );
        // Scene with guarded optional require, template literal, and a Counter-style script
        // that imports no new @dcl/asset-packs/* module itself.
        t.write(
            "bin/scene.js",
            r#"var note = String.raw`Use require("example")`; try { require("crypto"); } catch (_) {} var u = require("~sdk/script-utils");"#,
        );

        // 1. Stale registry.json fails even when scene.js imports no new @dcl/asset-packs/* key.
        let prebuilt = locate(&project);
        let err = crate::build::install_smart_chunk(
            &project,
            prebuilt.as_ref(),
            &t.0,
            "bin/scene.js",
            "bin/sdk-smart-items.js",
            SmartCheck {
                has_scripts: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        let rendered = format!("{:?}", err.downcast_ref::<UserError>().unwrap());
        assert!(
            rendered.contains("dcl-scene-cli init --node-modules-only"),
            "missing refresh hint: {rendered}"
        );
        assert!(
            rendered.contains("@dcl/asset-packs/dist/events"),
            "missing smart key in error: {rendered}"
        );
        assert!(
            !t.0.join("bin/sdk-smart-items.js").exists(),
            "stale smart chunk must not be installed"
        );

        // 2. Without registry.json, fallback checks smart.js directly and still rejects stale smart.js.
        std::fs::remove_file(t.0.join("node_modules/@dcl/sdk/prebuilt/registry.json")).unwrap();
        let prebuilt_no_manifest = locate(&project);
        let err_no_manifest = crate::build::install_smart_chunk(
            &project,
            prebuilt_no_manifest.as_ref(),
            &t.0,
            "bin/scene.js",
            "bin/sdk-smart-items.js",
            SmartCheck {
                has_scripts: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        let rendered_no_manifest =
            format!("{:?}", err_no_manifest.downcast_ref::<UserError>().unwrap());
        assert!(
            rendered_no_manifest.contains("dcl-scene-cli init --node-modules-only"),
            "missing refresh hint without manifest: {rendered_no_manifest}"
        );
        assert!(
            rendered_no_manifest.contains("@dcl/asset-packs/dist/events"),
            "missing smart key without manifest: {rendered_no_manifest}"
        );

        // 3. Mixed install: current registry.json beside stale smart.js bytes must still fail.
        let current_manifest = serde_json::json!({
            "core": core_keys,
            "smart": smart_keys,
        });
        t.write(
            "node_modules/@dcl/sdk/prebuilt/registry.json",
            serde_json::to_string(&current_manifest).unwrap(),
        );
        let prebuilt_mixed = locate(&project);
        let err_mixed = crate::build::install_smart_chunk(
            &project,
            prebuilt_mixed.as_ref(),
            &t.0,
            "bin/scene.js",
            "bin/sdk-smart-items.js",
            SmartCheck {
                has_scripts: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        let rendered_mixed = format!("{:?}", err_mixed.downcast_ref::<UserError>().unwrap());
        assert!(
            rendered_mixed.contains("dcl-scene-cli init --node-modules-only"),
            "missing refresh hint for mixed install: {rendered_mixed}"
        );
        assert!(
            rendered_mixed.contains("@dcl/asset-packs/dist/events"),
            "missing smart key for mixed install: {rendered_mixed}"
        );

        // Write current smart.js bytes publishing all expected smart registry keys.
        let smart_entries: String = smart_keys
            .iter()
            .map(|k| format!("\"{k}\":function(){{}}"))
            .collect::<Vec<_>>()
            .join(",");
        t.write(
            "node_modules/@dcl/sdk/prebuilt/smart.js",
            format!("var s={{{smart_entries}}};module.exports=s;"),
        );

        // 4. Stale .dcl-one-archive marker: core-only and scriptless editor scenes
        //    still succeed with complete core.js/smart.js, while a scripted scene
        //    fails cleanly so it refreshes the script runtime.
        t.write(crate::init::ARCHIVE_MARKER, "0000000000000000");
        let prebuilt_stale_archive = locate(&project);
        assert!(
            !crate::build::install_smart_chunk(
                &project,
                prebuilt_stale_archive.as_ref(),
                &t.0,
                "bin/scene.js",
                "bin/sdk-smart-items.js",
                SmartCheck::default(),
            )
            .unwrap()
        );
        assert!(
            crate::build::install_smart_chunk(
                &project,
                prebuilt_stale_archive.as_ref(),
                &t.0,
                "bin/scene.js",
                "bin/sdk-smart-items.js",
                SmartCheck {
                    editor_scene: true,
                    ..Default::default()
                },
            )
            .unwrap(),
            "scriptless editor scene must keep building after a CLI upgrade when chunks publish all keys"
        );
        let err_archive = crate::build::install_smart_chunk(
            &project,
            prebuilt_stale_archive.as_ref(),
            &t.0,
            "bin/scene.js",
            "bin/sdk-smart-items.js",
            SmartCheck {
                has_scripts: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        let rendered_archive = format!("{:?}", err_archive.downcast_ref::<UserError>().unwrap());
        assert!(
            rendered_archive.contains("dcl-scene-cli init --node-modules-only"),
            "missing refresh hint for stale archive: {rendered_archive}"
        );

        // 5. Empty .dcl-one-archive (stopped extraction) fails even for core-only scenes.
        t.write(crate::init::ARCHIVE_MARKER, "");
        let err_stopped = crate::build::install_smart_chunk(
            &project,
            prebuilt_stale_archive.as_ref(),
            &t.0,
            "bin/scene.js",
            "bin/sdk-smart-items.js",
            SmartCheck::default(),
        )
        .unwrap_err();
        let rendered_stopped = format!("{:?}", err_stopped.downcast_ref::<UserError>().unwrap());
        assert!(
            rendered_stopped.contains("dcl-scene-cli init --node-modules-only"),
            "missing refresh hint for stopped extraction: {rendered_stopped}"
        );

        // 6. Current registry.json + smart.js + matching .dcl-one-archive succeeds despite guarded
        //    require("crypto") and String.raw`Use require("example")` in scene.js.
        t.write(
            crate::init::ARCHIVE_MARKER,
            crate::init::vendored_archive_sha256(),
        );
        let prebuilt_current = locate(&project);
        assert!(
            !crate::build::install_smart_chunk(
                &project,
                prebuilt_current.as_ref(),
                &t.0,
                "bin/scene.js",
                "bin/sdk-smart-items.js",
                SmartCheck::default(),
            )
            .unwrap()
        );
        assert!(
            crate::build::install_smart_chunk(
                &project,
                prebuilt_current.as_ref(),
                &t.0,
                "bin/scene.js",
                "bin/sdk-smart-items.js",
                SmartCheck {
                    has_scripts: true,
                    ..Default::default()
                },
            )
            .unwrap()
        );
        assert!(t.0.join("bin/sdk-smart-items.js").exists());

        // 7. Manifest with CRC32 checksum verifies chunks without scraping minified JS
        //    and rejects tampered chunk bytes.
        let opaque_smart = b"module.exports=Object.fromEntries(buildSmart());";
        let smart_crc = dcl_scene_authoring::prebuilt::chunk_crc32_hex(opaque_smart);
        let core_bytes = std::fs::read(t.0.join("node_modules/@dcl/sdk/prebuilt/core.js")).unwrap();
        let core_crc = dcl_scene_authoring::prebuilt::chunk_crc32_hex(&core_bytes);
        t.write(
            "node_modules/@dcl/sdk/prebuilt/smart.js",
            std::str::from_utf8(opaque_smart).unwrap(),
        );
        t.write(
            "node_modules/@dcl/sdk/prebuilt/registry.json",
            serde_json::to_string(&serde_json::json!({
                "core": core_keys,
                "smart": smart_keys,
                "coreCrc32": core_crc,
                "smartCrc32": smart_crc,
            }))
            .unwrap(),
        );
        let prebuilt_crc = locate(&project);
        assert!(
            verify_prebuilt(&project, prebuilt_crc.as_ref().unwrap(), true, true).is_ok(),
            "CRC32-backed manifest should verify without text-scraping minified JS"
        );
        t.write("node_modules/@dcl/sdk/prebuilt/smart.js", "/* tampered */");
        let err_crc =
            verify_prebuilt(&project, prebuilt_crc.as_ref().unwrap(), true, true).unwrap_err();
        let rendered_crc = format!("{:?}", err_crc.downcast_ref::<UserError>().unwrap());
        assert!(
            rendered_crc.contains("checksum mismatch"),
            "tampered smart chunk should fail CRC32 verification: {rendered_crc}"
        );
    }
}
