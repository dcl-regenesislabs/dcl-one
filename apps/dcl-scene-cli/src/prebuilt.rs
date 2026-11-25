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
        || check.has_scripts
        || chunk_requires(scene_chunk, "@dcl/asset-packs")
        || (check.custom_entry && chunk_requires(scene_chunk, "~sdk/script-utils"))
}

fn chunk_requires(chunk: &Path, package: &str) -> bool {
    let Ok(code) = std::fs::read_to_string(chunk) else {
        return false;
    };
    code.contains(&format!("require(\"{package}"))
        || code.contains(&format!("require('{package}"))
        || code.contains(&format!("import(\"{package}"))
        || code.contains(&format!("import('{package}"))
}

pub fn install(src: &Path, dst: &Path) -> Result<()> {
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
    Ok(())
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
    if let Some(ap) = project.node_module("@dcl/asset-packs") {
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

    let registry = serde_json::json!({
        "core": core_keys,
        "smart": smart_keys,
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

#[derive(serde::Deserialize)]
struct RegistryManifest {
    #[serde(default)]
    core: Vec<String>,
    #[serde(default)]
    smart: Vec<String>,
}

fn chunk_publishes(code: &str, spec: &str) -> bool {
    if code.contains(&format!("\"{spec}\":")) || code.contains(&format!("'{spec}':")) {
        return true;
    }
    if !spec.is_empty()
        && spec
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
    {
        return code.contains(&format!(",{spec}:"))
            || code.contains(&format!("{{{spec}:"))
            || code.contains(&format!(" {spec}:"));
    }
    false
}

/// Verify that the installed prebuilt SDK chunks match this CLI's contract and
/// publish every runtime registry key this CLI expects (`core`, plus `smart`
/// when `include_smart` is true). Checks both the manifest (when present) and
/// the actual chunk bytes — never scans emitted scene code.
pub fn verify_prebuilt(project: &Project, chunks: &Prebuilt, include_smart: bool) -> Result<()> {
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
        if include_smart && trimmed != crate::init::vendored_archive_sha256() {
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

    let expected_core = split::core_registry_keys(project);
    let expected_smart: &[&str] = if include_smart {
        split::smart_registry_keys()
    } else {
        &[]
    };

    let manifest_path = chunks.registry.clone().or_else(|| {
        let candidate = chunks.core.with_file_name("registry.json");
        candidate.is_file().then_some(candidate)
    });

    let mut missing: Vec<String> = Vec::new();
    if let Some(path) = manifest_path {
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
        let manifest: RegistryManifest = serde_json::from_str(&raw).map_err(|e| {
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
        for key in &expected_core {
            if !manifest.core.iter().any(|k| k == key) {
                missing.push((*key).to_string());
            }
        }
        for key in expected_smart {
            if !manifest.smart.iter().any(|k| k == key) {
                missing.push((*key).to_string());
            }
        }
    }

    // Always verify the actual chunk bytes too so a mixed install (updated
    // registry.json beside stale chunk bytes) cannot slip through.
    let core_code = std::fs::read_to_string(&chunks.core)
        .with_context(|| format!("reading prebuilt core chunk {}", chunks.core.display()))?;
    for key in &expected_core {
        if !chunk_publishes(&core_code, key) {
            missing.push((*key).to_string());
        }
    }
    if include_smart {
        let smart_code = match &chunks.smart {
            Some(smart) => Some(
                std::fs::read_to_string(smart)
                    .with_context(|| format!("reading prebuilt smart chunk {}", smart.display()))?,
            ),
            None => None,
        };
        for key in expected_smart {
            if !smart_code
                .as_deref()
                .is_some_and(|smart| chunk_publishes(smart, key))
            {
                missing.push((*key).to_string());
            }
        }
    }

    if missing.is_empty() {
        return Ok(());
    }
    missing.sort();
    missing.dedup();
    Err(UserError::new(
        "the installed prebuilt SDK runtime chunks are out of date for this version of dcl-scene-cli",
        TrySteps::one(
            "re-install the vendored toolchain with dcl-scene-cli init --node-modules-only",
        ),
    )
    .why(format!(
        "missing from prebuilt registry: {}",
        missing.join(", ")
    ))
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
        assert!(scene_needs_smart_chunk(
            &chunk,
            SmartCheck {
                custom_entry: true,
                ..Default::default()
            }
        ));
    }

    #[test]
    fn custom_entry_dynamically_importing_script_utils_needs_smart_chunk() {
        let t = Tmp::new("prebuilt-custom-su-dyn");
        let chunk = t.0.join("scene.js");
        t.write(
            "scene.js",
            r#"const su = await import("~sdk/script-utils");"#,
        );
        assert!(!scene_needs_smart_chunk(&chunk, SmartCheck::default()));
        assert!(scene_needs_smart_chunk(
            &chunk,
            SmartCheck {
                custom_entry: true,
                ..Default::default()
            }
        ));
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

        // 4. Stale .dcl-one-archive marker: core-only scene still succeeds with complete core.js,
        //    while smart-item scene fails cleanly.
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
    }
}
