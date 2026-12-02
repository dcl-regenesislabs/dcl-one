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
/// The cells whose process memory gets further rounds: the most sharing, the most scenes with no
/// sharing, and one scene with everything in the shared file.
const MEMORY_CELLS: [(u32, u32); 3] = [(10, 10), (10, 0), (1, 10)];
/// The cell of the warm-up runs: every mesh and every file once.
const WARM_UP_CELL: (u32, u32) = (10, 10);
const PNPM: &str = "pnpm@12.21.0";
/// The native build's Cargo profile, defined on the command line: the Test Suite's settings
/// (`ci-test`: workspace crates at opt-level 1, dependencies at 3, 16 codegen units) instead of
/// the release profile's single codegen unit. The readings are counts and bytes, which the
/// optimization level does not change. Cargo writes the `bench` profile to `target/release`.
const NATIVE_PROFILE: &str = "bench";
const NATIVE_PROFILE_CONFIG: &str = "profile.bench.inherits=\"ci-test\"";
/// `build-web.py` builds `--release`; this file, in the folder above the web worktree, gives that
/// profile the same `ci-test` settings, and `--no-opt` skips `wasm-opt`.
const WEB_PROFILE_CONFIG: &str = "# The mesh-sharing benchmark's web build: the release profile with ci-test's settings.\n\
[profile.release]\ncodegen-units = 16\nopt-level = 1\n\n[profile.release.package.\"*\"]\nopt-level = 3\n";
/// One run (boot, three loads, two unloads) may take this long before it is recorded as failed.
const RUN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// How often a busy machine is checked again before the builds or a run.
const BUSY_POLL: Duration = Duration::from_secs(30);
/// The RAM under which native and web build one after the other: each link of the client peaks
/// at well over a quarter of it.
const PARALLEL_BUILD_RAM: u64 = 64 << 30;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq)]
enum BuildMode {
    Auto,
    Parallel,
    Sequential,
}

struct Options {
    out: PathBuf,
    pr: String,
    base: Option<String>,
    platforms: Vec<String>,
    cells: Option<Vec<(u32, u32)>>,
    memory_rounds: u32,
    memory_platforms: Vec<String>,
    native_features: Option<String>,
    builds: BuildMode,
    skip_build: bool,
    rebuild: bool,
}

const USAGE: &str = "usage: rust-script bench.rs [--out DIR] [--pr REV] [--base REV] \
[--platforms native,web] [--cells S:K,S:K] [--memory-rounds N] [--memory-platforms native,web] \
[--native-features LIST] [--parallel-builds | --sequential-builds] [--skip-build] [--rebuild]";

fn platform_list(value: &str) -> Result<Vec<String>> {
    let list: Vec<String> = value
        .split(',')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    if list.iter().any(|p| p != "native" && p != "web") {
        return Err(format!("platforms are native and web\n{USAGE}"));
    }
    Ok(list)
}

fn parse_options(repo: &Path) -> Result<Options> {
    let mut options = Options {
        out: repo.join("rendering/bevy-explorer/source/target/mesh-sharing-bench"),
        pr: "HEAD".into(),
        base: None,
        platforms: vec!["native".into(), "web".into()],
        cells: None,
        memory_rounds: 5,
        memory_platforms: vec!["native".into()],
        native_features: None,
        builds: BuildMode::Auto,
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
            "--platforms" => options.platforms = platform_list(&value("--platforms")?)?,
            "--memory-platforms" => {
                options.memory_platforms = platform_list(&value("--memory-platforms")?)?
            }
            "--memory-rounds" => {
                options.memory_rounds = value("--memory-rounds")?
                    .parse()
                    .map_err(|_| format!("--memory-rounds takes a number\n{USAGE}"))?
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
            "--native-features" => options.native_features = Some(value("--native-features")?),
            "--parallel-builds" => options.builds = BuildMode::Parallel,
            "--sequential-builds" => options.builds = BuildMode::Sequential,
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
    } else if cfg!(windows) && name == "bash" {
        git_bash()
    } else {
        name.to_owned()
    }
}

/// Windows searches its system directory before PATH, so a bare `bash` starts WSL's launcher
/// (System32, WindowsApps), which has none of the build's tools; take the first other `bash.exe`
/// on PATH, which is Git Bash's.
fn git_bash() -> String {
    env::var_os("PATH")
        .and_then(|path| {
            env::split_paths(&path)
                .map(|dir| dir.join("bash.exe"))
                .find(|exe| {
                    let lower = exe.to_string_lossy().to_lowercase();
                    exe.is_file()
                        && !lower.contains("\\system32\\")
                        && !lower.contains("\\windowsapps\\")
                })
        })
        .map(|exe| exe.to_string_lossy().into_owned())
        .unwrap_or_else(|| "bash".to_owned())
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

/// The machine's RAM, where the platform tells it.
fn total_ram() -> Option<u64> {
    let text = if cfg!(target_os = "macos") {
        output_in(Path::new("."), "sysctl", &["-n", "hw.memsize"]).ok()?
    } else if cfg!(windows) {
        output_in(
            Path::new("."),
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
            ],
        )
        .ok()?
    } else {
        let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
        let kib: u64 = meminfo
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .ok()?;
        return Some(kib * 1024);
    };
    text.trim().parse().ok()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The Rust toolchain the desktop workflow pins, read from the PR's tree.
fn native_toolchain(repo: &Path, pr: &str) -> Result<String> {
    let workflow = output_in(
        repo,
        "git",
        &[
            "show",
            &format!("{pr}:.github/workflows/bevy-explorer-desktop.yml"),
        ],
    )?;
    workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("toolchain:"))
        .map(|value| value.trim().trim_matches('"').to_owned())
        .ok_or("the desktop workflow pins no toolchain".into())
}

/// The worktree at `rev` with the patch applied and nothing else changed. Moving an existing
/// worktree from the base to the PR keeps its build directory, so the PR's build recompiles only
/// the crates that differ and their dependents.
fn prepare_worktree(repo: &Path, dir: &Path, rev: &str, patch: &Path) -> Result<()> {
    // the worktree sits deep under the output folder; on Windows git writes paths past 260
    // characters only with core.longpaths. core.autocrlf=false checks files out as committed:
    // Git for Windows turns it on, and the web build hashes its inputs against a committed manifest
    if dir.join(".git").exists() {
        run_in(
            dir,
            "git",
            &[
                "-c",
                "core.longpaths=true",
                "-c",
                "core.autocrlf=false",
                "checkout",
                "--detach",
                "--force",
                rev,
            ],
            &[],
        )?;
    } else {
        fs::create_dir_all(dir.parent().unwrap()).map_err(|e| e.to_string())?;
        run_in(
            repo,
            "git",
            &[
                "-c",
                "core.longpaths=true",
                "-c",
                "core.autocrlf=false",
                "worktree",
                "add",
                "--detach",
                &dir.to_string_lossy(),
                rev,
            ],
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

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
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

fn reset_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// What one build of one platform leaves for the runs, copied out of the worktree.
struct Build {
    name: &'static str,
    sha: String,
    /// `<out>/artifacts`
    artifacts: PathBuf,
}

impl Build {
    fn native_dir(&self) -> PathBuf {
        self.artifacts.join("native").join(self.name)
    }

    fn native_bin(&self) -> PathBuf {
        let exe = if cfg!(windows) {
            "decentra-bevy.exe"
        } else {
            "decentra-bevy"
        };
        self.native_dir().join(exe)
    }

    fn web_app(&self) -> PathBuf {
        self.artifacts.join("web").join(self.name).join("web")
    }

    fn stamp(&self, platform: &str) -> PathBuf {
        self.artifacts
            .join(platform)
            .join(format!("{}.stamp", self.name))
    }
}

struct BuildPlan<'a> {
    repo: &'a Path,
    out: &'a Path,
    patch: &'a Path,
    toolchain: &'a str,
    stamp: String,
    native_features: Option<&'a str>,
    rebuild: bool,
}

/// The native build as the running guide packages it (bindings, the HUD bundle, the scene
/// sidecar, the client), in the `bench` profile.
fn build_native(source: &Path, toolchain: &str, features: Option<&str>) -> Result<()> {
    let cargo_toolchain = format!("+{toolchain}");
    run_in(source, "bash", &["scripts/gen-ts-bindings.sh"], &[])?;
    for dir in ["react-web", "react-web/bridge-scene"] {
        run_in(
            source,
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
        source,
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
        source,
        "corepack",
        &[PNPM, "--dir", "react-web", "run", "bundle:native"],
        &[],
    )?;
    let profile = [
        "--locked",
        "--config",
        NATIVE_PROFILE_CONFIG,
        "--profile",
        NATIVE_PROFILE,
    ];
    let mut sidecar = vec![cargo_toolchain.as_str(), "build"];
    sidecar.extend(profile);
    sidecar.extend(["--package", "dcl_deno_ipc"]);
    run_in(source, "cargo", &sidecar, &[])?;
    let mut client = vec![cargo_toolchain.as_str(), "build"];
    client.extend(profile);
    if let Some(features) = features {
        client.extend(["--no-default-features", "--features", features]);
    }
    run_in(source, "cargo", &client, &[])
}

/// Every file Cargo left at the top of the profile's folder (the client, its CEF helper, the
/// sidecar), and the assets beside them, so the client runs after the worktree moves on.
fn keep_native(source: &Path, dest: &Path) -> Result<()> {
    reset_dir(dest)?;
    let target = source.join("target/release");
    for entry in fs::read_dir(&target).map_err(|e| format!("{}: {e}", target.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let is_file = entry.file_type().map_err(|e| e.to_string())?.is_file();
        if is_file && !name.to_string_lossy().ends_with(".d") {
            fs::copy(entry.path(), dest.join(&name)).map_err(|e| e.to_string())?;
        }
    }
    copy_dir(&source.join("assets"), &dest.join("assets"))?;
    // on Windows the client loads CEF from its own folder, where the desktop package puts it
    if cfg!(windows) {
        let cef = PathBuf::from(env::var_os("CEF_PATH").ok_or("CEF_PATH is not set")?);
        for entry in fs::read_dir(&cef).map_err(|e| format!("{}: {e}", cef.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if [".dll", ".bin", ".pak", ".dat", ".json"]
                .iter()
                .any(|ext| name.ends_with(ext))
            {
                fs::copy(entry.path(), dest.join(entry.file_name())).map_err(|e| e.to_string())?;
            }
        }
        copy_dir(&cef.join("locales"), &dest.join("locales"))?;
    }
    Ok(())
}

fn build_platform(plan: &BuildPlan, platform: &str, builds: &[Build]) -> Result<()> {
    let worktree = plan.out.join(platform).join("worktree");
    if platform == "web" {
        fs::create_dir_all(plan.out.join("web/.cargo")).map_err(|e| e.to_string())?;
        fs::write(plan.out.join("web/.cargo/config.toml"), WEB_PROFILE_CONFIG)
            .map_err(|e| e.to_string())?;
    }
    // the base first: the PR's build then starts from its build directory
    for build in builds {
        let stamp_text = format!("{} {}\n", build.sha, plan.stamp);
        let built = match platform {
            "native" => build.native_bin().is_file(),
            _ => build.web_app().join("index.html").is_file(),
        };
        if !plan.rebuild
            && built
            && fs::read_to_string(build.stamp(platform)).ok().as_deref() == Some(&stamp_text)
        {
            log(format!("{} {platform}: up to date", build.name));
            continue;
        }
        log(format!(
            "building {} {platform} at {}",
            build.name, build.sha
        ));
        prepare_worktree(plan.repo, &worktree, &build.sha, plan.patch)?;
        let source = worktree.join("rendering/bevy-explorer/source");
        match platform {
            "native" => {
                build_native(&source, plan.toolchain, plan.native_features)?;
                keep_native(&source, &build.native_dir())?;
            }
            _ => {
                run_in(
                    &worktree.join("apps/bevy-explorer"),
                    python(),
                    &["build-web.py", "--no-opt"],
                    &[],
                )?;
                let dest = build.web_app();
                reset_dir(&dest)?;
                copy_dir(&worktree.join("apps/bevy-explorer/dist/web"), &dest)?;
            }
        }
        fs::write(build.stamp(platform), stamp_text).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn build_all(
    plan: &BuildPlan,
    platforms: &[String],
    builds: &[Build],
    mode: BuildMode,
) -> Result<()> {
    wait_until_idle();
    let ram = total_ram();
    let parallel = platforms.len() > 1
        && match mode {
            BuildMode::Parallel => true,
            BuildMode::Sequential => false,
            BuildMode::Auto => ram.is_some_and(|ram| ram >= PARALLEL_BUILD_RAM),
        };
    log(format!(
        "builds {}: RAM {}",
        if parallel {
            "in parallel"
        } else {
            "one after the other"
        },
        ram.map_or("unknown".into(), |ram| format!("{} GiB", ram >> 30))
    ));
    if !parallel {
        for platform in platforms {
            build_platform(plan, platform, builds)?;
        }
        return Ok(());
    }
    let results: Vec<Result<()>> = thread::scope(|scope| {
        let handles: Vec<_> = platforms
            .iter()
            .map(|platform| scope.spawn(move || build_platform(plan, platform, builds)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or(Err("a build thread panicked".into()))
            })
            .collect()
    });
    results.into_iter().collect()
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

/// The scene project built once in the output folder, then the content of every cell.
fn generate_content(repo: &Path, out: &Path) -> Result<PathBuf> {
    let cli = scene_cli(repo)?;
    let project = out.join("scene-project");
    let installed = project.join("node_modules/@dcl/sdk").exists();
    copy_dir(&bench_dir(repo).join("scene"), &project)?;
    if !installed {
        run_in(
            &project,
            &cli,
            &["init", "--dir", ".", "--node-modules-only", "--yes"],
            &[],
        )?;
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
    phases: &str,
    build: &Build,
    log_file: &mut fs::File,
) -> Value {
    wait_until_idle();
    let mut command = Command::new("node");
    command
        .current_dir(bench_dir(repo))
        .env("DCL_ONE_ROOT", repo)
        .args(["cell.mts", "--platform", platform, "--phases", phases])
        .arg("--cell")
        .arg(cell_dir)
        .arg("--manifest")
        .arg(manifest)
        .arg("--native-bin")
        .arg(build.native_bin())
        .arg("--asset-root")
        .arg(build.native_dir())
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

/// One client launch of the plan.
struct Run {
    platform: String,
    kind: &'static str,
    scenes: u32,
    shared: u32,
    round: u32,
    build: usize,
}

/// Per platform: a warm-up per build; every cell once per build, a full run, the builds taking
/// turns going first; then, where process memory is measured, further rounds of the memory cells
/// that read only the baseline and the load, the builds taking turns per round.
fn plan_runs(options: &Options, cells: &[(u32, u32)]) -> Vec<Run> {
    let mut runs = Vec::new();
    for platform in &options.platforms {
        for build in 0..2 {
            runs.push(Run {
                platform: platform.clone(),
                kind: "warmup",
                scenes: WARM_UP_CELL.0,
                shared: WARM_UP_CELL.1,
                round: 0,
                build,
            });
        }
        for (i, &(scenes, shared)) in cells.iter().enumerate() {
            for turn in 0..2 {
                runs.push(Run {
                    platform: platform.clone(),
                    kind: "full",
                    scenes,
                    shared,
                    round: 1,
                    build: (i + turn) % 2,
                });
            }
        }
        if !options.memory_platforms.contains(platform) {
            continue;
        }
        for round in 2..=options.memory_rounds {
            for &(scenes, shared) in MEMORY_CELLS.iter().filter(|cell| cells.contains(cell)) {
                for turn in 0..2 {
                    runs.push(Run {
                        platform: platform.clone(),
                        kind: "memory",
                        scenes,
                        shared,
                        round,
                        build: (round as usize + turn) % 2,
                    });
                }
            }
        }
    }
    runs
}

fn real_main() -> Result<()> {
    let repo = repo_root()?;
    let options = parse_options(&repo)?;
    fs::create_dir_all(&options.out).map_err(|e| e.to_string())?;
    // absolute, not canonicalize: on Windows canonicalize returns a `\\?\` path, which git and
    // the other tools the runner starts reject
    let out = std::path::absolute(&options.out).map_err(|e| e.to_string())?;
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

    let artifacts = out.join("artifacts");
    let builds = [
        Build {
            name: "base",
            sha: base.clone(),
            artifacts: artifacts.clone(),
        },
        Build {
            name: "pr",
            sha: pr.clone(),
            artifacts: artifacts.clone(),
        },
    ];
    let toolchain = native_toolchain(&repo, &pr)?;
    let features = options
        .native_features
        .clone()
        .unwrap_or("the client's default features".into());
    let profile = format!(
        "native: cargo profile `{NATIVE_PROFILE}` ({NATIVE_PROFILE_CONFIG}); web: build-web.py --no-opt, \
         its release profile given ci-test's settings (codegen-units 16, opt-level 1, dependencies 3)"
    );
    if !options.skip_build {
        let plan = BuildPlan {
            repo: &repo,
            out: &out,
            patch: &patch,
            toolchain: &toolchain,
            stamp: sha256_hex(format!("{patch_hash} {profile} {features}").as_bytes()),
            native_features: options.native_features.as_deref(),
            rebuild: options.rebuild,
        };
        build_all(&plan, &options.platforms, &builds, options.builds)?;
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
    let runs = plan_runs(&options, &cells);
    log(format!("{} client launches", runs.len()));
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
            "profile": profile,
            "features": format!("native: {features}; web: build-web.py's release features"),
            "platform_class": platform_class(),
            "started_at": now_iso(),
            "memory_cells": MEMORY_CELLS.iter().map(|&(s, k)| json!({ "scenes": s, "shared": k })).collect::<Vec<_>>(),
            "memory_rounds": options.memory_rounds,
            "memory_platforms": options.memory_platforms,
            "client_launches": runs.len(),
        },
        "warmups": [],
        "cells": [],
        "expected": { "mesh_bytes_b": manifest["mesh_bytes_b"] },
    });

    for (index, run) in runs.iter().enumerate() {
        let build = &builds[run.build];
        log(format!(
            "{}/{} {} {} S={} K={} round {} {}",
            index + 1,
            runs.len(),
            run.platform,
            run.kind,
            run.scenes,
            run.shared,
            run.round,
            build.name
        ));
        let phases = if run.kind == "memory" {
            "memory"
        } else {
            "full"
        };
        let result = run_cell(
            &repo,
            &manifest_path,
            &cell_dir(run.scenes, run.shared),
            &run.platform,
            phases,
            build,
            &mut log_file,
        );
        let mut entry = json!({
            "platform": run.platform,
            "kind": run.kind,
            "scenes": run.scenes,
            "shared": run.shared,
            "build": build.name,
            "round": run.round,
        });
        for key in [
            "status", "reason", "baseline", "loaded", "unloaded", "returned",
        ] {
            if let Some(value) = result.get(key) {
                entry[key] = value.clone();
            }
        }
        if entry["status"] != "ok" {
            log(format!("failed: {}", entry["reason"]));
        }
        let list = if run.kind == "warmup" {
            "warmups"
        } else {
            "cells"
        };
        report[list].as_array_mut().unwrap().push(entry);
        write_json(&report_path, &report)?;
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
