//! `benchmark report`: the Markdown report of a benchmark run, from the result artifacts the leg
//! jobs upload. It is `scripts/ProduceSummary.cs` of `decentraland/performance-testing` ported
//! one to one, so its numbers, verdicts and caveats are the harness's; the header, the section
//! names and the note and headline for missing baseline runs are dcl-one's. It reads files only:
//! the workflow posts what it writes.
//!
//! A section is a folder holding `runs_on.txt` (the leg's label) and its runs' files:
//! `change_build_<i>.csv/.log`, `base_build_<i>.csv/.log` and, when the leg measured the latest
//! release, `release_build_<i>.csv/.log`. The release's frame times get a table and an
//! **Against the latest release** line of their own, with the same verdicts; the **Overall** line
//! stays the comparison with the base. A run without a CSV crashed; a
//! `.csv.partial` is not read, so its run counts as crashed too. A section whose files cannot be
//! read becomes a note, as do the expected labels that left no section.

mod exceptions;
mod fleet;
mod load_times;
mod perf_summary;
mod render;
mod stats;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};

use crate::cli::{BASE_BUILD, CHANGE_BUILD, RELEASE_BUILD, RELEASE_NOT_MEASURED};
use crate::failure::Failure;
use crate::out;

use exceptions::ExceptionKindCounts;
pub use exceptions::{EXCEPTION_MARKER, EXIT_MARKER};
use load_times::RunLoadTimes;
pub use load_times::{
    ARRIVED_IN_WORLD_PREFIX, AUTOPILOT_CATEGORY, FIRST_RING_READY_PREFIX, SCENE_TIMING_CATEGORY,
};
use perf_summary::ExplorerPerfSummary;
use stats::{
    FrameTimeVerdict, IncidentsPerRunVerdict, MedianAndRange, PeakMemoryVerdict,
    SessionsNotComparable, SignificantMetricChange,
};

/// The exit code when no section has data; the report is written anyway.
pub const EXIT_NO_DATA: i32 = 2;

const RUNS_ON: &str = "runs_on.txt";

pub struct ReportOptions {
    /// Searched for sections, itself included.
    pub dir: PathBuf,
    pub title: String,
    pub pr: Option<u64>,
    /// The change build, as the header names it.
    pub change: Option<String>,
    /// The baseline build, as the header names it.
    pub base: Option<String>,
    /// The latest release, as the header names it; None when the legs did not measure it.
    pub release: Option<String>,
    /// The workflow run that measured.
    pub run_url: Option<String>,
    /// Measured runs of each build; fewer CSVs mean the app crashed in the missing runs.
    pub expected_runs: u64,
    /// The legs that should have reported.
    pub expected_labels: Vec<String>,
}

pub struct BenchmarkReport {
    pub markdown: String,
    /// Whether any section has data.
    pub has_data: bool,
    /// One line per section and per expected label without one, in the report's order.
    pub machines: Vec<MachineVerdict>,
    /// What went wrong reading a section, for the job log.
    pub warnings: Vec<String>,
}

/// A machine's outcome in one line, for a summary across several reports.
pub struct MachineVerdict {
    /// The leg's label (`runs_on.txt`), or the folder's name when it has none.
    pub label: String,
    /// The section's title.
    pub name: String,
    /// Its 🔴 and 🟢 verdicts, or why it has none.
    pub verdict: String,
}

/// One measured run of a build: its frame-time metrics and the exceptions its log holds.
struct BuildBenchmarkRun {
    sample_count: u64,
    frame_time_ms: [f32; 6],
    exception_count: u64,
    exception_kinds: ExceptionKindCounts,
    /// The explorer's `perf_summary` lines, when the run wrote them.
    perf_summary: Option<ExplorerPerfSummary>,
    /// The load times its log holds.
    load_time_ms: RunLoadTimes,
}

/// A build's runs in a section, outliers excluded.
struct BuildBenchmarkRunsStatistics {
    run_count: usize,
    /// The median sample count.
    median_sample_count: u64,
    frame_time_ms: [MedianAndRange; 6],
    /// Per run, not in total: after a crash or an exclusion the builds have different run counts.
    exceptions_per_run: f64,
    exception_kinds: ExceptionKindCounts,
    /// Frames over the hiccup threshold per run, across the runs whose summary measured it.
    cpu_hiccups_per_run: MeasuredRuns,
    /// The threshold in effect, the median across those runs.
    cpu_hiccup_threshold_ms: Option<f32>,
    /// Peak engine memory per run, MiB, across the runs whose summary measured it.
    peak_memory_mib: MeasuredRuns,
    /// Self time per run, ms, of the scopes the summaries name, over every run with a summary
    /// (0 in a run whose top rows leave the scope out), highest first.
    scope_self_ms_per_run: Vec<(String, f32)>,
    /// Per metric of [`stats::LOAD_TIME_METRICS`], across the runs whose log holds it.
    load_time_ms: [MeasuredRuns; 2],
    /// Per kind of [`perf_summary::VARIANT_ENTITY_KINDS`], summed over the summaries that hold
    /// both of its counts; `None` when none does.
    variant_loads: [Option<VariantLoadSums>; 3],
}

/// A content type's Bevy variant load counts, summed over runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VariantLoadSums {
    load_count_sum: u64,
    variant_load_count_sum: u64,
}

/// A value across the runs that measured it.
struct MeasuredRuns {
    run_count: usize,
    value: MedianAndRange,
}

impl MeasuredRuns {
    fn of(values: Vec<f32>) -> Self {
        Self {
            run_count: values.len(),
            value: stats::median_and_range(values),
        }
    }
}

struct BaselineComparison {
    base: BuildBenchmarkRunsStatistics,
    frame_time_verdicts: [FrameTimeVerdict; 6],
    exceptions_per_run_verdict: IncidentsPerRunVerdict,
    cpu_hiccups_per_run_verdict: IncidentsPerRunVerdict,
    peak_memory_verdict: PeakMemoryVerdict,
    load_time_verdicts: [FrameTimeVerdict; 2],
}

/// The change against the latest release: frame times only.
struct ReleaseComparison {
    release: BuildBenchmarkRunsStatistics,
    frame_time_verdicts: [FrameTimeVerdict; 6],
}

/// A caveat shown under a section's table.
enum RunnerCaveat {
    MissingRuns {
        build: &'static str,
        runs: usize,
        expected: u64,
    },
    OutlierRunExcluded {
        build: &'static str,
        exceptions: u64,
        others: Vec<u64>,
    },
    SessionsNotComparable(SessionsNotComparable),
    /// Exception kinds the change threw at least twice and the baseline never did.
    NewExceptionKinds(Vec<(String, u64)>),
    /// No baseline run produced data: the table shows the change alone, with no verdicts;
    /// `release_compared` when the section still has a release table.
    NoBaselineData {
        release_compared: bool,
    },
    /// The legs measured the latest release, and none of this section's release runs produced
    /// data: it has no release table.
    NoReleaseData,
    /// The leg was given the latest release but could not download or warm it up.
    ReleaseNotMeasured,
    /// The change and release sessions cannot be compared: the release table has no verdicts.
    ReleaseSessionsNotComparable(SessionsNotComparable),
}

struct RunnerSection {
    label: String,
    title: String,
    change: BuildBenchmarkRunsStatistics,
    /// None when no baseline run produced data: the table shows the change alone.
    baseline_comparison: Option<BaselineComparison>,
    /// None when no release run produced data: the section has no release table.
    release_comparison: Option<ReleaseComparison>,
    caveats: Vec<RunnerCaveat>,
}

impl RunnerSection {
    fn found(
        &self,
        metric: &'static str,
        improved: bool,
        relative_change: f32,
    ) -> SignificantMetricChange {
        SignificantMetricChange {
            runner: self.title.clone(),
            metric,
            improved,
            relative_change,
        }
    }

    /// The 🟢 and 🔴 timing verdicts, each named by the metric at its index.
    fn timing_changes(
        &self,
        verdicts: &[FrameTimeVerdict],
        metrics: &[&'static str],
    ) -> Vec<SignificantMetricChange> {
        verdicts
            .iter()
            .zip(metrics.iter().copied())
            .filter_map(|(verdict, metric)| match *verdict {
                FrameTimeVerdict::Faster(by) => Some(self.found(metric, true, by)),
                FrameTimeVerdict::Slower(by) => Some(self.found(metric, false, by)),
                _ => None,
            })
            .collect()
    }

    /// Its 🟢 and 🔴 frame-time verdicts against the latest release, for its headline.
    fn release_metric_changes(&self) -> Vec<SignificantMetricChange> {
        self.release_comparison
            .as_ref()
            .map(|comparison| {
                self.timing_changes(&comparison.frame_time_verdicts, &stats::FRAME_TIME_METRICS)
            })
            .unwrap_or_default()
    }

    /// Its 🟢 and 🔴 verdicts against the base, for the headline.
    fn significant_metric_changes(&self) -> Vec<SignificantMetricChange> {
        let Some(comparison) = &self.baseline_comparison else {
            return Vec::new();
        };
        let mut findings =
            self.timing_changes(&comparison.frame_time_verdicts, &stats::FRAME_TIME_METRICS);
        findings
            .extend(self.timing_changes(&comparison.load_time_verdicts, &stats::LOAD_TIME_METRICS));
        match comparison.exceptions_per_run_verdict {
            IncidentsPerRunVerdict::More => {
                findings.push(self.found(stats::EXCEPTIONS_METRIC, false, 0.0))
            }
            IncidentsPerRunVerdict::Fewer => {
                findings.push(self.found(stats::EXCEPTIONS_METRIC, true, 0.0))
            }
            _ => {}
        }
        match comparison.cpu_hiccups_per_run_verdict {
            IncidentsPerRunVerdict::More => {
                findings.push(self.found(stats::CPU_HICCUPS_METRIC, false, 0.0))
            }
            IncidentsPerRunVerdict::Fewer => {
                findings.push(self.found(stats::CPU_HICCUPS_METRIC, true, 0.0))
            }
            _ => {}
        }
        match comparison.peak_memory_verdict {
            PeakMemoryVerdict::LessMemory(by) => {
                findings.push(self.found(stats::PEAK_MEMORY_METRIC, true, by))
            }
            PeakMemoryVerdict::MoreMemory(by) => {
                findings.push(self.found(stats::PEAK_MEMORY_METRIC, false, by))
            }
            _ => {}
        }
        findings
    }
}

/// The report of every section under `options.dir`. A folder that does not exist has none.
pub fn build_report(options: &ReportOptions) -> Result<BenchmarkReport, Failure> {
    let mut warnings = Vec::new();
    let mut folders = Vec::new();
    match fs::metadata(&options.dir) {
        Ok(_) => section_folders(&options.dir, &mut folders)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            warnings.push(format!("{} does not exist", options.dir.display()));
        }
        Err(error) => return Err(error.into()),
    }

    let mut sections = String::new();
    let mut findings = Vec::new();
    let mut release_findings = Vec::new();
    let mut labels = Vec::new();
    let mut has_data = false;
    let mut machines = Vec::new();
    // whether a section had baseline runs to compare with, and release runs
    let mut compared = false;
    let mut release_compared = false;
    // whether every section with data is one whose leg could not run the release
    let mut release_never_measured = true;
    for folder in &folders {
        let labels_before = labels.len();
        let result = read_label(folder).and_then(|label| {
            labels.push(label.clone());
            read_section(
                folder,
                label,
                options.expected_runs,
                options.release.is_some(),
            )
        });
        match result {
            Ok(section) => {
                compared |= section.baseline_comparison.is_some();
                release_compared |= section.release_comparison.is_some();
                release_never_measured &= section
                    .caveats
                    .iter()
                    .any(|caveat| matches!(caveat, RunnerCaveat::ReleaseNotMeasured));
                findings.extend(section.significant_metric_changes());
                release_findings.extend(section.release_metric_changes());
                sections += &render::runner_section(&section);
                machines.push(MachineVerdict {
                    label: section.label.clone(),
                    name: section.title.clone(),
                    verdict: render::machine_verdict(&section),
                });
                has_data = true;
            }
            Err(message) => {
                // the folder's own name: the artifact's (a single artifact is "a runner")
                let name = match folder.file_name() {
                    Some(name) if *folder != options.dir => name.to_string_lossy().into_owned(),
                    _ => "a runner".to_string(),
                };
                warnings.push(format!("could not gather the results of {name}: {message}"));
                sections += &render::failure(&name, &message);
                let label = labels[labels_before..].first().cloned();
                machines.push(MachineVerdict {
                    name: label
                        .as_deref()
                        .map_or_else(|| name.clone(), render::display_name),
                    label: label.unwrap_or(name),
                    verdict: render::MACHINE_UNREADABLE.to_string(),
                });
            }
        }
    }

    let mut reported: Vec<&str> = Vec::new();
    for label in &options.expected_labels {
        if !labels.contains(label) && !reported.contains(&label.as_str()) {
            reported.push(label);
            sections += &render::missing(label);
            machines.push(MachineVerdict {
                label: label.clone(),
                name: render::display_name(label),
                verdict: render::MACHINE_MISSING.to_string(),
            });
        }
    }

    let mut markdown = render::header(options);
    if compared {
        markdown += &render::headline(
            &stats::headline_metrics(&findings, false),
            &stats::headline_metrics(&findings, true),
        );
    } else if has_data {
        markdown += render::NOTHING_COMPARED;
    }
    if release_compared {
        markdown += &render::release_headline(
            &stats::headline_metrics(&release_findings, false),
            &stats::headline_metrics(&release_findings, true),
        );
    } else if has_data && release_never_measured {
        markdown += render::RELEASE_NOT_MEASURED_ANYWHERE;
    } else if has_data && options.release.is_some() {
        markdown += render::NOTHING_COMPARED_WITH_RELEASE;
    }
    markdown += &render::legend(options.expected_runs, release_compared);
    markdown += &sections;
    Ok(BenchmarkReport {
        markdown,
        has_data,
        machines,
        warnings,
    })
}

/// Every folder under `dir`, itself included, that holds a `runs_on.txt`, in name order. Links to
/// folders are not followed.
fn section_folders(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if dir.join(RUNS_ON).is_file() {
        found.push(dir.to_path_buf());
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            children.push(entry.path());
        }
    }
    children.sort();
    for child in children {
        section_folders(&child, found)?;
    }
    Ok(())
}

fn read_label(folder: &Path) -> Result<String, String> {
    let bytes = fs::read(folder.join(RUNS_ON)).map_err(|error| format!("{RUNS_ON}: {error}"))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.trim_start_matches('\u{FEFF}').trim_end().to_string())
}

/// What a section without release runs says.
#[derive(Clone, Copy, PartialEq)]
enum ReleaseExpectation {
    /// No release was given: nothing.
    NotGiven,
    /// The legs were given the latest release: none of its runs produced data.
    Measured,
    /// The leg could not download or warm it up (`release_not_measured.txt`).
    NotMeasured,
}

/// `expected_release`: the legs were given the latest release, so a section without its runs
/// says so.
fn read_section(
    folder: &Path,
    label: String,
    expected_runs: u64,
    expected_release: bool,
) -> Result<RunnerSection, String> {
    let change = read_runs(folder, CHANGE_BUILD)?;
    if change.is_empty() {
        return Err(format!("no {CHANGE_BUILD} run CSVs were found"));
    }
    let base = read_runs(folder, BASE_BUILD)?;
    let release = read_runs(folder, RELEASE_BUILD)?;
    let expected_release = if folder.join(RELEASE_NOT_MEASURED).is_file() {
        ReleaseExpectation::NotMeasured
    } else if expected_release {
        ReleaseExpectation::Measured
    } else {
        ReleaseExpectation::NotGiven
    };
    Ok(compare_builds(
        label,
        change,
        base,
        release,
        expected_runs,
        expected_release,
    ))
}

/// A build's runs (`<build>_<i>.csv` and its `.log`) in name order.
fn read_runs(folder: &Path, build: &str) -> Result<Vec<BuildBenchmarkRun>, String> {
    let mut csvs = Vec::new();
    let entries = fs::read_dir(folder).map_err(|error| error.to_string())?;
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        let is_run = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(build)?.strip_prefix('_'))
            .is_some_and(|rest| rest.ends_with(".csv"));
        if is_run && path.is_file() {
            csvs.push(path);
        }
    }
    csvs.sort();
    csvs.iter()
        .map(|csv| {
            let (sample_count, frame_time_ms) = stats::read_run_frame_times(csv)?;
            let log = csv.with_extension("log");
            let (exception_count, exception_kinds) = exceptions::count(&log).map_err(|error| {
                format!("{}: {}", file_name(&log), out::safe(&error.to_string()))
            })?;
            let perf_summary = perf_summary::read_last_perf_summary(&log).map_err(|error| {
                format!("{}: {}", file_name(&log), out::safe(&error.to_string()))
            })?;
            let load_time_ms = load_times::read_load_times(&log).map_err(|error| {
                format!("{}: {}", file_name(&log), out::safe(&error.to_string()))
            })?;
            Ok(BuildBenchmarkRun {
                sample_count,
                frame_time_ms,
                exception_count,
                exception_kinds,
                perf_summary,
                load_time_ms,
            })
        })
        .collect()
}

/// Runs that measured the value a build needs for its hiccup, memory or load-time verdict.
const MIN_MEASURED_RUNS: usize = 2;
const TOO_FEW_MEASURED_RUNS: &str = "fewer than 2 runs measured it";

/// The section's numbers, verdicts and caveats, as `ProduceSummary.cs` works them out.
fn compare_builds(
    label: String,
    change: Vec<BuildBenchmarkRun>,
    base: Vec<BuildBenchmarkRun>,
    release: Vec<BuildBenchmarkRun>,
    expected_runs: u64,
    expected_release: ReleaseExpectation,
) -> RunnerSection {
    let mut caveats = Vec::new();
    let change = build_benchmark_runs_statistics(&exclude_outlier_runs(
        change,
        "Change",
        expected_runs,
        &mut caveats,
    ));
    let base = build_benchmark_runs_statistics(&exclude_outlier_runs(
        base,
        "Baseline",
        expected_runs,
        &mut caveats,
    ));
    let release = build_benchmark_runs_statistics(&exclude_outlier_runs(
        release,
        "Release",
        expected_runs,
        &mut caveats,
    ));
    if base.run_count == 0 {
        caveats.push(RunnerCaveat::NoBaselineData {
            release_compared: release.run_count > 0,
        });
    }
    if release.run_count == 0 {
        match expected_release {
            ReleaseExpectation::NotGiven => {}
            ReleaseExpectation::Measured => caveats.push(RunnerCaveat::NoReleaseData),
            ReleaseExpectation::NotMeasured => caveats.push(RunnerCaveat::ReleaseNotMeasured),
        }
    }

    // the frame-time verdicts alone, as against the base; a session the release cannot be
    // compared with withholds them, and a note says why
    let release_comparison = (release.run_count > 0).then(|| {
        let incomparable = sessions_not_comparable(&change, &release);
        // too few change runs is already the base table's note
        let base_says_so = incomparable == Some(SessionsNotComparable::TooFewRuns)
            && change.run_count < 2
            && base.run_count > 0;
        if let Some(incomparable) = incomparable.filter(|_| !base_says_so) {
            caveats.push(RunnerCaveat::ReleaseSessionsNotComparable(incomparable));
        }
        let frame_time_verdicts = frame_time_verdicts(&label, &change, &release, incomparable);
        ReleaseComparison {
            release,
            frame_time_verdicts,
        }
    });

    let baseline_comparison = (base.run_count > 0).then(|| {
        let incomparable = sessions_not_comparable(&change, &base);
        if let Some(incomparable) = incomparable {
            caveats.push(RunnerCaveat::SessionsNotComparable(incomparable));
        }

        // a kind of exception only the change throws is a stronger signal than a higher count
        let mut new_kinds: Vec<(String, u64)> = change
            .exception_kinds
            .iter()
            .filter(|(kind, count)| *count >= 2 && !base.exception_kinds.contains(kind))
            .map(|(kind, count)| (kind.to_string(), count))
            .collect();
        new_kinds.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        if !new_kinds.is_empty() {
            caveats.push(RunnerCaveat::NewExceptionKinds(new_kinds));
        }

        let frame_time_verdicts = frame_time_verdicts(&label, &change, &base, incomparable);
        let exceptions_per_run_verdict = stats::incidents_per_run_verdict(
            change.exceptions_per_run,
            base.exceptions_per_run,
            incomparable,
        );
        let measured_by_both = |change_runs: usize, base_runs: usize| {
            change_runs >= MIN_MEASURED_RUNS && base_runs >= MIN_MEASURED_RUNS
        };
        let cpu_hiccups_per_run_verdict = if measured_by_both(
            change.cpu_hiccups_per_run.run_count,
            base.cpu_hiccups_per_run.run_count,
        ) {
            stats::hiccups_per_run_verdict(
                &change.cpu_hiccups_per_run.value,
                &base.cpu_hiccups_per_run.value,
                change.cpu_hiccup_threshold_ms,
                base.cpu_hiccup_threshold_ms,
                incomparable,
            )
        } else {
            IncidentsPerRunVerdict::Withheld(TOO_FEW_MEASURED_RUNS)
        };
        let peak_memory_verdict = if measured_by_both(
            change.peak_memory_mib.run_count,
            base.peak_memory_mib.run_count,
        ) {
            stats::peak_memory_verdict(
                &change.peak_memory_mib.value,
                &base.peak_memory_mib.value,
                incomparable,
            )
        } else {
            PeakMemoryVerdict::Withheld(TOO_FEW_MEASURED_RUNS)
        };
        let load_time_verdicts = std::array::from_fn(|m| {
            let (change, base) = (&change.load_time_ms[m], &base.load_time_ms[m]);
            if measured_by_both(change.run_count, base.run_count) {
                stats::load_time_verdict(&change.value, &base.value, incomparable)
            } else {
                FrameTimeVerdict::Withheld(TOO_FEW_MEASURED_RUNS)
            }
        });
        BaselineComparison {
            base,
            frame_time_verdicts,
            exceptions_per_run_verdict,
            cpu_hiccups_per_run_verdict,
            peak_memory_verdict,
            load_time_verdicts,
        }
    });

    RunnerSection {
        title: render::display_name(&label),
        label,
        change,
        baseline_comparison,
        release_comparison,
        caveats,
    }
}

fn sessions_not_comparable(
    change: &BuildBenchmarkRunsStatistics,
    other: &BuildBenchmarkRunsStatistics,
) -> Option<SessionsNotComparable> {
    stats::sessions_not_comparable(
        change.run_count,
        other.run_count,
        change.median_sample_count,
        other.median_sample_count,
    )
}

/// The change's frame-time verdicts against another build, in the order of
/// [`stats::FRAME_TIME_METRICS`].
fn frame_time_verdicts(
    label: &str,
    change: &BuildBenchmarkRunsStatistics,
    other: &BuildBenchmarkRunsStatistics,
    incomparable: Option<SessionsNotComparable>,
) -> [FrameTimeVerdict; 6] {
    let gpu_withheld = if stats::gpu_timing_broken(&change.frame_time_ms, &other.frame_time_ms) {
        Some(stats::GPU_TIMING_BROKEN)
    } else if fleet::gpu_timing_unreliable(label) {
        Some(stats::GPU_TIMING_UNRELIABLE)
    } else {
        None
    };
    std::array::from_fn(|m| {
        stats::frame_time_verdict(
            m,
            &change.frame_time_ms[m],
            &other.frame_time_ms[m],
            incomparable,
            gpu_withheld,
        )
    })
}

/// Drops the outlier runs from a build; a build with fewer runs than expected, and every dropped
/// run, gets a note.
fn exclude_outlier_runs(
    runs: Vec<BuildBenchmarkRun>,
    build: &'static str,
    expected_runs: u64,
    caveats: &mut Vec<RunnerCaveat>,
) -> Vec<BuildBenchmarkRun> {
    if !runs.is_empty() && (runs.len() as u64) < expected_runs {
        caveats.push(RunnerCaveat::MissingRuns {
            build,
            runs: runs.len(),
            expected: expected_runs,
        });
    }
    let all: Vec<u64> = runs.iter().map(|run| run.exception_count).collect();
    let (dropped, kept): (Vec<BuildBenchmarkRun>, Vec<BuildBenchmarkRun>) = runs
        .into_iter()
        .partition(|run| stats::is_outlier(run.exception_count, &all));
    let others: Vec<u64> = kept.iter().map(|run| run.exception_count).collect();
    for run in dropped {
        caveats.push(RunnerCaveat::OutlierRunExcluded {
            build,
            exceptions: run.exception_count,
            others: others.clone(),
        });
    }
    kept
}

fn build_benchmark_runs_statistics(runs: &[BuildBenchmarkRun]) -> BuildBenchmarkRunsStatistics {
    let exceptions: u64 = runs.iter().map(|run| run.exception_count).sum();
    let summaries: Vec<&ExplorerPerfSummary> = runs
        .iter()
        .filter_map(|run| run.perf_summary.as_ref())
        .collect();
    // a scope's self time summed over every summary (two rows of one run that sanitize to the
    // same name sum), divided by the summaries: a run whose top rows leave the scope out counts
    // as 0
    let mut scope_sums: BTreeMap<&str, f32> = BTreeMap::new();
    for (name, ms) in summaries
        .iter()
        .flat_map(|summary| &summary.top_scope_self_ms)
    {
        *scope_sums.entry(name).or_default() += ms;
    }
    let mut scope_self_ms_per_run: Vec<(String, f32)> = scope_sums
        .into_iter()
        .map(|(name, sum)| (name.to_owned(), sum / summaries.len().max(1) as f32))
        .collect();
    scope_self_ms_per_run.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    // a summary measures a value or writes `n/a`, which is left out
    let cpu_hiccup_counts: Vec<f32> = summaries
        .iter()
        .filter_map(|summary| summary.cpu_frames_over_hiccup_threshold_count)
        .map(|count| count as f32)
        .collect();
    let peak_memories_mib: Vec<f32> = summaries
        .iter()
        .filter_map(|summary| summary.used_peak_mib)
        .map(|mib| mib as f32)
        .collect();
    BuildBenchmarkRunsStatistics {
        run_count: runs.len(),
        median_sample_count: stats::median_int(runs.iter().map(|run| run.sample_count)),
        frame_time_ms: std::array::from_fn(|m| {
            stats::median_and_range(runs.iter().map(|run| run.frame_time_ms[m]))
        }),
        exceptions_per_run: if runs.is_empty() {
            0.0
        } else {
            exceptions as f64 / runs.len() as f64
        },
        exception_kinds: ExceptionKindCounts::combine(runs.iter().map(|run| &run.exception_kinds)),
        cpu_hiccups_per_run: MeasuredRuns::of(cpu_hiccup_counts),
        cpu_hiccup_threshold_ms: {
            let thresholds: Vec<f32> = summaries
                .iter()
                .filter_map(|summary| summary.cpu_hiccup_threshold_ms)
                .collect();
            (!thresholds.is_empty()).then(|| stats::median_and_range(thresholds).median)
        },
        peak_memory_mib: MeasuredRuns::of(peak_memories_mib),
        scope_self_ms_per_run,
        load_time_ms: std::array::from_fn(|m| {
            MeasuredRuns::of(runs.iter().filter_map(|run| run.load_time_ms[m]).collect())
        }),
        variant_loads: std::array::from_fn(|k| {
            summaries
                .iter()
                .filter_map(|summary| {
                    Some(VariantLoadSums {
                        load_count_sum: summary.load_count_by_kind[k]?,
                        variant_load_count_sum: summary.variant_load_count_by_kind[k]?,
                    })
                })
                .reduce(|sum, run| VariantLoadSums {
                    load_count_sum: sum.load_count_sum + run.load_count_sum,
                    variant_load_count_sum: sum.variant_load_count_sum + run.variant_load_count_sum,
                })
        }),
    }
}

/// A path's file name, for a message: never the folders above it.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The lines of a file as .NET's `StreamReader.ReadLine` splits them (`\n`, `\r\n` and a lone
/// `\r` each end one), as UTF-8 with invalid bytes replaced and a byte-order mark dropped: the
/// C# reads both files this way.
struct Lines<R> {
    reader: R,
    pending: std::collections::VecDeque<String>,
    first: bool,
}

impl<R: BufRead> Lines<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            pending: Default::default(),
            first: true,
        }
    }
}

impl<R: BufRead> Iterator for Lines<R> {
    type Item = io::Result<String>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.pending.is_empty() {
            let mut chunk = Vec::new();
            match self.reader.read_until(b'\n', &mut chunk) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(error) => return Some(Err(error)),
            }
            if std::mem::take(&mut self.first) && chunk.starts_with(b"\xEF\xBB\xBF") {
                chunk.drain(..3);
            }
            let ended = chunk.last() == Some(&b'\n');
            if ended {
                chunk.pop();
                if chunk.last() == Some(&b'\r') {
                    chunk.pop();
                }
            }
            let mut parts: Vec<&[u8]> = chunk.split(|b| *b == b'\r').collect();
            // the end of the file after a lone `\r` is no line of its own
            if !ended && parts.last().is_some_and(|part| part.is_empty()) {
                parts.pop();
            }
            self.pending.extend(
                parts
                    .into_iter()
                    .map(|part| String::from_utf8_lossy(part).into_owned()),
            );
        }
        self.pending.pop_front().map(Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(bytes: &[u8]) -> Vec<String> {
        Lines::new(bytes).map(Result::unwrap).collect()
    }

    #[test]
    fn a_release_session_that_cannot_be_compared_withholds_its_verdicts_and_says_why() {
        let run = || BuildBenchmarkRun {
            sample_count: 1000,
            frame_time_ms: [10.0; 6],
            exception_count: 0,
            exception_kinds: ExceptionKindCounts::default(),
            perf_summary: None,
            load_time_ms: [None; 2],
        };
        let section = compare_builds(
            "apple-m1".to_owned(),
            vec![run(), run(), run()],
            vec![run(), run(), run()],
            vec![run()],
            3,
            ReleaseExpectation::Measured,
        );
        let comparison = section.release_comparison.as_ref().unwrap();
        assert!(comparison
            .frame_time_verdicts
            .iter()
            .all(|verdict| *verdict == FrameTimeVerdict::Withheld("too few runs")));
        assert!(section.caveats.iter().any(|caveat| matches!(
            caveat,
            RunnerCaveat::ReleaseSessionsNotComparable(SessionsNotComparable::TooFewRuns)
        )));
        assert!(!section
            .caveats
            .iter()
            .any(|caveat| matches!(caveat, RunnerCaveat::SessionsNotComparable(_))));

        // one change run: the base's note says it once, the release adds none
        let section = compare_builds(
            "apple-m1".to_owned(),
            vec![run()],
            vec![run(), run(), run()],
            vec![run(), run(), run()],
            3,
            ReleaseExpectation::Measured,
        );
        let too_few = |caveat: &&RunnerCaveat| {
            matches!(
                caveat,
                RunnerCaveat::SessionsNotComparable(SessionsNotComparable::TooFewRuns)
                    | RunnerCaveat::ReleaseSessionsNotComparable(SessionsNotComparable::TooFewRuns)
            )
        };
        assert_eq!(section.caveats.iter().filter(too_few).count(), 1);

        // no baseline runs: the note says the release table still compares
        let section = compare_builds(
            "apple-m1".to_owned(),
            vec![run(), run(), run()],
            Vec::new(),
            vec![run(), run(), run()],
            3,
            ReleaseExpectation::Measured,
        );
        assert!(section.release_comparison.is_some());
        assert!(section.caveats.iter().any(|caveat| matches!(
            caveat,
            RunnerCaveat::NoBaselineData {
                release_compared: true
            }
        )));
    }

    #[test]
    fn the_hiccup_and_memory_verdicts_each_need_two_runs_a_build_that_measured_the_value() {
        let run = |summary: Option<ExplorerPerfSummary>| BuildBenchmarkRun {
            sample_count: 1000,
            frame_time_ms: [10.0; 6],
            exception_count: 0,
            exception_kinds: ExceptionKindCounts::default(),
            perf_summary: summary,
            load_time_ms: [None, None],
        };
        let summary = |hiccups: Option<u64>, mib: Option<u64>| {
            Some(ExplorerPerfSummary {
                cpu_frames_over_hiccup_threshold_count: hiccups,
                used_peak_mib: mib,
                ..Default::default()
            })
        };
        let compare = |change, base| {
            compare_builds(
                "apple-m1".to_owned(),
                change,
                base,
                Vec::new(),
                3,
                ReleaseExpectation::NotGiven,
            )
            .baseline_comparison
            .unwrap()
        };
        // three runs a build, the summary in one change run only
        let comparison = compare(
            vec![run(summary(Some(9), Some(400))), run(None), run(None)],
            vec![
                run(summary(Some(1), Some(300))),
                run(summary(Some(1), Some(300))),
                run(None),
            ],
        );
        assert_eq!(
            comparison.cpu_hiccups_per_run_verdict,
            IncidentsPerRunVerdict::Withheld(TOO_FEW_MEASURED_RUNS)
        );
        assert_eq!(
            comparison.peak_memory_verdict,
            PeakMemoryVerdict::Withheld(TOO_FEW_MEASURED_RUNS)
        );

        // two summaries a build, the change's hiccup counts `n/a`: no hiccup verdict
        let comparison = compare(
            vec![
                run(summary(None, Some(400))),
                run(summary(None, Some(400))),
                run(None),
            ],
            vec![
                run(summary(Some(1), Some(300))),
                run(summary(Some(1), Some(300))),
                run(None),
            ],
        );
        assert_eq!(
            comparison.cpu_hiccups_per_run_verdict,
            IncidentsPerRunVerdict::Withheld(TOO_FEW_MEASURED_RUNS)
        );
        assert!(matches!(
            comparison.peak_memory_verdict,
            PeakMemoryVerdict::MoreMemory(_)
        ));

        let comparison = compare(
            vec![
                run(summary(Some(9), Some(400))),
                run(summary(Some(9), Some(400))),
                run(None),
            ],
            vec![
                run(summary(Some(1), Some(300))),
                run(summary(Some(1), Some(300))),
                run(None),
            ],
        );
        assert_eq!(
            comparison.cpu_hiccups_per_run_verdict,
            IncidentsPerRunVerdict::More
        );
        assert!(matches!(
            comparison.peak_memory_verdict,
            PeakMemoryVerdict::MoreMemory(_)
        ));
    }

    #[test]
    fn a_fleet_leg_in_chrome_on_macos_gets_no_gpu_verdict() {
        let run = |cpu: f32, gpu: f32| BuildBenchmarkRun {
            sample_count: 1000,
            frame_time_ms: [cpu, cpu, cpu, gpu, gpu, gpu],
            load_time_ms: [None, None],
            exception_count: 0,
            exception_kinds: ExceptionKindCounts::default(),
            perf_summary: None,
        };
        // the change's runs are all slower than the baseline's, on the CPU and on the GPU
        let verdicts = |label: &str| {
            let change = vec![run(30.0, 18.0), run(30.5, 18.2), run(31.0, 18.4)];
            let base = vec![run(20.0, 9.0), run(20.5, 9.2), run(21.0, 9.4)];
            compare_builds(
                label.to_owned(),
                change,
                base,
                Vec::new(),
                3,
                ReleaseExpectation::NotGiven,
            )
            .baseline_comparison
            .unwrap()
            .frame_time_verdicts
        };
        let unreliable = FrameTimeVerdict::Withheld(stats::GPU_TIMING_UNRELIABLE);
        let on_macos = verdicts("apple-m1-chrome");
        assert!(matches!(on_macos[0], FrameTimeVerdict::Slower(_)));
        assert!(matches!(on_macos[1], FrameTimeVerdict::Slower(_)));
        assert_eq!(on_macos[3], unreliable);
        assert_eq!(on_macos[4], unreliable);
        assert_eq!(on_macos[5], FrameTimeVerdict::Informational);
        for label in ["intel-i5-chrome", "local-chrome", "apple-m1"] {
            let elsewhere = verdicts(label);
            assert!(
                matches!(elsewhere[3], FrameTimeVerdict::Slower(_)),
                "{label}"
            );
            assert!(
                matches!(elsewhere[4], FrameTimeVerdict::Slower(_)),
                "{label}"
            );
        }
    }

    #[test]
    fn the_variant_loads_sum_over_the_summaries_that_hold_both_counts() {
        let run = |load_count_by_kind, variant_load_count_by_kind| BuildBenchmarkRun {
            sample_count: 1000,
            frame_time_ms: [10.0; 6],
            load_time_ms: [None, None],
            exception_count: 0,
            exception_kinds: ExceptionKindCounts::default(),
            perf_summary: Some(ExplorerPerfSummary {
                load_count_by_kind,
                variant_load_count_by_kind,
                ..ExplorerPerfSummary::default()
            }),
        };
        let statistics = build_benchmark_runs_statistics(&[
            run([Some(100), Some(10), None], [Some(40), Some(0), None]),
            run([Some(100), Some(10), Some(2)], [Some(60), None, Some(2)]),
        ]);
        let sums = |load_count_sum, variant_load_count_sum| {
            Some(VariantLoadSums {
                load_count_sum,
                variant_load_count_sum,
            })
        };
        assert_eq!(
            statistics.variant_loads,
            [sums(200, 100), sums(10, 0), sums(2, 2)]
        );
    }

    #[test]
    fn lines_end_as_dotnet_ends_them() {
        assert_eq!(lines(b"a\r\nb\nc"), ["a", "b", "c"]);
        assert_eq!(lines(b"a\r\rb\n"), ["a", "", "b"]);
        assert_eq!(lines(b"a\r"), ["a"]);
        assert_eq!(lines(b"\n\n"), ["", ""]);
        assert_eq!(lines(b""), Vec::<String>::new());
        assert_eq!(lines(b"\xEF\xBB\xBFa\n\xEF\xBB\xBFb"), ["a", "\u{FEFF}b"]);
    }
}
