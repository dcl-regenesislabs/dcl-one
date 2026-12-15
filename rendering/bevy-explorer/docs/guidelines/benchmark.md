# Benchmark

The Bevy benchmark compares the web app of a dcl-one PR with main in Chrome on physical laptops.
`decentraland/performance-testing` owns the laptops, the measurements and publication of the
report to the PR's existing CI status comment. The dispatcher reaches the fleet only through the
`dcl-perf-dispatch` GitHub App. For a comparison on your own machine, use the
[benchmark CLI](#the-runner).

Performance-testing also owns the Unity benchmark. For a comparison with unity-explorer,
record the revisions, scenario and hardware alongside dated results from the authorized runs.

## Remote PR benchmarking

Set the dcl-one Actions repository variable `BEVY_PERF_REMOTE_ENABLED` to `true` to enable the
[hosted dispatch workflow](../../../../.github/workflows/bevy-explorer-benchmark-dispatch.yml).
With the variable unset or false, dcl-one sends no benchmark requests.

While the variable is `true`, a PR is benchmarked only when it has the `performance-suite` label.
Add the label, then push or reopen the PR: CI reads the label when a run starts, and re-running
an earlier run does not see it. CI builds an optimized web app for a labelled PR. An unlabelled
PR that compiles the engine skips wasm-opt, as every PR does while the variable is off. PRs
reusing a main engine use that optimized engine. Main and manual CI builds stay optimized.
Remove the label to stop further benchmarks of the PR.

**The label is a temporary measure.** The benchmark is meant to run for every PR that changes
the Explorer. The laptops cannot take that many builds yet: each runs one job at a time and
their queue is shared with the Unity benchmark (see [The fleet](#the-fleet)), so dispatching
every eligible build fills the queue. When the fleet has the capacity, remove the label
condition from the dispatcher (`LABEL` in `tooling/benchmark-dispatch.py`) and from
*Bevy Explorer / CI* (`BEVY_WEB_OPT` and the build manifest step), so every eligible build is
dispatched again.

A labelled PR's laptop runs also require a change to an input of the Bevy web build, such as the engine,
web HUD or a shared dependency the HUD imports. Documentation, unrelated Sites or Catalyst
changes, and headless-only changes skip the laptops. Explorer CI can also rebuild the web app
when it cannot compare revisions. That fallback build does not trigger a benchmark.

After *Bevy Explorer / CI* succeeds for a same-repository `pull_request` event, the dispatcher
checks that the PR is open and has the label now, its current head matches the run and the run has exactly one unexpired
`bevy-explorer-web-<sha>` artifact. The artifact name can include the CI merge SHA. The dispatcher
requires the build manifest that Explorer CI publishes for that exact artifact ID when a changed
web input qualifies. The hosted dispatch job rechecks the PR head, label, CI run and artifact before minting the App
token. If the PR head, run attempt or artifact has changed, or the label is gone, it skips dispatch and records why
in the Actions run. A new PR head triggers another benchmark once its own eligible build succeeds.

The App dispatches `bevy-explorer-benchmark.yml` on `main` in `decentraland/performance-testing`
with `pr`, `change_sha` and `artifact_id`. A maintainer can also start *Bevy Explorer / Benchmark* on `main` in
the private repository, supplying the open PR number or URL, its current head SHA and
the web artifact ID from that PR's successful CI run. In both cases the private workflow verifies
the ID and its source run before using the build. An optional `base_sha` selects a successful CI build of that commit on dcl-one main. The default uses the latest
eligible main web build. The private form also accepts `runs` (1 to 3 measured runs per build).

Hosted jobs authenticate to dcl-one with `dcl-perf-results`. They check that both web apps are
optimized and mirror the apps and native benchmark tools by artifact ID into the private run.
The tools, including the Linux reporter, come from successful pushes to dcl-one main. Laptops
receive these mirrored artifacts and run one warm-up per build, then alternate measured PR and
main runs. Operators select the available laptops in performance-testing. A hosted job writes
the resulting report to the *Performance* section of the existing dcl-one CI comment. That
section keeps the last report across pushes. Compare the full SHA beside `change:` at the
top of the report with the current PR head to see whether the numbers apply to this revision.
The private run keeps the report, per-run CSVs and logs.

### Set up and pilot

1. Scope the `dcl-perf-dispatch` GitHub App installation to
   `decentraland/performance-testing` with repository **Actions: Read and write** permission.
2. In dcl-one **Settings → Environments**, configure `performance-testing-dispatch` with a deployment
   branch rule for `main` only. Leave **Required reviewers** unset so eligible builds dispatch automatically.
   Store the App's **Client ID** in the environment variable `PERF_DISPATCH_APP_CLIENT_ID`
   and its private key in the environment secret `PERF_DISPATCH_APP_PRIVATE_KEY`.
   [GitHub environment settings](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments)
3. Scope the `dcl-perf-results` GitHub App installation to `decentraland/dcl-one` with
   **Actions: Read** and **Pull requests: Read and write**. In the private repository's
   `dcl-one-results` environment, store its Client ID in the variable `DCL_ONE_RESULTS_APP_CLIENT_ID`
   and its private key in the secret `DCL_ONE_RESULTS_APP_PRIVATE_KEY`. Only GitHub-hosted
   jobs in the private workflow mint tokens for artifact access and PR status updates.
   Restrict deployments to `main` in `dcl-one-results`. Verify that the laptops are registered
   for performance-testing and that dcl-one has no repository or runner-group access to them.
4. Choose one available laptop in the private workflow, an open same-repository PR and an
   optimized main baseline. Record the PR's existing CI status comment URL. If its current
   head already has an optimized web artifact from a successful *Bevy Explorer / CI*
   `pull_request` run, a maintainer can select that SHA and artifact ID for a manual run of the private
   benchmark on `main` while `BEVY_PERF_REMOTE_ENABLED` is off.
5. For the first dispatch from dcl-one, merge both workflows to their default branches and
   confirm the dispatch environment is restricted to `main`. Set `BEVY_PERF_REMOTE_ENABLED`
   to `true` in dcl-one, add the `performance-suite` label to the pilot PR and push a web
   change to it. When CI succeeds, open the
   private run linked in the dispatch job summary. Verify that it started automatically for
   the same PR head and web artifact ID. Push a second web change and match the next
   successful build to its own benchmark run.
6. Confirm the private workflow resolves the selected PR and main artifacts, rejects stale
   inputs and produces a usable one-laptop report. Open the recorded comment URL and verify
   its *Performance* section contains the report and the other CI sections are intact.
   If the results App is denied the edit, retain the private report, roll back remote dispatch
   and resolve publication to that same comment before re-enabling dispatch.

Remote dispatch is off by default. App installation, runner configuration and the
first live dispatch are separate rollout steps. If a dispatch times out or returns an ambiguous
response, check the private workflow's run list for the PR and SHA before retrying. GitHub may
have accepted the request before the response was lost.

### Roll back

Unset `BEVY_PERF_REMOTE_ENABLED` or set it to `false` to stop new dispatches from dcl-one.
Remove the `performance-suite` label from a PR to stop them for that PR alone.
Cancel any in-flight dispatch jobs or private benchmark runs you intend to stop.

## The fleet

The private performance-testing repository owns the runner registrations and laptop selection.
Each laptop needs Chrome, an unlocked desktop session with the display on, and a job-started
hook that clears the job workspace. A laptop runs one job at a time, so Unity and Bevy
measurements share the same queue. See the Windows and macOS runner setup in that repository's README.

## Scenarios

For a local comparison, pass the same realm and page parameters to both builds with
`benchmark leg --realm <realm> --query <query>`. The [scenario presets](../../../../tooling/benchmark-scenarios.json)
give the exact values for these examples. Choose builds that both support the selected
[launch options](#launch-options).

| Preset | Workload |
| --- | --- |
| `spawn` | Stand at the spawn point of `supportteam.dcl.eth`. |
| `genesis-walk` | Start west of Genesis Plaza and walk in with `position=-12,2&autopilotWalkTo=0,2`. |
| `avatars-100`, `avatars-400` | Add 100 or 400 demo avatars in front of the player as measurement starts. |

Each build sees the current world content. Keep the realm and its scenes stable through both
warm-ups and the interleaved measurements.

## The report

`benchmark report` (`local-harness/benchmark/src/report/`) turns the legs' results into one
Markdown section. The private workflow publishes a PR-versus-main report. A local comparison
can also include a release build.

- **Sections.** Every folder under its `DIR` that holds a `runs_on.txt` is a section, named from the
  label: a fleet leg's `<runner label>-chrome` is `<machine> (Chrome)`, for example
  `intel-i5-chrome` is *Intel Core i5 (Chrome)*. An unrecognized label, such as the local
  default `local-chrome`, is shown as it is. A section reads each
  `change_build_<i>.csv`, `base_build_<i>.csv` and `release_build_<i>.csv` with the `.log` of the
  same name; with no base runs its table has one column and a note says so.
- **Against the latest release.** A section with release runs has a second table, *Against the
  latest release*: samples and the six frame-time metrics of the release and the change, Δ (change
  minus release) and the same verdicts as against the base. Release runs that crashed or were
  excluded get the same notes, named *Release*; when the legs measured the release and none of a
  section's release runs produced data, the section says "No Release run produced data"; when the
  leg could not download or warm the release up (`release_not_measured.txt`), it says the release
  was not measured on that laptop.
- **Layout.** `## <title>`, a line naming the pull request, the change, base and release builds and
  the run, the **Overall** headline when a section has data, the **Against the latest release**
  headline when the legs measured the release, a collapsed *How to read this table*, the sections
  in path order, and a line for every expected label that left no results:
  "*name* produced no results (its job failed, timed out or was skipped)".
- **Exit code.** 0 when a section has data; 2 when none has, after writing the file anyway; 64 for
  a `--pr` or `--expected-runs` that is not a whole number, with no file written.
- **Machine lines.** With `--machines <file>` (`REPORT_MACHINES`), it also writes one line per
  section and per expected label without one: the label, the section's title and its verdicts in
  one cell, tab-separated. The cell lists every 🔴 verdict, then every 🟢 one (`CPU average 6%
  slower`, `Peak memory 9% less`, `Exceptions per run more`), one per line; or `⚪ no significant
  change`, `⚠️ not compared` (no base run), `⚠️ no results` or `⚠️ results unreadable`. A cell is
  one laptop's own verdicts: unlike the headline, it does not wait for a second laptop.

### Reading the results

Each section is a table, **Metric | Baseline | Change | Δ | Result**: *Samples* (the median rows
per run, × the runs), CPU and GPU *average*, *1% worst* and *0.1% worst* frame time (the mean of
the worst 1% or 0.1% of a run's frames, the
[GamersNexus](https://www.youtube.com/watch?v=WcTxrzFqdyw#t=34m17s) method), *Exceptions per
run*, and, where a run's log holds the engine's `perf_summary` lines ([Files](#files)),
*Hiccups per run* (frames over the engine's hiccup threshold, shown with the threshold) and
*Peak memory* (the engine's peak memory in MiB), with a collapsed *Top scopes* list of the
profiler's scopes and their self time per run ([profiling](profiling.md); a release build, without
the `performance-profiler` feature, lists none), the 15 highest by the
larger of the two builds' values, so a scope that fell out of one build's top rows stays listed.
A build's value is the scope's self time summed over its summaries, divided by their number: a
run whose top 30 leave the scope out counts as 0. Where a run's log holds the load-time entries
([Files](#files)), *Time to world* (app start to arriving in world; on the web the page load and
the wasm download and compile come first and are not counted) and *First ring ready* (the spawn
scene's spawn to it and every scene within one parcel of the player being ready) follow, in
seconds, then, where the `perf_summary` lines hold them, *Scene*, *Wearable* and *Emote loads from
variants*.

- A value is the **median** of the build's runs, followed by the **(min–max)** range when the runs
  differ. A wide range means a noisy metric, where small differences mean little.
- **Δ** is Change minus Baseline: negative means Change is faster.
- **Result:**
  - **🟢 _N_% faster / 🔴 _N_% slower:** the two builds' runs are fully separated (every run of one
    build faster than every run of the other; with 3 runs a build, the most extreme outcome of a
    permutation test, one-sided p = 0.05), and the medians differ by at least 3% and at least
    0.5 ms. Only then is a percentage shown, so a noisy number never reads as a win.
  - **⚪ within noise:** the runs overlap or the difference is small. Treat it as no change.
  - **🟢 fewer / 🔴 more hiccups:** the exceptions rule applied to the hiccup medians; **🟢 _N_%
    less / 🔴 _N_% more memory:** the frame-time rule applied to the peak memory medians, with an
    absolute floor of 32 MiB. Each needs 2 runs per build whose summary line measured the value
    (an `n/a` does not count); with fewer the row reads *⚠️ no verdict — fewer than 2 runs
    measured it*.
  - **🟢 _N_% faster / 🔴 _N_% slower** on *Time to world* and *First ring ready*: the
    frame-time rule with an absolute floor of 0.5 s, given 2 runs per build whose log holds the
    entry; with fewer the row reads *⚠️ no verdict — fewer than 2 runs measured it*.
  - **— informational:** the 0.1% worst rows and the variant load rows; they never get a verdict.
    The 0.1% worst rows average the two or three worst frames of a run, so one OS hiccup moves
    them by tens of percent; the variant load rows are shares of each build's own reads.
  - **⚠️ no verdict — _reason_:** the sessions cannot be compared. *too few runs*: a build has
    fewer than 2 usable runs. *sample counts differ*: the builds' median row counts are more than
    1.5× apart, so one did not run the whole session. *GPU timing not working* (GPU rows only): a
    build's GPU average is under 1 ms, so its GPU column is mostly zeros ([GPU time](#gpu-time)).
    *GPU timing unreliable on Metal* (GPU rows only): a fleet leg in Chrome on macOS
    ([GPU time](#gpu-time)).
    *implausibly small values*: a median under 1 ms.
- ***Kind* loads from variants** is each content type's (scene, wearable, emote) share of the
  texture and `.glb` reads a Bevy variant answered, of that build's own reads summed over its
  `perf_summary` lines, shown when a build's summaries hold the counts, always
  *— informational* with no **Δ**. [Bevy variant coverage](#bevy-variant-coverage) reads them.
- **Exceptions per run** is the average number of exceptions in a run's log, counted up to the exit
  marker, so teardown errors do not count ([The run](#the-run)). It is 🔴 *more errors* or 🟢 *fewer
  errors* only when the builds differ by at least 2 per run and by 1.5× the other build (taken as
  at least 1), so one transient network error does not flip it; otherwise ⚪ *no significant
  change*. Kinds the baseline never threw are listed under the table, and the *Exception
  breakdown* totals every kind across the runs as `[CATEGORY] Type`: the explorer's report category
  and the exception type.
- A run that logged **unusually many exceptions**, at least 10 and 5× the median of its build's
  runs (a service was down during it), is left out of every number and named under the table.
- "Only *n* of *m* … runs produced data": the missing runs left no CSV (the app crashed or never
  reached the world) or only a `.csv.partial` ([The runner](#the-runner)).
- "No Baseline run produced data": every base run of the section crashed, or none was measured
  (`leg` without `--base`). The table shows the change alone, with no verdicts; a release table,
  when the section has one, still compares the change with the release.
- "Could not gather the results of …": a file of the section could not be read, for example a CSV
  with a header and no rows, and the whole section is lost. `measure` sets such CSVs aside as
  `.csv.partial`, so a leg's own files do not cause it.
- The **Overall** headline is what to act on: the regressions if there are any, else the
  improvements, else "✅ no significant changes"; when no section had base runs, "⚠️ nothing was
  compared — no Baseline run produced data". It names a metric only when it moved on two or
  more laptops, or by 10% or more on one: with about five verdict rows on each of up to five
  laptops, one modest 🟢 or 🔴 cell turns up by chance now and then, so a single cell is never a
  conclusion. An exceptions verdict needs two laptops.
- The **Against the latest release** headline picks the release table's frame-time verdicts by the
  same rules; when the report was told of a release (`--release`) and no section has release runs,
  it says "⚠️ nothing was compared — no Release run produced data", or, when every leg with data
  wrote `release_not_measured.txt`, "⚠️ not measured on any laptop — its download or warm-up
  failed". The badge reads the **Overall** line only.

Treat small GPU differences with caution: in this scene the GPU average is a few milliseconds
(measurements (evidence supplied for the task)), near the noise floor, so most GPU changes rightly stay ⚪.

## Launch options

| Meaning | Native | Web |
| --- | --- | --- |
| Run the benchmark session | `--autopilot` | `?autopilot` (launch param) |
| Write the CSV | `--csv <path>` | `?perfCsv` (page param): the stream carries the CSV |
| Write the log | `--log-file <path>`, or `-logFile <path>` | `?perfStream=<same-origin path>` (page param): the log streams there |
| World | `--realm supportteam.dcl.eth` | `?realm=supportteam.dcl.eth` |
| Walk in while measuring | `--autopilot-walk-to <x,y>` | `?autopilotWalkTo=<x,y>` (launch param) |
| A crowd while measuring | `--autopilot-avatars <n>` | `?autopilotAvatars=<n>` (launch param) |

The page hands `perfStream` and `perfCsv` to `engine_set_perf_stream(path, csv)` before
`engine_run` (`src/web.rs`). A launch with no CSV destination is the warm-up.

The web switches act only on a loopback host (`localhost`, `*.localhost`, `127.0.0.1`, `[::1]`),
where the runner serves the web app. Anywhere else the page ignores `autopilot`,
`autopilotWalkTo`, `autopilotAvatars`, `perfStream` and `perfCsv` outright: it does not boot in
autopilot mode, leaves the autopilot's keys out of the engine's launch options (absent, not
`false`; `AUTOPILOT_PARAMS` in `library/explorer-core/lib/webParams.ts`), starts no stream, and
offers no warning to click through. A link cannot start an unattended session or send the log anywhere. Natively
`--autopilot` is the user's own flag. The Sites `/play` page never runs the benchmark: it ignores
the switches on every host. `perfStream` is a path on the page's own origin: a leading slash, no
query or fragment.

The native client is measured by hand; the fleet runs only the web app. Per build, one warm-up
launch without `--csv`, then the measured launches interleaved with the other build's, 15 s apart:
`<exe> --log-file <dir>/<build>_<i>.log --autopilot --csv <dir>/<build>_<i>.csv --realm
supportteam.dcl.eth`, where `<build>` is `change_build`, `base_build` or `release_build`. Then write a label into
`<dir>/runs_on.txt` and run `benchmark report <dir>` ([The runner](#the-runner)). A run that
leaves no CSV counts as crashed.

A walk-in measures content that loads during play instead of behind the loading backdrop:
- **How it moves:** with `--autopilot-walk-to <x,y>` (`?autopilotWalkTo=<x,y>` on the web), once
  measuring starts the player moves in a straight line from where it arrived to the centre of
  that parcel at 6 m/s, facing it, then stands there for the rest of the 90 s. It is read as
  `--position` is (`IVec2Arg`); a value that is not a parcel fails the run (exit code 1) instead
  of standing still.
- **Where to start:** arrive with `--position` more than the load distance from the target scene,
  so it loads on the way. Walking never raises the backdrop; only a teleport or a realm change
  does.
- **An SDK6 scene is a valid start.** A scene with no `runtimeVersion` 7 in its metadata starts
  through the SDK6 adapter built into the Explorer, and the backdrop lifts as for an SDK7 scene.
- **How the walk is done:** it sets the position on the ground plane each frame
  (`src/autopilot/walk.rs`), so no wall stops it and every run takes the same path; the physics
  keeps the height.
- **Example, into Genesis Plaza** (parcels −3…3, −4…9): `--realm
  https://realm-provider-ea.decentraland.org/main --position -12,2 --distance 100
  --autopilot-walk-to 0,2` arrives on an empty parcel 136 m west of it and walks 192 m in,
  through the SDK7 "Genesis Plaza - Roads". The `genesis-walk` [scenario](#scenarios) is this
  walk on the web, at the default load distance.

A crowd measures avatars: with `--autopilot-avatars <n>` (`?autopilotAvatars=<n>` on the web),
on the first measured frame the run spawns `n` demo avatars (at most 1024) in the grid that
`/avatar_demo` uses, turned to stand in front of where the player faces, each with the same
seeded look in every run and build (SplitMix64, independent of the `rand` version): the looks
`/avatar_demo seed 1` then `spawn <n>` gives, as the avatar sweep's defaults do. It also
lifts the Max Avatars cap for the session, so every one is built and drawn, as is every other
avatar in the realm. A count of 0 or over 1024 is refused natively and fails a web run (exit
code 1); a web value that is not a number fails the page's launch of the engine instead. The measured 90 s
include loading and building them, then drawing the whole crowd (`spawn_autopilot_crowd` in
`crates/avatar/src/debug_avatars.rs`). It needs no scene preview mode. Without a CSV destination
(the warm-up) neither the walk nor the crowd happens.

## The run

`crates/common/src/autopilot.rs` holds what the run and the output share: `Autopilot { measure }`
and `AutopilotPhase`.

- `Arriving` while signing in and loading, nothing recorded; `Measuring` from the first frame in
  world; `Ending` after 90 s of real time (exit code 0), or on failure (exit code 1: no usable
  identity, sign-in failed, signed in as anything but a guest account, not in world within
  300 s, out of world while measuring, a CSV that cannot be created, written or flushed). A
  `--log-file` that cannot be created, or a `--csv` whose folder does not exist, ends a desktop
  run with exit code 1 before the app starts, so no run goes uncounted; the reason is also
  written to the session log at once. The warm-up goes from arriving straight to `Ending`.
- Then one info line under target `autopilot`, `[ExitUtils] Exit requested at <RFC 3339 UTC>`:
  the exit marker. The report counts no exception after it, so teardown errors don't count.
  Desktop exits with the code; the web page sends `end`. After the marker a native run still
  closes its rooms and CEF before the process ends, and that can take a while or hang, so
  whatever launches a native run needs a kill timeout of its own; the runner has one for Chrome.
- In world means signed in, no `WorldHold`, the realm connected and the player's `OutOfWorld`
  seen and then cleared (the spawn scene is ready). Leaving it while measuring ends the run
  with exit code 1 and one error under `autopilot`: the rows of an emptied world would read as
  a faster build. Each phase change is an info line under `autopilot` (`src/autopilot.rs`).
- Unattended: the run signs in only with the local guest, never with an account stored on the
  machine or in the Chrome profile. The guest is made once, with no network call, and its root
  key is kept; every run signs a fresh 30-day identity with that key, so the address never
  changes. Natively the engine keeps the root key in its config (`/login_local_guest`); on web
  the shell keeps it in the profile (`react-web/src/shell/localGuest.ts`) and holds the signed
  identity for the page without storing it, so a stored account is neither used nor replaced,
  and signing in or out of an account leaves the key alone. The shell makes the guest on
  loopback hosts only. Natively and on the web, a kept key that is not a key fails the run and
  is left as it is, instead of becoming a new account. The engine also ends a run signed in as
  anything but a guest account (exit code 1), a throwaway guest included. The app page opened
  on its own, outside the shell, has nowhere to keep the key: the sign-in fails, and with it the
  run. No thirdweb call: thirdweb refuses `localhost` origins.
- No lobby, destination picker, welcome page or sign-in screen. Scene permission prompts are
  answered without UI by a fixed table (`common::autopilot::permission`): Fetch and Websocket
  allowed, since scenes need them for their workload; Teleport, ChangeRealm, portables, Web3,
  clipboard and OpenUrl denied, so the player stays at spawn; SendLocalFilePaths denied, so no
  local portable's file path reaches other players. What the normal rules would ask a person for a scene the
  player is not in is denied; Fetch, Websocket and HideAvatarsNametags, which any scene may use,
  follow the table. Stored rules are ignored, so every machine runs the
  same policy.
- On web, when the engine ends its own run (`AppExit`), it tells the page (`__engineExit`, with or
  without a stream), and the crash watchdog and the bridge-readiness banner stand down
  (`__engineExited`).

## Files

- **CSV**: UTF-8 without BOM, CRLF line ends, the header
  `"Frame","CPU Time","GPU Time"`, then one row per measured frame, `frame,cpu_ms,gpu_ms`, with `.`
  decimals and no grouping or quotes. Created when `Measuring` starts, so a run that never arrives
  leaves none. A CSV that cannot be created, written or flushed ends the run with exit code 1
  (`common::autopilot::CsvFailed`).
  - CPU is the frame's wall-clock time (`Time<Real>` delta): the main thread's whole frame, waits
    included, so the CPU average ≈ 90 s ÷ samples. `Time<Real>` takes the render world's
    end-of-render instant, so a row is offset from the frame it names by two to three frames; the
    sum and the percentiles are exact.
  - GPU is the latest `gpu/frame_time` measurement ([GPU time](#gpu-time)), 0 while there is
    none. A measurement is recorded after the GPU finishes the frame and its readback has been
    read: three frames after that frame when the GPU finishes each frame before the next one is
    submitted, later when it does not. So a row's value is that of the frame three frames before
    it (measured in world on desktop), up to one frame behind the row's CPU value. A row whose
    frame gave no measurement carries the previous value.
- **Log**: every event as `HH:MM:SS.mmm - <color=#RRGGBB>[target]</color>: message`, the time in
  UTC, the colour carrying the level, LF line ends; further lines of a message are indented four
  spaces, so none can pass for an entry. Every error-level event and every panic is instead
  a three-line exception block: an entry with an empty message, then
  `Type: message` (`Error` for an event, `PanicException` for a panic), then a line containing
  `DebugLogReportHandler:LogExceptionInternal` and, for an event, its `file:line`. The colour
  tags and the handler name are format markers the report counts by. Two strings are markers
  wherever they stand, so no message or category holds either: the exit marker and the handler
  name are broken with a zero-width space after their first character, except in the run's own
  exit line and each block's last line. A scene's error text cannot end the count or add to it.
  - When the measured phase ends with exit code 0, the engine logs two info-level entries under
    the target `perf_summary`, before the exit line (`src/perf/benchmark_summary.rs`). The
    first is `key=value` pairs in a fixed order: `cpu_p99_ms`,
    `cpu_frames_over_hiccup_threshold_count`, `cpu_hiccup_threshold_ms`, `gpu_p99_ms`,
    `gpu_frames_over_hiccup_threshold_count`, `used_peak_mib`, `js_heap_used_mib`,
    `entity_count`, `sample_count`, `snapshot_duration_seconds`, then `<kind>_load_count` and
    `<kind>_variant_load_count` for `scene`, `wearable` and `emote` (the session's texture and
    `.glb` reads of that content type and those a Bevy variant answered, counted with variants off
    too, from the `BEVY_VARIANTS_*_LOAD_COUNT` diagnostics of `crates/ipfs/src/bevy_variants`); a
    value the run could not measure is `n/a`. The second is `top_scopes=<name>:<self ms>,...`, up to 30 scopes by self
    time, with commas, colons and equals signs in a name replaced by spaces. The report reads the
    last pair before the exit line whose entry category is `perf_summary`
    (`report/perf_summary.rs`); a log without them gets no hiccup, memory, scope or variant rows.
  - The load times come from two entries before the exit line (`report/load_times.rs`): the
    autopilot's `phase Measuring at <s> s` (category `autopilot`, the real time since the app
    started, `src/autopilot.rs`) and the first `player's scene and first ring ready <ms> ms after the
    scene spawned` (category `scene_timing`, `crates/scene_runner/src/load_timing.rs`): the spawn
    arrival, timed while the player waits behind the loading screen for the spawn scene. The
    ring is taken around the parcel the player waits on, which in a large spawn scene can differ
    from the spawn point the player is then placed on. A log
    without one gets no row for it.
- Both formats live once in `crates/perf_output/src/format.rs`; the desktop sinks and the page's
  stream take its bytes unchanged. The log layer first replaces every credential in a message or
  a category with `REDACTED` (`crates/common/src/scrub.rs`): `access_token=` values, string
  fields named `access_token`, `accessToken`, `privateKey`, `private_key` or `signature`, and
  base64 blobs that decode to text naming a private key. The log is the run's artifact, so what
  logs it cannot leak a room token or an identity. On web a panic's block comes from the engine's
  panic hook through the same scrub (`perf_output::layer::panic_block`); the page's own blocks
  hold fixed messages only ([Browser stream](#browser-stream)). `--log-file` adds a sink: the
  session log and the crash report's touch file stay as they are.

## GPU time

The CSV's GPU column carries the diagnostic `gpu/frame_time` (`common::gpu_time::GPU_FRAME_TIME`,
in milliseconds). `crates/perf_output/src/gpu.rs` measures it in every rendering client build,
native and web, with no flag; the headless build has none. The CSV writer
(`crates/perf_output/src/csv.rs`) and the engine's system info panel
(`crates/system_ui/src/sysinfo.rs`) read it from the diagnostics store.

- **What it is.** The time between two GPU timestamps that bracket the frame's render-graph work.
  Two compute passes write them, one recorded before every node of the main render graph
  and one after every node, so both go to the GPU in the frame's own submission. Each dispatches
  one 1x1x1 workgroup of a shader that does nothing: in Chrome on macOS (Metal) a pass that holds
  no work does not write its end timestamp. Not counted:
  the render world's CPU work to prepare the frame, uploads queued ahead of the submission and
  standalone submits outside the graph. The brackets enclose the nodes that exist when the
  plugin finishes; on the first render frame it checks that every node of the graph runs
  between them and names any that does not in one warning under `gpu_time`.
- **How it is read.** The two timestamps are resolved into one of four readback slots, which is
  mapped without waiting; a later frame reads it and converts the ticks with the queue's timestamp
  period. A frame is not measured while every slot is in use: nothing blocks, nothing grows, and
  the CSV row carries the previous value. A readback that fails retires its slot for good, with
  one warning under `gpu_time`; with every slot retired nothing more is measured. A reading whose
  end is before its begin is dropped, with one warning under `gpu_time` naming the first pair.
- **Lag.** A measurement is recorded three frames after the frame it measures when the GPU
  finishes each frame before the next one is submitted, later when it does not (measured in
  world on desktop). So a row's GPU value is the GPU time of the frame three frames before it,
  or of an older one. The row's CPU value is two to three frames behind its frame, so GPU trails
  CPU by up to one frame.
- **No timestamp queries.** A device without `wgpu::Features::TIMESTAMP_QUERY` logs one info line
  under target `gpu_time` (`GPU frame time unavailable: the adapter has no timestamp queries`)
  and registers nothing: the CSV's GPU is 0 and the panel shows a dash. The report then gives no
  GPU verdict.
- **Metal in Chrome.** Some frames read back an end timestamp earlier than their begin, and a
  run can sit on one value for its whole window and on another in the next run of the same
  build (0.1 ms against about 9 ms); the cause is not known. A web build on macOS marks the GPU
  frame time unreliable: the CSV, the panel and, in `/performance_state`, `gpuFrameMs` and the
  GPU element of `frameTimeBreakdown` still carry the values, while the performance snapshot (`gpuFrameTimes`, and the analytics event's `gpu_*`
  fields), the `perf_summary` GPU figures and the bottleneck have none. The report gives no GPU
  verdict for a fleet leg in Chrome on macOS (`apple-m1-chrome`): its GPU rows read *no verdict
  — GPU timing unreliable on Metal*. A session under a label typed by hand on a Mac still gets
  GPU verdicts, so compare its GPU medians across repeated runs before reading them.
- **Chrome.** It quantises timestamps unless it starts with WebGPU developer features, which the
  runner does not do: a web GPU value is a multiple of Chrome's step, 65.536 µs in the checked
  Chrome (measurements (evidence supplied for the task)), well under the verdict's 0.5 ms threshold. A
  frame whose two timestamps quantise to the same value gives no sample, and the CSV repeats the
  previous value.
- **Seeing it.** The diagnostics log line prints when `--log-fps` is on (default: the
  `graphics.log_fps` setting, on for desktop, off on the web), also with the native CEF HUD up;
  the system info panel's `GPU :` row (`--sysinfo`) shows only while the `graphics.log_fps`
  setting is on, as the smoothed value or a dash. The panel belongs to the engine's own UI, which
  the native HUD hides: look for the row in a run without the HUD (for example
  `--system-scene none`).
- **Cost.** Its cost is in measurements (evidence supplied for the task).
- Which backends expose timestamp queries is in the [platform guide](platforms.md#gpu-timestamps).

**Tests.** The unit tests cover the sample arithmetic, the slot ring and the publisher. Two test
files under `crates/perf_output/tests/` need a GPU, so their tests are `#[ignore]`d and CI
skips them: `gpu_timestamps.rs` (a bracket pass writes its timestamp) and
`gpu_frame_time.rs` (a known compute workload
reads its own time, a 50 ms stall in the render world is not counted, and a device without
timestamp queries logs its one line and registers nothing). Run them per backend, from
`rendering/bevy-explorer/source`:

```bash
WGPU_BACKEND=dx12   cargo test -p perf_output --test gpu_frame_time -- --ignored --nocapture
WGPU_BACKEND=vulkan cargo test -p perf_output --test gpu_frame_time -- --ignored --nocapture
WGPU_BACKEND=dx12   cargo test -p perf_output --test gpu_timestamps -- --ignored --nocapture
WGPU_BACKEND=vulkan cargo test -p perf_output --test gpu_timestamps -- --ignored --nocapture
```

## Browser stream

The page sends the run's bytes to the serving origin under the `perfStream` path `P`. The runner
hands it `P = /__perf/<token>`, a token it makes for each run, and answers only these routes and
the reset page's two (`reset`, `reset-done`) under `/__perf/`:

- `POST P/log` and, with `perfCsv`, `POST P/csv`: the next bytes of the file, with
  `X-Perf-Offset` set to the offset of the body's first byte. The server appends only at the
  file's length; bytes it already has get 204 and are not written twice; a gap or a differing
  overlap gets 409. One request is in flight per stream, carrying at most 1 MiB of what was
  written meanwhile; the rest goes in the next.
- `POST P/end`, once every byte is acknowledged, body
  `{"exitCode": n, "csvBytes": b, "logBytes": b, "failed": f}`: `csvBytes` and `logBytes` are the
  bytes the server acknowledged on each stream (0 for the CSV without `perfCsv`), and `failed` is
  true when either stream was given up, so the receiver can tell a truncated file from a whole
  one.
- An attempt the server leaves unanswered for 15 s is dropped and made again with the same
  offset and bytes, as is one that fails, gets 408, 429 or a 5xx; after 40 attempts the stream is
  given up. Any other 4xx gives the stream up at once (the same request would get the same
  answer), and `end` is not sent again after one.
- A panic: the engine's panic hook, on the panicking thread before it traps, hands the page what
  the engine still held (`__perfAppend`), then the panic's `PanicException` block, scrubbed and
  formatted as the desktop log's (`perf_output::layer::panic_block`, `__perfPanic`), and the page
  ends with 101.
- When the engine stops without handing over a block (a panic whose block did not arrive, a lost
  GPU device, one fatal error every frame, a hang), the page takes what the engine still held
  (`engine_perf_take`: the log it had not handed over and the CSV rows it had not flushed),
  appends a `PanicException` block of its own with a fixed message for what stopped the engine,
  holding none of the engine's or the page's text, and ends with 101, so a blank-screen run is
  never reported as a success. A stall the page shows on an error's word, about 4 s in, ends the
  run only once it has lasted as long as a hang (about 16 s), since it may still recover.
- `P` is resolved against the page's origin, and the page sends nothing when it lands anywhere
  else (`streamBase` in `deploy/web/engine/perf_stream.js`: the engine is told of no stream).
  Every request is made with `credentials: 'omit'`, `redirect: 'error'` and
  `mode: 'same-origin'`, so no cookie goes with it and a redirect fails the request like a
  dropped connection.
- The page is the only sender (`deploy/web/engine/perf_stream.js`): the engine queues its bytes
  and a system in `Update` hands them over (`__perfAppend`, `__perfEnd` on `AppExit`). A panic
  traps the engine, and the page can still finish the run; the page never calls into the engine
  to scrub after a trap.
- The bytes equal what the desktop writes to `--csv` and `--log-file`.
- One runner serves every build of a leg, and their web apps come from different commits: a
  change to this protocol must preserve compatibility with those senders. A new PR sender must
  work with the receiver built from main.
- Serve with `Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy:
  require-corp` and `Cross-Origin-Resource-Policy: cross-origin`, as set by the benchmark
  runner in `local-harness/benchmark/src/server.rs`, in a visible Chrome window: a hidden
  tab pauses the engine.

## The runner

`benchmark` (`local-harness/benchmark`, a binary of the engine workspace) is the receiver of the
browser stream, a leg's runner and the report, so the page's sender (`perf_stream.js`) and its
receiver change together. CI's *Test Suite* builds it on each platform it runs and uploads it as
`bevy-explorer-benchmark-<os>-<arch>-<sha>` (`windows-amd64`, `macos-arm64`, `linux-amd64`; kept
90 days on main, 7 otherwise). Windows and macOS run on every main push that runs the Test Suite,
and on a PR only for a [platform input](platforms.md) or `ci:macos`. A draft PR does not run the
Test Suite, so it uploads no runner until it is marked ready for review. Other PRs that run the Test
Suite, including one confined to `perf_stream.js` or `sso.ts` (which the runner's tests read),
build only the Linux runner. A change confined to other web files builds none. The private
benchmark selects its native tools from successful main pushes, including when it measures a
PR web app. Use a matching locally built runner to develop a stream format change.

| Command | Does |
| --- | --- |
| `run` | One run of a web app (a folder holding `index.html`, a `.zip` or the URL of one): serves it from `http://localhost:18742`, opens Chrome, stores `<build>.csv` and `<build>.log` in `--out`, closes Chrome on `end` or at the timeout (480 s): it asks Chrome to exit and kills it after 20 s, or after 3 s when the run is interrupted, so a cancelled job leaves none. |
| `warmup` | `run` for a warm-up: no `perfCsv`, a 300 s backstop, exit 0 whatever the run's outcome (130 when interrupted, 64 and 70 as for `run`). |
| `fetch` | Downloads or unpacks a web app (a folder, a `.zip` or the URL of one) into `--dir`. Under Actions only a folder or a `.zip` on the machine: an address or a network path (`\\host\share`, `//host/share`) is refused. |
| `measure` | Change, base, release, change, base, release ... (`--runs` 3, `--settle` 15 s); the base (`--base-dir`) and the release (`--release-dir`) are each optional, and `--release-not-measured` writes `release_not_measured.txt` for a release the leg could not run. Each run's files become `change_build_<i>.csv/.log`, `base_build_<i>.csv/.log` and `release_build_<i>.csv/.log`, then `runs_on.txt` holds `--label`. Before its first run, `measure` removes `runs_on.txt`, `release_not_measured.txt` and every `change_build_<n>`, `base_build_<n>` and `release_build_<n>` `.csv`, `.csv.partial` and `.log` an earlier session left in `--out` (the warm-ups' `<build>.log` and the app folders stay), and before each run its own three files, so a run that crashes is never reported with an earlier session's files. `--base-query` (`BASE_EXTRA_QUERY`) adds page parameters to the base runs only, after `--query`, replacing any `--query` parameter with the same key. |
| `leg` | `fetch` the builds (`--change`, and optionally `--base` and `--release`), warm each up, `measure`: the whole leg by hand. Its label is `local-chrome` unless `--label` gives one; `--base-query` as for `measure`, the base's warm-up included. |
| `report [DIR]` | The report ([The report](#the-report)) of every folder under `DIR` (the working directory by default) that holds a `runs_on.txt`, written to `--out` (`summary.md` by default). The header takes `--title` (`Benchmark` by default), `--pr`, `--change`, `--base` and `--release` (how it names the builds) and `--run-url`; `--expected-runs` (3 by default: fewer CSVs mean crashed runs) and `--expected-labels` (comma-separated: one without results gets a line) shape the notes. `--machines` also writes each laptop's verdicts, a line each ([The report](#the-report)). |

Every option but five has an environment variable (`benchmark <command> --help` lists them), so a
workflow step needs no shell-specific syntax: `--keep-service-worker` (by hand only), `leg`'s
`--change`, `--base` and `--release` and `fetch`'s `--source` have none. `--chrome-arg` takes its flags from
`CHROME_EXTRA_ARGS`, space-separated, which `--help` does not list. `report` reads
`GITHUB_STEP_SUMMARY`, `RUN_NAME`, `PR_NUMBER`, `CHANGE_DESCRIPTION`, `BASE_DESCRIPTION`,
`RELEASE_DESCRIPTION`, `RUN_URL`, `EXPECTED_RUNS`, `EXPECTED_LABELS` and `REPORT_MACHINES`; its `DIR` is an argument.

`run` exits 0 when the page ended the run with exit code 0, 1 when it ended with another code or
an incomplete stream, 2 at the timeout, 3 when Chrome exited first, 130 when interrupted; 64 is a
usage error, 70 a machine that cannot run the leg (no Chrome, port taken, download failed).

By hand, one command per OS, from `rendering/bevy-explorer/source` (or with the CI artifact's
binary), then the report of the output folder:

```powershell
# Windows (PowerShell)
cargo build -p benchmark --release
.\target\release\benchmark.exe leg --change .\builds\change-web --base .\builds\base-web --label intel-i5-chrome --out .\perf\browser
.\target\release\benchmark.exe report .\perf\browser --out .\perf\browser\summary.md
```

```bash
# macOS
cargo build -p benchmark --release
./target/release/benchmark leg --change ~/builds/change-web --base ~/builds/base-web --label apple-m1-chrome --out ~/perf/browser
./target/release/benchmark report ~/perf/browser --out ~/perf/browser/summary.md
```

`--base` is optional: without it the section shows the change build alone, with the "No Baseline
run produced data" note. `--release <folder|zip|url>` adds the latest release as a third build and
its table; a release whose download, unzip or warm-up fails is left out with a warning and
`release_not_measured.txt`, while a `--release` that is no folder, `.zip` or URL stops the leg, as a
mistyped `--base` does.

**The server** listens on `127.0.0.1` and `::1` only. The port is fixed (`--port`, `PERF_PORT`):
the Chrome profile keeps the local guest per origin. Every response carries the isolation headers
above, `Cache-Control: no-store`, `Content-Security-Policy: frame-ancestors 'self'` and
`X-Frame-Options: SAMEORIGIN` (the shell page frames the app page from its own origin).

- The stream is under `/__perf/<token>`, a random 128-bit token made for each run and part of the
  address Chrome is opened on (the job log shows `<token>`). Any path under `/__perf/` other than
  the run's `csv`, `log`, `end`, `reset` and `reset-done` is 404. `Host` must be `localhost`,
  `127.0.0.1` or `[::1]` with the bound port (421): a page whose name was re-pointed at loopback
  sends its own. `end` takes only `application/json` (415) and no preflight is answered, so a
  cross-site page cannot end a run.
- A `csv` or `log` request carries a `Content-Length` of at most 16 MiB (411, 413); `end` and the
  reset routes at most 4 KiB; a file holds at most 256 MiB (413). Bodies go to disk as they
  arrive. Every reply to a `csv` or `log` request that reaches the stream (204, 400 for a body that
  did not arrive whole, 408, 409, 413 for a file at its cap, 500) carries `X-Perf-Length`, the
  stored length; the 400 (offset), the 411 and the 413 (a request over 16 MiB), answered before
  the stream is reached, do not.
- A path the web app does not have is a 404; the first five are logged by path, the rest only
  counted, and the total is logged when the run ends.
- When `end` says a stream was given up, or its totals differ from the stored lengths, the page
  ended the run but its files are incomplete: `measure` sets the CSV aside as
  `<build>_<i>.csv.partial` (the report counts the run as crashed) and keeps the log. So is any
  CSV the report cannot read, which would lose the laptop's whole section: one with a header and
  no rows, a row with fewer than three fields or a CPU or GPU field that is not a number (a row
  cut by a timeout or a closed Chrome) and a blank row. Any other CSV stays as the run's, whatever
  the exit code.
- A download is limited to 1 GiB, an archive to 20,000 entries and 2 GiB unpacked; an entry whose
  name could leave the folder, a link and a device name fail the fetch. `--build` is letters,
  digits, `_`, `-` and `.`, and not only dots: its folder is emptied before a build is unpacked.

**Chrome and its profile.** Chrome is found in its usual place on Windows and macOS, or at
`CHROME_PATH`. It is opened visible and maximized (never headless or minimized: a hidden tab
pauses the engine), with the flags in `src/chrome.rs`: no first-run, sign-in or crash-restore
prompts, no throttling of a covered window, and `--force-high-performance-gpu`, because Chrome's
WebGPU picks the low-power GPU of a laptop that has two while the desktop client renders on the
other.

- One profile per laptop (`--profile`, `PERF_CHROME_PROFILE`; by default
  `decentraland-benchmark/chrome-profile` in the user's local application data folder), because
  it holds the local guest's root key: the address never changes between runs and builds.
  Deleting the folder makes the next warm-up create a new guest. Keep the path short: on Windows
  Chrome's Cache Storage fails past 260 characters. Do not open the profile in another Chrome: the
  next run closes it.
- **Every web run starts with a cold content cache.** Before each run a Chrome still running on
  the profile (found by `--user-data-dir`; no other Chrome is touched) is closed, the folders where
  a page leaves code or data are deleted from disk (`Service Worker` with its Cache Storage,
  `Cache`, `Code Cache`, `IndexedDB`, `File System`, `WebStorage` (storage buckets),
  `Shared Dictionary`, `blob_storage`, `Session Storage`, the cookie files), and the reset page
  (`/__perf/<token>/reset?to=<app>`) clears local storage but for the root key, session storage
  and cookies, then continues to a path on its own origin. Nothing the web app keeps in those
  places, a service worker least of all, reaches the next build served on the same origin, at the
  price of a cold start for every run, the same for both. `Shared Storage` is not on the list: the
  checked profile has no such folder.
  The root key, Chrome's settings and the GPU shader caches stay. `--keep-service-worker` (by hand
  only) skips the scrub and the reset page.

**Tests.** `cargo test -p benchmark` runs the stream protocol and the security rules against the
server in the test's process, a run played by a stand-in page, closing a Chrome, the report on
fixtures (`tests/fixtures/report`: a whole report, a crashed run, a `.csv.partial`, a header-only
CSV, an all-zero GPU column, an outlier run, teardown exceptions, a missing label and a section
without base runs; the log markers are read from `crates/common` and `crates/perf_output`, so they
cannot drift), and, under node (skipped with the reason printed where it is missing), the page's
own sender and the reset page. `local-harness/benchmark/fake-app` is a stand-in page that speaks
the stream, to check a leg
without a Bevy build: `benchmark run --app <path to it>`; `--query fake=<mode>` selects a failing
page (the modes are listed at the top of its script), and `build-info.json` beside the page sets
the fake CPU time and error count, so two copies of the folder with different values make a fake
A/B for `leg`. The [dispatcher tests](../../../../tooling/tests/test_benchmark_dispatch.py)
exercise revision and artifact validation with a simulated GitHub API.

## Bevy variant coverage

How much of the content abgen's Bevy variants (`crates/ipfs/src/bevy_variants`) cover, and what
they save, measured on your own machine: one web app is both builds of a leg, *Change* with
its variants and *Baseline* with `?bevyVariants=off`, interleaved, every run from a cold content
cache. Each stop of the route is a leg of its own, standing at the spawn point for the 90 s:

| Stop | Scene | Parcel |
| --- | --- | --- |
| `genesis-plaza` | Genesis Plaza | 0,0 |
| `antrom-rpg` | Antrom RPG (Dice Masters) | 144,-7 |
| `golfcraft` | GolfCraft minigolf | 47,-45 |
| `meta-gamimall` | Meta GamiMall | 1,95 |

The three scenes after Genesis Plaza are busy SDK7 scenes of different sizes and numbers of content
files, so each content type is read in quantity. Each stop is in the `main` realm. An SDK6 scene
starts too, but it runs through the adapter, so a replacement stop that is meant to compare with
these must be an SDK7 scene.

```bash
# macOS, from rendering/bevy-explorer/source; the same loop runs in Git Bash on Windows
APP=~/builds/web     # the web app measured, a folder, a .zip or its URL
LABEL=apple-m1-chrome
for stop in genesis-plaza:0,0 antrom-rpg:144,-7 golfcraft:47,-45 meta-gamimall:1,95; do
  ./target/release/benchmark leg --change "$APP" --base "$APP" --base-query bevyVariants=off \
    --realm https://realm-provider-ea.decentraland.org/main --query "position=${stop#*:}" \
    --label "$LABEL-${stop%%:*}" --out ~/perf/variants/"${stop%%:*}"
done
./target/release/benchmark report ~/perf/variants --title "Bevy variants on (Change) vs off (Baseline)" \
  --out ~/perf/variants/summary.md
```

A section per stop then holds the frame-time rows with their verdicts, the *Time to world* and
*First ring ready* rows, and each content type's share of loads from variants. Each build's
share is of its own reads: with variants off it is 0 and its load count is what the content
reads without variants; with variants on a `glb` model variant embeds its images, so the
original model's texture reads do not happen and the load count is lower. A variant that fails
to load and falls back counts as a read of its original only. A `glb-br` variant is the original
model byte for byte, fetched as its Brotli copy, so its read counts as a read of the original,
as does a failed `glb` whose reload takes its `glb-br`. A content type well below full coverage names
where the variants fall short in `/bevy_variants` (`manifests`: each scene, wearable and emote
whose manifest abgen has none of or that failed; `recentFallbacks`: files whose variant was
refused or failed) and in the debug panel's
*Optimized variants* section ([running](running.md)). A stop takes at most about an hour: two
warm-ups of up to 300 s and six runs of up to 480 s each, with their settles; a run usually ends
soon after its 90 s.

## Validation and acceptance

Record the selected revisions, workload, hardware and run results in the task report. Before claiming a platform
or fleet setup works, verify it at the selected revision:

- Exercise fake-app success, shell, storage, panic and give-up paths; compare
  stored output checksums and verify profile cleanup without losing intended
  guest identity.
- Run a complete baseline/change leg and generate its report. Account for every
  measured run, warm-up, timeout, cancellation and exception.
- Verify workflow triggers, artifact selection, runner labels and permissions,
  report publication and cancellation during the [private pilot](#set-up-and-pilot).
- In performance-testing, verify that each laptop opens Chrome in a visible logged-in session
  and that its workspace cleanup runs before the measurement.
- For GPU time, verify a known workload, unavailable-query handling and heavier
  workloads on each graphics backend. Keep these results separate from CPU and
  frame-time measurements; a pass on one backend does not establish another.

List unavailable fixtures or omitted private suites as not run. Historical
results and hardware-specific observations are not current acceptance evidence.
