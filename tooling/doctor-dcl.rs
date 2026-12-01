#!/usr/bin/env rust-script
//! The repository's dependency doctor. It reads the tool versions from `tooling/versions.toml`
//! alone, checks the machine against them, installs missing tools after a confirmation, and
//! checks that the copies of those versions elsewhere in the tree agree with the manifest.
//!
//! Run it through `tooling/doctor-dcl.sh` (or `tooling/doctor-dcl.ps1`), which installs
//! rust-script first when it is missing, or with `make doctor`. It uses only the standard
//! library, so CI compiles it with `rustc` alone.
//!
//! ```cargo
//! [package]
//! edition = "2021"
//! ```

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const MANIFEST: &str = "tooling/versions.toml";

const HELP: &str = "\
doctor-dcl: check and install the tools this repository builds and tests with, at the versions
tooling/versions.toml pins.

Usage:
  tooling/doctor-dcl.sh check [<area>|<tool>]...
  tooling/doctor-dcl.sh install [<tool>...|all]
  tooling/doctor-dcl.sh pins
  tooling/doctor-dcl.sh help
  (PowerShell: tooling/doctor-dcl.ps1 with the same arguments; under the default execution
  policy, powershell -ExecutionPolicy Bypass -File tooling/doctor-dcl.ps1 ...)

Make targets:
  make doctor                        check every tool
  make doctor-install DEPS=\"a b\"     install the named tools
  make doctor-install DEPS=all       install every missing or broken tool
  make doctor-install                list the tool names, install nothing
  make doctor-pins                   check the copies of the pinned versions

Commands:
  check     Print each tool's required version, the version found, its status and how to
            install it. With areas or tool names, check only those; an area includes the core
            tools. Exits 1 when a checked tool is missing or broken.
  install   Install the named tools; `all` installs every missing or broken one; with no
            argument, list the names and install nothing. Each install prints its exact
            command and runs it only after you answer yes.
  pins      Read every copy of a pinned version that the manifest's [[copies]] list names
            (workflows, the justfile, build scripts, package.json packageManager,
            rust-toolchain files, .node-version and .nvmrc) and exit 1 when one differs from
            the manifest or a listed copy is gone.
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
    let Some(root) = root else {
        eprintln!("doctor-dcl: cannot find the repository root; run it from inside the checkout");
        return ExitCode::from(2);
    };
    let manifest = match Manifest::load(&root) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("doctor-dcl: {MANIFEST}: {error}");
            return ExitCode::from(2);
        }
    };
    match command {
        "check" => check(&root, &manifest, rest),
        "install" => install(&root, &manifest, rest),
        "pins" => pins(&root, &manifest),
        other => {
            eprintln!("doctor-dcl: unknown command `{other}`\n");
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
    copies: Vec<Copy>,
}

struct Tool {
    name: String,
    areas: Vec<String>,
    version: String,
    rule: Rule,
    probe: Option<String>,
    probe_windows: Option<String>,
    probe_dir: Option<String>,
    kind: Option<String>,
    os: Vec<String>,
    install: BTreeMap<String, String>,
    hint: String,
    components: Vec<String>,
    targets: Vec<String>,
    packages: Vec<String>,
    modules: Vec<String>,
}

struct Copy {
    tools: Vec<String>,
    files: Vec<String>,
    exclude: Vec<String>,
    pattern: String,
    /// `suffix`: the copy holds the end of the version (`2026-04-15` of `nightly-2026-04-15`).
    part: Option<String>,
    /// The character the copy writes between the version's parts instead of '.'.
    separator: Option<String>,
    /// Skips the places the leading text appears without a version after it.
    loose: bool,
}

impl Copy {
    /// Whether the copy's `value` writes `version`. Only a tool compared by major version or
    /// as a minimum may be written shorter (24 for 24.16.0); an exact pin is written whole.
    fn agrees(&self, value: &str, version: &str, exact: bool) -> bool {
        let value = match &self.separator {
            Some(separator) => value.replace(separator.as_str(), "."),
            None => value.to_string(),
        };
        match self.part.as_deref() {
            // The version after its first '-' or '+', whole.
            Some("suffix") => version
                .split_once(['-', '+'])
                .is_some_and(|(_, suffix)| suffix == value),
            _ if exact => value == version,
            _ => agrees(&value, version),
        }
    }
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
            copies: vec![],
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
            } else if header == "[copies]" {
                manifest.copies.push(Copy {
                    tools: list("tools")?,
                    files: list("files")?,
                    exclude: list("exclude")?,
                    pattern: string("pattern")?.ok_or("a [[copies]] entry has no pattern")?,
                    part: string("part")?,
                    separator: string("separator")?,
                    loose: string("loose")?.is_some_and(|value| value == "true"),
                });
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
                let install = entries
                    .iter()
                    .filter_map(|(key, value)| match (key.strip_prefix("install."), value) {
                        (Some(os), Value::String(command)) => {
                            Some((os.to_string(), command.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                manifest.tools.push(Tool {
                    name: name.to_string(),
                    areas: list("areas")?,
                    version,
                    rule,
                    probe: string("probe")?,
                    probe_windows: string("probe_windows")?,
                    probe_dir: string("probe_dir")?,
                    kind: string("kind")?,
                    os: list("os")?,
                    install,
                    hint: string("hint")?.unwrap_or_default(),
                    components: list("components")?,
                    targets: list("targets")?,
                    packages: list("packages")?,
                    modules: list("modules")?,
                });
            } else {
                return Err(format!("unknown table [{header}]"));
            }
        }
        for copy in &manifest.copies {
            if let Some(tool) = copy
                .tools
                .iter()
                .find(|name| !manifest.tools.iter().any(|t| &t.name == *name))
            {
                return Err(format!(
                    "a [[copies]] entry names the unknown tool `{tool}`"
                ));
            }
        }
        Ok(manifest)
    }

    /// The tools this platform needs, in manifest order.
    fn here(&self) -> Vec<&Tool> {
        self.tools
            .iter()
            .filter(|tool| tool.os.is_empty() || tool.os.iter().any(|os| os == env::consts::OS))
            .collect()
    }

    fn is_area(&self, name: &str) -> bool {
        self.areas.iter().any(|(area, _)| area == name)
    }
}

enum Value {
    String(String),
    Array(Vec<String>),
}

/// The TOML subset the manifest uses: `[table]` and `[[array]]` headers (an array table's
/// header is kept as `[name]`), bare or dotted keys, basic and literal strings, booleans (kept
/// as their text), and arrays of strings that may span lines.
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
            // A header holds nothing after its bracket but a comment, and a [table] is defined
            // once; only an [[array]] table repeats.
            let (array, rest) = match line.strip_prefix("[[") {
                Some(rest) => (true, rest.split_once("]]")),
                None => (
                    false,
                    line.strip_prefix('[').and_then(|rest| rest.split_once(']')),
                ),
            };
            let Some((name, trailing)) = rest else {
                return Err(at("unclosed table header".into()));
            };
            let trailing = trailing.trim();
            if !trailing.is_empty() && !trailing.starts_with('#') {
                return Err(at(format!(
                    "unexpected `{trailing}` after the table header"
                )));
            }
            let name = if array {
                format!("[{}]", name.trim())
            } else {
                name.trim().to_string()
            };
            if !array && tables.iter().any(|(existing, _)| *existing == name) {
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
            Some("pkg-config") => pkg_config(&self.modules),
            Some("git-bash") => match git_bash() {
                Some(path) => version_of(&[&path.to_string_lossy(), "--version"], root),
                None => Found::Missing,
            },
            Some(other) => Found::Failed(format!("unknown probe kind `{other}`")),
            None => {
                let windows = env::consts::OS == "windows";
                let probe = self
                    .probe_windows
                    .as_ref()
                    .filter(|_| windows)
                    .or(self.probe.as_ref());
                let Some(probe) = probe else {
                    return Found::Failed("no probe in the manifest".into());
                };
                let dir = self
                    .probe_dir
                    .as_ref()
                    .map_or(root.to_path_buf(), |dir| root.join(dir));
                version_of(&probe.split_whitespace().collect::<Vec<_>>(), &dir)
            }
        }
    }

    /// The install command for this platform, with its placeholders filled. None when there is
    /// none, or when the CEF directory it would name holds a character a shell reads.
    fn install_command(&self) -> Option<String> {
        let command = self
            .install
            .get(env::consts::OS)
            .or(self.install.get("any"))?;
        let cef_dir = cef_directory()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        if command.contains("{cef_dir}") && cef_dir.contains(['"', '\'', '$', '`', '%', '!', '\n'])
        {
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
            .replace("{packages}", &self.packages.join(" "))
            .replace("{cef_dir}", &cef_dir)
    }

    fn hint_text(&self) -> String {
        self.install_command()
            .unwrap_or_else(|| self.fill(&self.hint))
    }
}

// ---------------------------------------------------------------------------------------------
// Commands

/// Inside a Nix development shell the flake supplies the tools, so its versions, not the
/// manifest's installs, decide what is found.
fn in_nix_shell() -> bool {
    env::var_os("IN_NIX_SHELL").is_some()
}

fn check(root: &Path, manifest: &Manifest, selection: &[String]) -> ExitCode {
    let here = manifest.here();
    if in_nix_shell() {
        println!("Inside a Nix shell: its flake supplies these tools; leave the shell to check this machine's.\n");
    }
    if let Some(name) = selection
        .iter()
        .find(|name| !manifest.is_area(name) && !here.iter().any(|t| &t.name == *name))
    {
        eprintln!("doctor-dcl: `{name}` is neither an area nor a tool here; see `tooling/doctor-dcl.sh help`");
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
    let rows: Vec<[String; 5]> = here
        .into_iter()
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
            "\n{failing} missing or broken. Install one with `tooling/doctor-dcl.sh install <tool>` \
             (`make doctor-install DEPS=<tool>`), or all with `install all`."
        );
        ExitCode::from(1)
    }
}

fn install(root: &Path, manifest: &Manifest, names: &[String]) -> ExitCode {
    let here = manifest.here();
    if names.is_empty() {
        println!("Nothing installed. Name the tools to install, or `all` for every missing or broken one:");
        for tool in &here {
            println!("  {:<18} {}", tool.name, tool.areas.join(", "));
        }
        return ExitCode::SUCCESS;
    }
    if in_nix_shell() {
        eprintln!("doctor-dcl: inside a Nix shell the flake supplies the tools; leave the shell to install on this machine");
        return ExitCode::from(2);
    }
    let everything = names.iter().any(|name| name == "all");
    let unknown: Vec<&String> = names
        .iter()
        .filter(|name| *name != "all" && !here.iter().any(|t| &t.name == *name))
        .collect();
    if !unknown.is_empty() {
        eprintln!(
            "doctor-dcl: unknown tool {unknown:?}; `tooling/doctor-dcl.sh install` lists the names"
        );
        return ExitCode::from(2);
    }
    let mut failed = false;
    for tool in here
        .into_iter()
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
            println!(
                "  No install command on this platform. {}",
                tool.fill(&tool.hint)
            );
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

fn pins(root: &Path, manifest: &Manifest) -> ExitCode {
    let Some(listing) = output(&["git", "ls-files", "-z"], root) else {
        eprintln!("doctor-dcl: `git ls-files` fails; run pins inside the checkout");
        return ExitCode::from(2);
    };
    let tracked: Vec<&str> = listing
        .split('\0')
        .filter(|path| !path.is_empty())
        .collect();
    let mut problems = vec![];
    let mut agreeing = 0;
    for copy in &manifest.copies {
        let tools: Vec<&Tool> = manifest
            .tools
            .iter()
            .filter(|tool| copy.tools.contains(&tool.name))
            .collect();
        let pinned = tools
            .iter()
            .map(|tool| tool.version.as_str())
            .collect::<Vec<_>>()
            .join(" or ");
        let pattern = copy.pattern.escape_debug();
        if !copy.pattern.contains("{version}") {
            problems.push(format!("the pattern `{pattern}` has no {{version}}"));
            continue;
        }
        let mut found_in: BTreeMap<&str, usize> = BTreeMap::new();
        for path in tracked.iter().filter(|path| {
            copy.files.iter().any(|glob| glob_match(glob, path))
                && !copy.exclude.iter().any(|glob| glob_match(glob, path))
        }) {
            let Ok(text) = fs::read_to_string(root.join(path)) else {
                continue;
            };
            let text = text.replace("\r\n", "\n");
            for (offset, value) in occurrences(&text, &copy.pattern) {
                if value.is_none() && copy.loose {
                    continue;
                }
                *found_in.entry(path).or_default() += 1;
                let line = text[..offset].matches('\n').count() + 1;
                match value {
                    Some(value)
                        if tools.iter().any(|tool| {
                            copy.agrees(
                                &value,
                                &tool.version,
                                matches!(tool.rule, Rule::Exact | Rule::Any),
                            )
                        }) =>
                    {
                        agreeing += 1
                    }
                    Some(value) => {
                        problems.push(format!(
                            "{path}:{line}: `{value}`; {MANIFEST} pins {pinned}"
                        ));
                    }
                    None => problems.push(format!(
                        "{path}:{line}: no version where `{pattern}` expects one"
                    )),
                }
            }
        }
        // Each file or glob the entry names has to keep at least one copy.
        let lost: Vec<&str> = copy
            .files
            .iter()
            .filter(|glob| !found_in.keys().any(|path| glob_match(glob, path)))
            .map(String::as_str)
            .collect();
        if !lost.is_empty() {
            problems.push(format!(
                "no copy of {} matches `{pattern}` in {}; update [[copies]] in {MANIFEST}",
                copy.tools.join(", "),
                lost.join(", ")
            ));
        }
    }
    if problems.is_empty() {
        println!("{agreeing} copies of the pinned versions agree with {MANIFEST}.");
        ExitCode::SUCCESS
    } else {
        for problem in &problems {
            println!("{problem}");
        }
        println!(
            "\n{} disagree with {MANIFEST}. Change a version in the manifest and every copy together.",
            problems.len()
        );
        ExitCode::from(1)
    }
}

/// Each occurrence of the pattern's text before `{version}`, with the version found there, or
/// None when none fits. A pattern starting with `^` matches only at the start of a line, after
/// its indentation and an optional YAML list dash. One quote right after the leading text is skipped. With no text after
/// `{version}`, the version ends at the first character outside letters, digits, '.', '_' and
/// '-', without a trailing '.', '_' or '-'; otherwise it is the shortest run of those
/// characters and '+' that the text after follows. With no leading text, the pattern matches
/// the start of the file only.
fn occurrences(text: &str, pattern: &str) -> Vec<(usize, Option<String>)> {
    let (anchored, pattern) = match pattern.strip_prefix('^') {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    let (before, after) = pattern.split_once("{version}").unwrap_or((pattern, ""));
    let starts: Vec<usize> = if before.is_empty() {
        vec![0]
    } else {
        text.match_indices(before)
            .filter(|(at, _)| {
                !anchored
                    || text[..*at].rsplit('\n').next().is_some_and(|indent| {
                        let indent = indent.trim_start();
                        indent.strip_prefix('-').unwrap_or(indent).trim().is_empty()
                    })
            })
            .map(|(at, _)| at + before.len())
            .collect()
    };
    let in_version = |c: char| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || (c == '+' && !after.is_empty())
    };
    let mut found = vec![];
    for start in starts {
        let mut rest = &text[start..];
        if !before.ends_with(['"', '\'']) {
            rest = rest.strip_prefix(['"', '\'']).unwrap_or(rest);
        }
        let end = rest.find(|c: char| !in_version(c)).unwrap_or(rest.len());
        let version = if after.is_empty() {
            Some(rest[..end].trim_end_matches(['.', '_', '-']))
        } else {
            (1..=end)
                .find(|&at| rest.is_char_boundary(at) && rest[at..].starts_with(after))
                .map(|at| &rest[..at])
        };
        found.push((
            start,
            version
                .filter(|version| !version.is_empty())
                .map(str::to_string),
        ));
    }
    found
}

/// Equal, or one extends the other by dotted parts (24 and 24.16.0).
fn agrees(copy: &str, version: &str) -> bool {
    copy == version
        || copy.starts_with(&format!("{version}."))
        || version.starts_with(&format!("{copy}."))
}

/// `*` matches within a path segment, `**` any number of segments.
fn glob_match(glob: &str, path: &str) -> bool {
    fn segments(glob: &[&str], path: &[&str]) -> bool {
        match (glob.first(), path.first()) {
            (None, None) => true,
            (Some(&"**"), _) => {
                segments(&glob[1..], path) || (!path.is_empty() && segments(glob, &path[1..]))
            }
            (Some(pattern), Some(name)) => {
                wildcard(pattern, name) && segments(&glob[1..], &path[1..])
            }
            _ => false,
        }
    }
    fn wildcard(pattern: &str, name: &str) -> bool {
        match pattern.split_once('*') {
            None => pattern == name,
            Some((head, tail)) => {
                name.starts_with(head)
                    && (head.len()..=name.len())
                        .any(|at| name.is_char_boundary(at) && wildcard(tail, &name[at..]))
            }
        }
    }
    segments(
        &glob.split('/').collect::<Vec<_>>(),
        &path.split('/').collect::<Vec<_>>(),
    )
}

fn print_areas(manifest: &Manifest) {
    println!("\nAreas ({MANIFEST}):");
    let here = manifest.here();
    for (area, description) in &manifest.areas {
        let names: Vec<&str> = here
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
    home().map(|home| home.join(".local/share/cef"))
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

/// Every module through pkg-config, which the -sys crates that link them build with.
fn pkg_config(modules: &[String]) -> Found {
    if find_program("pkg-config").is_none() {
        return Found::Missing;
    }
    let missing: Vec<&str> = modules
        .iter()
        .filter(|module| output(&["pkg-config", "--exists", module], Path::new(".")).is_none())
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        Found::Version(modules.join(" "))
    } else {
        Found::Failed(format!("pkg-config finds no {}", missing.join(", ")))
    }
}

fn chrome() -> Found {
    let candidates: Vec<PathBuf> = match env::var_os("CHROME_PATH").filter(|path| !path.is_empty())
    {
        Some(path) => vec![PathBuf::from(path)],
        None => match env::consts::OS {
            "macos" => vec![PathBuf::from(
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            )],
            "windows" => ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
                .iter()
                .filter_map(env::var_os)
                .map(|base| PathBuf::from(base).join("Google/Chrome/Application/chrome.exe"))
                .collect(),
            _ => ["google-chrome", "google-chrome-stable"]
                .iter()
                .filter_map(|name| find_program(name))
                .collect(),
        },
    };
    let Some(path) = candidates.into_iter().find(|path| path.is_file()) else {
        return Found::Missing;
    };
    // chrome.exe prints no version; its folder holds one directory named after it.
    if env::consts::OS == "windows" {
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
        return Found::Version(version.unwrap_or_else(|| "present".into()));
    }
    version_of(&[&path.to_string_lossy(), "--version"], Path::new("."))
}

/// Git for Windows' bash: `bash` on a Windows PATH is often WSL's launcher, so it is found
/// beside Git instead (as apps/bevy-explorer/build-web.py finds it).
fn git_bash() -> Option<PathBuf> {
    let exec_path = output(&["git", "--exec-path"], Path::new("."))?;
    Path::new(exec_path.trim())
        .ancestors()
        .map(|dir| dir.join("bin/bash.exe"))
        .find(|path| path.is_file())
}

// ---------------------------------------------------------------------------------------------
// Platform helpers

/// The repository root: DCL_ONE_ROOT from the wrappers, else the parent of this script's folder,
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

/// The platform shell running `command` as written: sh, or cmd.exe, which gets the line
/// unescaped because it does not read `\"` escapes.
fn shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut shell = Command::new("cmd");
        shell.arg("/C").raw_arg(command);
        shell
    }
    #[cfg(not(windows))]
    {
        let mut shell = Command::new("sh");
        shell.arg("-c").arg(command);
        shell
    }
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
    env::var_os(if env::consts::OS == "windows" {
        "USERPROFILE"
    } else {
        "HOME"
    })
    .map(PathBuf::from)
}

/// A program on PATH, with Windows' executable extensions (pnpm is pnpm.cmd there).
fn find_program(name: &str) -> Option<PathBuf> {
    let extensions: Vec<String> = if env::consts::OS == "windows" {
        let pathext = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        // Only the executable extensions: npm and corepack put extensionless sh shims beside
        // their .cmd files, and Windows cannot start those.
        let extensions: Vec<String> = pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        if extensions
            .iter()
            .any(|extension| name.to_ascii_lowercase().ends_with(extension.as_str()))
        {
            vec![String::new()]
        } else {
            extensions
        }
    } else {
        vec![String::new()]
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
        let text = "[areas]\ncore = \"every area\" # trailing\n\n[tools.x]\nversion = '1.2'\ninstall.macos = \"brew install x\"\n\n[[copies]]\nfiles = [\n  \"a/*.yml\", # one\n  'b',\n]\npattern = \"name = \\\"x\\\"\\nversion = {version}\"\n";
        let tables = parse_toml(text).unwrap();
        let names: Vec<&str> = tables.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["areas", "tools.x", "[copies]"]);
        assert!(
            matches!(&tables[1].1[1], (key, Value::String(v)) if key == "install.macos" && v == "brew install x")
        );
        assert!(matches!(&tables[2].1[0].1, Value::Array(files) if files == &["a/*.yml", "b"]));
        assert!(
            matches!(&tables[2].1[1].1, Value::String(p) if p == "name = \"x\"\nversion = {version}")
        );
        assert!(parse_toml("[t]\nkey = 1\n").is_err());
        assert!(parse_toml("[t]\nkey = 'a'\nkey = 'b'\n").is_err());
        assert!(parse_toml("[t]\n[t]\n").is_err());
        assert!(parse_toml("[t])\n").is_err());
        assert!(parse_toml("[[c]]\n[[c]] # again\n").is_ok());
    }

    #[test]
    fn finds_each_copy_of_a_version() {
        let found = |text: &str, pattern: &str| {
            occurrences(text, pattern)
                .into_iter()
                .map(|(_, version)| version)
                .collect::<Vec<_>>()
        };
        let some = |version: &str| Some(version.to_string());
        let workflow = "  # the build's toolchain: shared memory\n  toolchain: 1.99.1\n  toolchain: nightly-2026-04-15\n";
        assert_eq!(
            found(workflow, "^toolchain: {version}"),
            [some("1.99.1"), some("nightly-2026-04-15")]
        );
        assert_eq!(
            found("  toolchain: 1.98.0 # older\n", "^toolchain: {version}"),
            [some("1.98.0")]
        );
        assert_eq!(
            found("  - toolchain: 1.97.0\n", "^toolchain: {version}"),
            [some("1.97.0")]
        );
        assert!(found("  # toolchain: 1.97.0\n", "^toolchain: {version}").is_empty());
        assert_eq!(
            found("  toolchain: '1.97.0'\n", "^toolchain: {version}"),
            [some("1.97.0")]
        );
        assert_eq!(
            found("python-version: \"3.10\"\n", "python-version: {version}"),
            [some("3.10")]
        );
        assert_eq!(
            found(
                "node-version: ${{ matrix.node }}\n",
                "node-version: {version}"
            ),
            [None]
        );
        assert_eq!(
            found(
                "\"packageManager\": \"pnpm@12.21.0+sha512.abc\"",
                "\"packageManager\": \"pnpm@{version}"
            ),
            [some("12.21.0")]
        );
        let cef = "BUILD = '139.0.40+g465474a+chromium-139.0.7258.139'";
        assert_eq!(
            found(cef, "BUILD = '{version}'"),
            [some("139.0.40+g465474a+chromium-139.0.7258.139")]
        );
        assert_eq!(found("BUILD = '139.0.40\n", "BUILD = '{version}'"), [None]);
        assert_eq!(
            found("need Node 24. Scenes", "need Node {version}"),
            [some("24")]
        );
        assert_eq!(
            found("need Node 24.9.0. Scenes", "need Node {version}"),
            [some("24.9.0")]
        );
        assert_eq!(
            found("Python 3.12+, Rust", "Python {version}"),
            [some("3.12")]
        );
        assert_eq!(found("24.16.0\n", "{version}"), [some("24.16.0")]);
    }

    #[test]
    fn compares_partial_copies() {
        let copy = |part: Option<&str>, separator: Option<&str>| Copy {
            tools: vec![],
            files: vec![],
            exclude: vec![],
            pattern: String::new(),
            part: part.map(str::to_string),
            separator: separator.map(str::to_string),
            loose: false,
        };
        assert!(copy(Some("suffix"), None).agrees("2026-04-15", "nightly-2026-04-15", true));
        assert!(!copy(Some("suffix"), None).agrees("2026-05-01", "nightly-2026-04-15", true));
        assert!(!copy(Some("suffix"), None).agrees("04-15", "nightly-2026-04-15", true));
        assert!(!copy(Some("suffix"), None).agrees(
            "chromium-139.0.7258.139",
            "139.0.40+g465474a+chromium-139.0.7258.139",
            true
        ));
        assert!(copy(Some("suffix"), None).agrees(
            "g465474a+chromium-139.0.7258.139",
            "139.0.40+g465474a+chromium-139.0.7258.139",
            true
        ));
        assert!(copy(None, Some("_")).agrees("0_2_114", "0.2.114", true));
        assert!(!copy(None, Some("_")).agrees("0_2_113", "0.2.114", true));
        // An exact pin is written whole; a major or minimum pin may be written shorter.
        assert!(!copy(None, None).agrees("1.99", "1.99.1", true));
        assert!(!copy(None, None).agrees("12", "12.21.0", true));
        assert!(copy(None, None).agrees("24", "24.16.0", false));
    }

    #[test]
    fn compares_versions() {
        assert!(agrees("24", "24.16.0") && agrees("24.16.0", "24") && agrees("1.99.1", "1.99.1"));
        assert!(
            !agrees("22", "24.16.0")
                && !agrees("1.99", "1.9")
                && !agrees("nightly-2026-05-01", "nightly-2026-04-15")
        );
        assert_eq!(numbers("3.14.5"), [3, 14, 5]);
        assert_eq!(major("v24.1.0"), 24);
    }

    #[test]
    fn reads_the_cef_build() {
        let archive = r#"{"type": "minimal", "name": "cef_binary_139.0.40+g465474a+chromium-139.0.7258.139_macosarm64_minimal.tar.bz2"}"#;
        assert_eq!(
            cef_archive_build(archive),
            Some("139.0.40+g465474a+chromium-139.0.7258.139")
        );
        assert_eq!(cef_archive_build("{}"), None);
        let nix = r#"{"name":"cef_binary_139.0.40+g465474a+chromium-139.0.7258.139_linux64_minimal.tar.bz2","type":"minimal"}"#;
        assert_eq!(
            cef_archive_build(nix),
            Some("139.0.40+g465474a+chromium-139.0.7258.139")
        );
    }

    #[test]
    fn matches_globs() {
        assert!(glob_match(
            ".github/workflows/*.yml",
            ".github/workflows/structure.yml"
        ));
        assert!(!glob_match(
            ".github/workflows/*.yml",
            ".github/workflows/x/structure.yml"
        ));
        assert!(glob_match("**/package.json", "package.json"));
        assert!(glob_match("**/package.json", "apps/ui3/package.json"));
        assert!(glob_match(
            "**/fixtures/**",
            "library/ui/figma/test/fixtures/library/package.json"
        ));
        assert!(!glob_match("**/Makefile", "apps/Makefile.inc"));
    }

    #[test]
    fn the_manifest_loads() {
        let root = repository_root().expect("run the tests inside the checkout");
        let manifest = Manifest::load(&root).unwrap();
        assert!(manifest
            .tools
            .iter()
            .all(|tool| tool.areas.iter().all(|area| manifest.is_area(area))));
    }
}
