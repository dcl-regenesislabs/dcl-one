#!/usr/bin/env rust-script
//! The mesh-sharing benchmark of #2816, unattended: it builds the merge base and the PR head with
//! the counter patch, generates the scenes, runs every cell of the matrix on native and web and
//! writes `report.json`, then `report.md` with `format_report.rs`. See `README.md` beside it.
//!
//! ```cargo
//! [dependencies]
//! serde_json = "1"
//! sha2 = "0.10"
//! ```

use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const SCENE_COUNTS: [u32; 3] = [1, 5, 10];
const SHARED_COUNTS: [u32; 5] = [0, 1, 2, 5, 10];
const PNPM: &str = "pnpm@12.21.0";
/// One run (boot, three loads, two unloads) may take this long before it is recorded as failed.
const RUN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// How often a busy machine is checked again before a build or a run.
const BUSY_POLL: Duration = Duration::from_secs(30);

type Result<T> = std::result::Result<T, String>;

struct Options {
    out: PathBuf,
    pr: String,
    base: Option<String>,
    platforms: Vec<String>,
    rounds: u32,
    cells: Option<Vec<(u32, u32)>>,
    skip_build: bool,
    rebuild: bool,
}

const USAGE: &str = "usage: rust-script bench.rs [--out DIR] [--pr REV] [--base REV] \
[--platforms native,web] [--rounds N] [--cells S:K,S:K] [--skip-build] [--rebuild]";

fn parse_options(repo: &Path) -> Result<Options> {
    let mut options = Options {
        out: repo.join("rendering/bevy-explorer/source/target/mesh-sharing-bench"),
        pr: "HEAD".into(),
        base: None,
        platforms: vec!["native".into(), "web".into()],
        rounds: 5,
        cells: None,
        skip_build: false,
        rebuild: false,
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--out" => options.out = PathBuf::from(value("--out")?),
            "--pr" => options.pr = value("--pr")?,
            "--base" => options.base = Some(value("--base")?),
            "--platforms" => {
                options.platforms = value("--platforms")?
                    .split(',')
                    .map(str::to_owned)
                    .collect();
                if options
                    .platforms
                    .iter()
                    .any(|p| p != "native" && p != "web")
                {
                    return Err(format!("--platforms takes native and web\n{USAGE}"));
                }
            }
            "--rounds" => {
                options.rounds = value("--rounds")?
                    .parse()
                    .map_err(|_| format!("--rounds takes a number\n{USAGE}"))?
            }
            "--cells" => {
                let cells = value("--cells")?
                    .split(',')
                    .map(|cell| {
                        let (s, k) = cell.split_once(':')?;
                        Some((s.parse().ok()?, k.parse().ok()?))
                    })
                    .collect::<Option<Vec<(u32, u32)>>>()
                    .ok_or(format!("--cells takes S:K pairs\n{USAGE}"))?;
                options.cells = Some(cells);
            }
            "--skip-build" => options.skip_build = true,
            "--rebuild" => options.rebuild = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(options)
}

fn log(message: impl AsRef<str>) {
    eprintln!("[mesh-bench] {}", message.as_ref());
}

fn program(name: &str) -> String {
    if cfg!(windows) && matches!(name, "corepack" | "pnpm") {
        format!("{name}.cmd")
    } else {
        name.to_owned()
    }
}

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn run_in(dir: &Path, cmd: &str, args: &[&str], env: &[(&str, &str)]) -> Result<()> {
    log(format!("{} $ {cmd} {}", dir.display(), args.join(" ")));
    let started = Instant::now();
    let status = Command::new(program(cmd))
        .args(args)
        .current_dir(dir)
        .envs(env.iter().copied())
        .status()
        .map_err(|e| format!("{cmd}: {e}"))?;
    log(format!("{cmd}: {:.0}s", started.elapsed().as_secs_f64()));
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd} {} failed: {status}", args.join(" ")))
    }
}

fn output_in(dir: &Path, cmd: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program(cmd))
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{cmd} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The checkout that holds this script: the benchmark's own files and the end-to-end driver.
fn repo_root() -> Result<PathBuf> {
    let script_dir = env::var_os("RUST_SCRIPT_BASE_PATH")
        .map(PathBuf::from)
        .unwrap_or(env::current_dir().map_err(|e| e.to_string())?);
    Ok(PathBuf::from(output_in(
        &script_dir,
        "git",
        &["rev-parse", "--show-toplevel"],
    )?))
}

fn bench_dir(repo: &Path) -> PathBuf {
    repo.join("rendering/bevy-explorer/source/local-harness/mesh-sharing-bench")
}

/// Process names that mean another Explorer build, client or benchmark browser is running.
fn busy() -> Option<String> {
    let listing = if cfg!(windows) {
        Command::new("tasklist")
            .args(["/fo", "csv", "/nh"])
            .output()
    } else {
        Command::new("ps").args(["-A", "-o", "comm="]).output()
    };
    let listing = String::from_utf8_lossy(&listing.ok()?.stdout).to_lowercase();
    [
        "decentra-bevy",
        "dcl_deno_ipc",
        "rustc",
        "wasm-opt",
        "wasm-bindgen",
    ]
    .into_iter()
    .find(|name| listing.contains(name))
    .map(str::to_owned)
}

fn wait_until_idle() {
    let mut said = false;
    while let Some(name) = busy() {
        if !said {
            log(format!(
                "waiting: {name} is running (another build, client or run)"
            ));
            said = true;
        }
        thread::sleep(BUSY_POLL);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The Rust toolchain the desktop workflow pins, read from the PR's tree.
fn native_toolchain(worktree: &Path) -> Result<String> {
    let workflow = fs::read_to_string(worktree.join(".github/workflows/bevy-explorer-desktop.yml"))
        .map_err(|e| format!("the desktop workflow: {e}"))?;
    workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("toolchain:"))
        .map(|value| value.trim().trim_matches('"').to_owned())
        .ok_or("the desktop workflow pins no toolchain".into())
}

/// A detached worktree of `rev` with the patch applied and nothing else changed.
fn prepare_worktree(repo: &Path, dir: &Path, rev: &str, patch: &Path) -> Result<()> {
    if dir.join(".git").exists() {
        run_in(dir, "git", &["checkout", "--detach", "--force", rev], &[])?;
    } else {
        fs::create_dir_all(dir.parent().unwrap()).map_err(|e| e.to_string())?;
        run_in(
            repo,
            "git",
            &["worktree", "add", "--detach", &dir.to_string_lossy(), rev],
            &[],
        )?;
    }
    // the file the patch adds is untracked, so a checkout leaves it behind
    let added =
        dir.join("rendering/bevy-explorer/source/crates/scene_runner/src/mesh_bench_stats.rs");
    if added.exists() {
        fs::remove_file(&added).map_err(|e| e.to_string())?;
    }
    run_in(dir, "git", &["apply", &patch.to_string_lossy()], &[])
}

struct Build {
    name: &'static str,
    sha: String,
    worktree: PathBuf,
}

impl Build {
    fn source(&self) -> PathBuf {
        self.worktree.join("rendering/bevy-explorer/source")
    }

    fn native_bin(&self) -> PathBuf {
        let exe = if cfg!(windows) {
            "decentra-bevy.exe"
        } else {
            "decentra-bevy"
        };
        self.source().join("target/release").join(exe)
    }

    fn web_app(&self) -> PathBuf {
        self.worktree.join("apps/bevy-explorer/dist/web")
    }

    fn stamp(&self, platform: &str) -> PathBuf {
        self.worktree.join(format!(".mesh-bench-{platform}.stamp"))
    }
}

/// The native release build as the running guide packages it: bindings, the HUD bundle, the
/// scene sidecar, then the client.
fn build_native(build: &Build, toolchain: &str) -> Result<()> {
    let source = build.source();
    let cargo_toolchain = format!("+{toolchain}");
    run_in(&source, "bash", &["scripts/gen-ts-bindings.sh"], &[])?;
    for dir in ["react-web", "react-web/bridge-scene"] {
        run_in(
            &source,
            "corepack",
            &[
                PNPM,
                "--dir",
                dir,
                "install",
                "--frozen-lockfile",
                "--ignore-scripts",
            ],
            &[],
        )?;
    }
    run_in(
        &source,
        "corepack",
        &[
            PNPM,
            "--dir",
            "react-web/bridge-scene",
            "--filter",
            "@dcl/hashing",
            "build",
        ],
        &[],
    )?;
    run_in(
        &source,
        "corepack",
        &[PNPM, "--dir", "react-web", "run", "bundle:native"],
        &[],
    )?;
    run_in(
        &source,
        "cargo",
        &[
            &cargo_toolchain,
            "build",
            "--release",
            "--locked",
            "--package",
            "dcl_deno_ipc",
        ],
        &[],
    )?;
    run_in(
        &source,
        "cargo",
        &[&cargo_toolchain, "build", "--release", "--locked"],
        &[],
    )
}

/// The web build as `make web` makes it (`apps/bevy-explorer/build-web.py`).
fn build_web(build: &Build) -> Result<()> {
    run_in(
        &build.worktree.join("apps/bevy-explorer"),
        python(),
        &["build-web.py"],
        &[],
    )
}

fn build_all(
    builds: &[Build],
    platforms: &[String],
    toolchain: &str,
    patch_hash: &str,
    rebuild: bool,
) -> Result<()> {
    for build in builds {
        for platform in platforms {
            let stamp_text = format!("{} {patch_hash}\n", build.sha);
            let stamp = build.stamp(platform);
            let built = match platform.as_str() {
                "native" => build.native_bin().is_file(),
                _ => build.web_app().join("index.html").is_file(),
            };
            if !rebuild && built && fs::read_to_string(&stamp).ok().as_deref() == Some(&stamp_text)
            {
                log(format!("{} {platform}: up to date", build.name));
                continue;
            }
            wait_until_idle();
            log(format!(
                "building {} {platform} at {}",
                build.name, build.sha
            ));
            match platform.as_str() {
                "native" => build_native(build, toolchain)?,
                _ => build_web(build)?,
            }
            fs::write(&stamp, stamp_text).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// `DCL_SCENE_CLI`, else `dcl-scene-cli` on the PATH, else built from the catalyst workspace.
fn scene_cli(repo: &Path) -> Result<String> {
    if let Ok(path) = env::var("DCL_SCENE_CLI") {
        return Ok(path);
    }
    if Command::new("dcl-scene-cli")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Ok("dcl-scene-cli".into());
    }
    wait_until_idle();
    run_in(
        repo,
        "cargo",
        &[
            "build",
            "--release",
            "--locked",
            "--manifest-path",
            "services/catalyst/Cargo.toml",
            "-p",
            "dcl-scene-cli",
        ],
        &[],
    )?;
    let exe = if cfg!(windows) {
        "dcl-scene-cli.exe"
    } else {
        "dcl-scene-cli"
    };
    let target = env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or(repo.join("services/catalyst/target"));
    Ok(target
        .join("release")
        .join(exe)
        .to_string_lossy()
        .into_owned())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The scene project built once in the output folder, then the content of every cell.
fn generate_content(repo: &Path, out: &Path) -> Result<PathBuf> {
    let cli = scene_cli(repo)?;
    let project = out.join("scene-project");
    if !project.join("node_modules/@dcl/sdk").exists() {
        copy_dir(&bench_dir(repo).join("scene"), &project)?;
        run_in(
            &project,
            &cli,
            &["init", "--dir", ".", "--node-modules-only", "--yes"],
            &[],
        )?;
    } else {
        copy_dir(&bench_dir(repo).join("scene"), &project)?;
    }
    run_in(&project, &cli, &["build", "--dir", ".", "--built-in"], &[])?;
    let content = out.join("content");
    run_in(
        &bench_dir(repo),
        "node",
        &[
            "generate.mts",
            "--bundle",
            &project.to_string_lossy(),
            "--out",
            &content.to_string_lossy(),
        ],
        &[],
    )?;
    Ok(content.join("manifest.json"))
}

/// One run of `cell.mts`: its JSON line, or a failed run with the reason.
fn run_cell(
    repo: &Path,
    manifest: &Path,
    cell_dir: &Path,
    platform: &str,
    build: &Build,
    log_file: &mut fs::File,
) -> Value {
    wait_until_idle();
    let mut command = Command::new("node");
    command
        .current_dir(bench_dir(repo))
        .env("DCL_ONE_ROOT", repo)
        .args(["cell.mts", "--platform", platform])
        .arg("--cell")
        .arg(cell_dir)
        .arg("--manifest")
        .arg(manifest)
        .arg("--native-bin")
        .arg(build.native_bin())
        .arg("--asset-root")
        .arg(build.source())
        .arg("--web-app")
        .arg(build.web_app())
        .stdout(Stdio::piped())
        .stderr(match log_file.try_clone() {
            Ok(file) => Stdio::from(file),
            Err(_) => Stdio::null(),
        });
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return json!({ "status": "failed", "reason": format!("node: {e}") }),
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > RUN_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return json!({ "status": "failed", "reason": format!("the run took over {} s", RUN_TIMEOUT.as_secs()) });
            }
            Ok(None) => thread::sleep(Duration::from_secs(1)),
            Err(e) => return json!({ "status": "failed", "reason": e.to_string() }),
        }
    }
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .unwrap_or_else(|| json!({ "status": "failed", "reason": "the run printed no result" }))
}

/// The OS and the GPU's model, never the machine's name.
fn platform_class() -> String {
    let gpu = if cfg!(target_os = "macos") {
        output_in(Path::new("."), "system_profiler", &["SPDisplaysDataType"])
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    line.trim()
                        .strip_prefix("Chipset Model:")
                        .map(|v| v.trim().to_owned())
                })
            })
    } else if cfg!(windows) {
        output_in(
            Path::new("."),
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_VideoController | Select-Object -First 1).Name",
            ],
        )
        .ok()
    } else {
        output_in(
            Path::new("."),
            "sh",
            &["-c", "lspci | grep -i -E 'vga|3d' | head -1 | cut -d: -f3"],
        )
        .ok()
    };
    format!(
        "{} {} / {}",
        env::consts::OS,
        env::consts::ARCH,
        gpu.filter(|g| !g.is_empty())
            .unwrap_or("unknown GPU".into())
    )
}

fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // days since the epoch to a civil date (Howard Hinnant's algorithm)
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

fn real_main() -> Result<()> {
    let repo = repo_root()?;
    let options = parse_options(&repo)?;
    fs::create_dir_all(&options.out).map_err(|e| e.to_string())?;
    let out = fs::canonicalize(&options.out).map_err(|e| e.to_string())?;
    let patch = bench_dir(&repo).join("mesh_bench_stats.patch");
    let patch_text = fs::read_to_string(&patch).map_err(|e| format!("{}: {e}", patch.display()))?;
    let patch_hash = sha256_hex(patch_text.as_bytes());

    run_in(&repo, "git", &["fetch", "origin", "main"], &[])?;
    let pr = output_in(
        &repo,
        "git",
        &["rev-parse", &format!("{}^{{commit}}", options.pr)],
    )?;
    let base = match &options.base {
        Some(rev) => output_in(&repo, "git", &["rev-parse", &format!("{rev}^{{commit}}")])?,
        None => output_in(&repo, "git", &["merge-base", &pr, "origin/main"])?,
    };
    log(format!("pr {pr}, base {base}, patch {patch_hash}"));

    let builds = [
        Build {
            name: "base",
            sha: base.clone(),
            worktree: out.join("worktrees/base"),
        },
        Build {
            name: "pr",
            sha: pr.clone(),
            worktree: out.join("worktrees/pr"),
        },
    ];
    for build in &builds {
        prepare_worktree(&repo, &build.worktree, &build.sha, &patch)?;
    }
    let toolchain = native_toolchain(&builds[1].worktree)?;
    if !options.skip_build {
        build_all(
            &builds,
            &options.platforms,
            &toolchain,
            &patch_hash,
            options.rebuild,
        )?;
    }

    run_in(
        &repo.join("apps/bevy-explorer/e2e"),
        "corepack",
        &[PNPM, "install", "--frozen-lockfile"],
        &[],
    )?;
    let manifest_path = generate_content(&repo, &out)?;
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let content = manifest_path.parent().unwrap().to_path_buf();
    let cell_dir = |s: u32, k: u32| content.join("cells").join(format!("s{s}-k{k}"));

    let cells: Vec<(u32, u32)> = options.cells.clone().unwrap_or_else(|| {
        SCENE_COUNTS
            .iter()
            .flat_map(|&s| SHARED_COUNTS.iter().map(move |&k| (s, k)))
            .collect()
    });
    let report_path = out.join("report.json");
    let log_path = out.join("run.log");
    let mut log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| e.to_string())?;
    let mut report = json!({
        "meta": {
            "pr_sha": pr,
            "base_sha": base,
            "patch_sha256": patch_hash,
            "patch": patch_text,
            "toolchain": format!("native {toolchain}; web as apps/bevy-explorer/build-web.py pins it"),
            "features": "native: the client's default features; web: build-web.py's release features",
            "platform_class": platform_class(),
            "started_at": now_iso(),
            "rounds": options.rounds,
        },
        "warmups": [],
        "cells": [],
        "expected": { "mesh_bytes_b": manifest["mesh_bytes_b"] },
    });

    for platform in &options.platforms {
        // a warm-up run per build, discarded: the content cache and the shader cache fill
        for build in &builds {
            log(format!("{platform} warm-up {}", build.name));
            let (s, k) = (10, 10);
            let mut result = run_cell(
                &repo,
                &manifest_path,
                &cell_dir(s, k),
                platform,
                build,
                &mut log_file,
            );
            result["platform"] = json!(platform);
            result["build"] = json!(build.name);
            report["warmups"].as_array_mut().unwrap().push(result);
            write_json(&report_path, &report)?;
        }
        for &(s, k) in &cells {
            for round in 1..=options.rounds {
                // the builds take turns going first
                let order: [&Build; 2] = if round % 2 == 1 {
                    [&builds[0], &builds[1]]
                } else {
                    [&builds[1], &builds[0]]
                };
                for build in order {
                    log(format!(
                        "{platform} S={s} K={k} round {round} {}",
                        build.name
                    ));
                    let result = run_cell(
                        &repo,
                        &manifest_path,
                        &cell_dir(s, k),
                        platform,
                        build,
                        &mut log_file,
                    );
                    let mut cell = json!({ "platform": platform, "scenes": s, "shared": k, "build": build.name, "round": round });
                    for key in [
                        "status", "reason", "baseline", "loaded", "unloaded", "returned",
                    ] {
                        if let Some(value) = result.get(key) {
                            cell[key] = value.clone();
                        }
                    }
                    if cell["status"] != "ok" {
                        log(format!("failed: {}", cell["reason"]));
                    }
                    report["cells"].as_array_mut().unwrap().push(cell);
                    write_json(&report_path, &report)?;
                }
            }
        }
    }
    report["meta"]["finished_at"] = json!(now_iso());
    write_json(&report_path, &report)?;
    let _ = log_file.flush();

    let markdown = output_in(
        &bench_dir(&repo),
        "rust-script",
        &["format_report.rs", &report_path.to_string_lossy()],
    )?;
    let report_md = out.join("report.md");
    fs::write(&report_md, &markdown).map_err(|e| e.to_string())?;
    let summary: String = markdown
        .split("\n## ")
        .find(|section| section.starts_with("Summary"))
        .map(|section| format!("## {section}"))
        .unwrap_or_default();
    println!("{summary}");
    println!("report.json: {}", report_path.display());
    println!("report.md:   {}", report_md.display());
    println!("run log:     {}", log_path.display());
    Ok(())
}

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log(error);
            ExitCode::FAILURE
        }
    }
}
