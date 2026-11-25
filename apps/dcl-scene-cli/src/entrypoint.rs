use crate::scene::Project;
use crate::ux::{TrySteps, UserError, write_error};
use anyhow::Result;
use dcl_scene_authoring::Scripts;
use std::path::{Path, PathBuf};

pub struct Generated {
    pub dir: PathBuf,
    pub entrypoint: PathBuf,
    pub max_composite_entity: u32,
    /// Whether the scene's composites declare scripts.
    pub has_scripts: bool,
    /// Whether the scene is an editor scene (false with `--ignoreComposite` or `--customEntryPoint`).
    pub editor_scene: bool,
    /// Whether the build uses `--customEntryPoint`.
    pub custom_entry: bool,
}

fn write_in(dir: &Path, name: &str, content: impl AsRef<[u8]>) -> Result<PathBuf> {
    let path = dir.join(name);
    std::fs::write(&path, content).map_err(|e| write_error(&path, e))?;
    Ok(path)
}

/// Whether any composite in the scene declares scripts (none with `--ignoreComposite`).
pub fn has_scripts(project: &Project, ignore_composite: bool) -> bool {
    if ignore_composite {
        return false;
    }
    let scene = crate::scene_files::SceneDir::new(&project.root);
    !dcl_scene_authoring::scripts(&scene, &project.root.display().to_string()).is_empty()
}

pub fn generate(
    project: &Project,
    ignore_composite: bool,
    custom_entry: bool,
) -> Result<Generated> {
    let dir = crate::scene::work_dir(&project.root)
        .map_err(|e| write_error(&project.root.join(".dcl-one"), e))?;

    let user_entry = project.root.join("src/index.ts");
    let safe_entry = serde_json::to_string(&user_entry.display().to_string().replace('\\', "/"))?;

    // The scripts of the scene's composites; none with `--ignoreComposite`.
    // Deliberate differences from upstream `@dcl/sdk-commands`: `--ignoreComposite`
    // also disables editor `initAssetPacks` injection (and its smart-item chunk when
    // scene code has no explicit `@dcl/asset-packs` import), and composite scripts
    // still start even when the scene module exports no `main()`.
    // Still scanned under `--customEntryPoint` so the smart-item chunk (which provides
    // the real `~sdk/script-utils` runtime) is installed when composites declare scripts.
    let scripts = if ignore_composite {
        Scripts::default()
    } else {
        let scene = crate::scene_files::SceneDir::new(&project.root);
        dcl_scene_authoring::scripts(&scene, &project.root.display().to_string())
    };
    let has_scripts = !scripts.is_empty();
    let (content, editor_scene) = if custom_entry {
        (format!(";\"use strict\";export * from {safe_entry}"), false)
    } else {
        let editor_scene = !ignore_composite && project.is_editor_scene();
        for message in &scripts.skipped {
            crate::ux::note_stderr(message);
        }
        write_all_composites(project, &dir, ignore_composite)?;
        let script_utils = script_utils_content(project, has_scripts, editor_scene);
        write_in(&dir, "script-utils.js", script_utils)?;
        write_in(&dir, "sdk-boot.js", dcl_scene_authoring::SDK_BOOT)?;
        (scripts.entrypoint(&safe_entry, editor_scene), editor_scene)
    };
    let entrypoint = write_in(&dir, "entrypoint.ts", content)?;

    let max_composite_entity = if ignore_composite {
        0
    } else {
        scan_max_composite_entity(&project.root)
    };
    Ok(Generated {
        dir,
        entrypoint,
        max_composite_entity,
        has_scripts,
        editor_scene,
        custom_entry,
    })
}

/// scene.json's documented activation flag for the authoritative-server
/// surface (docs/multiplayer-server-design.md): with it, the loader tells the
/// sdk chunk to trust only the authoritative server and re-labels the
/// preview host's frames as that server, and `start` attaches the host.
pub fn authoritative_multiplayer(project: &Project) -> bool {
    project
        .scene_json
        .get("authoritativeMultiplayer")
        .and_then(|v| v.as_bool())
        == Some(true)
}

/// Every composite under `root`, sorted; the walk itself is
/// [`crate::scene_files::SceneDir`]'s.
pub fn find_composites(root: &Path) -> Vec<PathBuf> {
    dcl_scene_authoring::find_composites(&crate::scene_files::SceneDir::new(root))
        .into_iter()
        .map(|rel| root.join(rel))
        .collect()
}

fn write_all_composites(project: &Project, dir: &Path, ignore: bool) -> Result<()> {
    let mut lines = Vec::new();
    if !ignore {
        let mut normalizer = dcl_scene_authoring::composite_norm::CompositeNormalizer::new();
        for path in find_composites(&project.root) {
            let rel = path
                .strip_prefix(&project.root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if rel != "main.composite" {
                continue;
            }
            let normalized = std::fs::read_to_string(&path)
                .map_err(anyhow::Error::from)
                .and_then(|raw| normalizer.normalize(&raw));
            match normalized {
                Ok(json) => lines.push(format!("'{rel}':{json}")),
                Err(err) => {
                    return Err(UserError::new(
                        format!("{rel} could not be loaded, so the scene would build with no content from the editor"),
                        TrySteps::one(format!("fix {rel} — the underlying error is below"))
                            .and("or build without it on purpose: dcl-scene-cli build --ignoreComposite"),
                    )
                    .why(format!("{err:#}"))
                    .into());
                }
            }
        }
    }
    let content = format!("export const compositeFromLoader = {{{}}}", lines.join(","));
    write_in(dir, "all-composites.js", content)?;
    Ok(())
}

pub fn scan_max_composite_entity(root: &Path) -> u32 {
    let mut max = 0u32;
    for path in find_composites(root) {
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            continue;
        };
        let comps = json
            .get("components")
            .and_then(|c| c.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for comp in comps {
            let Some(data) = comp.get("data").and_then(|d| d.as_object()) else {
                continue;
            };
            for key in data.keys() {
                if let Ok(id) = key.parse::<u64>() {
                    max = max.max((id & 0xffff) as u32);
                }
            }
        }
    }
    max
}

/// The `~sdk/script-utils` no-op a scene without the smart-item runtime links
/// against; the generated entrypoint calls `_initializeScripts` unconditionally.
/// Same export surface as upstream's `generateScriptStubModuleContent`.
pub const SCRIPT_UTILS_STUB: &str = "export function _initializeScripts(_engine) {}\nexport function getScriptInstance(_entity, _scriptPath) { return null }\nexport function getScriptInstancesByPath(_scriptPath) { return [] }\nexport function getAllScriptInstances(_entity) { return [] }\nexport function callScriptMethod(entity, scriptPath, methodName, ..._args) {\n  console.error(`Method ${methodName} not found on script ${scriptPath} for entity ${entity}`)\n  return undefined\n}\n";

/// The real `~sdk/script-utils`: `@dcl/sdk-commands`' compiled smart-item script
/// runtime, de-CommonJS'd so rolldown can bundle it as an ES module. `None`
/// unless both packages are on disk (the npm flow; the vendored blob ships this
/// output prebuilt via `prebuilt::build_chunks`).
pub fn script_utils_source(project: &Project) -> Option<String> {
    let code = project
        .node_module("@dcl/asset-packs")
        .and_then(|_| project.node_module("@dcl/sdk-commands/dist/logic/runtime-script.js"))
        .and_then(|p| std::fs::read_to_string(p).ok())?;
    let runtime = rewrite_requires(&strip_cjs(&code.replace(
        "@dcl/inspector/node_modules/@dcl/asset-packs",
        "@dcl/asset-packs",
    )));
    Some(format!(
        "{runtime}\n\nexport function _initializeScripts(engine, scripts = []) {{\n  return runScripts(engine, scripts)\n}}\n\nexport {{ getScriptInstance, getScriptInstancesByPath, getAllScriptInstances, callScriptMethod }}\n"
    ))
}

/// Upstream skips the embedded script runtime for scenes that author no scripts
/// and are not editor scenes.
pub fn script_utils_content(project: &Project, has_scripts: bool, editor_scene: bool) -> String {
    if !has_scripts && !editor_scene {
        return SCRIPT_UTILS_STUB.to_string();
    }
    script_utils_source(project).unwrap_or_else(|| SCRIPT_UTILS_STUB.to_string())
}

fn strip_cjs(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    for line in code.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("\"use strict\"")
            || trimmed.starts_with("Object.defineProperty(exports,")
            || trimmed.starts_with("import ")
            || trimmed.starts_with("//# sourceMappingURL")
        {
            continue;
        }
        let mut l = line.to_string();
        if let Some(rest) = trimmed.strip_prefix("export ") {
            let indent_len = line.len() - trimmed.len();
            l = format!("{}{}", &line[..indent_len], rest);
        }
        while let Some(idx) = l.find("exports.") {
            let after = &l[idx + 8..];
            if let Some(eq) = after.find('=') {
                let ident = &after[..eq];
                if ident
                    .trim()
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
                {
                    let rhs = after[eq + 1..].trim_start();
                    if rhs.starts_with("void 0") {
                        l = format!("{}{}", &l[..idx], strip_void_stmt(&after[eq + 1..]));
                        continue;
                    }
                    l = format!("{}{}", &l[..idx], after[eq + 1..].trim_start());
                    continue;
                }
            }
            break;
        }
        out.push_str(&l);
        out.push('\n');
    }
    out.trim().to_string()
}

fn strip_void_stmt(rest: &str) -> String {
    rest.trim_start()
        .strip_prefix("void 0")
        .map(|r| r.trim_start_matches(';').trim_start().to_string())
        .unwrap_or_default()
}

fn rewrite_requires(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    for line in code.lines() {
        match top_level_require(line) {
            Some((name, spec)) => {
                let spec = if spec == "@dcl/ecs/dist-cjs" || spec.starts_with("@dcl/ecs/dist-cjs/")
                {
                    "@dcl/ecs"
                } else {
                    spec
                };
                out.push_str(&format!("import * as {name} from \"{spec}\"\n"));
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out.trim().to_string()
}

fn top_level_require(line: &str) -> Option<(&str, &str)> {
    let rest = ["const ", "var ", "let "]
        .iter()
        .find_map(|kw| line.strip_prefix(kw))?;
    let (name, rest) = rest.split_once('=')?;
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return None;
    }
    let rest = rest.trim().strip_prefix("require(\"")?;
    let (spec, tail) = rest.split_once('"')?;
    let tail = tail.trim_start().strip_prefix(')')?;
    if !tail.trim_end_matches(';').trim().is_empty() {
        return None;
    }
    Some((name, spec))
}

#[cfg(test)]
mod tests {
    use super::{
        SCRIPT_UTILS_STUB, generate, rewrite_requires, scan_max_composite_entity,
        script_utils_content, strip_cjs,
    };
    use crate::scene::{Project, Tmp};

    #[test]
    fn entrypoint_starts_the_scripts_unless_composites_are_ignored() {
        let t = Tmp::new("scripts");
        t.write(
            "assets/scene/main.composite",
            r#"{"version":1,"components":[{"name":"asset-packs::Script","jsonSchema":{"type":"object"},"data":{"512":{"json":{"value":[{"path":"src/counter.ts","priority":0}]}}}}]}"#,
        );
        let project = Project {
            root: t.0.clone(),
            scene_json: serde_json::json!({"main": "bin/index.js"}),
        };
        let import = format!(
            "import * as script_0_src_counter from {}\n",
            serde_json::to_string(
                &t.0.join("src/counter.ts")
                    .display()
                    .to_string()
                    .replace('\\', "/")
            )
            .unwrap()
        );
        for ignore in [false, true] {
            let made = generate(&project, ignore, false).unwrap();
            let code = std::fs::read_to_string(made.entrypoint).unwrap();
            assert_eq!(made.has_scripts, !ignore);
            assert_eq!(code.contains(&import), !ignore);
            assert_eq!(code.contains("_initializeScripts(engine)\n"), ignore);
            assert_eq!(
                code.contains("\nengine.addSystem(_INTERNAL_startup_system, Infinity)\n"),
                !ignore
            );
            assert_eq!(
                code.contains(
                    "if ((entrypoint as any).main !== undefined) {\n  function _INTERNAL_startup_system()"
                ),
                ignore
            );
        }
        let custom = generate(&project, false, true).unwrap();
        assert!(custom.has_scripts);
        assert!(custom.custom_entry);
        let custom_ignored = generate(&project, true, true).unwrap();
        assert!(!custom_ignored.has_scripts);
        assert!(custom_ignored.custom_entry);
    }

    #[test]
    fn script_utils_stub_for_scriptless_scenes_even_with_the_runtime_installed() {
        let t = Tmp::new("scriptgate");
        std::fs::create_dir_all(t.0.join("node_modules/@dcl/asset-packs")).unwrap();
        t.write(
            "node_modules/@dcl/sdk-commands/dist/logic/runtime-script.js",
            "\"use strict\";\nexports.runScripts = runScripts;\nfunction runScripts(engine, scripts) {}\n",
        );
        let project = Project {
            root: t.0.clone(),
            scene_json: serde_json::json!({"main": "bin/index.js"}),
        };
        assert_eq!(
            script_utils_content(&project, false, false),
            SCRIPT_UTILS_STUB
        );
        assert!(script_utils_content(&project, true, false).contains(
            "_initializeScripts(engine, scripts = []) {\n  return runScripts(engine, scripts)"
        ));
        assert!(script_utils_content(&project, false, true).contains(
            "_initializeScripts(engine, scripts = []) {\n  return runScripts(engine, scripts)"
        ));
    }

    #[test]
    fn stub_matches_upstreams_export_surface() {
        for export in [
            "_initializeScripts",
            "getScriptInstance",
            "getScriptInstancesByPath",
            "getAllScriptInstances",
            "callScriptMethod",
        ] {
            assert!(SCRIPT_UTILS_STUB.contains(&format!("export function {export}")));
        }
        assert!(SCRIPT_UTILS_STUB.contains("not found on script"));
    }

    #[test]
    fn max_composite_entity_scans_every_parseable_composite() {
        let t = Tmp::new("maxentity");
        assert_eq!(scan_max_composite_entity(&t.0), 0);
        t.write(
            "main.composite",
            r#"{"version":1,"components":[{"name":"core::Transform","data":{"512":{},"600":{}}}]}"#,
        );
        t.write(
            "sub/other.composite",
            r#"{"version":1,"components":[{"name":"my::Thing","data":{"5170":{}}}]}"#,
        );
        t.write("sub/broken.composite", "not json");
        assert_eq!(scan_max_composite_entity(&t.0), 5170);
    }

    #[test]
    fn rewrites_dist_cjs_barrel_require_to_esm_barrel_import() {
        let out = rewrite_requires("const entity_1 = require(\"@dcl/ecs/dist-cjs\");");
        assert_eq!(out, "import * as entity_1 from \"@dcl/ecs\"");
    }

    #[test]
    fn rewrites_dist_cjs_leaf_require_to_esm_barrel_import() {
        let out =
            rewrite_requires("const entity_1 = require(\"@dcl/ecs/dist-cjs/engine/entity\");");
        assert_eq!(out, "import * as entity_1 from \"@dcl/ecs\"");
    }

    #[test]
    fn rewrites_other_requires_keeping_the_spec() {
        let out = rewrite_requires("const asset_packs_1 = require(\"@dcl/asset-packs\");");
        assert_eq!(out, "import * as asset_packs_1 from \"@dcl/asset-packs\"");
    }

    #[test]
    fn leaves_indented_and_non_require_lines_alone() {
        let src = "function lazy() {\n  const x = require(\"fs\");\n  return x\n}\nconst n = 1;";
        assert_eq!(rewrite_requires(src), src);
    }

    #[test]
    fn leaves_multi_statement_lines_alone() {
        let src = "const a = require(\"x\"); const b = 2;";
        assert_eq!(rewrite_requires(src), src);
    }

    #[test]
    fn full_pipeline_on_compiled_runtime_script_header() {
        let compiled = "\"use strict\";\nObject.defineProperty(exports, \"__esModule\", { value: true });\nexports.runScripts = runScripts;\nconst entity_1 = require(\"@dcl/ecs/dist-cjs\");\nconst asset_packs_1 = require(\"@dcl/asset-packs\");\nfunction entityIsRemoved(engine, entity) {\n    return engine.getEntityState(entity) === entity_1.EntityState.Removed;\n}\n";
        let out = rewrite_requires(&strip_cjs(compiled));
        assert!(out.contains("import * as entity_1 from \"@dcl/ecs\""));
        assert!(out.contains("import * as asset_packs_1 from \"@dcl/asset-packs\""));
        assert!(!out.contains("require("));
        assert!(out.contains("entity_1.EntityState.Removed"));
    }

    #[test]
    fn ignore_composite_skips_editor_init_and_script_runtime() {
        let t = Tmp::new("ignore-composite-editor");
        t.write("src/index.ts", "export function main() {}");
        t.write(
            "assets/scene/main.composite",
            r#"{"version":1,"components":[{"name":"asset-packs::Actions","jsonSchema":{"type":"object"},"data":{}},{"name":"asset-packs::Script","jsonSchema":{"type":"object"},"data":{"512":{"json":{"value":[{"path":"src/counter.ts","priority":0}]}}}}]}"#,
        );
        std::fs::create_dir_all(t.0.join("node_modules/@dcl/asset-packs")).unwrap();
        t.write(
            "node_modules/@dcl/sdk-commands/dist/logic/runtime-script.js",
            "\"use strict\";\nexports.runScripts = runScripts;\nfunction runScripts(engine, scripts) {}\n",
        );
        let project = Project {
            root: t.0.clone(),
            scene_json: serde_json::json!({"main": "bin/index.js"}),
        };
        assert!(project.is_editor_scene());

        let normal = super::generate(&project, false, false).unwrap();
        assert!(normal.has_scripts);
        assert!(normal.editor_scene);

        let generated = super::generate(&project, true, false).unwrap();
        assert!(!generated.has_scripts);
        assert!(!generated.editor_scene);
        let entry = std::fs::read_to_string(&generated.entrypoint).unwrap();
        let utils = std::fs::read_to_string(generated.dir.join("script-utils.js")).unwrap();
        assert!(!entry.contains("import { initAssetPacks }"), "{entry}");
        assert!(!entry.contains("initAssetPacks(engine"), "{entry}");
        assert!(!entry.contains("@dcl/asset-packs"), "{entry}");
        assert!(!entry.contains("script_0_"), "{entry}");
        assert_eq!(utils, SCRIPT_UTILS_STUB);
    }

    #[cfg(unix)]
    #[test]
    fn scripts_skip_symlinks_escaping_scene_root() {
        let outside = Tmp::new("scripts-outside");
        outside.write("secret.ts", "export class Secret {}");

        let t = Tmp::new("scripts-symlink");
        t.write("assets/scene/Scripts/Counter.ts", "export class Counter {}");
        std::os::unix::fs::symlink(
            outside.0.join("secret.ts"),
            t.0.join("assets/scene/Scripts/escape.ts"),
        )
        .unwrap();
        t.write(
            "assets/scene/main.composite",
            r#"{"version":1,"components":[{"name":"asset-packs::Script","jsonSchema":{"type":"object"},"data":{"512":{"json":{"value":[{"path":"assets/scene/Scripts/escape.ts","priority":0},{"path":"assets/scene/Scripts/Counter.ts","priority":1}]}}}}]}"#,
        );

        let scene = crate::scene_files::SceneDir::new(&t.0);
        let found = dcl_scene_authoring::scripts(&scene, &t.0.display().to_string());
        assert_eq!(found.skipped.len(), 1);
        assert!(found.skipped[0].contains("escapes the scene directory"));
        let entry = found.entrypoint("index.ts", false);
        assert!(!entry.contains("escape.ts"));
        assert!(entry.contains("Counter.ts"));
    }
}
