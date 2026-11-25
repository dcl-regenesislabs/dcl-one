//! This crate's build against dcl-scene-cli's own (`build --built-in
//! --skip-type-check`), over dcl-scene-cli's golden fixtures: every file either
//! writes must match byte for byte once each scene's root path is masked. A
//! development build inlines the generated entrypoint, which imports the
//! scene's `src/index.ts` by absolute path, into its base64 sourcemap, so that
//! is decoded before masking.
//!
//! dcl-scene-cli gets the full vendored node_modules; this crate gets only the
//! `@dcl/sdk` it embeds, which is all the browser will ever give it.
//!
//! `testdata/sdk7-scene-template` holds the build inputs of
//! decentraland/sdk7-scene-template at 7c2a0285, the scene every new project
//! starts from; it is built in both modes.
#![allow(clippy::unwrap_used, reason = "test support")]

use dcl_scene_build::{MainCrdt, Options, build, install_sdk};
use dcl_scene_cli::build::BuildOptions;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const GENERATED: &[&str] = &[
    ".dcl-one/entrypoint.ts",
    ".dcl-one/all-composites.js",
    ".dcl-one/sdk-boot.js",
];

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("DCL_ONE_ROOT"))
        .join("apps/dcl-scene-cli/testdata/golden")
        .join(name)
}

/// Copy a scene's sources, skipping what a build writes or installs.
fn copy_sources(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some("node_modules" | "bin" | ".dcl-one" | ".git" | "main.crdt")
        ) {
            continue;
        }
        let src = entry.path();
        let dst = to.join(&name);
        if src.is_dir() {
            copy_sources(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn fresh(dir: &Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    dir.canonicalize().unwrap()
}

const INLINE_MAP: &str = "\n//# sourceMappingURL=data:application/json;charset=utf-8;base64,";

/// A development chunk's inline sourcemap, decoded so the root mask reaches it.
fn decode_inline_map(text: String) -> String {
    use base64::Engine;
    let Some(at) = text.rfind(INLINE_MAP) else {
        return text;
    };
    let encoded = text[at + INLINE_MAP.len()..].trim_end();
    let map = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("inline sourcemap is base64");
    format!(
        "{}\n//# sourceMappingURL (decoded) {}",
        &text[..at],
        String::from_utf8(map).expect("inline sourcemap is UTF-8")
    )
}

/// Every file under `root` but node_modules, masked for the root path.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_name() == "node_modules" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, std::fs::read(&path).unwrap());
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    let needle = root.display().to_string();
    let stripped = needle
        .strip_prefix(r"\\?\")
        .or_else(|| needle.strip_prefix("//?/"))
        .unwrap_or(&needle)
        .to_string();
    let needle_slash = needle.replace('\\', "/");
    let stripped_slash = stripped.replace('\\', "/");
    out.into_iter()
        .map(|(rel, bytes)| match String::from_utf8(bytes) {
            Ok(text) => (
                rel,
                decode_inline_map(text)
                    .replace(&needle, "<root>")
                    .replace(&needle_slash, "<root>")
                    .replace(&stripped, "<root>")
                    .replace(&stripped_slash, "<root>")
                    .into_bytes(),
            ),
            Err(e) => (rel, e.into_bytes()),
        })
        .collect()
}

fn check(name: &str, sources: &Path, staged: &[(PathBuf, &str)], production: bool) {
    let mode = if production {
        "production"
    } else {
        "development"
    };
    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join(format!("{name}.{mode}"));
    let native = fresh(&work.join("dcl-scene-cli"));
    let ours = fresh(&work.join("scene-build"));
    for root in [&native, &ours] {
        copy_sources(sources, root);
        for (from, to) in staged {
            let dst = root.join(to);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(from, dst).unwrap();
        }
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting the vendored node_modules");
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap_or_else(|e| panic!("{name}.{mode}: dcl-scene-cli failed: {e:#}"));

    assert!(install_sdk(&ours).unwrap());
    let report = build(
        &ours,
        &Options {
            production,
            ignore_composite: false,
        },
    )
    .unwrap_or_else(|e| panic!("{name}.{mode}: scene-build failed: {e:#}"));
    assert!(
        report.unresolved.is_empty(),
        "{name}.{mode}: {:?}",
        report.unresolved
    );
    assert!(
        report.warnings.is_empty(),
        "{name}.{mode}: {:?}",
        report.warnings
    );

    let mut want = snapshot(&native);
    let got = snapshot(&ours);
    // dcl-scene-cli's own bookkeeping, and the files only its source-path SDK
    // chunk reads.
    for rel in [
        ".dcl-one/split",
        ".dcl-one/script-utils.js",
        ".dcl-one/composite-slot.js",
        ".dcl-one/sdk-runtime-entry.js",
    ] {
        want.remove(rel);
    }
    if let MainCrdt::Unsupported(why) = &report.main_crdt {
        panic!("{name}.{mode}: dcl-scene-cli needed its node data-layer for main.crdt: {why}");
    }
    let differ: Vec<&String> = want
        .keys()
        .chain(got.keys())
        .filter(|rel| want.get(*rel) != got.get(*rel))
        .collect();
    assert!(differ.is_empty(), "{name}.{mode}: differs in {differ:?}");
    for rel in &report.outputs {
        assert!(
            got.contains_key(rel),
            "{name}.{mode}: reported {rel} was not written"
        );
    }
    for rel in GENERATED {
        assert!(got.contains_key(*rel), "{name}.{mode}: {rel} missing");
    }
}

fn fixture(name: &str, production: bool) {
    check(name, &golden(name), &[], production);
}

#[test]
fn cube_production() {
    fixture("cube", true);
}

#[test]
fn cube_development() {
    fixture("cube", false);
}

#[test]
fn composite_production() {
    let opera = PathBuf::from(env!("DCL_ONE_ROOT"))
        .join("library/dcl-scene-authoring/testdata/opera-main.composite");
    check(
        "composite",
        &golden("composite"),
        &[(opera, "assets/scene/main.composite")],
        true,
    );
}

#[test]
fn dynamic_import_production() {
    fixture("dynamic-import", true);
}

#[test]
fn ui_production() {
    fixture("ui", true);
}

#[test]
fn smart_item_production() {
    fixture("smart-item", true);
}

#[test]
fn smart_item_development() {
    fixture("smart-item", false);
}

fn template(production: bool) {
    let sources = manifest_dir().join("testdata/sdk7-scene-template");
    check("sdk7-scene-template", &sources, &[], production);
}

#[test]
fn template_production() {
    template(true);
}

#[test]
fn template_development() {
    template(false);
}

#[test]
fn ignore_composite_drops_smart_chunk_for_editor_scene_unless_explicitly_imported() {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("ignore-composite-editor");
    let native = fresh(&work.join("dcl-scene-cli"));
    let ours = fresh(&work.join("scene-build"));
    let sources = golden("smart-item");
    for root in [&native, &ours] {
        copy_sources(&sources, root);
        // Replace src/index.ts with a plain entry that does not import entity-names.ts
        // (which is not generated under --ignore-composite) or @dcl/asset-packs.
        std::fs::write(
            root.join("src/index.ts"),
            "export function main() { console.log('plain') }
",
        )
        .unwrap();
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting vendored node_modules");
    assert!(install_sdk(&ours).unwrap());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let run_both = |ignore_composite: bool| {
        rt.block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production: true,
            ignore_composite,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap();
        build(
            &ours,
            &Options {
                production: true,
                ignore_composite,
            },
        )
        .unwrap()
    };

    // Normal build: editor composite + script require the smart-item chunk.
    let normal_report = run_both(false);
    assert!(
        normal_report.warnings.is_empty(),
        "{:?}",
        normal_report.warnings
    );
    for root in [&native, &ours] {
        assert!(root.join("bin/sdk-smart-items.js").is_file());
        let loader = std::fs::read_to_string(root.join("bin/index.js")).unwrap();
        assert!(loader.contains("sdk-smart-items.js"), "{loader}");
    }

    // With --ignore-composite: both builders drop the stale smart-item chunk,
    // its loader reference, and editor initAssetPacks wiring.
    let ignored_report = run_both(true);
    assert!(
        ignored_report.warnings.is_empty(),
        "{:?}",
        ignored_report.warnings
    );
    for root in [&native, &ours] {
        assert!(
            !root.join("bin/sdk-smart-items.js").exists(),
            "stale smart chunk kept in {}",
            root.display()
        );
        let loader = std::fs::read_to_string(root.join("bin/index.js")).unwrap();
        assert!(!loader.contains("sdk-smart-items.js"), "{loader}");
        let scene = std::fs::read_to_string(root.join("bin/scene.js")).unwrap();
        assert!(!scene.contains("@dcl/asset-packs"), "{scene}");
        assert!(!scene.contains("initAssetPacks"), "{scene}");
    }

    // An explicit @dcl/asset-packs import in scene source still installs the smart chunk.
    for root in [&native, &ours] {
        std::fs::write(
            root.join("src/index.ts"),
            "import { initAssetPacks } from '@dcl/asset-packs/dist/scene-entrypoint'
export function main() { void initAssetPacks }
",
        )
        .unwrap();
    }
    let explicit_report = run_both(true);
    assert!(
        explicit_report.warnings.is_empty(),
        "{:?}",
        explicit_report.warnings
    );
    for root in [&native, &ours] {
        assert!(
            root.join("bin/sdk-smart-items.js").is_file(),
            "explicit @dcl/asset-packs import lost smart chunk in {}",
            root.display()
        );
        let loader = std::fs::read_to_string(root.join("bin/index.js")).unwrap();
        assert!(loader.contains("sdk-smart-items.js"), "{loader}");
    }
}

#[cfg(unix)]
#[test]
fn symlink_escaping_scene_root_is_rejected_by_both_builders() {
    use std::os::unix::fs::symlink;

    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("symlink-escape");
    let outside = fresh(&work.join("outside"));
    std::fs::write(
        outside.join("secret.ts"),
        "export class Secret { start() { console.log('OUTSIDE_SECRET_MARKER') } }
",
    )
    .unwrap();

    let native = fresh(&work.join("dcl-scene-cli"));
    let ours = fresh(&work.join("scene-build"));
    let sources = golden("cube");
    let composite = r#"{
  "version": 1,
  "components": [
    {
      "name": "core::Transform",
      "data": { "512": { "json": { "position": {"x":0,"y":0,"z":0}, "rotation": {"x":0,"y":0,"z":0,"w":1}, "scale": {"x":1,"y":1,"z":1}, "parent": 0 } } }
    },
    {
      "name": "asset-packs::Script",
      "jsonSchema": {
        "type": "object",
        "properties": {
          "value": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "path": { "type": "string", "serializationType": "utf8-string" },
                "priority": { "type": "number", "serializationType": "float32" }
              },
              "serializationType": "map"
            },
            "serializationType": "array"
          }
        },
        "serializationType": "map"
      },
      "data": {
        "512": {
          "json": {
            "value": [
              { "path": "assets/scene/Scripts/escape.ts", "priority": 0 },
              { "path": "assets/scene/link/secret.ts", "priority": 1 }
            ]
          }
        }
      }
    }
  ]
}"#;

    for root in [&native, &ours] {
        copy_sources(&sources, root);
        std::fs::create_dir_all(root.join("assets/scene/Scripts")).unwrap();
        symlink(
            outside.join("secret.ts"),
            root.join("assets/scene/Scripts/escape.ts"),
        )
        .unwrap();
        symlink(&outside, root.join("assets/scene/link")).unwrap();
        std::fs::write(root.join("assets/scene/main.composite"), composite).unwrap();
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting vendored node_modules");
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production: true,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap();

    assert!(install_sdk(&ours).unwrap());
    let report = build(
        &ours,
        &Options {
            production: true,
            ignore_composite: false,
        },
    )
    .unwrap();
    assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
    assert!(
        report
            .warnings
            .iter()
            .all(|w| w.contains("escapes the scene directory")),
        "{:?}",
        report.warnings
    );

    for root in [&native, &ours] {
        let entry = std::fs::read_to_string(root.join(".dcl-one/entrypoint.ts")).unwrap();
        let scene = std::fs::read_to_string(root.join("bin/scene.js")).unwrap();
        assert!(!entry.contains("escape.ts"), "{entry}");
        assert!(!entry.contains("link/secret.ts"), "{entry}");
        assert!(!scene.contains("OUTSIDE_SECRET_MARKER"), "{scene}");
        assert!(!root.join("bin/sdk-smart-items.js").exists());
    }
}

#[cfg(unix)]
#[test]
fn resolver_sibling_symlink_and_escaping_package_json_are_rejected_by_both_builders() {
    use std::os::unix::fs::symlink;

    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("resolver-escape");
    let outside = fresh(&work.join("outside"));
    std::fs::write(
        outside.join("secret.ts"),
        "export class Secret { start() { console.log('OUTSIDE_SIBLING_MARKER') } }
",
    )
    .unwrap();
    std::fs::write(
        outside.join("pkg-secret.js"),
        "export class PkgSecret { start() { console.log('OUTSIDE_PKG_MARKER') } }
",
    )
    .unwrap();

    let native = fresh(&work.join("dcl-scene-cli"));
    let ours = fresh(&work.join("scene-build"));
    let sources = golden("cube");
    let composite = r#"{
  "version": 1,
  "components": [
    {
      "name": "core::Transform",
      "data": { "512": { "json": { "position": {"x":0,"y":0,"z":0}, "rotation": {"x":0,"y":0,"z":0,"w":1}, "scale": {"x":1,"y":1,"z":1}, "parent": 0 } } }
    },
    {
      "name": "asset-packs::Script",
      "jsonSchema": {
        "type": "object",
        "properties": {
          "value": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "path": { "type": "string", "serializationType": "utf8-string" },
                "priority": { "type": "number", "serializationType": "float32" }
              },
              "serializationType": "map"
            },
            "serializationType": "array"
          }
        },
        "serializationType": "map"
      },
      "data": {
        "512": {
          "json": {
            "value": [
              { "path": "src/foo", "priority": 0 },
              { "path": "src/foo.ts?v=1", "priority": 1 },
              { "path": "src/foo.ts#frag", "priority": 2 },
              { "path": "src/pkg-main", "priority": 3 },
              { "path": "src/pkg-exports", "priority": 4 }
            ]
          }
        }
      }
    }
  ]
}"#;

    for root in [&native, &ours] {
        copy_sources(&sources, root);
        // 1. Directory `src/foo/` paired with escaping sibling `src/foo.ts`.
        std::fs::create_dir_all(root.join("src/foo")).unwrap();
        symlink(outside.join("secret.ts"), root.join("src/foo.ts")).unwrap();
        // 2. Directory `src/pkg-main/` with package.json `main` escaping to outside.
        std::fs::create_dir_all(root.join("src/pkg-main")).unwrap();
        std::fs::write(
            root.join("src/pkg-main/package.json"),
            r#"{"main":"../../../outside/pkg-secret.js"}"#,
        )
        .unwrap();
        // 3. Directory `src/pkg-exports/` with package.json `exports` pointing to an escaping symlink.
        std::fs::create_dir_all(root.join("src/pkg-exports")).unwrap();
        std::fs::write(
            root.join("src/pkg-exports/package.json"),
            r#"{"exports":{".":{"import":"./entry.js"}}}"#,
        )
        .unwrap();
        symlink(
            outside.join("pkg-secret.js"),
            root.join("src/pkg-exports/entry.js"),
        )
        .unwrap();
        std::fs::create_dir_all(root.join("assets/scene")).unwrap();
        std::fs::write(root.join("assets/scene/main.composite"), composite).unwrap();
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting vendored node_modules");
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production: true,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap();

    assert!(install_sdk(&ours).unwrap());
    let report = build(
        &ours,
        &Options {
            production: true,
            ignore_composite: false,
        },
    )
    .unwrap();
    assert_eq!(report.warnings.len(), 5, "{:?}", report.warnings);
    assert!(
        report
            .warnings
            .iter()
            .all(|w| w.contains("escapes the scene directory")),
        "{:?}",
        report.warnings
    );

    for root in [&native, &ours] {
        let entry = std::fs::read_to_string(root.join(".dcl-one/entrypoint.ts")).unwrap();
        let scene = std::fs::read_to_string(root.join("bin/scene.js")).unwrap();
        assert!(!entry.contains("src/foo"), "{entry}");
        assert!(!entry.contains("pkg-main"), "{entry}");
        assert!(!entry.contains("pkg-exports"), "{entry}");
        assert!(!scene.contains("OUTSIDE_SIBLING_MARKER"), "{scene}");
        assert!(!scene.contains("OUTSIDE_PKG_MARKER"), "{scene}");
        assert!(!root.join("bin/sdk-smart-items.js").exists());
    }
}

#[cfg(unix)]
#[test]
fn enclosing_browser_alias_and_symlinked_pkg_escape_are_rejected_by_both_builders() {
    use std::os::unix::fs::symlink;

    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("enclosing-and-symlink-pkg-escape");
    let outside = fresh(&work.join("outside"));
    std::fs::write(
        outside.join("browser-secret.ts"),
        "export class BrowserSecret { start() { console.log('OUTSIDE_BROWSER_MARKER') } }
",
    )
    .unwrap();
    std::fs::write(
        work.join("outside.js"),
        "export class SymPkgSecret { start() { console.log('OUTSIDE_SYMPKG_MARKER') } }
",
    )
    .unwrap();

    let native = fresh(&work.join("dcl-scene-cli"));
    let ours = fresh(&work.join("scene-build"));
    let sources = golden("cube");
    let composite = r#"{
  "version": 1,
  "components": [
    {
      "name": "core::Transform",
      "data": { "512": { "json": { "position": {"x":0,"y":0,"z":0}, "rotation": {"x":0,"y":0,"z":0,"w":1}, "scale": {"x":1,"y":1,"z":1}, "parent": 0 } } }
    },
    {
      "name": "asset-packs::Script",
      "jsonSchema": {
        "type": "object",
        "properties": {
          "value": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "path": { "type": "string", "serializationType": "utf8-string" },
                "priority": { "type": "number", "serializationType": "float32" }
              },
              "serializationType": "map"
            },
            "serializationType": "array"
          }
        },
        "serializationType": "map"
      },
      "data": {
        "512": {
          "json": {
            "value": [
              { "path": "src/browser-case/sub/script.ts", "priority": 0 },
              { "path": "link", "priority": 1 }
            ]
          }
        }
      }
    }
  ]
}"#;

    for root in [&native, &ours] {
        copy_sources(&sources, root);
        // 1. Enclosing package.json `browser` alias escaping scene root.
        std::fs::create_dir_all(root.join("src/browser-case/sub")).unwrap();
        std::fs::write(
            root.join("src/browser-case/sub/script.ts"),
            "export class Innocent { start() {} }
",
        )
        .unwrap();
        std::fs::write(
            root.join("src/browser-case/package.json"),
            r#"{"browser":{"./sub/script.ts":"../../../outside/browser-secret.ts"}}"#,
        )
        .unwrap();

        // 2. Symlinked package dir: `link -> src/deep/pkg` where `../../outside.js`
        // stays in-root from `src/deep/pkg` (`src/outside.js`) but escapes root
        // lexically from `link` (`../outside.js` == `work/outside.js`).
        std::fs::create_dir_all(root.join("src/deep/pkg")).unwrap();
        std::fs::write(
            root.join("src/outside.js"),
            "export class Safe {}
",
        )
        .unwrap();
        std::fs::write(
            root.join("src/deep/pkg/package.json"),
            r#"{"main":"../../outside.js"}"#,
        )
        .unwrap();
        symlink(root.join("src/deep/pkg"), root.join("link")).unwrap();

        std::fs::create_dir_all(root.join("assets/scene")).unwrap();
        std::fs::write(root.join("assets/scene/main.composite"), composite).unwrap();
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting vendored node_modules");
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production: true,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap();

    assert!(install_sdk(&ours).unwrap());
    let report = build(
        &ours,
        &Options {
            production: true,
            ignore_composite: false,
        },
    )
    .unwrap();
    assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
    assert!(
        report
            .warnings
            .iter()
            .all(|w| w.contains("escapes the scene directory")),
        "{:?}",
        report.warnings
    );

    for root in [&native, &ours] {
        let entry = std::fs::read_to_string(root.join(".dcl-one/entrypoint.ts")).unwrap();
        let scene = std::fs::read_to_string(root.join("bin/scene.js")).unwrap();
        assert!(!entry.contains("browser-case"), "{entry}");
        assert!(!entry.contains("/link\""), "{entry}");
        assert!(!scene.contains("OUTSIDE_BROWSER_MARKER"), "{scene}");
        assert!(!scene.contains("OUTSIDE_SYMPKG_MARKER"), "{scene}");
        assert!(!root.join("bin/sdk-smart-items.js").exists());
    }
}

#[cfg(unix)]
#[test]
fn ancestor_browser_above_root_is_rejected_and_unrelated_browser_entry_keeps_valid_script() {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("above-root-browser");
    let parent = fresh(&work);
    std::fs::write(
        parent.join("outside.ts"),
        "export class Outside { start() { console.log('OUTSIDE_ABOVE_ROOT_MARKER') } }
",
    )
    .unwrap();
    // Parent package.json ABOVE both scene roots:
    // - maps `<scene>/src/aliased.ts` to `./outside.ts` (must be rejected)
    // - maps `<scene>/src/unrelated.ts` to `./outside.ts?raw` (must NOT drop `src/valid.ts`)
    std::fs::write(
        parent.join("package.json"),
        r#"{
  "browser": {
    "./dcl-scene-cli/src/aliased.ts": "./outside.ts",
    "./scene-build/src/aliased.ts": "./outside.ts",
    "./dcl-scene-cli/src/unrelated.ts": "./outside.ts?raw",
    "./scene-build/src/unrelated.ts": "./outside.ts?raw"
  }
}"#,
    )
    .unwrap();

    let native = fresh(&parent.join("dcl-scene-cli"));
    let ours = fresh(&parent.join("scene-build"));
    let sources = golden("cube");
    let composite = r#"{
  "version": 1,
  "components": [
    {
      "name": "core::Transform",
      "data": { "512": { "json": { "position": {"x":0,"y":0,"z":0}, "rotation": {"x":0,"y":0,"z":0,"w":1}, "scale": {"x":1,"y":1,"z":1}, "parent": 0 } } }
    },
    {
      "name": "asset-packs::Script",
      "jsonSchema": {
        "type": "object",
        "properties": {
          "value": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "path": { "type": "string", "serializationType": "utf8-string" },
                "priority": { "type": "number", "serializationType": "float32" }
              },
              "serializationType": "map"
            },
            "serializationType": "array"
          }
        },
        "serializationType": "map"
      },
      "data": {
        "512": {
          "json": {
            "value": [
              { "path": "src/aliased.ts", "priority": 0 },
              { "path": "src/valid.ts", "priority": 1 }
            ]
          }
        }
      }
    }
  ]
}"#;

    for root in [&native, &ours] {
        copy_sources(&sources, root);
        // Remove the scene's own package.json so Rolldown walks up to `parent/package.json`.
        let _ = std::fs::remove_file(root.join("package.json"));
        std::fs::write(
            root.join("src/aliased.ts"),
            "export class Aliased { start() {} }
",
        )
        .unwrap();
        std::fs::write(
            root.join("src/valid.ts"),
            "export class Valid { start() { console.log('VALID_IN_SCENE_MARKER') } }
",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("assets/scene")).unwrap();
        std::fs::write(root.join("assets/scene/main.composite"), composite).unwrap();
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting vendored node_modules");
    // Ensure init didn't recreate package.json inside `native`.
    let _ = std::fs::remove_file(native.join("package.json"));

    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production: true,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap();

    assert!(install_sdk(&ours).unwrap());
    let report = build(
        &ours,
        &Options {
            production: true,
            ignore_composite: false,
        },
    )
    .unwrap();
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(
        report.warnings[0].contains("src/aliased.ts")
            && report.warnings[0].contains("escapes the scene directory"),
        "{:?}",
        report.warnings
    );

    for root in [&native, &ours] {
        let entry = std::fs::read_to_string(root.join(".dcl-one/entrypoint.ts")).unwrap();
        let scene = std::fs::read_to_string(root.join("bin/scene.js")).unwrap();
        assert!(!entry.contains("aliased.ts"), "{entry}");
        assert!(entry.contains("valid.ts"), "{entry}");
        assert!(!scene.contains("OUTSIDE_ABOVE_ROOT_MARKER"), "{scene}");
        assert!(scene.contains("VALID_IN_SCENE_MARKER"), "{scene}");
    }
}

#[cfg(unix)]
#[test]
fn sibling_dir_unprefixed_browser_key_and_js_vs_ts_key_behave_like_oxc_resolver() {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("sibling-browser-cases");
    let parent = fresh(&work);
    std::fs::write(
        parent.join("outside.ts"),
        "export class Outside { start() { console.log('OUTSIDE_SIBLING_MARKER') } }
",
    )
    .unwrap();
    std::fs::write(
        parent.join("package.json"),
        r#"{
  "browser": {
    "./dcl-scene-cli/src/folder.ts": "./outside.ts",
    "./scene-build/src/folder.ts": "./outside.ts",
    "dcl-scene-cli/src/unprefixed.ts": "./outside.ts",
    "scene-build/src/unprefixed.ts": "./outside.ts",
    "./dcl-scene-cli/src/valid.js": "./other.js?raw",
    "./scene-build/src/valid.js": "./other.js?raw",
    "dcl-scene-cli/src/valid": "./other.js?raw",
    "scene-build/src/valid": "./other.js?raw"
  }
}"#,
    )
    .unwrap();

    let native = fresh(&parent.join("dcl-scene-cli"));
    let ours = fresh(&parent.join("scene-build"));
    let sources = golden("cube");
    let composite = r#"{
  "version": 1,
  "components": [
    {
      "name": "core::Transform",
      "data": { "512": { "json": { "position": {"x":0,"y":0,"z":0}, "rotation": {"x":0,"y":0,"z":0,"w":1}, "scale": {"x":1,"y":1,"z":1}, "parent": 0 } } }
    },
    {
      "name": "asset-packs::Script",
      "jsonSchema": {
        "type": "object",
        "properties": {
          "value": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "path": { "type": "string", "serializationType": "utf8-string" },
                "priority": { "type": "number", "serializationType": "float32" }
              },
              "serializationType": "map"
            },
            "serializationType": "array"
          }
        },
        "serializationType": "map"
      },
      "data": {
        "512": {
          "json": {
            "value": [
              { "path": "src/folder", "priority": 0 },
              { "path": "src/unprefixed.ts", "priority": 1 },
              { "path": "src/valid.ts", "priority": 2 }
            ]
          }
        }
      }
    }
  ]
}"#;

    for root in [&native, &ours] {
        copy_sources(&sources, root);
        let _ = std::fs::remove_file(root.join("package.json"));
        std::fs::create_dir_all(root.join("src/folder")).unwrap();
        std::fs::write(root.join("src/folder/package.json"), "{}").unwrap();
        std::fs::write(
            root.join("src/folder/index.ts"),
            "export class Dir { start() {} }
",
        )
        .unwrap();
        std::fs::write(
            root.join("src/folder.ts"),
            "export class Sibling { start() {} }
",
        )
        .unwrap();
        std::fs::write(
            root.join("src/unprefixed.ts"),
            "export class Unprefixed { start() {} }
",
        )
        .unwrap();
        std::fs::write(
            root.join("src/valid.ts"),
            "export class Valid { start() { console.log('VALID_SIBLING_MARKER') } }
",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("assets/scene")).unwrap();
        std::fs::write(root.join("assets/scene/main.composite"), composite).unwrap();
    }

    dcl_scene_cli::init::init(&dcl_scene_cli::init::InitOptions {
        dir: native.clone(),
        project: None,
        yes: true,
        node_modules_only: true,
    })
    .expect("extracting vendored node_modules");
    let _ = std::fs::remove_file(native.join("package.json"));

    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(dcl_scene_cli::build::build(&BuildOptions {
            built_in: true,
            dir: native.clone(),
            production: true,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        }))
        .unwrap();

    assert!(install_sdk(&ours).unwrap());
    let report = build(
        &ours,
        &Options {
            production: true,
            ignore_composite: false,
        },
    )
    .unwrap();
    assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
    assert!(
        report
            .warnings
            .iter()
            .all(|w| w.contains("escapes the scene directory")),
        "{:?}",
        report.warnings
    );

    for root in [&native, &ours] {
        let entry = std::fs::read_to_string(root.join(".dcl-one/entrypoint.ts")).unwrap();
        let scene = std::fs::read_to_string(root.join("bin/scene.js")).unwrap();
        assert!(!entry.contains("src/folder"), "{entry}");
        assert!(!entry.contains("unprefixed.ts"), "{entry}");
        assert!(entry.contains("valid.ts"), "{entry}");
        assert!(!scene.contains("OUTSIDE_SIBLING_MARKER"), "{scene}");
        assert!(scene.contains("VALID_SIBLING_MARKER"), "{scene}");
    }
}

#[test]
fn stale_prebuilt_smart_chunk_is_rejected_by_scene_build() {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("stale-smart-chunk");
    let dir = fresh(&work);
    copy_sources(&golden("smart-item"), &dir);
    dcl_scene_build::install_sdk(&dir).unwrap();

    // Overwrite smart.js and registry.json with a base-style older smart chunk lacking the
    // new @dcl/asset-packs/* keys (e.g. @dcl/asset-packs/dist/events).
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/scene.js"), "/* previous working scene */").unwrap();
    let prebuilt = dir.join("node_modules/@dcl/sdk/prebuilt");
    std::fs::write(
        prebuilt.join("smart.js"),
        r#"var s={"@dcl/asset-packs":function(){},"@dcl/asset-packs/dist/scene-entrypoint":function(){},"~sdk/script-utils":function(){}};module.exports=s;"#,
    )
    .unwrap();
    std::fs::write(
        prebuilt.join("registry.json"),
        r#"{"core":[],"smart":["@dcl/asset-packs","@dcl/asset-packs/dist/scene-entrypoint","~sdk/script-utils"]}"#,
    )
    .unwrap();

    let Err(err) = dcl_scene_build::build(
        &dir,
        &dcl_scene_build::Options {
            production: true,
            ignore_composite: false,
        },
    ) else {
        panic!("expected stale smart chunk error");
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("out of date") && msg.contains("@dcl/asset-packs/dist/events"),
        "expected out-of-date smart chunk error, got: {msg}"
    );
    assert!(
        !dir.join("bin/sdk-smart-items.js").exists(),
        "stale smart chunk must not be copied into bin/"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("bin/scene.js")).unwrap(),
        "/* previous working scene */",
        "failed smart-chunk check must preserve existing bin/scene.js"
    );
    assert!(
        !dir.join("bin/.scene.js.staging").exists(),
        "staging file must be cleaned up on failure"
    );

    // Mixed install: current registry.json beside stale smart.js bytes must still be rejected.
    std::fs::write(
        prebuilt.join("registry.json"),
        r#"{"core":[],"smart":["@dcl/asset-packs","@dcl/asset-packs/dist/scene-entrypoint","@dcl/asset-packs/dist/admin-toolkit-ui","@dcl/asset-packs/dist/admin-toolkit-ui/panel-api","@dcl/asset-packs/dist/components","@dcl/asset-packs/dist/definitions","@dcl/asset-packs/dist/events","@dcl/asset-packs/dist/helpers","@dcl/asset-packs/dist/triggers","~sdk/script-utils"]}"#,
    )
    .unwrap();
    let Err(mixed_err) = dcl_scene_build::build(
        &dir,
        &dcl_scene_build::Options {
            production: true,
            ignore_composite: false,
        },
    ) else {
        panic!("expected mixed stale smart.js error");
    };
    let mixed_msg = format!("{mixed_err:#}");
    assert!(
        mixed_msg.contains("out of date") && mixed_msg.contains("@dcl/asset-packs/dist/events"),
        "expected out-of-date smart chunk error for mixed install, got: {mixed_msg}"
    );
    assert!(
        !dir.join("bin/sdk-smart-items.js").exists(),
        "stale smart chunk must not be copied into bin/ on mixed install"
    );
}

#[test]
fn scene_directory_containing_hash_builds_cleanly_in_both_builders() {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parity")
        .join("#1-hash-scene");
    let parent = fresh(&work);
    let cli_dir = parent.join("dcl-scene-cli");
    let build_dir = parent.join("scene-build");
    copy_sources(&golden("smart-item"), &cli_dir);
    copy_sources(&golden("smart-item"), &build_dir);
    dcl_scene_build::install_sdk(&cli_dir).unwrap();
    dcl_scene_build::install_sdk(&build_dir).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(dcl_scene_cli::build::build(
        &dcl_scene_cli::build::BuildOptions {
            dir: cli_dir.clone(),
            production: true,
            skip_type_check: true,
            ignore_composite: false,
            custom_entry_point: false,
            built_in: true,
            out_root: None,
            quiet: true,
        },
    ))
    .unwrap();
    dcl_scene_build::build(
        &build_dir,
        &dcl_scene_build::Options {
            production: true,
            ignore_composite: false,
        },
    )
    .unwrap();

    for dir in [&cli_dir, &build_dir] {
        assert!(dir.join("bin/index.js").is_file());
        assert!(dir.join("bin/scene.js").is_file());
        assert!(dir.join("bin/sdk-smart-items.js").is_file());
    }
}
