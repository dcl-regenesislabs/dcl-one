#!/usr/bin/env rust-script
//! windoctor: the repository's dependency doctor for Windows. It reads the tool versions from
//! `tooling/versions.toml` alone, checks this machine against them and installs missing tools
//! after a confirmation. Linux and macOS take their tools from the Nix development shells
//! (`nix develop`, docs/development.md).
//!
//! Run it through `tooling/windoctor.ps1`, which installs rust-script first when it is missing,
//! or with `make windoctor`. It uses only the standard library, so CI compiles it with `rustc`
//! alone.
//!
//! ```cargo
//! [package]
//! edition = "2021"
//! ```

use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const MANIFEST: &str = "tooling/versions.toml";

const HELP: &str = "\
windoctor: check and install, on Windows, the tools this repository builds and tests with, at
the versions tooling/versions.toml pins. Linux and macOS use the Nix development shells instead
(nix develop; see docs/development.md).

Usage:
  tooling\\windoctor.ps1 check [<area>|<tool>]...
  tooling\\windoctor.ps1 install [<tool>...|all]
  tooling\\windoctor.ps1 help
  (under the default execution policy:
  powershell -ExecutionPolicy Bypass -File tooling\\windoctor.ps1 ...)

Make targets (Git Bash):
  make windoctor                        check every tool
  make windoctor-install DEPS=\"a b\"     install the named tools
  make windoctor-install DEPS=all       install every missing or broken tool
  make windoctor-install                list the tool names, install nothing

Commands:
  check     Print each tool's required version, the version found, its status and how to
            install it. With areas or tool names, check only those; an area includes the core
            tools. Exits 1 when a checked tool is missing or broken.
  install   Install the named tools; `all` installs every missing or broken one; with no
            argument, list the names and install nothing. Each install prints its exact
            command and runs it only after you answer yes.
  help      This text (also --help, -h).

Status:
  installed  present at the required version
  missing    not found
  broken     present but at another version, or its version probe fails
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("help");
    let rest = args.get(1..).unwrap_or_default();
    let root = repository_root();
    if matches!(command, "help" | "--help" | "-h") {
        print!("{HELP}");
        if let Some(manifest) = root.as_deref().and_then(|root| Manifest::load(root).ok()) {
            print_areas(&manifest);
        }
        return ExitCode::SUCCESS;
    }
    if !cfg!(windows) {
        eprintln!(
            "windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)"
        );
        return ExitCode::from(2);
    }
    let Some(root) = root else {
        eprintln!("windoctor: cannot find the repository root; run it from inside the checkout");
        return ExitCode::from(2);
    };
    let manifest = match Manifest::load(&root) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("windoctor: {MANIFEST}: {error}");
            return ExitCode::from(2);
        }
    };
    match command {
        "check" => check(&root, &manifest, rest),
        "install" => install(&root, &manifest, rest),
        other => {
            eprintln!("windoctor: unknown command `{other}`\n");
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The manifest

struct Manifest {
    areas: Vec<(String, String)>,
    tools: Vec<Tool>,
}

struct Tool {
    name: String,
    areas: Vec<String>,
    version: String,
    rule: Rule,
    probe: Option<String>,
    probe_dir: Option<String>,
    kind: Option<String>,
    install: Option<String>,
    hint: String,
    components: Vec<String>,
    targets: Vec<String>,
    /// `vswhere`: the Visual Studio component the installation must hold.
    requires: Option<String>,
    /// `env-dir`: the variable naming the directory, and the file it must hold.
    env: Option<String>,
    file: Option<String>,
}

/// How a found version is compared with the pin.
#[derive(Clone, Copy)]
enum Rule {
    Any,
    Exact,
    AtLeast,
    Major,
}

type Table = (String, Vec<(String, Value)>);

impl Manifest {
    fn load(root: &Path) -> Result<Manifest, String> {
        let text = fs::read_to_string(root.join(MANIFEST)).map_err(|error| error.to_string())?;
        let mut manifest = Manifest {
            areas: vec![],
            tools: vec![],
        };
        for (header, entries) in parse_toml(&text)? {
            let get = |key: &str| entries.iter().find(|(k, _)| k == key).map(|(_, v)| v);
            let string = |key: &str| match get(key) {
                Some(Value::String(value)) => Ok(Some(value.clone())),
                Some(Value::Array(_)) => Err(format!("[{header}] {key} must be a string")),
                None => Ok(None),
            };
            let list = |key: &str| match get(key) {
                Some(Value::Array(values)) => Ok(values.clone()),
                Some(Value::String(_)) => Err(format!("[{header}] {key} must be an array")),
                None => Ok(vec![]),
            };
            if header == "areas" {
                for (key, value) in &entries {
                    match value {
                        Value::String(text) => manifest.areas.push((key.clone(), text.clone())),
                        Value::Array(_) => return Err(format!("[areas] {key} must be a string")),
                    }
                }
            } else if let Some(name) = header.strip_prefix("tools.") {
                let version = string("version")?.ok_or(format!("[{header}] has no version"))?;
                let rule = match (version.as_str(), string("match")?.as_deref()) {
                    ("any", _) => Rule::Any,
                    (_, None | Some("exact")) => Rule::Exact,
                    (_, Some("at-least")) => Rule::AtLeast,
                    (_, Some("major")) => Rule::Major,
                    (_, Some(other)) => {
                        return Err(format!("[{header}] match `{other}` is unknown"))
                    }
                };
                manifest.tools.push(Tool {
                    name: name.to_string(),
                    areas: list("areas")?,
                    version,
                    rule,
                    probe: string("probe")?,
                    probe_dir: string("probe_dir")?,
                    kind: string("kind")?,
                    install: string("install")?,
                    hint: string("hint")?.unwrap_or_default(),
                    components: list("components")?,
                    targets: list("targets")?,
                    requires: string("requires")?,
                    env: string("env")?,
                    file: string("file")?,
                });
            } else {
                return Err(format!("unknown table [{header}]"));
            }
        }
        Ok(manifest)
    }

    fn is_area(&self, name: &str) -> bool {
        self.areas.iter().any(|(area, _)| area == name)
    }
}

enum Value {
    String(String),
    Array(Vec<String>),
}

/// The TOML subset the manifest uses: `[table]` headers, bare or dotted keys, basic and literal
/// strings, booleans (kept as their text), and arrays of strings that may span lines.
fn parse_toml(text: &str) -> Result<Vec<Table>, String> {
    let mut tables: Vec<Table> = vec![];
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let at = |error: String| format!("line {}: {error}", index + 1);
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            // A header holds nothing after its bracket but a comment, and is defined once.
            let Some((name, trailing)) =
                line.strip_prefix('[').and_then(|rest| rest.split_once(']'))
            else {
                return Err(at("unclosed table header".into()));
            };
            let trailing = trailing.trim();
            if !trailing.is_empty() && !trailing.starts_with('#') {
                return Err(at(format!(
                    "unexpected `{trailing}` after the table header"
                )));
            }
            let name = name.trim().to_string();
            if name.starts_with('[') {
                return Err(at(format!("array tables are not used here: [{name}]]")));
            }
            if tables.iter().any(|(existing, _)| *existing == name) {
                return Err(at(format!("[{name}] is defined twice")));
            }
            tables.push((name, vec![]));
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| at("expected `key = value`".into()))?;
        let mut value = value.trim().to_string();
        if value.starts_with('[') {
            while !array_closed(&value) {
                let (_, next) = lines.next().ok_or_else(|| at("unclosed array".into()))?;
                value.push('\n');
                value.push_str(next);
            }
        }
        let parsed = parse_value(&value).map_err(at)?;
        let table = tables
            .last_mut()
            .ok_or_else(|| at("a key before any table".into()))?;
        let key = key.trim().to_string();
        if table.1.iter().any(|(existing, _)| *existing == key) {
            return Err(at(format!("`{key}` is set twice in [{}]", table.0)));
        }
        table.1.push((key, parsed));
    }
    Ok(tables)
}

fn array_closed(value: &str) -> bool {
    let mut chars = value.chars();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some('"'), '\\') => {
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            (None, ']') => return true,
            (None, _) => {}
        }
    }
    false
}

fn parse_value(text: &str) -> Result<Value, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let skip_blank = |at: &mut usize| {
        while *at < chars.len() {
            match chars[*at] {
                c if c.is_whitespace() || c == ',' => *at += 1,
                '#' => {
                    while *at < chars.len() && chars[*at] != '\n' {
                        *at += 1;
                    }
                }
                _ => break,
            }
        }
    };
    let string = |at: &mut usize| -> Result<String, String> {
        let quote = chars[*at];
        *at += 1;
        let mut out = String::new();
        loop {
            let c = *chars.get(*at).ok_or("unclosed string")?;
            *at += 1;
            match c {
                c if c == quote => return Ok(out),
                '\\' if quote == '"' => {
                    let escaped = *chars.get(*at).ok_or("unclosed string")?;
                    *at += 1;
                    out.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    });
                }
                c => out.push(c),
            }
        }
    };
    let value = match chars.first() {
        Some('"' | '\'') => Value::String(string(&mut at)?),
        // Booleans are kept as their text.
        Some('t' | 'f') if text.trim_end() == "true" || text.trim_end() == "false" => {
            at = text.trim_end().chars().count();
            Value::String(text.trim_end().to_string())
        }
        Some('[') => {
            at += 1;
            let mut items = vec![];
            loop {
                skip_blank(&mut at);
                match chars.get(at) {
                    Some(']') => {
                        at += 1;
                        break;
                    }
                    Some('"' | '\'') => items.push(string(&mut at)?),
                    _ => return Err("arrays hold strings only".into()),
                }
            }
            Value::Array(items)
        }
        _ => return Err(format!("unsupported value `{text}`")),
    };
    skip_blank(&mut at);
    match chars.get(at) {
        None => Ok(value),
        Some(c) => Err(format!("unexpected `{c}` after the value")),
    }
}

// ---------------------------------------------------------------------------------------------
// Probing a tool

enum Found {
    Missing,
    /// Present, but its probe failed or it lacks a required part.
    Failed(String),
    Version(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Installed,
    Missing,
    Broken,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Installed => "installed",
            Status::Missing => "missing",
            Status::Broken => "broken",
        }
    }
}

impl Tool {
    fn required(&self) -> String {
        match self.rule {
            Rule::Any => "any".into(),
            Rule::Exact => self.version.clone(),
            Rule::AtLeast => format!(">= {}", self.version),
            Rule::Major => format!("{}.x", major(&self.version)),
        }
    }

    fn accepts(&self, found: &str) -> bool {
        match self.rule {
            Rule::Any => true,
            Rule::Exact => found == self.version,
            Rule::AtLeast => numbers(found) >= numbers(&self.version),
            Rule::Major => major(found) == major(&self.version),
        }
    }

    fn status(&self, root: &Path) -> (Status, String) {
        match self.probe(root) {
            Found::Missing => (Status::Missing, "-".into()),
            Found::Failed(reason) => (Status::Broken, reason),
            Found::Version(version) if self.accepts(&version) => (Status::Installed, version),
            Found::Version(version) => (Status::Broken, version),
        }
    }

    fn probe(&self, root: &Path) -> Found {
        match self.kind.as_deref() {
            Some("rustup") => rust_toolchain(self),
            Some("cef") => cef_build(),
            Some("chrome") => chrome(),
            Some("git-bash") => match git_bash() {
                Some(path) => version_of(&[&path.to_string_lossy(), "--version"], root),
                None => Found::Missing,
            },
            Some("vswhere") => match &self.requires {
                Some(component) => visual_studio(component),
                None => Found::Failed("no `requires` in the manifest".into()),
            },
            Some("windows-sdk") => windows_sdk(),
            Some("env-dir") => self.env_dir(root),
            Some("cargo-target-dir") => cargo_target_dir(root),
            Some(other) => Found::Failed(format!("unknown probe kind `{other}`")),
            None => self.run_probe(root),
        }
    }

    fn run_probe(&self, root: &Path) -> Found {
        let Some(probe) = &self.probe else {
            return Found::Failed("no probe in the manifest".into());
        };
        let dir = self
            .probe_dir
            .as_ref()
            .map_or(root.to_path_buf(), |dir| root.join(dir));
        version_of(&probe.split_whitespace().collect::<Vec<_>>(), &dir)
    }

    /// The directory a variable names must hold `file`; the version is the probe's, or
    /// `present` without one.
    fn env_dir(&self, root: &Path) -> Found {
        let (Some(variable), Some(file)) = (&self.env, &self.file) else {
            return Found::Failed("`env-dir` needs `env` and `file` in the manifest".into());
        };
        let Some(dir) = env::var_os(variable).filter(|dir| !dir.is_empty()) else {
            // On PATH but not named by the variable the build reads.
            let on_path = self
                .probe
                .as_deref()
                .and_then(|probe| probe.split_whitespace().next())
                .is_some_and(|name| find_program(name).is_some());
            return if on_path {
                Found::Failed(format!("{variable} is not set"))
            } else {
                Found::Missing
            };
        };
        if !Path::new(&dir).join(file).is_file() {
            return Found::Failed(format!("{variable} has no {file}"));
        }
        if self.probe.is_some() {
            self.run_probe(root)
        } else {
            Found::Version("present".into())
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

fn check(root: &Path, manifest: &Manifest, selection: &[String]) -> ExitCode {
    if let Some(name) = selection
        .iter()
        .find(|name| !manifest.is_area(name) && !manifest.tools.iter().any(|t| &t.name == *name))
    {
        eprintln!(
            "windoctor: `{name}` is neither an area nor a tool; see `tooling\\windoctor.ps1 help`"
        );
        return ExitCode::from(2);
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
            let hint = if status == Status::Installed {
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
        .filter(|row| row[3] != Status::Installed.label())
        .count();
    if failing == 0 {
        println!("\nEvery checked tool is installed.");
        ExitCode::SUCCESS
    } else {
        println!(
            "\n{failing} missing or broken. Install one with `tooling\\windoctor.ps1 install <tool>` \
             (`make windoctor-install DEPS=<tool>`), or all with `install all`."
        );
        ExitCode::from(1)
    }
}

fn install(root: &Path, manifest: &Manifest, names: &[String]) -> ExitCode {
    let tools = &manifest.tools;
    if names.is_empty() {
        println!("Nothing installed. Name the tools to install, or `all` for every missing or broken one:");
        for tool in tools {
            println!("  {:<18} {}", tool.name, tool.areas.join(", "));
        }
        return ExitCode::SUCCESS;
    }
    let everything = names.iter().any(|name| name == "all");
    let unknown: Vec<&String> = names
        .iter()
        .filter(|name| *name != "all" && !tools.iter().any(|t| &t.name == *name))
        .collect();
    if !unknown.is_empty() {
        eprintln!(
            "windoctor: unknown tool {unknown:?}; `tooling\\windoctor.ps1 install` lists the names"
        );
        return ExitCode::from(2);
    }
    let mut failed = false;
    for tool in tools
        .iter()
        .filter(|tool| everything || names.contains(&tool.name))
    {
        add_cargo_bin_to_path();
        let (status, found) = tool.status(root);
        if status == Status::Installed {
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
                    Status::Installed => {}
                    Status::Missing => {
                        println!("  Open a new shell so its PATH changes apply, then run the install again.");
                        return ExitCode::from(1);
                    }
                    Status::Broken => {
                        println!(
                            "  It installed {found}, but {} is required. {}",
                            tool.required(),
                            tool.fill(&tool.hint)
                        );
                        return ExitCode::from(1);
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
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn print_areas(manifest: &Manifest) {
    println!("\nAreas ({MANIFEST}):");
    for (area, description) in &manifest.areas {
        let names: Vec<&str> = manifest
            .tools
            .iter()
            .filter(|t| t.areas.contains(area))
            .map(|t| t.name.as_str())
            .collect();
        println!(
            "  {area:<18} {description}\n  {:<18} {}",
            "",
            names.join(", ")
        );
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
fn version_of(command: &[&str], dir: &Path) -> Found {
    let Some(name) = command.first() else {
        return Found::Failed("empty probe".into());
    };
    if find_program(name).is_none() && !Path::new(name).is_file() {
        return Found::Missing;
    }
    let Some(text) = output(command, dir) else {
        return Found::Failed(format!("`{}` fails", command.join(" ")));
    };
    let version = text
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '(' | ','))
        .map(|word| word.strip_prefix('v').unwrap_or(word))
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()));
    match version {
        Some(version) => Found::Version(version.to_string()),
        None => Found::Failed(format!("unrecognised `{}` output", command.join(" "))),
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
fn rust_toolchain(tool: &Tool) -> Found {
    let channel = tool.version.as_str();
    let here = Path::new(".");
    let Some(list) = output(&["rustup", "toolchain", "list"], here) else {
        return Found::Missing;
    };
    let prefix = format!("{channel}-");
    if !list
        .lines()
        .any(|line| line.starts_with(&prefix) || line.split_whitespace().next() == Some(channel))
    {
        return Found::Missing;
    }
    let Some(version) = output(&["rustup", "run", channel, "rustc", "--version"], here) else {
        return Found::Failed(format!("{channel}: rustc --version fails"));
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
        return Found::Failed(format!("{channel} without {}", lacking.join(", ")));
    }
    // A pinned release reports its number; a nightly reports the release it precedes.
    let reported = version.split_whitespace().nth(1).unwrap_or_default();
    Found::Version(if channel.starts_with("nightly") {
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

fn cef_build() -> Found {
    let Some(dir) = cef_directory().filter(|dir| dir.is_dir()) else {
        return Found::Missing;
    };
    let Ok(archive) = fs::read_to_string(dir.join("archive.json")) else {
        return Found::Failed(format!("{} has no archive.json", dir.display()));
    };
    match cef_archive_build(&archive) {
        Some(build) => Found::Version(build.to_string()),
        None => Found::Failed("archive.json names no CEF build".into()),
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
fn chrome() -> Found {
    let candidates: Vec<PathBuf> = match env::var_os("CHROME_PATH").filter(|path| !path.is_empty())
    {
        Some(path) => vec![PathBuf::from(path)],
        None => ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(env::var_os)
            .map(|base| PathBuf::from(base).join(r"Google\Chrome\Application\chrome.exe"))
            .collect(),
    };
    let Some(path) = candidates.into_iter().find(|path| path.is_file()) else {
        return Found::Missing;
    };
    let version = path
        .parent()
        .and_then(|dir| fs::read_dir(dir).ok())
        .and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .find(|name| name.starts_with(|c: char| c.is_ascii_digit()) && name.contains('.'))
        });
    Found::Version(version.unwrap_or_else(|| "present".into()))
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
fn visual_studio(component: &str) -> Found {
    let Some(vswhere) = program_files_x86()
        .map(|dir| dir.join(r"Microsoft Visual Studio\Installer\vswhere.exe"))
        .filter(|path| path.is_file())
    else {
        return Found::Missing;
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
        Some(text) if !text.trim().is_empty() => Found::Version(text.trim().to_string()),
        Some(_) => Found::Missing,
        None => Found::Failed("vswhere fails".into()),
    }
}

/// The newest Windows 10/11 SDK under Windows Kits\10\Include.
fn windows_sdk() -> Found {
    let Some(entries) = program_files_x86()
        .map(|dir| dir.join(r"Windows Kits\10\Include"))
        .and_then(|dir| fs::read_dir(dir).ok())
    else {
        return Found::Missing;
    };
    let names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    match newest_sdk(&names) {
        Some(version) => Found::Version(version.to_string()),
        None => Found::Missing,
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
fn cargo_target_dir(root: &Path) -> Found {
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
        Some(problem) => Found::Failed(problem),
        None => Found::Version(target.into_owned()),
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
#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut shell = Command::new("cmd");
    shell.arg("/C").raw_arg(command);
    shell
}

/// main stops before any install off Windows; this keeps the tests building there.
#[cfg(not(windows))]
fn shell(_command: &str) -> Command {
    unreachable!("windoctor installs on Windows only")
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
    fn parses_the_manifest_subset() {
        let text = "[areas]\ncore = \"every area\" # trailing\n\n[tools.x]\nversion = '1.2'\ninstall = \"winget install x\"\nareas = [\n  \"core\", # one\n  'b',\n]\nloose = true\n";
        let tables = parse_toml(text).unwrap();
        let names: Vec<&str> = tables.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["areas", "tools.x"]);
        assert!(
            matches!(&tables[1].1[1], (key, Value::String(v)) if key == "install" && v == "winget install x")
        );
        assert!(matches!(&tables[1].1[2].1, Value::Array(areas) if areas == &["core", "b"]));
        assert!(matches!(&tables[1].1[3].1, Value::String(v) if v == "true"));
        assert!(parse_toml("[t]\nkey = 1\n").is_err());
        assert!(parse_toml("[t]\nkey = 'a'\nkey = 'b'\n").is_err());
        assert!(parse_toml("[t]\n[t]\n").is_err());
        assert!(parse_toml("[t])\n").is_err());
        assert!(parse_toml("[[c]]\n").is_err());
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
