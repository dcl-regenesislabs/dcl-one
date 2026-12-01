#!/usr/bin/env rust-script
//! The mesh-sharing benchmark's `report.json` as Markdown: the readings per platform and cell,
//! base against PR, the expected differences, the controls, the retention after unloading and the
//! pass rules.
//!
//!   rust-script format_report.rs report.json > report.md
//!
//! Every reading is taken per run as the difference from that run's own `baseline`, read at the
//! marker before the scenes load: meshes that are not the scenes' (the guest's avatar, its
//! wearables, its nametag) are in both readings and cancel out.
//!
//! ```cargo
//! [dependencies]
//! serde_json = "1"
//! ```

use std::{collections::BTreeSet, env, fmt::Write as _, fs, process::ExitCode};

use serde_json::Value;

/// Readings the build fixes exactly: the expected difference must hold to the unit.
const COUNTERS: [(&str, &str); 2] = [
    ("uploaded_meshes", "Uploaded meshes"),
    ("collision_shapes_built", "Collision shapes built"),
];
/// Readings in bytes; mesh bytes are exact too, process and GPU memory vary run to run.
const BYTES: [(&str, &str); 4] = [
    ("mesh_gpu_bytes", "Mesh GPU bytes"),
    ("main_world_mesh_bytes", "Main-world mesh bytes"),
    ("process_rss_bytes", "Process memory"),
    ("gpu_bytes", "GPU memory (where reported)"),
];
/// Readings that must come back to the baseline once the scenes unload.
const RETAINED: [&str; 4] = [
    "uploaded_meshes",
    "mesh_gpu_bytes",
    "main_world_mesh_bytes",
    "collision_shapes_live",
];
/// The share of the expected mesh GPU bytes a measured difference may miss by.
const BYTES_TOLERANCE: f64 = 0.01;

#[derive(Clone, Copy)]
struct Spread {
    median: f64,
    min: f64,
    max: f64,
    runs: usize,
}

impl Spread {
    fn range(&self) -> f64 {
        self.max - self.min
    }
}

fn spread(mut values: Vec<f64>) -> Option<Spread> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let median = if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    };
    Some(Spread {
        median,
        min: values[0],
        max: values[n - 1],
        runs: n,
    })
}

fn fmt_num(value: f64) -> String {
    // -0 prints as 0
    let value = value + 0.0;
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn fmt_bytes(value: f64) -> String {
    let value = value + 0.0;
    let abs = value.abs();
    if abs >= 1_048_576.0 {
        format!("{:.2} MiB", value / 1_048_576.0)
    } else if abs >= 1024.0 {
        format!("{:.1} KiB", value / 1024.0)
    } else {
        format!("{value:.0} B")
    }
}

/// The median, and its range only where there is more than one run.
fn fmt_spread(s: Spread, bytes: bool) -> String {
    let f = if bytes { fmt_bytes } else { fmt_num };
    if s.runs > 1 {
        format!(
            "{} ({}–{}, {} runs)",
            f(s.median),
            f(s.min),
            f(s.max),
            s.runs
        )
    } else {
        f(s.median)
    }
}

struct Report {
    meta: Value,
    cells: Vec<Value>,
    warmups: Vec<Value>,
    b: f64,
}

impl Report {
    fn ok_runs<'a>(
        &'a self,
        platform: &'a str,
        s: u64,
        k: u64,
        build: &'a str,
    ) -> impl Iterator<Item = &'a Value> + 'a {
        self.cells.iter().filter(move |c| {
            c["platform"] == platform
                && c["scenes"] == s
                && c["shared"] == k
                && c["build"] == build
                && c["status"] == "ok"
        })
    }

    /// `phase − from` of one reading, per run that has both, across a cell's runs of one build.
    fn difference(
        &self,
        platform: &str,
        (s, k): (u64, u64),
        build: &str,
        field: &str,
        phase: &str,
        from: &str,
    ) -> Option<Spread> {
        spread(
            self.ok_runs(platform, s, k, build)
                .filter_map(|c| Some(c[phase][field].as_f64()? - c[from][field].as_f64()?))
                .collect(),
        )
    }

    /// One reading as it is, across a cell's runs of one build.
    fn reading(
        &self,
        platform: &str,
        (s, k): (u64, u64),
        build: &str,
        field: &str,
        phase: &str,
    ) -> Option<Spread> {
        spread(
            self.ok_runs(platform, s, k, build)
                .filter_map(|c| c[phase][field].as_f64())
                .collect(),
        )
    }

    fn platforms(&self) -> Vec<String> {
        let set: BTreeSet<String> = self
            .cells
            .iter()
            .filter_map(|c| c["platform"].as_str().map(str::to_owned))
            .collect();
        set.into_iter().collect()
    }

    fn grid(&self, platform: &str) -> Vec<(u64, u64)> {
        let set: BTreeSet<(u64, u64)> = self
            .cells
            .iter()
            .filter(|c| c["platform"] == platform)
            .filter_map(|c| Some((c["scenes"].as_u64()?, c["shared"].as_u64()?)))
            .collect();
        set.into_iter().collect()
    }
}

/// K·(S−1): the meshes the PR should convert and upload fewer times.
fn saved(s: u64, k: u64) -> f64 {
    (k * s.saturating_sub(1)) as f64
}

fn is_control(s: u64, k: u64) -> bool {
    k == 0 || s == 1
}

/// How a reading's difference is judged: exactly for counters, within the bytes tolerance for
/// mesh bytes, and for memory the PR not above the base beyond the runs' spread, where both
/// builds have more than one run.
#[derive(PartialEq)]
enum Rule {
    Exact,
    Bytes,
    Memory,
}

/// `None` when the rule does not apply (memory with a single run per build).
fn matches(rule: &Rule, delta: f64, expected: f64, base: Spread, pr: Spread) -> Option<bool> {
    match rule {
        Rule::Exact => Some(delta == expected),
        Rule::Bytes => Some(if expected == 0.0 {
            delta == 0.0
        } else {
            (delta - expected).abs() <= expected.abs() * BYTES_TOLERANCE
        }),
        Rule::Memory => {
            (base.runs > 1 && pr.runs > 1).then(|| delta <= base.range().max(pr.range()))
        }
    }
}

struct Verdicts {
    non_control: Option<bool>,
    controls: Option<bool>,
    main_world: Option<bool>,
    retention: Option<bool>,
    sanity: Option<bool>,
    largest_uploads: f64,
    largest_bytes: f64,
}

fn and(slot: &mut Option<bool>, value: bool) {
    *slot = Some(slot.unwrap_or(true) && value);
}

fn mark(ok: bool) -> &'static str {
    if ok {
        "✓"
    } else {
        "✗"
    }
}

fn header(md: &mut String, report: &Report) {
    let meta = &report.meta;
    let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
    let _ = writeln!(md, "# Mesh-sharing benchmark\n");
    let _ = writeln!(md, "| | |\n|---|---|");
    let _ = writeln!(md, "| PR | `{}` |", text(&meta["pr_sha"]));
    let _ = writeln!(md, "| Merge base | `{}` |", text(&meta["base_sha"]));
    let _ = writeln!(
        md,
        "| Counter patch (SHA-256) | `{}` |",
        text(&meta["patch_sha256"])
    );
    let _ = writeln!(md, "| Toolchain | {} |", text(&meta["toolchain"]));
    let _ = writeln!(md, "| Build profile | {} |", text(&meta["profile"]));
    let _ = writeln!(md, "| Features | {} |", text(&meta["features"]));
    let _ = writeln!(md, "| Platform | {} |", text(&meta["platform_class"]));
    let memory_cells: Vec<String> = meta["memory_cells"]
        .as_array()
        .map(|cells| {
            cells
                .iter()
                .map(|c| format!("S = {}, K = {}", c["scenes"], c["shared"]))
                .collect()
        })
        .unwrap_or_default();
    let memory_platforms: Vec<String> = meta["memory_platforms"]
        .as_array()
        .map(|p| p.iter().map(text).collect())
        .unwrap_or_default();
    let _ = writeln!(
        md,
        "| Runs | Counters: one full run per cell and build, the builds taking turns going first. \
         Process memory: {} rounds per build in {} on {}. {} warm-up runs discarded; {} client launches. |",
        meta["memory_rounds"],
        if memory_cells.is_empty() { "no cell".to_owned() } else { memory_cells.join("; ") },
        if memory_platforms.is_empty() { "no platform".to_owned() } else { memory_platforms.join(", ") },
        report.warmups.len(),
        meta["client_launches"]
    );
    let _ = writeln!(
        md,
        "| Mesh bytes b | {} ({} B) |",
        fmt_bytes(report.b),
        report.b
    );
    let _ = writeln!(md, "| Started | {} |", text(&meta["started_at"]));
    let _ = writeln!(md);

    let excluded: Vec<&Value> = report
        .cells
        .iter()
        .chain(&report.warmups)
        .filter(|c| c["status"] != "ok")
        .collect();
    if excluded.is_empty() {
        let _ = writeln!(md, "Excluded runs: none.\n");
    } else {
        let _ = writeln!(
            md,
            "Excluded runs:\n\n| Platform | Kind | S | K | Build | Round | Reason |\n|---|---|---|---|---|---|---|"
        );
        for c in &excluded {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} | {} | {} |",
                text(&c["platform"]),
                text(&c["kind"]),
                c["scenes"],
                c["shared"],
                text(&c["build"]),
                c["round"],
                text(&c["reason"]).replace('|', "\\|").replace('\n', " ")
            );
        }
        let _ = writeln!(md);
    }
}

fn render(report: &Report) -> String {
    let mut md = String::new();
    header(&mut md, report);
    let mut verdicts = Verdicts {
        non_control: None,
        controls: None,
        main_world: None,
        retention: None,
        sanity: None,
        largest_uploads: 0.0,
        largest_bytes: 0.0,
    };

    for platform in report.platforms() {
        let grid = report.grid(&platform);
        let _ = writeln!(md, "## {platform}\n");
        let _ = writeln!(
            md,
            "What the scenes added: per run, the reading once every scene runs and every glTF \
             container has loaded (`loaded`) minus the same run's reading at the marker before they \
             loaded (`baseline`). Base and PR are medians across runs, with the range where a cell \
             has more than one; Δ = PR − base.\n"
        );
        let readings: Vec<(&str, &str, Rule, bool)> = COUNTERS
            .iter()
            .map(|&(f, t)| (f, t, Rule::Exact, false))
            .chain(BYTES.iter().map(|&(f, t)| {
                let rule = match f {
                    "mesh_gpu_bytes" | "main_world_mesh_bytes" => Rule::Bytes,
                    _ => Rule::Memory,
                };
                (f, t, rule, true)
            }))
            .collect();
        for (field, title, rule, bytes) in &readings {
            let _ = writeln!(
                md,
                "### {title}\n\n| S | K | Base | PR | Δ | Expected Δ | Match |\n|---|---|---|---|---|---|---|"
            );
            for &cell in &grid {
                let (s, k) = cell;
                let (Some(base), Some(pr)) = (
                    report.difference(&platform, cell, "base", field, "loaded", "baseline"),
                    report.difference(&platform, cell, "pr", field, "loaded", "baseline"),
                ) else {
                    let _ = writeln!(md, "| {s} | {k} | – | – | – | – | no data |");
                    continue;
                };
                let delta = pr.median - base.median;
                let expected = match *field {
                    "uploaded_meshes" | "collision_shapes_built" => -saved(s, k),
                    "mesh_gpu_bytes" => -saved(s, k) * report.b,
                    _ => 0.0,
                };
                let ok = matches(rule, delta, expected, base, pr);
                match (*field, ok) {
                    ("uploaded_meshes" | "collision_shapes_built" | "mesh_gpu_bytes", Some(ok)) => {
                        if is_control(s, k) {
                            and(&mut verdicts.controls, delta == 0.0);
                        } else {
                            and(&mut verdicts.non_control, ok);
                        }
                    }
                    ("main_world_mesh_bytes", _) => and(&mut verdicts.main_world, delta == 0.0),
                    ("process_rss_bytes", Some(ok)) => and(&mut verdicts.sanity, ok),
                    _ => {}
                }
                if *field == "uploaded_meshes" {
                    verdicts.largest_uploads = verdicts.largest_uploads.max(-delta);
                }
                if *field == "mesh_gpu_bytes" {
                    verdicts.largest_bytes = verdicts.largest_bytes.max(-delta);
                }
                let f = if *bytes { fmt_bytes } else { fmt_num };
                let expected_text = if *rule == Rule::Memory {
                    "≤ spread".to_owned()
                } else {
                    f(expected)
                };
                let _ = writeln!(
                    md,
                    "| {s} | {k} | {} | {} | {} | {expected_text} | {} |",
                    fmt_spread(base, *bytes),
                    fmt_spread(pr, *bytes),
                    f(delta),
                    ok.map_or("one run: not judged", mark)
                );
            }
            let _ = writeln!(md);
        }

        let _ = writeln!(
            md,
            "### Process memory at the marker\n\nThe `baseline` reading itself, before any scene \
             loads, across every run of the cell.\n\n| S | K | Base | PR |\n|---|---|---|---|"
        );
        for &cell in &grid {
            let (s, k) = cell;
            let base = report.reading(&platform, cell, "base", "process_rss_bytes", "baseline");
            let pr = report.reading(&platform, cell, "pr", "process_rss_bytes", "baseline");
            if base.is_some_and(|b| b.runs > 1) || pr.is_some_and(|p| p.runs > 1) {
                let show = |s: Option<Spread>| s.map_or("–".into(), |s| fmt_spread(s, true));
                let _ = writeln!(md, "| {s} | {k} | {} | {} |", show(base), show(pr));
            }
        }
        let _ = writeln!(md);

        let _ = writeln!(
            md,
            "### Controls\n\nK = 0 (no shared data) and S = 1 (no second scene): the builds must \
             agree.\n\n| S | K | Δ uploads | Δ collision shapes | Δ mesh GPU bytes | Match |\n|---|---|---|---|---|---|"
        );
        for &cell in grid.iter().filter(|&&(s, k)| is_control(s, k)) {
            let (s, k) = cell;
            let delta = |field: &str| -> Option<f64> {
                Some(
                    report
                        .difference(&platform, cell, "pr", field, "loaded", "baseline")?
                        .median
                        - report
                            .difference(&platform, cell, "base", field, "loaded", "baseline")?
                            .median,
                )
            };
            let (Some(u), Some(c), Some(b)) = (
                delta("uploaded_meshes"),
                delta("collision_shapes_built"),
                delta("mesh_gpu_bytes"),
            ) else {
                let _ = writeln!(md, "| {s} | {k} | – | – | – | no data |");
                continue;
            };
            let _ = writeln!(
                md,
                "| {s} | {k} | {} | {} | {} | {} |",
                fmt_num(u),
                fmt_num(c),
                fmt_bytes(b),
                mark(u == 0.0 && c == 0.0 && b == 0.0)
            );
        }
        let _ = writeln!(md);

        let _ = writeln!(
            md,
            "### Retention\n\nPer run, the reading after the scenes unload (`unloaded`) minus the \
             same run's `baseline`: what the scenes took must be released, so every run must be 0. \
             The last column checks, per run, that the return (`returned`) uploads what the first \
             load did.\n\n| S | K | Build | Uploaded meshes | Mesh GPU bytes | Main-world mesh bytes \
             | Live collision shapes | Back to baseline | Return = load |\n|---|---|---|---|---|---|---|---|---|"
        );
        for &cell in &grid {
            let (s, k) = cell;
            for build in ["base", "pr"] {
                let mut cols = Vec::new();
                let mut back = true;
                let mut any = false;
                for field in RETAINED {
                    match report.difference(&platform, cell, build, field, "unloaded", "baseline") {
                        Some(left) => {
                            any = true;
                            back &= left.min == 0.0 && left.max == 0.0;
                            cols.push(fmt_spread(left, field.ends_with("bytes")));
                        }
                        None => cols.push("–".into()),
                    }
                }
                let returned = ["uploaded_meshes", "mesh_gpu_bytes"].iter().all(|field| {
                    report
                        .difference(&platform, cell, build, field, "returned", "loaded")
                        .is_some_and(|d| d.min == 0.0 && d.max == 0.0)
                });
                if any {
                    and(&mut verdicts.retention, back);
                }
                let _ = writeln!(
                    md,
                    "| {s} | {k} | {build} | {} | {} | {} |",
                    cols.join(" | "),
                    if any { mark(back) } else { "no data" },
                    if any { mark(returned) } else { "no data" }
                );
            }
        }
        let _ = writeln!(md);
    }

    let _ = writeln!(md, "## Summary\n\n| Rule | Result |\n|---|---|");
    let verdict = |v: Option<bool>| match v {
        Some(true) => "pass",
        Some(false) => "**fail**",
        None => "no data",
    };
    let _ = writeln!(
        md,
        "| Every non-control cell: Δ uploads and Δ collision shapes = −K·(S−1); Δ mesh GPU bytes = \
         −K·(S−1)·b within {:.0} % | {} |",
        BYTES_TOLERANCE * 100.0,
        verdict(verdicts.non_control)
    );
    let _ = writeln!(
        md,
        "| Controls (K = 0, S = 1): Δ = 0 | {} |",
        verdict(verdicts.controls)
    );
    let _ = writeln!(
        md,
        "| Main-world mesh bytes: Δ = 0 (else the claim about RAM changes) | {} |",
        verdict(verdicts.main_world)
    );
    let _ = writeln!(
        md,
        "| Retention: every run's `unloaded` returns to its own baseline, on both builds | {} |",
        verdict(verdicts.retention)
    );
    let _ = writeln!(
        md,
        "| Sanity, in the cells with memory rounds: PR process memory not above the base beyond \
         the run-to-run spread | {} |",
        verdict(verdicts.sanity)
    );
    let _ = writeln!(
        md,
        "\nLargest measured saving: {} fewer uploaded meshes, {} of mesh GPU memory.\n",
        fmt_num(verdicts.largest_uploads),
        fmt_bytes(verdicts.largest_bytes)
    );

    let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
    let _ = writeln!(
        md,
        "## Appendix: counter patch\n\nApplied to both builds; SHA-256 `{}`.\n\n```diff\n{}```",
        text(&report.meta["patch_sha256"]),
        text(&report.meta["patch"])
    );
    md
}

fn main() -> ExitCode {
    let Some(path) = env::args().nth(1) else {
        eprintln!("usage: rust-script format_report.rs report.json > report.md");
        return ExitCode::FAILURE;
    };
    let value: Value = match fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(value) => value,
        Err(error) => {
            eprintln!("{path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let report = Report {
        meta: value["meta"].clone(),
        cells: value["cells"].as_array().cloned().unwrap_or_default(),
        warmups: value["warmups"].as_array().cloned().unwrap_or_default(),
        b: value["expected"]["mesh_bytes_b"].as_f64().unwrap_or(0.0),
    };
    print!("{}", render(&report));
    ExitCode::SUCCESS
}
