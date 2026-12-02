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

#[cfg(windows)]
mod doctor {
    use anyhow::{anyhow, bail, Context, Result};
    use clap::Parser;
    use serde::Deserialize;
    use std::env;
    use std::fs;
    use std::io::{self, BufRead, IsTerminal, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};

    const MANIFEST_PATH: &str = "tooling/versions.toml";

    /// Check and install the tools this repository builds and tests with, at the versions
    /// tooling/versions.toml pins.
    #[derive(Parser)]
    #[command(name = "windoctor", bin_name = r"tooling\windoctor.ps1", after_help = AFTER_HELP)]
    struct Cli {
        #[command(subcommand)]
        command: Subcommand,
    }

    #[derive(clap::Subcommand)]
    enum Subcommand {
        /// Print each tool's required version, the version found, its status and how to install
        /// it.
        Check {
            /// Areas ([areas] in tooling/versions.toml) or tool names to check; an area includes
            /// the core tools. All when empty.
            selection: Vec<String>,
        },
        /// Install the named tools. Each install prints its exact command and runs it only after
        /// you answer yes.
        Install {
            /// Tool names, or `all` for every missing or broken one. None lists the names and
            /// installs nothing.
            tools: Vec<String>,
            /// Run each printed command without asking.
            #[arg(long)]
            yes: bool,
        },
    }

    const AFTER_HELP: &str = "\
Under the default execution policy:
  powershell -ExecutionPolicy Bypass -File tooling\\windoctor.ps1 ...

Make targets (Git Bash):
  make windoctor                        check every tool
  make windoctor AREAS=\"sites e2e\"      check those areas' tools and the core ones
  make windoctor-install DEPS=\"a b\"     install the named tools
  make windoctor-install DEPS=all       install every missing or broken tool
  make windoctor-install DEPS=a YES=1   install without asking (install --yes)
  make windoctor-install                list the tool names, install nothing

Status:
  installed     present at the required version
  missing       not found
  broken        present but at another version, or its version probe fails
  unconfigured  present, but an environment variable it needs is not set; install skips it

Exit codes: 0 every checked tool is installed, 1 a tool is not installed or an install failed,
2 usage or manifest error.";

    pub(super) fn exit_code(result: Result<ExitCode>) -> ExitCode {
        result.unwrap_or_else(|error| {
            eprintln!("windoctor: {error:#}");
            ExitCode::from(2)
        })
    }

    pub(super) fn run() -> Result<ExitCode> {
        let cli = Cli::parse();
        let root_path = repository_root_path()
            .context("cannot find the repository root; run it from inside the checkout")?;
        let manifest = HostDependenciesManifest::load(&root_path)?;
        match cli.command {
            Subcommand::Check { selection } => check(&root_path, &manifest, &selection),
            Subcommand::Install { tools, yes } => install(&root_path, &manifest, &tools, yes),
        }
    }

    // ---------------------------------------------------------------------------------------------
    // The manifest

    struct HostDependenciesManifest {
        areas: Vec<HostDependencyArea>,
        host_dependencies: Vec<HostDependency>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct HostDependenciesManifestFile {
        // Tables, not maps, so the areas and tools keep the file's order.
        areas: toml::Table,
        tools: toml::Table,
    }

    /// One `[areas]` entry: a part of the repository and what it covers.
    struct HostDependencyArea {
        name: String,
        description: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct HostDependency {
        #[serde(skip)]
        name: String,
        areas: Vec<String>,
        version: String,
        /// None: exact.
        #[serde(rename = "match")]
        version_match: Option<VersionMatch>,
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
        /// `env-dir`: where the tool's installer puts `file`, so an unset `env` is reported as
        /// such, not as a missing tool.
        default_dir: Option<String>,
        /// `env-dir`: the directory under `env` that must be on PATH; it holds the probe's
        /// program.
        bin_dir: Option<String>,
    }

    /// The manifest's `match`.
    #[derive(Deserialize, Clone, Copy)]
    #[serde(rename_all = "kebab-case")]
    enum VersionMatch {
        Exact,
        AtLeast,
        #[serde(rename = "major")]
        SameMajor,
    }

    /// The versions a host dependency accepts.
    enum VersionRequirement {
        Any,
        Exact(String),
        AtLeast(String),
        SameMajor(String),
    }

    impl VersionRequirement {
        fn describe(&self) -> String {
            match self {
                VersionRequirement::Any => "any".into(),
                VersionRequirement::Exact(version) => version.clone(),
                VersionRequirement::AtLeast(version) => format!(">= {version}"),
                VersionRequirement::SameMajor(version) => format!("{}.x", major(version)),
            }
        }

        fn accepts(&self, found: &str) -> bool {
            match self {
                VersionRequirement::Any => true,
                VersionRequirement::Exact(version) => found == version,
                VersionRequirement::AtLeast(version) => at_least(found, version),
                VersionRequirement::SameMajor(version) => major(found) == major(version),
            }
        }
    }

    impl HostDependenciesManifest {
        fn load(root_path: &Path) -> Result<HostDependenciesManifest> {
            let text = fs::read_to_string(root_path.join(MANIFEST_PATH)).context(MANIFEST_PATH)?;
            HostDependenciesManifest::parse(&text).context(MANIFEST_PATH)
        }

        fn parse(text: &str) -> Result<HostDependenciesManifest> {
            let file: HostDependenciesManifestFile = toml::from_str(text)?;
            let areas = file
                .areas
                .into_iter()
                .map(|(name, description)| match description {
                    toml::Value::String(description) => {
                        Ok(HostDependencyArea { name, description })
                    }
                    _ => Err(anyhow!("[areas] {name} must be a string")),
                })
                .collect::<Result<_>>()?;
            let host_dependencies = file
                .tools
                .into_iter()
                .map(|(name, entry)| {
                    let mut host_dependency: HostDependency = entry
                        .try_into()
                        .with_context(|| format!("[tools.{name}]"))?;
                    host_dependency.name = name;
                    Ok(host_dependency)
                })
                .collect::<Result<_>>()?;
            Ok(HostDependenciesManifest {
                areas,
                host_dependencies,
            })
        }

        fn is_area(&self, name: &str) -> bool {
            self.areas.iter().any(|area| area.name == name)
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Probing a tool

    /// What a probe sees on this machine, before the pin is applied.
    enum ProbeResult {
        Absent,
        /// Present, but its probe failed or it lacks a required part.
        Unusable(String),
        /// Present, but an environment variable the build reads does not point at it.
        Unconfigured(String),
        Version(String),
    }

    /// A host dependency's ProbeResult judged against its pin.
    #[derive(Clone, Copy, PartialEq)]
    enum HostDependencyStatus {
        Installed,
        Missing,
        Broken,
        Unconfigured,
    }

    impl HostDependencyStatus {
        fn label(self) -> &'static str {
            match self {
                HostDependencyStatus::Installed => "installed",
                HostDependencyStatus::Missing => "missing",
                HostDependencyStatus::Broken => "broken",
                HostDependencyStatus::Unconfigured => "unconfigured",
            }
        }
    }

    impl HostDependency {
        fn version_requirement(&self) -> VersionRequirement {
            let version = self.version.clone();
            match (self.version.as_str(), self.version_match) {
                ("any", _) => VersionRequirement::Any,
                (_, None | Some(VersionMatch::Exact)) => VersionRequirement::Exact(version),
                (_, Some(VersionMatch::AtLeast)) => VersionRequirement::AtLeast(version),
                (_, Some(VersionMatch::SameMajor)) => VersionRequirement::SameMajor(version),
            }
        }

        fn status(&self, root_path: &Path) -> (HostDependencyStatus, String) {
            match self.probe(root_path) {
                ProbeResult::Absent => (HostDependencyStatus::Missing, "-".into()),
                ProbeResult::Unusable(reason) => (HostDependencyStatus::Broken, reason),
                ProbeResult::Unconfigured(reason) => (HostDependencyStatus::Unconfigured, reason),
                ProbeResult::Version(version) if self.version_requirement().accepts(&version) => {
                    (HostDependencyStatus::Installed, version)
                }
                ProbeResult::Version(version) => (HostDependencyStatus::Broken, version),
            }
        }

        fn probe(&self, root_path: &Path) -> ProbeResult {
            match self.kind.as_deref() {
                Some("rustup") => rust_toolchain(self),
                Some("cef") => cef_build(&self.version),
                Some("chrome") => chrome(),
                Some("git-bash") => match git_bash() {
                    Some(path) => version_of(&[&path.to_string_lossy(), "--version"], root_path),
                    None => ProbeResult::Absent,
                },
                Some("vswhere") => match &self.requires {
                    Some(component) => visual_studio(component),
                    None => ProbeResult::Unusable("no `requires` in the manifest".into()),
                },
                Some("windows-sdk") => windows_sdk(),
                Some("env-dir") => self.env_dir(root_path),
                Some("cargo-target-dir") => cargo_target_dir(),
                Some(other) => ProbeResult::Unusable(format!("unknown probe kind `{other}`")),
                None => self.run_probe(root_path),
            }
        }

        fn run_probe(&self, root_path: &Path) -> ProbeResult {
            let Some(probe) = &self.probe else {
                return ProbeResult::Unusable("no probe in the manifest".into());
            };
            let dir = self
                .probe_dir
                .as_ref()
                .map_or(root_path.to_path_buf(), |dir| root_path.join(dir));
            version_of(&probe.split_whitespace().collect::<Vec<_>>(), &dir)
        }

        /// The directory a variable names must hold `file`; the version is the probe's, or
        /// `present` without one.
        fn env_dir(&self, root_path: &Path) -> ProbeResult {
            let (Some(variable), Some(file)) = (&self.env, &self.file) else {
                return ProbeResult::Unusable(
                    "`env-dir` needs `env` and `file` in the manifest".into(),
                );
            };
            let Some(dir) = env::var_os(variable).filter(|dir| !dir.is_empty()) else {
                // The probe's program on PATH counts only when `file` sits beside it or one level up.
                let found_beside_program = self
                    .probe
                    .as_deref()
                    .and_then(|probe| probe.split_whitespace().next())
                    .and_then(find_program)
                    .is_some_and(|program| {
                        program
                            .ancestors()
                            .skip(1)
                            .take(2)
                            .any(|dir| dir.join(file).is_file())
                    });
                let in_default_dir = self
                    .default_dir
                    .as_ref()
                    .is_some_and(|default_dir| Path::new(default_dir).join(file).is_file());
                return if found_beside_program || in_default_dir {
                    ProbeResult::Unconfigured(format!("{variable} is not set"))
                } else {
                    ProbeResult::Absent
                };
            };
            // The variable may name `file` itself, as clang-sys accepts for libclang.dll.
            let value = PathBuf::from(dir);
            let dir = match value.file_name() {
                Some(name)
                    if value.is_file() && name.to_string_lossy().eq_ignore_ascii_case(file) =>
                {
                    value.parent().map_or(value.clone(), Path::to_path_buf)
                }
                _ => value,
            };
            if !dir.join(file).is_file() {
                return ProbeResult::Unusable(format!("{variable} has no {file}"));
            }
            let Some(bin_dir) = &self.bin_dir else {
                return match self.probe {
                    Some(_) => self.run_probe(root_path),
                    None => ProbeResult::Version("present".into()),
                };
            };
            let program_dir = dir.join(bin_dir);
            let on_path = env::var_os("PATH").is_some_and(|path| {
                env::split_paths(&path).any(|entry| same_directory(&entry, &program_dir))
            });
            if !on_path {
                return ProbeResult::Unconfigured(format!(
                    "{} is not on PATH",
                    program_dir.display()
                ));
            }
            let Some(probe) = &self.probe else {
                return ProbeResult::Version("present".into());
            };
            let mut words: Vec<String> = probe.split_whitespace().map(String::from).collect();
            words[0] = program_dir
                .join(format!("{}.exe", words[0]))
                .to_string_lossy()
                .into_owned();
            version_of(
                &words.iter().map(String::as_str).collect::<Vec<_>>(),
                root_path,
            )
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
            Some(self.expand_placeholders(command))
        }

        fn expand_placeholders(&self, template: &str) -> String {
            let cef_dir = cef_directory()
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default();
            template
                .replace("{version}", &self.version)
                .replace("{major}", &major(&self.version).to_string())
                .replace("{components}", &self.components.join(","))
                .replace("{targets}", &self.targets.join(","))
                .replace("{cef_dir}", &cef_dir)
        }

        /// An unconfigured tool gets only its hint: installing again would not configure it.
        fn hint_text(&self, status: HostDependencyStatus) -> String {
            let hint = self.expand_placeholders(&self.hint);
            if status == HostDependencyStatus::Unconfigured {
                return hint;
            }
            match self.install_command() {
                Some(command) if hint.is_empty() => command,
                Some(command) => format!("{command}; {hint}"),
                None => hint,
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Commands

    fn check(
        root_path: &Path,
        manifest: &HostDependenciesManifest,
        selection: &[String],
    ) -> Result<ExitCode> {
        if let Some(name) = selection.iter().find(|name| {
            !manifest.is_area(name)
                && !manifest
                    .host_dependencies
                    .iter()
                    .any(|host_dependency| &host_dependency.name == *name)
        }) {
            let areas: Vec<String> = manifest
                .areas
                .iter()
                .map(|area| format!("  {:<14} {}", area.name, area.description))
                .collect();
            bail!(
                "`{name}` is neither an area nor a tool. Areas:\n{}",
                areas.join("\n")
            );
        }
        let selected = |host_dependency: &HostDependency| {
            selection.is_empty()
                || selection.iter().any(|name| {
                    &host_dependency.name == name
                        || host_dependency.areas.contains(name)
                        || (manifest.is_area(name)
                            && host_dependency.areas.iter().any(|area| area == "core"))
                })
        };
        let checked: Vec<(&HostDependency, HostDependencyStatus, String)> = manifest
            .host_dependencies
            .iter()
            .filter(|host_dependency| selected(host_dependency))
            .map(|host_dependency| {
                let (status, found) = host_dependency.status(root_path);
                (host_dependency, status, found)
            })
            .collect();
        let rows: Vec<[String; 4]> = checked
            .iter()
            .map(|(host_dependency, status, found)| {
                [
                    host_dependency.name.clone(),
                    host_dependency.version_requirement().describe(),
                    found_cell(found).to_string(),
                    status.label().to_string(),
                ]
            })
            .collect();
        print_table(&["tool", "required", "found", "status"], &rows);
        // Each tool to fix gets its own lines below the table, so a long reason or install
        // command wraps there instead of widening every row.
        let failing: Vec<_> = checked
            .iter()
            .filter(|(_, status, _)| *status != HostDependencyStatus::Installed)
            .collect();
        if !failing.is_empty() {
            println!();
        }
        for (host_dependency, status, found) in &failing {
            println!("{}:", host_dependency.name);
            if found_cell(found) != found.as_str() {
                println!("  {found}");
            }
            println!("  {}", host_dependency.hint_text(*status));
        }
        let count = |wanted: HostDependencyStatus| {
            failing
                .iter()
                .filter(|(_, status, _)| *status == wanted)
                .count()
        };
        let installable =
            count(HostDependencyStatus::Missing) + count(HostDependencyStatus::Broken);
        let unconfigured = count(HostDependencyStatus::Unconfigured);
        if installable == 0 && unconfigured == 0 {
            println!("\nEvery checked tool is installed.");
            return Ok(ExitCode::SUCCESS);
        }
        if installable > 0 {
            println!(
                "\n{installable} missing or broken. Install one with `tooling\\windoctor.ps1 install <tool>` \
                 (`make windoctor-install DEPS=<tool>`), or all with `install all`."
            );
        }
        if unconfigured > 0 {
            println!("\n{unconfigured} unconfigured. Follow its hint above; installing does not change it.");
        }
        Ok(ExitCode::FAILURE)
    }

    /// The tools `names` selects, in manifest order; `all` selects every host_dependency. No names selects
    /// none and prints the names to choose from.
    fn selected_host_dependencies<'a>(
        manifest: &'a HostDependenciesManifest,
        names: &[String],
    ) -> Result<Vec<&'a HostDependency>> {
        if names.is_empty() {
            println!("Nothing installed. Name the tools to install, or `all` for every missing or broken one:");
            for host_dependency in &manifest.host_dependencies {
                println!(
                    "  {:<18} {}",
                    host_dependency.name,
                    host_dependency.areas.join(", ")
                );
            }
            return Ok(vec![]);
        }
        if let Some(name) = names.iter().find(|name| {
            *name != "all"
                && !manifest
                    .host_dependencies
                    .iter()
                    .any(|host_dependency| &host_dependency.name == *name)
        }) {
            bail!("unknown tool `{name}`; `tooling\\windoctor.ps1 install` lists the names");
        }
        if names.iter().any(|name| name == "all") {
            return Ok(manifest.host_dependencies.iter().collect());
        }
        Ok(manifest
            .host_dependencies
            .iter()
            .filter(|host_dependency| names.contains(&host_dependency.name))
            .collect())
    }

    fn install(
        root_path: &Path,
        manifest: &HostDependenciesManifest,
        names: &[String],
        yes: bool,
    ) -> Result<ExitCode> {
        add_cargo_bin_to_path();
        let mut failed = false;
        for host_dependency in selected_host_dependencies(manifest, names)? {
            let (status, found) = host_dependency.status(root_path);
            if status == HostDependencyStatus::Installed {
                if names.contains(&host_dependency.name) {
                    println!("{}: already installed ({found})", host_dependency.name);
                }
                continue;
            }
            println!(
                "\n{}: {} (required {}, found {found})",
                host_dependency.name,
                status.label(),
                host_dependency.version_requirement().describe()
            );
            // Installing again would not set the variable.
            if status == HostDependencyStatus::Unconfigured {
                println!(
                    "  {}",
                    host_dependency.expand_placeholders(&host_dependency.hint)
                );
                failed = true;
                continue;
            }
            let Some(command) = host_dependency.install_command() else {
                println!(
                    "  No install command. {}",
                    host_dependency.expand_placeholders(&host_dependency.hint)
                );
                failed = true;
                continue;
            };
            if !host_dependency.hint.is_empty() {
                println!(
                    "  Note: {}",
                    host_dependency.expand_placeholders(&host_dependency.hint)
                );
            }
            println!("  Command: {command}");
            if !confirm("  Run it?", yes) {
                println!("  Skipped.");
                failed = true;
                continue;
            }
            match shell(&command).current_dir(root_path).status() {
                Ok(exit) if exit.success() => {
                    add_cargo_bin_to_path();
                    let (after, found) = host_dependency.status(root_path);
                    println!("  {}: {} ({found})", host_dependency.name, after.label());
                    // A later install may run this tool (cargo, npm, corepack) from PATH.
                    match after {
                        HostDependencyStatus::Installed => {}
                        HostDependencyStatus::Missing => {
                            println!("  Open a new shell so its PATH changes apply, then run the install again.");
                            return Ok(ExitCode::FAILURE);
                        }
                        HostDependencyStatus::Broken | HostDependencyStatus::Unconfigured => {
                            println!(
                                "  Still {}: {found} (required {}). {}",
                                after.label(),
                                host_dependency.version_requirement().describe(),
                                host_dependency.expand_placeholders(&host_dependency.hint)
                            );
                            failed = true;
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

    /// The longest `found` text the check table shows; the pinned CEF build, the longest version,
    /// fits.
    const FOUND_CELL_LIMIT: usize = 42;

    /// The check table's `found` cell: the text itself when short, else a pointer to the full text
    /// printed below the table.
    fn found_cell(found: &str) -> &str {
        if found.chars().count() > FOUND_CELL_LIMIT {
            "see below"
        } else {
            found
        }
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

    /// Without `yes`, only an answer typed in a terminal confirms.
    fn confirm(question: &str, yes: bool) -> bool {
        if yes {
            println!("{question} yes (--yes)");
            return true;
        }
        if !io::stdin().is_terminal() {
            println!("{question} no: stdin is not a terminal; with the commands approved, rerun with --yes");
            return false;
        }
        print!("{question} [y/N] ");
        let _ = io::stdout().flush();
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
    /// rustup, corepack and pnpm run offline.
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
    fn rust_toolchain(host_dependency: &HostDependency) -> ProbeResult {
        let channel = host_dependency.version.as_str();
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
        let mut lacking: Vec<&str> = host_dependency
            .components
            .iter()
            .filter(|component| {
                !components.lines().any(|line| {
                    line == component.as_str() || line.starts_with(&format!("{component}-"))
                })
            })
            .map(String::as_str)
            .collect();
        lacking.extend(
            host_dependency
                .targets
                .iter()
                .filter(|target| !targets.lines().any(|line| line == target.as_str()))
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
            // No trailing separator: `"C:\cef\"` reaches install-cef.py as `C:\cef"`.
            let path = path.to_string_lossy().into_owned();
            let trimmed = path.trim_end_matches(['\\', '/']);
            let path = PathBuf::from(if trimmed.ends_with(':') {
                &path
            } else {
                trimmed
            });
            // Absolute: one directory whatever the working directory.
            return Some(std::path::absolute(&path).unwrap_or(path));
        }
        home().map(|home| home.join(".local").join("share").join("cef"))
    }

    fn cef_build(pinned_build: &str) -> ProbeResult {
        match cef_directory() {
            Some(dir) => cef_build_in(
                &dir,
                pinned_build,
                env::var_os("CEF_PATH").is_some_and(|path| !path.is_empty()),
            ),
            None => ProbeResult::Absent,
        }
    }

    /// Only a path that does not exist, an empty directory, or a directory holding a CEF build is
    /// left to the installer, which replaces its destination; anything else is unconfigured.
    fn cef_build_in(dir: &Path, pinned_build: &str, cef_path_set: bool) -> ProbeResult {
        let not_a_cef_directory = || {
            ProbeResult::Unconfigured(format!(
                "{} is not a CEF install; point CEF_PATH at a CEF directory, an empty one, or a path that does not exist yet",
                dir.display()
            ))
        };
        if dir.parent().is_none() || dir.is_file() {
            return not_a_cef_directory();
        }
        let mut entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return ProbeResult::Absent;
            }
            Err(error) => {
                return ProbeResult::Unconfigured(format!(
                    "{} cannot be read ({error}); fix its permissions or point CEF_PATH elsewhere",
                    dir.display()
                ));
            }
        };
        if entries.next().is_none() {
            return ProbeResult::Absent;
        }
        let Some(build) = fs::read_to_string(dir.join("archive.json"))
            .ok()
            .and_then(|archive| cef_archive_build(&archive).map(str::to_string))
        else {
            return not_a_cef_directory();
        };
        if build != pinned_build {
            ProbeResult::Version(build)
        } else if !cef_path_set {
            ProbeResult::Unconfigured(format!(
                "CEF_PATH is not set ({} holds {build})",
                dir.display()
            ))
        } else {
            ProbeResult::Version(build)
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

    /// Git for Windows' bash, found beside Git: `bash` on a Windows PATH is often WSL's launcher.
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
        let installation_version = |requires: &[&str]| {
            let mut command = vec![&*vswhere, "-latest", "-products", "*"];
            command.extend_from_slice(requires);
            command.extend(["-property", "installationVersion"]);
            output(&command, Path::new(".")).map(|text| text.trim().to_string())
        };
        match installation_version(&["-requires", component]) {
            None => ProbeResult::Unusable("vswhere fails".into()),
            Some(version) if !version.is_empty() => ProbeResult::Version(version),
            Some(_) => match installation_version(&[]) {
                Some(version) if !version.is_empty() => {
                    ProbeResult::Unusable(format!("Visual Studio {version} without {component}"))
                }
                _ => ProbeResult::Absent,
            },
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

    /// The Explorer's target directory, CARGO_TARGET_DIR. Unset, the build uses its workspace's
    /// `target`, which under the checkout is always past TARGET_DIR_LIMIT, so it reads as
    /// unconfigured rather than broken.
    fn cargo_target_dir() -> ProbeResult {
        let Some(target) = env::var_os("CARGO_TARGET_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
        else {
            return ProbeResult::Unconfigured("CARGO_TARGET_DIR is not set".into());
        };
        let target = std::path::absolute(&target).unwrap_or(target);
        let cargo_home = env::var_os("CARGO_HOME")
            .filter(|dir| !dir.is_empty())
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

    /// The repository root: DCL_ONE_ROOT, else the parent of this script's folder, else the nearest
    /// ancestor of the working directory that holds the manifest.
    fn repository_root_path() -> Option<PathBuf> {
        let is_root = |dir: &Path| dir.join(MANIFEST_PATH).is_file();
        if let Some(root_path) = env::var_os("DCL_ONE_ROOT")
            .map(PathBuf::from)
            .filter(|dir| is_root(dir))
        {
            return Some(root_path);
        }
        if let Some(script) = env::var_os("RUST_SCRIPT_PATH").map(PathBuf::from) {
            if let Some(root_path) = script
                .parent()
                .and_then(Path::parent)
                .filter(|dir| is_root(dir))
            {
                return Some(root_path.to_path_buf());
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
        // /D skips the user's AutoRun commands, which can change the working directory the
        // relative install commands (cef, pnpm) run in.
        shell.arg("/D").arg("/C").raw_arg(command);
        shell
    }

    /// Puts cargo's bin directory on this process's PATH when it exists: rustup and
    /// `cargo install` put tools there without changing a running process's PATH.
    fn add_cargo_bin_to_path() {
        let cargo_home = env::var_os("CARGO_HOME")
            .filter(|dir| !dir.is_empty())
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

    /// Windows paths compare without case and without a trailing separator.
    fn same_directory(left: &Path, right: &Path) -> bool {
        let normalized = |path: &Path| {
            path.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        normalized(left) == normalized(right)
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

    /// Missing parts count as 0 (`1.2` is `1.2.0`), and a pre-release (`3.12.0b1`, `1.2.0-rc1`) is
    /// below its release.
    fn at_least(found: &str, minimum: &str) -> bool {
        let (found_parts, found_is_prerelease) = release_parts(found);
        let (minimum_parts, _) = release_parts(minimum);
        let length = found_parts.len().max(minimum_parts.len());
        let padded = |parts: &[u64]| -> Vec<u64> {
            parts
                .iter()
                .copied()
                .chain(std::iter::repeat(0))
                .take(length)
                .collect()
        };
        match padded(&found_parts).cmp(&padded(&minimum_parts)) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Equal => !found_is_prerelease,
            std::cmp::Ordering::Less => false,
        }
    }

    /// The dotted numbers at the start of `version`, and whether a pre-release suffix follows them.
    fn release_parts(version: &str) -> (Vec<u64>, bool) {
        let version = version.strip_prefix('v').unwrap_or(version);
        let end = version
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(version.len());
        let parts = version[..end]
            .split('.')
            .filter_map(|part| part.parse().ok())
            .collect();
        let is_prerelease =
            version[end..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '-');
        (parts, is_prerelease)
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
            let manifest = HostDependenciesManifest::parse(text).unwrap();
            let areas: Vec<&str> = manifest
                .areas
                .iter()
                .map(|area| area.name.as_str())
                .collect();
            let tools: Vec<&str> = manifest
                .host_dependencies
                .iter()
                .map(|host_dependency| host_dependency.name.as_str())
                .collect();
            assert_eq!((areas, tools), (vec!["core", "web"], vec!["b", "a"]));
            assert!(matches!(
                manifest.host_dependencies[0].version_requirement(),
                VersionRequirement::SameMajor(_)
            ));
            assert!(matches!(
                manifest.host_dependencies[1].version_requirement(),
                VersionRequirement::Any
            ));
            let entry = "[areas]\n[tools.x]\nareas = []\nversion = \"1\"\n";
            assert!(HostDependenciesManifest::parse(&format!("{entry}instal = \"x\"\n")).is_err());
            assert!(
                HostDependenciesManifest::parse(&format!("{entry}match = \"newest\"\n")).is_err()
            );
            assert!(HostDependenciesManifest::parse(&format!("{entry}version = \"2\"\n")).is_err());
            assert!(HostDependenciesManifest::parse(&format!("{entry}[copies]\n")).is_err());
            let error = HostDependenciesManifest::parse(&format!("{entry}instal = \"x\"\n"))
                .err()
                .unwrap();
            assert!(format!("{error:#}").starts_with("[tools.x]: unknown field `instal`"));
        }

        #[test]
        fn selects_tools_in_manifest_order() {
            let text = "[areas]\n[tools.a]\nareas = []\nversion = \"any\"\n[tools.b]\nareas = []\nversion = \"any\"\n";
            let manifest = HostDependenciesManifest::parse(text).unwrap();
            let names = |selection: &[&str]| -> Vec<String> {
                let selection: Vec<String> =
                    selection.iter().map(|name| name.to_string()).collect();
                selected_host_dependencies(&manifest, &selection)
                    .unwrap()
                    .iter()
                    .map(|host_dependency| host_dependency.name.clone())
                    .collect()
            };
            assert_eq!(names(&["b", "a"]), ["a", "b"]);
            assert_eq!(names(&["all"]), ["a", "b"]);
            assert!(names(&[]).is_empty());
            assert!(selected_host_dependencies(&manifest, &["c".to_string()]).is_err());
            assert!(
                selected_host_dependencies(&manifest, &["all".to_string(), "c".to_string()])
                    .is_err()
            );
        }

        #[test]
        fn an_unconfigured_tool_gets_only_its_hint() {
            let text = "[areas]\n[tools.a]\nareas = []\nversion = \"any\"\ninstall = \"setup a\"\nhint = \"set A_DIR\"\n";
            let manifest = HostDependenciesManifest::parse(text).unwrap();
            let host_dependency = &manifest.host_dependencies[0];
            assert_eq!(
                host_dependency.hint_text(HostDependencyStatus::Missing),
                "setup a; set A_DIR"
            );
            assert_eq!(
                host_dependency.hint_text(HostDependencyStatus::Unconfigured),
                "set A_DIR"
            );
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
            assert!(at_least("3.12.10", "3.12"));
            assert!(at_least("1.2", "1.2.0"));
            assert!(at_least("3.13.0b1", "3.12"));
            assert!(!at_least("3.12.0b1", "3.12"));
            assert!(!at_least("1.2.0-rc1", "1.2.0"));
            assert!(!at_least("3.11.9", "3.12"));
            assert!(at_least("v130", "129"));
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
        fn leaves_only_cef_directories_to_the_installer() {
            let pinned = "139.0.40+g465474a+chromium-139.0.7258.139";
            let archive = |build: &str| {
                format!(
                    r#"{{"type": "minimal", "name": "cef_binary_{build}_windows64_minimal.tar.bz2"}}"#
                )
            };
            let root = env::temp_dir().join(format!("windoctor-cef-test-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let outcome = |name: &str, cef_path_set: bool| -> &'static str {
                match cef_build_in(&root.join(name), pinned, cef_path_set) {
                    ProbeResult::Absent => "absent",
                    ProbeResult::Unusable(_) => "unusable",
                    ProbeResult::Unconfigured(_) => "unconfigured",
                    ProbeResult::Version(build) if build == pinned => "pinned",
                    ProbeResult::Version(_) => "other version",
                }
            };
            fs::create_dir(root.join("empty")).unwrap();
            fs::create_dir(root.join("unrelated")).unwrap();
            fs::write(root.join("unrelated").join("notes.txt"), "keep me").unwrap();
            fs::create_dir(root.join("foreign-archive")).unwrap();
            fs::write(root.join("foreign-archive").join("archive.json"), "{}").unwrap();
            fs::create_dir(root.join("pinned")).unwrap();
            fs::write(root.join("pinned").join("archive.json"), archive(pinned)).unwrap();
            fs::create_dir(root.join("older")).unwrap();
            fs::write(
                root.join("older").join("archive.json"),
                archive("138.0.1+gabc+chromium-138.0.1.1"),
            )
            .unwrap();
            fs::write(root.join("a-file"), "").unwrap();
            assert_eq!(outcome("does-not-exist", true), "absent");
            assert_eq!(outcome("empty", true), "absent");
            assert_eq!(outcome("unrelated", true), "unconfigured");
            assert_eq!(outcome("foreign-archive", true), "unconfigured");
            assert_eq!(outcome("a-file", true), "unconfigured");
            assert_eq!(outcome("pinned", true), "pinned");
            assert_eq!(outcome("pinned", false), "unconfigured");
            assert_eq!(outcome("older", false), "other version");
            assert!(matches!(
                cef_build_in(Path::new(r"C:\"), pinned, true),
                ProbeResult::Unconfigured(_)
            ));
            fs::remove_dir_all(&root).unwrap();
        }

        #[test]
        fn picks_the_newest_sdk() {
            let names = ["10.0.19041.0", "10.0.26100.0", "10.0.22621.0", "wdf"].map(String::from);
            assert_eq!(newest_sdk(&names), Some("10.0.26100.0"));
            assert_eq!(newest_sdk(&["wdf".to_string()]), None);
        }

        #[test]
        fn keeps_the_found_cell_short() {
            let cef = "139.0.40+g465474a+chromium-139.0.7258.139";
            assert_eq!(found_cell(cef), cef);
            assert_eq!(found_cell("-"), "-");
            let reason = r"D:\src\dcl-one\rendering\bevy-explorer\source\target is longer than 40 characters";
            assert_eq!(found_cell(reason), "see below");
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
            let root_path = repository_root_path().expect("run the tests inside the checkout");
            let manifest = HostDependenciesManifest::load(&root_path).unwrap();
            assert!(manifest
                .host_dependencies
                .iter()
                .all(|host_dependency| host_dependency
                    .areas
                    .iter()
                    .all(|area| manifest.is_area(area))));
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
            for host_dependency in &manifest.host_dependencies {
                match host_dependency.kind.as_deref() {
                    Some(kind) => assert!(
                        kinds.contains(&kind),
                        "{}: kind {kind}",
                        host_dependency.name
                    ),
                    None => assert!(
                        host_dependency.probe.is_some(),
                        "{} has no probe",
                        host_dependency.name
                    ),
                }
                if host_dependency.kind.as_deref() == Some("env-dir") {
                    assert!(
                        host_dependency.env.is_some() && host_dependency.file.is_some(),
                        "{}",
                        host_dependency.name
                    );
                }
                if host_dependency.kind.as_deref() == Some("vswhere") {
                    assert!(
                        host_dependency.requires.is_some(),
                        "{}",
                        host_dependency.name
                    );
                }
            }
        }
    }
}
