#!/usr/bin/env rust-script
//! windoctor: the repository's dependency doctor for Windows. It reads the tool versions from
//! `tooling/versions.toml` alone, checks this machine against them and installs missing tools
//! after a confirmation. Linux and macOS take their tools from the Nix development shells
//! (`nix develop`, docs/development.md).
//!
//! Run it through `tooling/windoctor.ps1`, which installs rust-script first when it is missing,
//! or with `make windoctor`.
//!
//! ```cargo
//! [package]
//! edition = "2021"
//!
//! [dependencies]
//! anyhow = "=1.0.104"
//! clap = { version = "=4.6.7", default-features = false, features = ["std", "derive", "help", "usage", "error-context", "suggestions"] }
//! serde = { version = "=1.0.229", features = ["derive"] }
//! toml = { version = "=1.1.8", default-features = false, features = ["parse", "serde", "std", "preserve_order"] }
//! ```

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    {
        doctor::exit_code(doctor::run())
    }
    #[cfg(not(windows))]
    {
        eprintln!(
            "windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)"
        );
        ExitCode::from(2)
    }
}

/// Everything windoctor does; it compiles on Windows only.
#[cfg(windows)]
mod doctor {
    use anyhow::{anyhow, bail, ensure, Context, Result};
    use clap::{CommandFactory, FromArgMatches, Parser};
    use serde::Deserialize;
    use std::env;
    use std::fs;
    use std::io::{self, BufRead, IsTerminal, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};

    const MANIFEST: &str = "tooling/versions.toml";

    /// Check and install, on Windows, the tools this repository builds and tests with, at the
    /// versions tooling/versions.toml pins. Linux and macOS use the Nix development shells instead
    /// (nix develop; see docs/development.md).
    #[derive(Parser)]
    #[command(name = "windoctor", bin_name = r"tooling\windoctor.ps1")]
    struct Cli {
        /// No command prints this help.
        #[command(subcommand)]
        command: Option<Subcommand>,
    }

    #[derive(clap::Subcommand)]
    enum Subcommand {
        /// Print each tool's required version, the version found, its status and how to install
        /// it. Exits 1 when a checked tool is missing or broken.
        Check {
            /// Areas or tool names to check; an area includes the core tools. All when empty.
            selection: Vec<String>,
        },
        /// Install the named tools. Each install prints its exact command and runs it only after
        /// you answer yes.
        Install {
            /// Tool names, or `all` for every missing or broken one. None lists the names and
            /// installs nothing.
            tools: Vec<String>,
        },
    }

    const AFTER_HELP: &str = "\
Under the default execution policy:
  powershell -ExecutionPolicy Bypass -File tooling\\windoctor.ps1 ...

Make targets (Git Bash):
  make windoctor                        check every tool
  make windoctor-install DEPS=\"a b\"     install the named tools
  make windoctor-install DEPS=all       install every missing or broken tool
  make windoctor-install                list the tool names, install nothing

ToolStatus:
  installed  present at the required version
  missing    not found
  broken     present but at another version, or its version probe fails

Exit codes: 0 every checked tool is installed, 1 a tool is missing or broken or an install
failed, 2 usage or manifest error, or not Windows.";

    /// 0: every checked tool is installed (or the command had nothing to check); 1: a tool is
    /// missing or broken, or an install failed or was declined; 2: any error (usage, the manifest).
    pub(super) fn exit_code(result: Result<ExitCode>) -> ExitCode {
        result.unwrap_or_else(|error| {
            eprintln!("windoctor: {error:#}");
            ExitCode::from(2)
        })
    }

    pub(super) fn run() -> Result<ExitCode> {
        let root = repository_root();
        let manifest = root.as_deref().map(Manifest::load);
        // The help lists the manifest's areas when it loads; it is printed without one too.
        let areas = match &manifest {
            Some(Ok(manifest)) => areas_text(manifest),
            _ => String::new(),
        };
        let mut command = Cli::command().after_help(format!("{AFTER_HELP}{areas}"));
        let cli = Cli::from_arg_matches(&command.get_matches_mut())?;
        let Some(subcommand) = cli.command else {
            command.print_help()?;
            return Ok(ExitCode::SUCCESS);
        };
        let (Some(root), Some(manifest)) = (root, manifest) else {
            bail!("cannot find the repository root; run it from inside the checkout");
        };
        let manifest = manifest?;
        match subcommand {
            Subcommand::Check { selection } => check(&root, &manifest, &selection),
            Subcommand::Install { tools } => install(&root, &manifest, &tools),
        }
    }

    // ---------------------------------------------------------------------------------------------
    // The manifest

    struct Manifest {
        areas: Vec<(String, String)>,
        tools: Vec<Tool>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ManifestFile {
        // Tables, not maps, so the areas and tools keep the file's order.
        areas: toml::Table,
        tools: toml::Table,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Tool {
        #[serde(skip)]
        name: String,
        areas: Vec<String>,
        version: String,
        #[serde(rename = "match", default)]
        matching: Match,
        probe: Option<String>,
        probe_dir: Option<String>,
        kind: Option<String>,
        install: Option<String>,
        #[serde(default)]
        hint: String,
        #[serde(default)]
        components: Vec<String>,
        #[serde(default)]
        targets: Vec<String>,
        /// `vswhere`: the Visual Studio component the installation must hold.
        requires: Option<String>,
        /// `env-dir`: the variable naming the directory, and the file it must hold.
        env: Option<String>,
        file: Option<String>,
    }

    /// The manifest's `match`.
    #[derive(Deserialize, Default, Clone, Copy)]
    #[serde(rename_all = "kebab-case")]
    enum Match {
        #[default]
        Exact,
        AtLeast,
        Major,
    }

    /// How a found version is compared with the pin.
    #[derive(Clone, Copy)]
    enum Rule {
        Any,
        Exact,
        AtLeast,
        Major,
    }

    impl Manifest {
        fn load(root: &Path) -> Result<Manifest> {
            let text = fs::read_to_string(root.join(MANIFEST)).context(MANIFEST)?;
            Manifest::parse(&text).context(MANIFEST)
        }

        fn parse(text: &str) -> Result<Manifest> {
            let file: ManifestFile = toml::from_str(text)?;
            let areas = file
                .areas
                .into_iter()
                .map(|(area, description)| match description {
                    toml::Value::String(description) => Ok((area, description)),
                    _ => Err(anyhow!("[areas] {area} must be a string")),
                })
                .collect::<Result<_>>()?;
            let tools = file
                .tools
                .into_iter()
                .map(|(name, entry)| {
                    let mut tool: Tool = entry
                        .try_into()
                        .with_context(|| format!("[tools.{name}]"))?;
                    tool.name = name;
                    Ok(tool)
                })
                .collect::<Result<_>>()?;
            Ok(Manifest { areas, tools })
        }

        fn is_area(&self, name: &str) -> bool {
            self.areas.iter().any(|(area, _)| area == name)
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Probing a tool

    /// What a probe sees on this machine, before the pin is applied.
    enum ProbeResult {
        Absent,
        /// Present, but its probe failed or it lacks a required part.
        Unusable(String),
        Version(String),
    }

    /// A tool's status in the table: its probe result compared with the pin.
    #[derive(Clone, Copy, PartialEq)]
    enum ToolStatus {
        Installed,
        Missing,
        Broken,
    }

    impl ToolStatus {
        fn label(self) -> &'static str {
            match self {
                ToolStatus::Installed => "installed",
                ToolStatus::Missing => "missing",
                ToolStatus::Broken => "broken",
            }
        }
    }

    impl Tool {
        fn rule(&self) -> Rule {
            match (self.version.as_str(), self.matching) {
                ("any", _) => Rule::Any,
                (_, Match::Exact) => Rule::Exact,
                (_, Match::AtLeast) => Rule::AtLeast,
                (_, Match::Major) => Rule::Major,
            }
        }

        fn required(&self) -> String {
            match self.rule() {
                Rule::Any => "any".into(),
                Rule::Exact => self.version.clone(),
                Rule::AtLeast => format!(">= {}", self.version),
                Rule::Major => format!("{}.x", major(&self.version)),
            }
        }

        fn accepts(&self, found: &str) -> bool {
            match self.rule() {
                Rule::Any => true,
                Rule::Exact => found == self.version,
                Rule::AtLeast => numbers(found) >= numbers(&self.version),
                Rule::Major => major(found) == major(&self.version),
            }
        }

        fn status(&self, root: &Path) -> (ToolStatus, String) {
            match self.probe(root) {
                ProbeResult::Absent => (ToolStatus::Missing, "-".into()),
                ProbeResult::Unusable(reason) => (ToolStatus::Broken, reason),
                ProbeResult::Version(version) if self.accepts(&version) => {
                    (ToolStatus::Installed, version)
                }
                ProbeResult::Version(version) => (ToolStatus::Broken, version),
            }
        }

        fn probe(&self, root: &Path) -> ProbeResult {
            match self.kind.as_deref() {
                Some("rustup") => rust_toolchain(self),
                Some("cef") => cef_build(),
                Some("chrome") => chrome(),
                Some("git-bash") => match git_bash() {
                    Some(path) => version_of(&[&path.to_string_lossy(), "--version"], root),
                    None => ProbeResult::Absent,
                },
                Some("vswhere") => match &self.requires {
                    Some(component) => visual_studio(component),
                    None => ProbeResult::Unusable("no `requires` in the manifest".into()),
                },
                Some("windows-sdk") => windows_sdk(),
                Some("env-dir") => self.env_dir(root),
                Some("cargo-target-dir") => cargo_target_dir(root),
                Some(other) => ProbeResult::Unusable(format!("unknown probe kind `{other}`")),
                None => self.run_probe(root),
            }
        }

        fn run_probe(&self, root: &Path) -> ProbeResult {
            let Some(probe) = &self.probe else {
                return ProbeResult::Unusable("no probe in the manifest".into());
            };
            let dir = self
                .probe_dir
                .as_ref()
                .map_or(root.to_path_buf(), |dir| root.join(dir));
            version_of(&probe.split_whitespace().collect::<Vec<_>>(), &dir)
        }

        /// The directory a variable names must hold `file`; the version is the probe's, or
        /// `present` without one.
        fn env_dir(&self, root: &Path) -> ProbeResult {
            let (Some(variable), Some(file)) = (&self.env, &self.file) else {
                return ProbeResult::Unusable(
                    "`env-dir` needs `env` and `file` in the manifest".into(),
                );
            };
            let Some(dir) = env::var_os(variable).filter(|dir| !dir.is_empty()) else {
                // On PATH but not named by the variable the build reads.
                let on_path = self
                    .probe
                    .as_deref()
                    .and_then(|probe| probe.split_whitespace().next())
                    .is_some_and(|name| find_program(name).is_some());
                return if on_path {
                    ProbeResult::Unusable(format!("{variable} is not set"))
                } else {
                    ProbeResult::Absent
                };
            };
            if !Path::new(&dir).join(file).is_file() {
                return ProbeResult::Unusable(format!("{variable} has no {file}"));
            }
            if self.probe.is_some() {
                self.run_probe(root)
            } else {
                ProbeResult::Version("present".into())
            }
        }

        /// The install command with its placeholders filled. None when there is none, or when the
        /// CEF directory it would name holds a character cmd.exe reads.
        fn install_command(&self) -> Option<String> {
            let command = self.install.as_ref()?;
            let cef_dir = cef_directory()
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default();
            if command.contains("{cef_dir}") && cef_dir.contains(['"', '%', '\n']) {
                return None;
            }
            Some(self.fill(command))
        }

        fn fill(&self, text: &str) -> String {
            let cef_dir = cef_directory()
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default();
            text.replace("{version}", &self.version)
                .replace("{major}", &major(&self.version).to_string())
                .replace("{components}", &self.components.join(","))
                .replace("{targets}", &self.targets.join(","))
                .replace("{cef_dir}", &cef_dir)
        }

        fn hint_text(&self) -> String {
            self.install_command()
                .unwrap_or_else(|| self.fill(&self.hint))
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Commands

    fn check(root: &Path, manifest: &Manifest, selection: &[String]) -> Result<ExitCode> {
        if let Some(name) = selection.iter().find(|name| {
            !manifest.is_area(name) && !manifest.tools.iter().any(|t| &t.name == *name)
        }) {
            bail!("`{name}` is neither an area nor a tool; see `tooling\\windoctor.ps1 help`");
        }
        let selected = |tool: &Tool| {
            selection.is_empty()
                || selection.iter().any(|name| {
                    &tool.name == name
                        || tool.areas.contains(name)
                        || (manifest.is_area(name) && tool.areas.iter().any(|area| area == "core"))
                })
        };
        let rows: Vec<[String; 5]> = manifest
            .tools
            .iter()
            .filter(|tool| selected(tool))
            .map(|tool| {
                let (status, found) = tool.status(root);
                let hint = if status == ToolStatus::Installed {
                    String::new()
                } else {
                    tool.hint_text()
                };
                [
                    tool.name.clone(),
                    tool.required(),
                    found,
                    status.label().to_string(),
                    hint,
                ]
            })
            .collect();
        print_table(&["tool", "required", "found", "status", "install"], &rows);
        let failing = rows
            .iter()
            .filter(|row| row[3] != ToolStatus::Installed.label())
            .count();
        if failing == 0 {
            println!("\nEvery checked tool is installed.");
            Ok(ExitCode::SUCCESS)
        } else {
            println!(
            "\n{failing} missing or broken. Install one with `tooling\\windoctor.ps1 install <tool>` \
             (`make windoctor-install DEPS=<tool>`), or all with `install all`."
        );
            Ok(ExitCode::FAILURE)
        }
    }

    fn install(root: &Path, manifest: &Manifest, names: &[String]) -> Result<ExitCode> {
        let tools = &manifest.tools;
        if names.is_empty() {
            println!("Nothing installed. Name the tools to install, or `all` for every missing or broken one:");
            for tool in tools {
                println!("  {:<18} {}", tool.name, tool.areas.join(", "));
            }
            return Ok(ExitCode::SUCCESS);
        }
        let everything = names.iter().any(|name| name == "all");
        let unknown: Vec<&String> = names
            .iter()
            .filter(|name| *name != "all" && !tools.iter().any(|t| &t.name == *name))
            .collect();
        ensure!(
            unknown.is_empty(),
            "unknown tool {unknown:?}; `tooling\\windoctor.ps1 install` lists the names"
        );
        let mut failed = false;
        for tool in tools
            .iter()
            .filter(|tool| everything || names.contains(&tool.name))
        {
            add_cargo_bin_to_path();
            let (status, found) = tool.status(root);
            if status == ToolStatus::Installed {
                if !everything {
                    println!("{}: already installed ({found})", tool.name);
                }
                continue;
            }
            println!(
                "\n{}: {} (required {}, found {found})",
                tool.name,
                status.label(),
                tool.required()
            );
            let Some(command) = tool.install_command() else {
                println!("  No install command. {}", tool.fill(&tool.hint));
                failed = true;
                continue;
            };
            if !tool.hint.is_empty() {
                println!("  Note: {}", tool.fill(&tool.hint));
            }
            println!("  Command: {command}");
            if !confirm("  Run it?") {
                println!("  Skipped.");
                failed = true;
                continue;
            }
            match shell(&command).current_dir(root).status() {
                Ok(exit) if exit.success() => {
                    add_cargo_bin_to_path();
                    let (after, found) = tool.status(root);
                    println!("  {}: {} ({found})", tool.name, after.label());
                    // Later tools may run this one (cargo, npm, corepack), so stop here.
                    match after {
                        ToolStatus::Installed => {}
                        ToolStatus::Missing => {
                            println!("  Open a new shell so its PATH changes apply, then run the install again.");
                            return Ok(ExitCode::FAILURE);
                        }
                        ToolStatus::Broken => {
                            println!(
                                "  It installed {found}, but {} is required. {}",
                                tool.required(),
                                tool.fill(&tool.hint)
                            );
                            return Ok(ExitCode::FAILURE);
                        }
                    }
                }
                Ok(exit) => {
                    println!("  The command failed: {exit}");
                    failed = true;
                }
                Err(error) => {
                    println!("  The command could not start: {error}");
                    failed = true;
                }
            }
        }
        Ok(if failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }

    /// The manifest's areas and their tools, for the help.
    fn areas_text(manifest: &Manifest) -> String {
        let mut text = format!("\n\nAreas ({MANIFEST}):");
        for (area, description) in &manifest.areas {
            let names: Vec<&str> = manifest
                .tools
                .iter()
                .filter(|t| t.areas.contains(area))
                .map(|t| t.name.as_str())
                .collect();
            text.push_str(&format!(
                "\n  {area:<18} {description}\n  {:<18} {}",
                "",
                names.join(", ")
            ));
        }
        text
    }

    fn print_table<const N: usize>(header: &[&str; N], rows: &[[String; N]]) {
        let mut widths = header.map(str::len);
        for row in rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().count());
            }
        }
        let line = |cells: [&str; N]| {
            let mut text = String::new();
            for (index, cell) in cells.iter().enumerate() {
                if index == N - 1 {
                    text.push_str(cell);
                } else {
                    text.push_str(&format!("{cell:<width$}  ", width = widths[index]));
                }
            }
            println!("{}", text.trim_end());
        };
        line(*header);
        line(
            widths
                .map(|width| "-".repeat(width))
                .each_ref()
                .map(String::as_str),
        );
        for row in rows {
            line(row.each_ref().map(String::as_str));
        }
    }

    fn confirm(question: &str) -> bool {
        print!("{question} [y/N] ");
        let _ = io::stdout().flush();
        if !io::stdin().is_terminal() {
            println!();
        }
        let mut answer = String::new();
        if io::stdin().lock().read_line(&mut answer).is_err() {
            return false;
        }
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }

    // ---------------------------------------------------------------------------------------------
    // Probes

    /// The first word of the command's output that starts with a digit (after an optional `v`).
    fn version_of(command: &[&str], dir: &Path) -> ProbeResult {
        let Some(name) = command.first() else {
            return ProbeResult::Unusable("empty probe".into());
        };
        if find_program(name).is_none() && !Path::new(name).is_file() {
            return ProbeResult::Absent;
        }
        let Some(text) = output(command, dir) else {
            return ProbeResult::Unusable(format!("`{}` fails", command.join(" ")));
        };
        let version = text
            .split(|c: char| c.is_whitespace() || matches!(c, '/' | '(' | ','))
            .map(|word| word.strip_prefix('v').unwrap_or(word))
            .find(|word| word.starts_with(|c: char| c.is_ascii_digit()));
        match version {
            Some(version) => ProbeResult::Version(version.to_string()),
            None => ProbeResult::Unusable(format!("unrecognised `{}` output", command.join(" "))),
        }
    }

    /// The command's stdout (stderr when stdout is empty), or None when it cannot start or fails.
    /// Probes never download: rustup, corepack and pnpm stay offline.
    fn output(command: &[&str], dir: &Path) -> Option<String> {
        let result = Command::new(program(command[0]))
            .args(&command[1..])
            .current_dir(dir)
            .stdin(Stdio::null())
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("COREPACK_ENABLE_NETWORK", "0")
            .env("npm_config_manage_package_manager_versions", "false")
            .output()
            .ok()?;
        if !result.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
        Some(if stdout.trim().is_empty() {
            String::from_utf8_lossy(&result.stderr).into_owned()
        } else {
            stdout
        })
    }

    /// The toolchain's version when rustup has it with every component and target.
    fn rust_toolchain(tool: &Tool) -> ProbeResult {
        let channel = tool.version.as_str();
        let here = Path::new(".");
        let Some(list) = output(&["rustup", "toolchain", "list"], here) else {
            return ProbeResult::Absent;
        };
        let prefix = format!("{channel}-");
        if !list.lines().any(|line| {
            line.starts_with(&prefix) || line.split_whitespace().next() == Some(channel)
        }) {
            return ProbeResult::Absent;
        }
        let Some(version) = output(&["rustup", "run", channel, "rustc", "--version"], here) else {
            return ProbeResult::Unusable(format!("{channel}: rustc --version fails"));
        };
        let installed = |kind: &str| {
            output(
                &[
                    "rustup",
                    kind,
                    "list",
                    "--toolchain",
                    channel,
                    "--installed",
                ],
                here,
            )
            .unwrap_or_default()
        };
        let components = installed("component");
        let targets = installed("target");
        let mut lacking: Vec<&str> = tool
            .components
            .iter()
            .filter(|c| {
                !components
                    .lines()
                    .any(|line| line == c.as_str() || line.starts_with(&format!("{c}-")))
            })
            .map(String::as_str)
            .collect();
        lacking.extend(
            tool.targets
                .iter()
                .filter(|t| !targets.lines().any(|line| line == t.as_str()))
                .map(String::as_str),
        );
        if !lacking.is_empty() {
            return ProbeResult::Unusable(format!("{channel} without {}", lacking.join(", ")));
        }
        // A pinned release reports its number; a nightly reports the release it precedes.
        let reported = version.split_whitespace().nth(1).unwrap_or_default();
        ProbeResult::Version(if channel.starts_with("nightly") {
            channel.to_string()
        } else {
            reported.to_string()
        })
    }

    fn cef_directory() -> Option<PathBuf> {
        if let Some(path) = env::var_os("CEF_PATH").filter(|path| !path.is_empty()) {
            // Absolute, so the check and the install (run from the repository root) name one place.
            let path = PathBuf::from(path);
            return Some(std::path::absolute(&path).unwrap_or(path));
        }
        home().map(|home| home.join(".local").join("share").join("cef"))
    }

    fn cef_build() -> ProbeResult {
        let Some(dir) = cef_directory().filter(|dir| dir.is_dir()) else {
            return ProbeResult::Absent;
        };
        let Ok(archive) = fs::read_to_string(dir.join("archive.json")) else {
            return ProbeResult::Unusable(format!("{} has no archive.json", dir.display()));
        };
        match cef_archive_build(&archive) {
            Some(build) => ProbeResult::Version(build.to_string()),
            None => ProbeResult::Unusable("archive.json names no CEF build".into()),
        }
    }

    /// The build in archive.json's distribution name: cef_binary_<build>_<platform>_minimal.tar.bz2.
    fn cef_archive_build(archive: &str) -> Option<&str> {
        let marker = "\"cef_binary_";
        let name = archive[archive.find(marker)? + marker.len()..]
            .split('"')
            .next()?;
        name.rsplitn(3, '_').nth(2)
    }

    /// chrome.exe prints no version; its folder holds one directory named after it.
    fn chrome() -> ProbeResult {
        let candidates: Vec<PathBuf> =
            match env::var_os("CHROME_PATH").filter(|path| !path.is_empty()) {
                Some(path) => vec![PathBuf::from(path)],
                None => ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
                    .iter()
                    .filter_map(env::var_os)
                    .map(|base| PathBuf::from(base).join(r"Google\Chrome\Application\chrome.exe"))
                    .collect(),
            };
        let Some(path) = candidates.into_iter().find(|path| path.is_file()) else {
            return ProbeResult::Absent;
        };
        let version = path
            .parent()
            .and_then(|dir| fs::read_dir(dir).ok())
            .and_then(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .find(|name| {
                        name.starts_with(|c: char| c.is_ascii_digit()) && name.contains('.')
                    })
            });
        ProbeResult::Version(version.unwrap_or_else(|| "present".into()))
    }

    /// Git for Windows' bash: `bash` on a Windows PATH is often WSL's launcher, so it is found
    /// beside Git instead (as apps/bevy-explorer/build-web.py finds it).
    fn git_bash() -> Option<PathBuf> {
        let exec_path = output(&["git", "--exec-path"], Path::new("."))?;
        Path::new(exec_path.trim())
            .ancestors()
            .map(|dir| dir.join("bin").join("bash.exe"))
            .find(|path| path.is_file())
    }

    fn program_files_x86() -> Option<PathBuf> {
        env::var_os("ProgramFiles(x86)")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
    }

    /// The newest Visual Studio installation (Build Tools included) that holds `component`, through
    /// the vswhere.exe the Visual Studio Installer ships.
    fn visual_studio(component: &str) -> ProbeResult {
        let Some(vswhere) = program_files_x86()
            .map(|dir| dir.join(r"Microsoft Visual Studio\Installer\vswhere.exe"))
            .filter(|path| path.is_file())
        else {
            return ProbeResult::Absent;
        };
        let vswhere = vswhere.to_string_lossy();
        let command = [
            &*vswhere,
            "-latest",
            "-products",
            "*",
            "-requires",
            component,
            "-property",
            "installationVersion",
        ];
        match output(&command, Path::new(".")) {
            Some(text) if !text.trim().is_empty() => ProbeResult::Version(text.trim().to_string()),
            Some(_) => ProbeResult::Absent,
            None => ProbeResult::Unusable("vswhere fails".into()),
        }
    }

    /// The newest Windows 10/11 SDK under Windows Kits\10\Include.
    fn windows_sdk() -> ProbeResult {
        let Some(entries) = program_files_x86()
            .map(|dir| dir.join(r"Windows Kits\10\Include"))
            .and_then(|dir| fs::read_dir(dir).ok())
        else {
            return ProbeResult::Absent;
        };
        let names: Vec<String> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        match newest_sdk(&names) {
            Some(version) => ProbeResult::Version(version.to_string()),
            None => ProbeResult::Absent,
        }
    }

    fn newest_sdk(names: &[String]) -> Option<&str> {
        names
            .iter()
            .filter(|name| name.starts_with("10."))
            .max_by_key(|name| numbers(name))
            .map(String::as_str)
    }

    /// The Explorer's target directory: CARGO_TARGET_DIR, else its workspace's `target`.
    fn cargo_target_dir(root: &Path) -> ProbeResult {
        let target = env::var_os("CARGO_TARGET_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join(r"rendering\bevy-explorer\source\target"));
        let target = std::path::absolute(&target).unwrap_or(target);
        let cargo_home = env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|home| home.join(".cargo")))
            .unwrap_or_default();
        let target = target.to_string_lossy();
        match target_dir_problem(&target, &cargo_home.to_string_lossy()) {
            Some(problem) => ProbeResult::Unusable(problem),
            None => ProbeResult::Version(target.into_owned()),
        }
    }

    /// The longest target directory accepted: LiveKit's libwebrtc headers under it pass the
    /// 260-character path limit past this.
    const TARGET_DIR_LIMIT: usize = 40;

    /// Why a target directory breaks the native Windows build, if it does: a long path, a space
    /// (GN-style build scripts), or a drive other than CARGO_HOME's (v8 symlinks across drives).
    fn target_dir_problem(target: &str, cargo_home: &str) -> Option<String> {
        let drive = |path: &str| {
            path.split_once(':')
                .filter(|(letter, _)| letter.len() == 1)
                .map(|(letter, _)| letter.to_ascii_uppercase())
        };
        if target.chars().count() > TARGET_DIR_LIMIT {
            Some(format!(
                "{target} is longer than {TARGET_DIR_LIMIT} characters"
            ))
        } else if target.contains(' ') {
            Some(format!("{target} holds a space"))
        } else if drive(target) != drive(cargo_home) {
            Some(format!(
                "{target} is not on CARGO_HOME's drive ({cargo_home})"
            ))
        } else {
            None
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Platform helpers

    /// The repository root: DCL_ONE_ROOT from the wrapper, else the parent of this script's folder,
    /// else the nearest ancestor of the working directory that holds the manifest.
    fn repository_root() -> Option<PathBuf> {
        let is_root = |dir: &Path| dir.join(MANIFEST).is_file();
        if let Some(root) = env::var_os("DCL_ONE_ROOT")
            .map(PathBuf::from)
            .filter(|dir| is_root(dir))
        {
            return Some(root);
        }
        if let Some(script) = env::var_os("RUST_SCRIPT_PATH").map(PathBuf::from) {
            if let Some(root) = script
                .parent()
                .and_then(Path::parent)
                .filter(|dir| is_root(dir))
            {
                return Some(root.to_path_buf());
            }
        }
        env::current_dir()
            .ok()?
            .ancestors()
            .find(|dir| is_root(dir))
            .map(Path::to_path_buf)
    }

    /// cmd.exe running `command` as written; it gets the line unescaped because it does not read
    /// `\"` escapes.
    fn shell(command: &str) -> Command {
        use std::os::windows::process::CommandExt;
        let mut shell = Command::new("cmd");
        shell.arg("/C").raw_arg(command);
        shell
    }

    /// Puts cargo's bin directory on this process's PATH when it exists, so tools that a rustup or
    /// `cargo install` just installed start in the same run.
    fn add_cargo_bin_to_path() {
        let cargo_home = env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|home| home.join(".cargo")));
        let Some(bin) = cargo_home
            .map(|dir| dir.join("bin"))
            .filter(|bin| bin.is_dir())
        else {
            return;
        };
        let path = env::var_os("PATH").unwrap_or_default();
        if env::split_paths(&path).any(|dir| dir == bin) {
            return;
        }
        if let Ok(joined) = env::join_paths(std::iter::once(bin).chain(env::split_paths(&path))) {
            env::set_var("PATH", joined);
        }
    }

    fn home() -> Option<PathBuf> {
        env::var_os("USERPROFILE").map(PathBuf::from)
    }

    /// A program on PATH with an executable extension from PATHEXT (pnpm is pnpm.cmd). npm and
    /// corepack put extensionless sh shims beside their .cmd files, and Windows cannot start those.
    fn find_program(name: &str) -> Option<PathBuf> {
        let pathext = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let extensions: Vec<String> = pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let extensions = if extensions
            .iter()
            .any(|extension| name.to_ascii_lowercase().ends_with(extension.as_str()))
        {
            vec![String::new()]
        } else {
            extensions
        };
        env::split_paths(&env::var_os("PATH")?).find_map(|dir| {
            extensions
                .iter()
                .map(|extension| dir.join(format!("{name}{extension}")))
                .find(|path| path.is_file())
        })
    }

    fn program(name: &str) -> PathBuf {
        find_program(name).unwrap_or_else(|| PathBuf::from(name))
    }

    fn numbers(version: &str) -> Vec<u64> {
        version
            .split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect()
    }

    fn major(version: &str) -> u64 {
        numbers(version).first().copied().unwrap_or_default()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_the_manifest() {
            let text = "[areas]\ncore = \"every area\"\nweb = \"the web\"\n\n[tools.b]\nareas = [\"core\"]\nversion = \"1.2\"\nmatch = \"major\"\n\n[tools.a]\nareas = [\"web\"]\nversion = \"any\"\n";
            let manifest = Manifest::parse(text).unwrap();
            let areas: Vec<&str> = manifest.areas.iter().map(|(a, _)| a.as_str()).collect();
            let tools: Vec<&str> = manifest.tools.iter().map(|t| t.name.as_str()).collect();
            assert_eq!((areas, tools), (vec!["core", "web"], vec!["b", "a"]));
            assert!(matches!(manifest.tools[0].rule(), Rule::Major));
            assert!(matches!(manifest.tools[1].rule(), Rule::Any));
            let tool = "[areas]\n[tools.x]\nareas = []\nversion = \"1\"\n";
            assert!(Manifest::parse(&format!("{tool}instal = \"x\"\n")).is_err());
            assert!(Manifest::parse(&format!("{tool}match = \"newest\"\n")).is_err());
            assert!(Manifest::parse(&format!("{tool}version = \"2\"\n")).is_err());
            assert!(Manifest::parse(&format!("{tool}[copies]\n")).is_err());
            let error = Manifest::parse(&format!("{tool}instal = \"x\"\n"))
                .err()
                .unwrap();
            assert!(format!("{error:#}").starts_with("[tools.x]: unknown field `instal`"));
        }

        #[test]
        fn maps_errors_to_exit_code_2() {
            let code = |result: Result<ExitCode>| format!("{:?}", exit_code(result));
            assert_eq!(
                code(Ok(ExitCode::FAILURE)),
                format!("{:?}", ExitCode::FAILURE)
            );
            assert_eq!(
                code(Err(anyhow!("usage"))),
                format!("{:?}", ExitCode::from(2))
            );
        }

        #[test]
        fn compares_versions() {
            assert_eq!(numbers("3.14.5"), [3, 14, 5]);
            assert_eq!(major("v24.1.0"), 24);
            assert_eq!(major("6.0-full_build-www.gyan.dev"), 6);
        }

        #[test]
        fn reads_the_cef_build() {
            let archive = r#"{"type": "minimal", "name": "cef_binary_139.0.40+g465474a+chromium-139.0.7258.139_windows64_minimal.tar.bz2"}"#;
            assert_eq!(
                cef_archive_build(archive),
                Some("139.0.40+g465474a+chromium-139.0.7258.139")
            );
            assert_eq!(cef_archive_build("{}"), None);
        }

        #[test]
        fn picks_the_newest_sdk() {
            let names = ["10.0.19041.0", "10.0.26100.0", "10.0.22621.0", "wdf"].map(String::from);
            assert_eq!(newest_sdk(&names), Some("10.0.26100.0"));
            assert_eq!(newest_sdk(&["wdf".to_string()]), None);
        }

        #[test]
        fn checks_the_target_dir() {
            let home = r"C:\cargo-home";
            assert_eq!(target_dir_problem(r"C:\t", home), None);
            assert_eq!(target_dir_problem(r"c:\cargo-target", home), None);
            assert!(target_dir_problem(r"C:\a b", home).is_some());
            assert!(target_dir_problem(r"D:\t", home).is_some());
            assert!(target_dir_problem(
                r"C:\src\dcl-one\rendering\bevy-explorer\source\target",
                home
            )
            .is_some());
        }

        #[test]
        fn the_manifest_loads() {
            let root = repository_root().expect("run the tests inside the checkout");
            let manifest = Manifest::load(&root).unwrap();
            assert!(manifest
                .tools
                .iter()
                .all(|tool| tool.areas.iter().all(|area| manifest.is_area(area))));
            let kinds = [
                "rustup",
                "cef",
                "chrome",
                "git-bash",
                "vswhere",
                "windows-sdk",
                "env-dir",
                "cargo-target-dir",
            ];
            for tool in &manifest.tools {
                match tool.kind.as_deref() {
                    Some(kind) => assert!(kinds.contains(&kind), "{}: kind {kind}", tool.name),
                    None => assert!(tool.probe.is_some(), "{} has no probe", tool.name),
                }
                if tool.kind.as_deref() == Some("env-dir") {
                    assert!(tool.env.is_some() && tool.file.is_some(), "{}", tool.name);
                }
                if tool.kind.as_deref() == Some("vswhere") {
                    assert!(tool.requires.is_some(), "{}", tool.name);
                }
            }
        }
    }
}
