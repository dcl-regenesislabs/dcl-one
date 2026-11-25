use crate::esbuild::EsbuildOptions;
use crate::scene::Project;
use crate::ux::{TrySteps, UserError};
use anyhow::{Result, anyhow};
use rolldown::Bundler;
use rolldown::plugin::Plugin;
use rolldown_common::{
    BundlerOptions, BundlerTransformOptions, ChecksOptions, CodeSplittingMode, CommentsOptions,
    Either, InputItem, IsExternal, OutputFormat, Platform, RawMinifyOptions, ResolveOptions,
    SourceMapType, TsConfig,
};
use rolldown_utils::indexmap::FxIndexMap;
use rolldown_utils::pattern_filter::StringOrRegex;
use std::path::{Path, PathBuf};

/// Bundle to `opts.outfile`; the files the bundler loaded come back.
pub async fn run(project: &Project, opts: &EsbuildOptions) -> Result<Vec<PathBuf>> {
    let plugins = if opts.entrypoint.file_name() == Some(std::ffi::OsStr::new("entrypoint.ts"))
        && opts
            .entrypoint
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == ".dcl-one")
    {
        vec![ScriptBoundaryPlugin::new_shared(ScriptBoundaryPlugin::new(
            opts.entrypoint.clone(),
            project.root.clone(),
        ))]
    } else {
        Vec::new()
    };
    let mut bundler =
        Bundler::with_plugins(bundler_options(project, opts)?, plugins).map_err(|e| {
            anyhow::Error::from(
                UserError::new(
                    "the rolldown backend failed to initialize",
                    TrySteps::one("re-run with --verbose for the backend report"),
                )
                .why(format!("{e:?}")),
            )
        })?;
    let output = bundler.write().await.map_err(|e| {
        anyhow::Error::from(
            UserError::new(
                "build failed \u{2014} rolldown reported errors",
                TrySteps::one("fix the errors above"),
            )
            .why(
                e.into_vec()
                    .iter()
                    .map(|diagnostic| diagnostic.to_diagnostic().convert_to_string(false))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        )
    })?;
    for warning in &output.warnings {
        let kind = warning.kind().to_string();
        if kind == "INVALID_ANNOTATION" || kind == "IMPORT_IS_UNDEFINED" {
            continue;
        }
        // An import rolldown cannot resolve stays a bare `require` in the chunk, and the split
        // loader's require serves only `~system/*` and the registry: the scene throws "not in the
        // sdk runtime registry" the moment that module loads. Say so at build time, not only
        // under --verbose.
        if kind == "UNRESOLVED_IMPORT" {
            crate::ux::note(format!(
                "\u{26a0} {warning} \u{2014} the scene will throw when this module loads; check that package is fully installed in node_modules"
            ));
            continue;
        }
        tracing::warn!("rolldown {kind}: {warning}");
    }
    Ok(bundler
        .watch_files()
        .iter()
        .map(|file| PathBuf::from(file.as_str()))
        .collect())
}

fn bundler_options(project: &Project, opts: &EsbuildOptions) -> Result<BundlerOptions> {
    Ok(BundlerOptions {
        input: Some(vec![InputItem {
            name: Some("index".into()),
            import: opts.entrypoint.display().to_string(),
        }]),
        cwd: Some(project.root.clone()),
        file: Some(opts.outfile.display().to_string()),
        code_splitting: Some(CodeSplittingMode::Bool(false)),
        // External specifiers (`~sdk/*`, `@dcl/*`, `~system/*`) only exist in the split
        // loader's `require` shim, never as native ESM modules on disk.
        dynamic_import_in_cjs: Some(false),
        format: Some(OutputFormat::Cjs),
        platform: Some(Platform::Browser),
        external: Some(externals(&opts.externals)?),
        define: Some(defines(opts.production)),
        resolve: Some(ResolveOptions {
            alias: Some(aliases(&opts.aliases)),
            ..Default::default()
        }),
        tsconfig: Some(TsConfig::Manual(opts.tsconfig.clone())),
        transform: Some(BundlerTransformOptions {
            target: Some(Either::Left("es2020".to_string())),
            ..Default::default()
        }),
        checks: Some(ChecksOptions {
            invalid_annotation: Some(false),
            import_is_undefined: Some(false),
            ..Default::default()
        }),
        minify: Some(RawMinifyOptions::Bool(opts.production)),
        // A minified bundle is not fed to another bundler or a coverage
        // tool, the only readers of `@__PURE__` and `istanbul ignore`.
        comments: Some(CommentsOptions {
            legal: true,
            annotation: !opts.production,
            jsdoc: !opts.production,
        }),
        sourcemap: if opts.production {
            None
        } else {
            Some(SourceMapType::Inline)
        },
        ..Default::default()
    })
}

fn aliases(list: &[(String, PathBuf)]) -> Vec<(String, Vec<Option<String>>)> {
    list.iter()
        .map(|(name, path)| (name.clone(), vec![Some(path.display().to_string())]))
        .collect()
}

fn externals(extra: &[String]) -> Result<IsExternal> {
    ["~system/*", "@dcl/inspector", "@dcl/inspector/*"]
        .into_iter()
        .chain(extra.iter().map(String::as_str))
        .map(external_pattern)
        .collect::<Result<Vec<_>>>()
        .map(IsExternal::StringOrRegex)
}

fn external_pattern(pattern: &str) -> Result<StringOrRegex> {
    if !pattern.contains('*') {
        return Ok(StringOrRegex::String(pattern.to_string()));
    }
    let mut rx = String::from("^");
    for c in pattern.chars() {
        match c {
            '*' => rx.push_str(".*"),
            c if "\\^$.|?+()[]{}".contains(c) => {
                rx.push('\\');
                rx.push(c);
            }
            c => rx.push(c),
        }
    }
    rx.push('$');
    StringOrRegex::new(rx, Some(&String::new()))
        .map_err(|e| anyhow!("external pattern {pattern}: {e}"))
}

fn defines(production: bool) -> FxIndexMap<String, String> {
    let (debug, env) = match production {
        true => ("false", "\"production\""),
        false => ("true", "\"development\""),
    };
    [
        ("document", "undefined"),
        ("window", "undefined"),
        ("DEBUG", debug),
        ("globalThis.DEBUG", debug),
        ("process.env.NODE_ENV", env),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// Defense-in-depth Rolldown plugin verifying that every import emitted into
/// the generated `.dcl-one/entrypoint.ts` resolves inside the scene root.
#[derive(Debug)]
struct ScriptBoundaryPlugin {
    boundary: dcl_scene_authoring::containment::EntryBoundary,
}

impl ScriptBoundaryPlugin {
    fn new(entrypoint: PathBuf, scene_root: PathBuf) -> Self {
        Self {
            boundary: dcl_scene_authoring::containment::EntryBoundary::new(entrypoint, scene_root),
        }
    }
}

impl rolldown::plugin::Plugin for ScriptBoundaryPlugin {
    fn name(&self) -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("dcl-script-boundary")
    }

    fn register_hook_usage(&self) -> rolldown::plugin::HookUsage {
        rolldown::plugin::HookUsage::ResolveId
    }

    async fn resolve_id(
        &self,
        ctx: &rolldown::plugin::PluginContext,
        args: &rolldown::plugin::HookResolveIdArgs<'_>,
    ) -> rolldown::plugin::HookResolveIdReturn {
        if !self.boundary.should_check(args.importer, args.specifier) {
            return Ok(None);
        }
        let resolved = ctx
            .resolve(
                args.specifier,
                args.importer,
                Some(rolldown::plugin::PluginContextResolveOptions {
                    import_kind: args.kind,
                    is_entry: args.is_entry,
                    skip_self: true,
                    custom: std::sync::Arc::clone(&args.custom),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A save with a syntax error must not cost the preview its scene: the bundle of the last
    /// build that passed stays on disk, byte for byte, until a build passes again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_build_keeps_the_last_bundle() {
        let t = crate::scene::Tmp::new("rolldown-failed-build");
        t.write("tsconfig.json", "{}");
        t.write("src/index.ts", "export const scene = 'first'\n");
        let project = Project {
            root: t.0.clone(),
            scene_json: serde_json::json!({}),
        };
        let opts = EsbuildOptions {
            production: false,
            entrypoint: t.0.join("src/index.ts"),
            outfile: t.0.join("bin/index.js"),
            tsconfig: t.0.join("tsconfig.json"),
            aliases: Vec::new(),
            externals: Vec::new(),
        };
        let bundle = || std::fs::read_to_string(&opts.outfile).unwrap();

        run(&project, &opts).await.unwrap();
        let last_good = bundle();
        assert!(last_good.contains("first"), "{last_good}");

        t.write("src/index.ts", "export const scene = (\n");
        assert!(run(&project, &opts).await.is_err());
        assert_eq!(bundle(), last_good);

        t.write("src/index.ts", "export const scene = 'second'\n");
        run(&project, &opts).await.unwrap();
        assert!(bundle().contains("second"));
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn script_boundary_plugin_blocks_escaping_script_imports() {
        let outside = crate::scene::Tmp::new("rolldown-boundary-outside");
        outside.write(
            "secret.ts",
            "export const leaked = 'OUTSIDE_SECRET'
",
        );

        let t = crate::scene::Tmp::new("rolldown-boundary-scene");
        t.write("tsconfig.json", "{}");
        t.write(
            "src/index.ts",
            "export function main() {}
",
        );
        std::fs::create_dir_all(t.0.join("src")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret.ts"), t.0.join("src/escape.ts")).unwrap();
        let entry_path = t.0.join("src/index.ts");
        let escape_path = t.0.join("src/escape.ts");
        t.write(
            ".dcl-one/entrypoint.ts",
            format!(
                "import * as entry from {}\nimport * as script_0 from {}\nexport {{ entry, script_0 }}\n",
                serde_json::to_string(&entry_path.display().to_string()).unwrap(),
                serde_json::to_string(&escape_path.display().to_string()).unwrap(),
            ),
        );
        let project = Project {
            root: t.0.clone(),
            scene_json: serde_json::json!({}),
        };
        let opts = EsbuildOptions {
            production: true,
            entrypoint: t.0.join(".dcl-one/entrypoint.ts"),
            outfile: t.0.join("bin/scene.js"),
            tsconfig: t.0.join("tsconfig.json"),
            aliases: Vec::new(),
            externals: Vec::new(),
        };
        let err = run(&project, &opts).await.unwrap_err();
        let debug = format!("{:?}", err.downcast_ref::<UserError>().expect("UserError"));
        assert!(
            debug.contains("resolved outside the scene directory"),
            "unexpected error: {debug}"
        );
        assert!(!opts.outfile.exists());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn script_boundary_plugin_blocks_escaping_user_entry_index_ts() {
        let outside = crate::scene::Tmp::new("rolldown-boundary-entry-outside");
        outside.write(
            "secret.ts",
            "export function main() { console.log('OUTSIDE') }
",
        );

        let t = crate::scene::Tmp::new("rolldown-boundary-entry-scene");
        t.write("tsconfig.json", "{}");
        std::fs::create_dir_all(t.0.join("src")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret.ts"), t.0.join("src/index.ts")).unwrap();
        let entry_path = t.0.join("src/index.ts");
        t.write(
            ".dcl-one/entrypoint.ts",
            format!(
                "import * as entry from {}\nexport {{ entry }}\n",
                serde_json::to_string(&entry_path.display().to_string()).unwrap(),
            ),
        );
        let project = Project {
            root: t.0.clone(),
            scene_json: serde_json::json!({}),
        };
        let opts = EsbuildOptions {
            production: true,
            entrypoint: t.0.join(".dcl-one/entrypoint.ts"),
            outfile: t.0.join("bin/scene.js"),
            tsconfig: t.0.join("tsconfig.json"),
            aliases: Vec::new(),
            externals: Vec::new(),
        };
        let err = run(&project, &opts).await.unwrap_err();
        let debug = format!("{:?}", err.downcast_ref::<UserError>().expect("UserError"));
        assert!(
            debug.contains("resolved outside the scene directory"),
            "unexpected error: {debug}"
        );
        assert!(!opts.outfile.exists());
    }
}
