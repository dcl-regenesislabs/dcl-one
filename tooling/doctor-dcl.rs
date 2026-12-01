#!/usr/bin/env rust-script
//! The repository's dependency doctor: checks the tools a build or test needs against the pins
//! the repository already keeps, and installs the missing ones after a confirmation.
//!
//! Run it through `tooling/doctor-dcl.sh` (or `tooling/doctor-dcl.ps1`), which installs
//! rust-script first when it is missing, or with `make doctor`.
//!
//! Every required version is read at run time from the file that pins it; this script holds no
//! version numbers of its own.

use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const AREAS: &[(&str, &str)] = &[
    ("core", "every area: Git, Python, Node, pnpm, rustup"),
    ("catalyst", "the backend workspace (services/catalyst)"),
    (
        "explorer-native",
        "the native Explorer (just native-debug, desktop packaging)",
    ),
    (
        "explorer-web",
        "the web Explorer (just wasm, make bevy-web)",
    ),
    (
        "e2e",
        "the Explorer end-to-end suite (apps/bevy-explorer/e2e)",
    ),
];

const HELP: &str = "\
doctor-dcl: check and install the tools this repository builds and tests with.

Usage:
  tooling/doctor-dcl.sh check [<area>|<dependency>]...
  tooling/doctor-dcl.sh install [<dependency>...|all]
  tooling/doctor-dcl.sh help
  (PowerShell: tooling/doctor-dcl.ps1 with the same arguments)

Make targets:
  make doctor                        check every dependency
  make doctor-install DEPS=\"a b\"     install the named dependencies
  make doctor-install DEPS=all       install every missing or broken dependency
  make doctor-install                list the dependency names, install nothing

Commands:
  check     Print each dependency's required version (read from the file that pins it), the
            version found, its status and how to install it. With areas or dependency names,
            check only those; an area includes the core dependencies. Exits 1 when a checked
            dependency is missing or broken.
  install   Install the named dependencies; `all` installs every missing or broken one; with no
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
        if let Some(root) = &root {
            print_areas(root);
        }
        return ExitCode::SUCCESS;
    }
    let Some(root) = root else {
        eprintln!("doctor-dcl: cannot find the repository root; run it from inside the checkout");
        return ExitCode::from(2);
    };
    match command {
        "check" => check(&root, rest),
        "install" => install(&root, rest),
        other => {
            eprintln!("doctor-dcl: unknown command `{other}`\n");
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Model

/// How a found version is compared with the pin.
#[derive(Clone)]
enum Rule {
    /// Any version; presence is enough.
    Any,
    /// The same version string.
    Exact(String),
    /// The same numeric version or a later one.
    AtLeast(String),
    /// The same major version.
    Major(String),
}

impl Rule {
    fn describe(&self) -> String {
        match self {
            Rule::Any => "any".into(),
            Rule::Exact(version) => version.clone(),
            Rule::AtLeast(version) => format!(">= {version}"),
            Rule::Major(version) => format!("{}.x", major(version)),
        }
    }

    fn accepts(&self, found: &str) -> bool {
        match self {
            Rule::Any => true,
            Rule::Exact(version) => found == version,
            Rule::AtLeast(version) => numbers(found) >= numbers(version),
            Rule::Major(version) => major(found) == major(version),
        }
    }
}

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

struct Dependency {
    name: &'static str,
    areas: &'static [&'static str],
    /// The pin and the file it comes from, or why the pin could not be read.
    rule: Result<(Rule, String), String>,
    probe: Box<dyn Fn() -> Found>,
    /// The exact command `install` runs, when one exists for this platform.
    install: Option<Vec<String>>,
    /// Shown when there is no command, or beside it.
    hint: String,
}

struct Report {
    status: Status,
    required: String,
    source: String,
    found: String,
}

impl Dependency {
    fn report(&self) -> Report {
        let (rule, required, source) = match &self.rule {
            Ok((rule, source)) => (Some(rule), rule.describe(), source.clone()),
            Err(error) => (None, "unreadable".to_string(), error.clone()),
        };
        let (status, found) = match (self.probe)() {
            Found::Missing => (Status::Missing, "-".to_string()),
            Found::Failed(reason) => (Status::Broken, reason),
            Found::Version(version) => match rule {
                Some(rule) if rule.accepts(&version) => (Status::Installed, version),
                _ => (Status::Broken, version),
            },
        };
        Report {
            status,
            required,
            source,
            found,
        }
    }

    fn hint_text(&self) -> String {
        match &self.install {
            Some(command) => render(command),
            None => self.hint.clone(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Commands

fn check(root: &Path, selection: &[String]) -> ExitCode {
    let all = dependencies(root);
    let chosen = match select(&all, selection) {
        Ok(chosen) => chosen,
        Err(code) => return code,
    };
    let rows: Vec<[String; 6]> = chosen
        .iter()
        .map(|dependency| {
            let report = dependency.report();
            let hint = if report.status == Status::Installed {
                String::new()
            } else {
                dependency.hint_text()
            };
            [
                dependency.name.to_string(),
                report.required,
                report.found,
                report.status.label().to_string(),
                report.source,
                hint,
            ]
        })
        .collect();
    print_table(
        &[
            "dependency",
            "required",
            "found",
            "status",
            "pinned in",
            "install",
        ],
        &rows,
    );
    let failing = rows
        .iter()
        .filter(|row| row[3] != Status::Installed.label())
        .count();
    if failing == 0 {
        println!("\nEvery checked dependency is installed.");
        ExitCode::SUCCESS
    } else {
        println!(
            "\n{failing} missing or broken. Install one with `tooling/doctor-dcl.sh install <dependency>` \
             (`make doctor-install DEPS=<dependency>`), or all with `install all`."
        );
        ExitCode::from(1)
    }
}

fn install(root: &Path, names: &[String]) -> ExitCode {
    let all = dependencies(root);
    if names.is_empty() {
        println!("Nothing installed. Name the dependencies to install, or `all` for every missing or broken one:");
        for dependency in &all {
            println!("  {:<18} {}", dependency.name, dependency.areas.join(", "));
        }
        return ExitCode::SUCCESS;
    }
    let everything = names.iter().any(|name| name == "all");
    let chosen: Vec<&Dependency> = if everything {
        all.iter().collect()
    } else {
        let unknown: Vec<&String> = names
            .iter()
            .filter(|name| !all.iter().any(|d| d.name == name.as_str()))
            .collect();
        if !unknown.is_empty() {
            eprintln!("doctor-dcl: unknown dependency {unknown:?}; `tooling/doctor-dcl.sh install` lists the names");
            return ExitCode::from(2);
        }
        all.iter()
            .filter(|d| names.iter().any(|name| name == d.name))
            .collect()
    };
    let mut failed = false;
    for dependency in chosen {
        let report = dependency.report();
        if report.status == Status::Installed {
            if !everything {
                println!("{}: already installed ({})", dependency.name, report.found);
            }
            continue;
        }
        println!(
            "\n{}: {} (required {} by {}, found {})",
            dependency.name,
            report.status.label(),
            report.required,
            report.source,
            report.found
        );
        let Some(command) = &dependency.install else {
            println!("  No install command on this platform. {}", dependency.hint);
            failed = true;
            continue;
        };
        if !dependency.hint.is_empty() {
            println!("  Note: {}", dependency.hint);
        }
        println!("  Command: {}", render(command));
        if !confirm("  Run it?") {
            println!("  Skipped.");
            failed = true;
            continue;
        }
        let status = Command::new(program(&command[0]))
            .args(&command[1..])
            .current_dir(root)
            .status();
        match status {
            Ok(status) if status.success() => {
                let after = dependency.report();
                println!(
                    "  {}: {} ({})",
                    dependency.name,
                    after.status.label(),
                    after.found
                );
                if after.status != Status::Installed {
                    println!("  A new shell may be needed for PATH changes to apply.");
                    failed = true;
                }
            }
            Ok(status) => {
                println!("  The command failed: {status}");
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

fn select<'a>(
    all: &'a [Dependency],
    selection: &[String],
) -> Result<Vec<&'a Dependency>, ExitCode> {
    if selection.is_empty() {
        return Ok(all.iter().collect());
    }
    for name in selection {
        let known = AREAS.iter().any(|(area, _)| area == name)
            || all.iter().any(|d| d.name == name.as_str());
        if !known {
            eprintln!("doctor-dcl: `{name}` is neither an area nor a dependency; see `tooling/doctor-dcl.sh help`");
            return Err(ExitCode::from(2));
        }
    }
    Ok(all
        .iter()
        .filter(|d| {
            selection.iter().any(|name| {
                name == d.name
                    || d.areas.contains(&name.as_str())
                    || (d.areas.contains(&"core") && AREAS.iter().any(|(area, _)| area == name))
            })
        })
        .collect())
}

fn print_areas(root: &Path) {
    println!("\nAreas:");
    let all = dependencies(root);
    for (area, description) in AREAS {
        let names: Vec<&str> = all
            .iter()
            .filter(|d| d.areas.contains(area))
            .map(|d| d.name)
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
// The dependencies, in install order (a dependency's installer comes before the ones that use it)

fn dependencies(root: &Path) -> Vec<Dependency> {
    let os = env::consts::OS;
    let readme = "README.md";
    let mut list = Vec::new();

    list.push(Dependency {
        name: "git",
        areas: &["core"],
        rule: Ok((Rule::Any, "README.md".into())),
        probe: Box::new(|| version_of("git", &["--version"], |out| word_after(out, "version"))),
        install: by_os(&[
            ("macos", &["xcode-select", "--install"]),
            ("linux", &["sudo", "apt-get", "install", "-y", "git"]),
            ("windows", &["winget", "install", "--id", "Git.Git", "-e"]),
        ]),
        hint: "install Git from https://git-scm.com".into(),
    });
    list.push(Dependency {
        name: "git-lfs",
        areas: &["core"],
        rule: Ok((Rule::Any, readme.into())),
        probe: Box::new(|| {
            version_of("git-lfs", &["--version"], |out| {
                out.split('/').nth(1).map(first_word)
            })
        }),
        install: by_os(&[
            ("macos", &["brew", "install", "git-lfs"]),
            ("linux", &["sudo", "apt-get", "install", "-y", "git-lfs"]),
            (
                "windows",
                &["winget", "install", "--id", "GitHub.GitLFS", "-e"],
            ),
        ]),
        hint: "then run `git lfs install --local && git lfs pull` in the checkout".into(),
    });
    if os == "windows" {
        list.push(Dependency {
            name: "git-bash",
            areas: &["core"],
            rule: Ok((
                Rule::Any,
                "rendering/bevy-explorer/docs/guidelines/platforms.md".into(),
            )),
            probe: Box::new(|| match git_bash() {
                Some(path) => version_of(&path.to_string_lossy(), &["--version"], |out| {
                    word_after(out, "version")
                }),
                None => Found::Missing,
            }),
            install: by_os(&[("windows", &["winget", "install", "--id", "Git.Git", "-e"])]),
            hint: "Git for Windows ships Git Bash; `just` and the shell scripts run from it".into(),
        });
    }

    let python = pinned(root, readme, |text| between(text, "Python ", "+"))
        .map(|v| (Rule::AtLeast(v), readme.to_string()));
    let python_minor = python
        .as_ref()
        .ok()
        .map(|(rule, _)| rule.describe().trim_start_matches(">= ").to_string());
    list.push(Dependency {
        name: "python",
        areas: &["core"],
        rule: python,
        probe: Box::new(move || {
            let name = if env::consts::OS == "windows" {
                "python"
            } else {
                "python3"
            };
            version_of(name, &["--version"], |out| word_after(out, "Python"))
        }),
        install: python_minor.as_deref().and_then(|minor| {
            by_os(&[
                ("macos", &["brew", "install", &format!("python@{minor}")]),
                ("linux", &["sudo", "apt-get", "install", "-y", "python3"]),
                (
                    "windows",
                    &[
                        "winget",
                        "install",
                        "--id",
                        &format!("Python.Python.{minor}"),
                        "-e",
                    ],
                ),
            ])
        }),
        hint: "a distribution's python3 may be older than the pin; use a newer release then".into(),
    });

    let node = pinned(root, readme, |text| between(text, "Node ", "+"))
        .map(|v| (Rule::AtLeast(v), readme.to_string()));
    let node_major = node
        .as_ref()
        .ok()
        .map(|(rule, _)| major(&rule.describe()).to_string());
    list.push(Dependency {
        name: "node",
        areas: &["core", "e2e"],
        rule: node,
        probe: Box::new(|| {
            version_of("node", &["--version"], |out| {
                Some(out.trim().trim_start_matches('v').to_string())
            })
        }),
        install: node_major.as_deref().and_then(|major| {
            by_os(&[
                ("macos", &["brew", "install", &format!("node@{major}")]),
                (
                    "windows",
                    &["winget", "install", "--id", "OpenJS.NodeJS.LTS", "-e"],
                ),
            ])
        }),
        hint: format!(
            "with nvm: `nvm install {0} && nvm use {0}` (running.md)",
            node_major.as_deref().unwrap_or("<version>")
        ),
    });
    list.push(Dependency {
        name: "corepack",
        areas: &["core", "e2e"],
        rule: Ok((Rule::Any, "apps/bevy-explorer/e2e/README.md".into())),
        probe: Box::new(|| {
            version_of("corepack", &["--version"], |out| {
                Some(first_word(out.trim()))
            })
        }),
        install: Some(strings(&["npm", "install", "--global", "corepack"])),
        hint: String::new(),
    });

    let package_json = "apps/ui3/package.json";
    let pnpm = pinned(root, package_json, |text| {
        between(text, "\"packageManager\": \"pnpm@", "+")
    })
    .map(|v| (Rule::Exact(v), package_json.to_string()));
    let ui3 = root.join("apps/ui3");
    list.push(Dependency {
        name: "pnpm",
        areas: &["core", "e2e"],
        rule: pnpm,
        // Inside a package that pins pnpm, so corepack's shim answers with that pin. Neither
        // corepack nor pnpm may fetch another pnpm: a check never downloads.
        probe: Box::new(move || {
            let offline = [
                ("COREPACK_ENABLE_NETWORK", "0"),
                ("npm_config_manage_package_manager_versions", "false"),
            ];
            version_in("pnpm", &["--version"], &ui3, &offline, |out| {
                Some(first_word(out.trim()))
            })
        }),
        install: Some(strings(&["corepack", "enable", "pnpm"])),
        hint: "corepack then runs the pnpm each package.json pins; remove another pnpm earlier on PATH".into(),
    });

    list.push(Dependency {
        name: "rustup",
        areas: &["core"],
        rule: Ok((Rule::Any, "services/catalyst/rust-toolchain.toml".into())),
        probe: Box::new(|| version_of("rustup", &["--version"], |out| word_after(out, "rustup"))),
        install: by_os(&[
            (
                "macos",
                &[
                    "sh",
                    "-c",
                    "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh",
                ],
            ),
            (
                "linux",
                &[
                    "sh",
                    "-c",
                    "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh",
                ],
            ),
            (
                "windows",
                &["winget", "install", "--id", "Rustlang.Rustup", "-e"],
            ),
        ]),
        hint: "see https://rustup.rs".into(),
    });

    // The backend's toolchain file, and the Explorer workflows' toolchain when it differs.
    let toolchain_file = "services/catalyst/rust-toolchain.toml";
    let catalyst = toolchain_from_file(root, toolchain_file);
    let explorer_workflow = ".github/workflows/bevy-explorer-desktop.yml";
    let explorer = pinned(root, explorer_workflow, |text| {
        toml_string_after(text, "toolchain:")
    });
    let explorer_differs = match (&catalyst, &explorer) {
        (Ok(toolchain), Ok(channel)) => &toolchain.channel != channel,
        _ => true,
    };
    list.push(rust_dependency(
        "rust",
        if explorer_differs {
            &["catalyst"]
        } else {
            &["catalyst", "explorer-native"]
        },
        toolchain_file,
        catalyst,
    ));
    if explorer_differs {
        let toolchain = explorer.map(|channel| Toolchain {
            channel,
            components: vec![],
            targets: vec![],
        });
        list.push(rust_dependency(
            "rust-explorer",
            &["explorer-native"],
            explorer_workflow,
            toolchain,
        ));
    }
    let justfile = "rendering/bevy-explorer/source/justfile";
    let ci = ".github/workflows/bevy-explorer-ci.yml";
    let nightly = pinned(root, justfile, |text| {
        toml_string_after(text, "wasm_toolchain :=")
    })
    .and_then(|channel| {
        // The CI step that installs this toolchain names the target and components it adds.
        let text = read(root, ci)?;
        let step = text
            .split(&format!("toolchain: {channel}"))
            .nth(1)
            .ok_or(format!("{ci} does not install {channel}"))?;
        let field = |key: &str| {
            step.lines()
                .take(3)
                .find_map(|line| line.trim().strip_prefix(key).map(list_value))
                .unwrap_or_default()
        };
        Ok(Toolchain {
            channel,
            components: field("components:"),
            targets: field("targets:"),
        })
    });
    list.push(rust_dependency(
        "rust-nightly-wasm",
        &["explorer-web"],
        justfile,
        nightly,
    ));

    list.push(Dependency {
        name: "just",
        areas: &["explorer-native", "explorer-web"],
        rule: Ok((Rule::Any, justfile.into())),
        probe: Box::new(|| version_of("just", &["--version"], |out| word_after(out, "just"))),
        install: Some(strings(&["cargo", "install", "just", "--locked"])),
        hint: String::new(),
    });
    list.push(Dependency {
        name: "wasm-pack",
        areas: &["explorer-web"],
        rule: Ok((Rule::Any, "rendering/bevy-explorer/source/readme.md".into())),
        probe: Box::new(|| {
            version_of("wasm-pack", &["--version"], |out| {
                word_after(out, "wasm-pack")
            })
        }),
        install: Some(strings(&["cargo", "install", "wasm-pack", "--locked"])),
        hint: String::new(),
    });

    let lock = "rendering/bevy-explorer/source/Cargo.lock";
    let bindgen = pinned(root, lock, |text| {
        between(text, "name = \"wasm-bindgen\"\nversion = \"", "\"")
    })
    .map(|v| (Rule::Exact(v), lock.to_string()));
    let bindgen_version = bindgen.as_ref().ok().map(|(rule, _)| rule.describe());
    list.push(Dependency {
        name: "wasm-bindgen",
        areas: &["explorer-web"],
        rule: bindgen,
        probe: Box::new(|| {
            version_of("wasm-bindgen", &["--version"], |out| {
                word_after(out, "wasm-bindgen")
            })
        }),
        install: bindgen_version.as_deref().map(|version| {
            strings(&[
                "cargo",
                "install",
                "wasm-bindgen-cli",
                "--version",
                version,
                "--locked",
            ])
        }),
        hint: String::new(),
    });

    let web_tools = "apps/bevy-explorer/install-web-tools.py";
    let wasm_opt = pinned(root, web_tools, |text| {
        between(text, "'wasm-opt': (\n        '", "'")
    })
    .map(|v| (Rule::AtLeast(v), web_tools.to_string()));
    let binaryen_release = wasm_opt
        .as_ref()
        .ok()
        .map(|(rule, _)| rule.describe().trim_start_matches(">= ").to_string());
    list.push(Dependency {
        name: "wasm-opt",
        areas: &["explorer-web"],
        rule: wasm_opt,
        probe: Box::new(|| version_of("wasm-opt", &["--version"], |out| word_after(out, "version"))),
        install: by_os(&[("macos", &["brew", "install", "binaryen"])]),
        hint: format!(
            "download binaryen version_{} from https://github.com/WebAssembly/binaryen/releases and put bin/ on PATH",
            binaryen_release.as_deref().unwrap_or("<version>")
        ),
    });

    let protoc_source = "apps/bevy-explorer/install-protoc.py";
    let protoc = pinned(root, protoc_source, |text| {
        between(text, "VERSION = '", "'")
    })
    .map(|v| (Rule::Major(v), protoc_source.to_string()));
    let protoc_version = protoc.as_ref().ok().map(|(rule, _)| match rule {
        Rule::Major(version) => version.clone(),
        other => other.describe(),
    });
    list.push(Dependency {
        name: "protoc",
        areas: &["explorer-native", "explorer-web"],
        rule: protoc,
        probe: Box::new(|| version_of("protoc", &["--version"], |out| word_after(out, "libprotoc"))),
        install: by_os(&[("macos", &["brew", "install", "protobuf"])]),
        hint: format!(
            "download protoc {} from https://github.com/protocolbuffers/protobuf/releases and put bin/ on PATH",
            protoc_version.as_deref().unwrap_or("<version>")
        ),
    });

    let cef_source = "apps/bevy-explorer/install-cef.py";
    let cef = pinned(root, cef_source, |text| between(text, "BUILD = '", "'"))
        .map(|v| (Rule::Exact(v), cef_source.to_string()));
    let cef_dir = cef_directory();
    let cef_supported = matches!(
        (os, env::consts::ARCH),
        ("linux", "x86_64") | ("macos", "aarch64") | ("windows", "x86_64")
    );
    let probe_dir = cef_dir.clone();
    list.push(Dependency {
        name: "cef",
        areas: &["explorer-native"],
        rule: cef,
        probe: Box::new(move || cef_build(&probe_dir)),
        install: (cef_supported && cef_dir.is_some()).then(|| {
            let python = if os == "windows" { "python" } else { "python3" };
            vec![
                python.to_string(),
                "apps/bevy-explorer/install-cef.py".to_string(),
                cef_dir
                    .as_ref()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ]
        }),
        hint:
            "set CEF_PATH to the directory when it is not ~/.local/share/cef; `just setup-cef` in \
               rendering/bevy-explorer/source also exports it"
                .into(),
    });

    if os == "linux" {
        let desktop = ".github/workflows/bevy-explorer-desktop.yml";
        let packages = pinned(root, desktop, |text| {
            between(text, "apt-get install --no-install-recommends ", "\n")
        })
        .map(|line| {
            line.split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        });
        let wanted = packages.clone().unwrap_or_default();
        let mut command = strings(&[
            "sudo",
            "apt-get",
            "install",
            "-y",
            "--no-install-recommends",
        ]);
        command.extend(wanted.iter().cloned());
        list.push(Dependency {
            name: "linux-libs",
            areas: &["explorer-native"],
            rule: packages.map(|names| (Rule::Exact(names.join(" ")), desktop.to_string())),
            probe: Box::new(move || debian_packages(&wanted)),
            install: Some(command),
            hint: "Debian and Ubuntu package names; other distributions need their equivalents"
                .into(),
        });
    }

    list.push(Dependency {
        name: "chrome",
        areas: &["explorer-web", "e2e"],
        rule: Ok((Rule::Any, "apps/bevy-explorer/e2e/README.md".into())),
        probe: Box::new(chrome),
        install: by_os(&[
            ("macos", &["brew", "install", "--cask", "google-chrome"]),
            ("windows", &["winget", "install", "--id", "Google.Chrome", "-e"]),
        ]),
        hint: "install Google Chrome from https://www.google.com/chrome; CHROME_PATH names another binary".into(),
    });
    list
}

// ---------------------------------------------------------------------------------------------
// Rust toolchains

struct Toolchain {
    channel: String,
    components: Vec<String>,
    targets: Vec<String>,
}

fn toolchain_from_file(root: &Path, file: &str) -> Result<Toolchain, String> {
    let text = read(root, file)?;
    let field = |key: &str| {
        text.lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix(key)
                    .and_then(|rest| rest.trim().strip_prefix('='))
            })
            .map(str::trim)
    };
    let channel = field("channel")
        .map(unquote)
        .ok_or(format!("no channel in {file}"))?;
    Ok(Toolchain {
        channel,
        components: field("components").map(list_value).unwrap_or_default(),
        targets: field("targets").map(list_value).unwrap_or_default(),
    })
}

fn rust_dependency(
    name: &'static str,
    areas: &'static [&'static str],
    source: &str,
    toolchain: Result<Toolchain, String>,
) -> Dependency {
    let (rule, probe, install): (_, Box<dyn Fn() -> Found>, _) = match toolchain {
        Ok(toolchain) => {
            let mut command = strings(&[
                "rustup",
                "toolchain",
                "install",
                &toolchain.channel,
                "--profile",
                "minimal",
            ]);
            if !toolchain.components.is_empty() {
                command.extend(strings(&["--component", &toolchain.components.join(",")]));
            }
            if !toolchain.targets.is_empty() {
                command.extend(strings(&["--target", &toolchain.targets.join(",")]));
            }
            let rule = Rule::Exact(toolchain.channel.clone());
            (
                Ok((rule, source.to_string())),
                Box::new(move || rust_toolchain(&toolchain)),
                Some(command),
            )
        }
        Err(error) => (Err(error), Box::new(|| Found::Missing), None),
    };
    Dependency {
        name,
        areas,
        rule,
        probe,
        install,
        hint: "needs rustup".into(),
    }
}

/// The toolchain's channel when rustup has it with every component and target, without letting
/// rustup install anything.
fn rust_toolchain(toolchain: &Toolchain) -> Found {
    let quiet = [("RUSTUP_AUTO_INSTALL", "0")];
    let Some(list) = output("rustup", &["toolchain", "list"], None, &quiet) else {
        return Found::Missing;
    };
    let prefix = format!("{}-", toolchain.channel);
    if !list.lines().any(|line| {
        line.starts_with(&prefix) || line.split_whitespace().next() == Some(&toolchain.channel)
    }) {
        return Found::Missing;
    }
    let channel = toolchain.channel.as_str();
    let Some(version) = output(
        "rustup",
        &["run", channel, "rustc", "--version"],
        None,
        &quiet,
    ) else {
        return Found::Failed(format!("{channel}: rustc --version fails"));
    };
    let installed = |kind: &str| {
        output(
            "rustup",
            &[kind, "list", "--toolchain", channel, "--installed"],
            None,
            &quiet,
        )
        .unwrap_or_default()
    };
    let components = installed("component");
    let targets = installed("target");
    let mut lacking: Vec<&str> = toolchain
        .components
        .iter()
        .filter(|component| {
            !components
                .lines()
                .any(|line| line.starts_with(&format!("{component}-")) || line == *component)
        })
        .map(String::as_str)
        .collect();
    lacking.extend(
        toolchain
            .targets
            .iter()
            .filter(|target| !targets.lines().any(|line| line == *target))
            .map(String::as_str),
    );
    if !lacking.is_empty() {
        return Found::Failed(format!("{channel} without {}", lacking.join(", ")));
    }
    // A pinned release reports its number; a nightly reports the version it precedes.
    let reported = word_after(&version, "rustc").unwrap_or_default();
    if channel.starts_with("nightly") || reported == channel {
        Found::Version(channel.into())
    } else {
        Found::Version(reported)
    }
}

// ---------------------------------------------------------------------------------------------
// Probes

fn version_of(name: &str, args: &[&str], parse: impl Fn(&str) -> Option<String>) -> Found {
    version_in(name, args, Path::new("."), &[], parse)
}

fn version_in(
    name: &str,
    args: &[&str],
    cwd: &Path,
    envs: &[(&str, &str)],
    parse: impl Fn(&str) -> Option<String>,
) -> Found {
    if find_program(name).is_none() && !Path::new(name).is_file() {
        return Found::Missing;
    }
    match output(name, args, Some(cwd), envs) {
        Some(text) => match parse(&text) {
            Some(version) => Found::Version(version),
            None => Found::Failed(format!("unrecognised `{name} {}` output", args.join(" "))),
        },
        None => Found::Failed(format!("`{name} {}` fails", args.join(" "))),
    }
}

/// The command's stdout (stderr when stdout is empty), or None when it cannot start or fails.
fn output(name: &str, args: &[&str], cwd: Option<&Path>, envs: &[(&str, &str)]) -> Option<String> {
    let mut command = Command::new(program(name));
    command.args(args).stdin(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    let result = command.output().ok()?;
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

fn cef_directory() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CEF_PATH").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    home().map(|home| home.join(".local/share/cef"))
}

fn cef_build(dir: &Option<PathBuf>) -> Found {
    let Some(dir) = dir else {
        return Found::Missing;
    };
    if !dir.is_dir() {
        return Found::Missing;
    }
    let Ok(archive) = fs::read_to_string(dir.join("archive.json")) else {
        return Found::Failed(format!("{} has no archive.json", dir.display()));
    };
    // archive.json names the distribution: cef_binary_<build>_<platform>_minimal.tar.bz2.
    match between(&archive, "\"name\": \"cef_binary_", "\"") {
        Some(name) => {
            let build = name.rsplitn(3, '_').nth(2).unwrap_or(&name).to_string();
            Found::Version(build)
        }
        None => Found::Failed("archive.json names no CEF build".into()),
    }
}

fn debian_packages(packages: &[String]) -> Found {
    if find_program("dpkg-query").is_none() {
        return Found::Failed(
            "no dpkg-query: check the packages with this distribution's tools".into(),
        );
    }
    let missing: Vec<&str> = packages
        .iter()
        .filter(|package| {
            output("dpkg-query", &["-W", "-f=${Status}", package], None, &[])
                .is_none_or(|status| !status.contains("install ok installed"))
        })
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        Found::Version(packages.join(" "))
    } else if missing.len() == packages.len() {
        Found::Missing
    } else {
        Found::Failed(format!("without {}", missing.join(" ")))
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
                        name.chars().next().is_some_and(|c| c.is_ascii_digit())
                            && name.contains('.')
                    })
            });
        return Found::Version(version.unwrap_or_else(|| "present".into()));
    }
    version_of(&path.to_string_lossy(), &["--version"], |out| {
        out.split_whitespace()
            .find(|word| word.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .map(str::to_string)
    })
}

/// Git for Windows' bash: `bash` on a Windows PATH is often WSL's launcher, so it is found
/// beside Git instead (as apps/bevy-explorer/build-web.py finds it).
fn git_bash() -> Option<PathBuf> {
    let exec_path = output("git", &["--exec-path"], None, &[])?;
    Path::new(exec_path.trim())
        .ancestors()
        .map(|dir| dir.join("bin/bash.exe"))
        .find(|path| path.is_file())
}

// ---------------------------------------------------------------------------------------------
// Platform helpers

/// The repository root: DCL_ONE_ROOT from the wrappers, else the parent of this script's folder,
/// else the nearest ancestor of the working directory that holds this script.
fn repository_root() -> Option<PathBuf> {
    let is_root = |dir: &Path| dir.join("tooling/doctor-dcl.rs").is_file();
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
        std::iter::once(String::new())
            .chain(pathext.split(';').map(str::to_ascii_lowercase))
            .collect()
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

fn by_os(commands: &[(&str, &[&str])]) -> Option<Vec<String>> {
    commands
        .iter()
        .find(|(os, _)| *os == env::consts::OS)
        .map(|(_, command)| strings(command))
}

// ---------------------------------------------------------------------------------------------
// Text

fn read(root: &Path, file: &str) -> Result<String, String> {
    fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))
}

fn pinned(
    root: &Path,
    file: &str,
    extract: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let text = read(root, file)?.replace("\r\n", "\n");
    extract(&text).ok_or(format!("{file} no longer holds the pin this check reads"))
}

fn between(text: &str, start: &str, end: &str) -> Option<String> {
    let rest = &text[text.find(start)? + start.len()..];
    Some(rest[..rest.find(end)?].trim().to_string()).filter(|value| !value.is_empty())
}

/// The quoted or bare value after `key` on its first line.
fn toml_string_after(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(key))
        .map(unquote)
        .filter(|value| !value.is_empty())
}

fn unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_string()
}

/// `["a", "b"]` or `a, b` as its items.
fn list_value(value: &str) -> Vec<String> {
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(unquote)
        .filter(|item| !item.is_empty())
        .collect()
}

fn word_after(text: &str, marker: &str) -> Option<String> {
    let mut words = text.split_whitespace();
    words.find(|word| *word == marker)?;
    words.next().map(first_word)
}

fn first_word(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .next()
        .unwrap_or_default()
        .to_string()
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

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn render(command: &[String]) -> String {
    command
        .iter()
        .map(|arg| {
            if arg.contains(char::is_whitespace) || arg.is_empty() {
                format!("\"{arg}\"")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
