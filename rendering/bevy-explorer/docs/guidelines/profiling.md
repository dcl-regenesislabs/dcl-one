# Profiling

What the explorer measures about itself, where to read it and how to go deeper. The code is
`source/src/perf/` (the sampler, the frame-time breakdown, the scope profiler, the issue log, the
benchmark summary, the Performance, Render and Profiler debug panel sections), the shared types
`source/crates/common/src/perf.rs`, the Memory and limits section `source/src/debug_panel.rs`. The benchmark (`benchmark.md`) is the A/B measurement of pull
requests; this page is the live measurement of one running client.

## Readings in the debug panel

Open the [runtime debug panel](running.md#runtime-debug-panel) and expand a section. Every
reading is also a console command that returns JSON, so a driver or the e2e suite reads the same
numbers.

### Performance (`/performance_state`)

- **Sampling.** Frames are sampled only while the player is in world, the loading screen is
  hidden and the window is focused; on the web, the page has focus (`document.hasFocus()`, so a
  click on the HUD keeps sampling) and the viewport is active (not a background tab).
  `sampling.status` is `sampling` or `paused`, and `sampling.pausedReason` says why:
  `not_in_world`, `loading_screen`, `window_unfocused` or, on the web, `viewport_inactive`.
  Paused time never counts, and the frame on which sampling resumes is dropped, since its delta
  spans the pause.
- **Snapshots.** Every 15 s of sampled time one `PerformanceSnapshot` is taken: the CPU frame
  times (`Time<Real>` deltas, unclamped) and the GPU frame times (`gpu/frame_time`, where the
  adapter has timestamp queries and its readings are reliable: not in a browser on macOS, see
  `benchmark.md`, *GPU time*) as a summary each: count, min, mean, p1 to p99, max, and the
  frames over the hiccup threshold with their time sum and their excess over the threshold.
  `inProgressSample.sampledSeconds` counts up to the next one. The GPU readings of the first four
  sampled frames after a resume are dropped too: a frame's GPU time is read back frames later,
  so those can still be the pause's. The snapshot also carries the scenes' JavaScript heaps
  summed and the entity count.
- **HUD main thread (web).** The React HUD's cost on the page's main thread over the page's
  last window, one second, or several summed when the engine's frame spanned them: the HUD
  root's React commits (count and their time) and, where the browser has
  Long Animation Frame timing (Chromium), the page's frames over 50 ms: their count, the HUD
  bundle's script time in them and their style and layout time. The HUD bundle is the whole of
  `assets/` (the HUD's own chunks and its vendor, shell and crypto chunks); on the Vite dev
  server, its module URLs. The browser attributes a long frame's scripts of 5 ms or more, so the
  HUD script time counts those scripts within frames over 50 ms. The commits are reported only
  by a HUD built with `HUD_REACT_PROFILING=1` in the environment (`react-web`, `npm run build`,
  or `make web` in `apps/bevy-explorer`, which passes it through), which is React's profiling
  build, slower on every commit than the production build the players load; otherwise their two
  cells are `-`. React measures every commit, in a long frame or not, so the commit time is a
  separate measure and can exceed the HUD script time. `-` on native and before the first
  window. A long frame counts in the window its entry arrives in, after the frame ends; one that
  began before the meter's install or while the tab was hidden is not counted. A snapshot
  carries the windows of its sampled time summed (`snapshot.hudMainThreadCost`, `null` when none
  arrived).
- **Hiccup threshold.** The larger of 50 ms and two target frame times: 50 ms at 60 FPS and
  above, 66.7 ms at a 30 FPS cap, 50 ms uncapped. The target is the session override
  (`/session_graphics fps`), else the configured one, capped at the monitor's refresh rate under
  vsync.
- **Frame time breakdown.** Where the previous frame's wall time went, smoothed: the main world's
  schedules (`First` through `Last`), the scene loop until its deadline, the frame limiter's sleep
  (native), the render world's CPU time from `ExtractCommands` on (extraction and the swapchain wait
  excluded), the swapchain wait itself
  (vsync shows here; on the web, the render worker's wait for the browser's next animation
  frame) and the GPU time. The parts are measured separately and overlap in part
  (the render world runs in parallel with the next main-world frame), so they do not sum to the
  frame. The same numbers are the diagnostics `perf/main_world_schedules_ms`,
  `perf/scene_runtime_loop_ms`, `perf/frame_limiter_sleep_ms`, `perf/render_world_cpu_ms`,
  `perf/swapchain_present_wait_ms` and `gpu/frame_time`.
- **Bottleneck.** Which stage bounds the frame rate, from the smoothed values with a 20 %
  margin: `frame_rate_limiter` when the frame's pacing wait is a fifth of the frame or more (the
  limiter's sleep natively; on the web, where there is no limiter sleep, the app loop's time
  outside the app's update, `pipelined/main_update` minus the main world's schedules: its frame
  timer, the cap, then the animation frame that runs the next update);
  `swapchain_present_wait` when the present wait takes a fifth of the frame or more (vsync; on
  the web the render worker's wait for the browser's next animation frame,
  `pipelined/wait_frame`); otherwise `main_thread_cpu`, `render_thread_cpu` or `gpu`, whichever
  of the CPU side and GPU time is the longer by the margin, or `cpu_and_gpu_balanced` when they
  are within it. The CPU side is the longer of the main thread's busy time (the frame without
  its pacing wait and, on the web, without the handoff wait, `pipelined/wait_handoff`, the app
  blocked until the render worker takes the frame) and the render world's CPU time; a CPU-bound
  frame is `render_thread_cpu` when the render world's CPU time is the longer, by the margin, of
  it and the main world's schedules. Null until a GPU time exists, and always where the GPU
  frame time is unreliable (a browser on macOS).
- **System.** On Linux and Windows in a `performance-profiler` build, Bevy's system information:
  system and process CPU usage, the OS, the CPU, its cores and the RAM.

### Render (`/render_state`)

In a native `performance-profiler` build without `tracy`, Bevy's render diagnostics: every render pass's CPU time, and on Vulkan and DX12 its
GPU time too (Metal and WebGPU record CPU time only for pass spans), plus the adapter's name,
backend and driver, and the pipeline statistics (vertex and fragment shader invocations) where the
adapter supports them. The GPU frame time of the whole frame is the explorer's own measurement
(`benchmark.md`, *GPU time*) and works on every backend with timestamp queries.

### Profiler (`/profile_top [count] [--sort <metric>]`, `/profile_enable on|off|reset`)

The in-app scope profiler, in a `performance-profiler` build only: this section, its commands
and its `tracing` layer. The feature carries Bevy's tracing spans (Bevy's `trace` feature): one
per system run (named after the system, e.g. `scene_runner::run_scene_loop`), per schedule run
and per render-graph node, plus the explorer's own in-process spans (`av-thread`). Scene
JavaScript runs in its own process on native (`dcl_deno_ipc`), so its `js startup` and
`js update` spans are not recorded here. The layer times the spans, but records nothing until
the table is enabled: **Enable profiler** in the
section, `/profile_enable on` in the console, or the benchmark autopilot for its measured phase.
Enabled, it costs two clock reads per span and an update of the thread's own map per exit (the
fold merges the threads' maps once a frame, so no exit waits on another thread), tens of
microseconds a frame on native. A span that lives across frames is one call, recorded when it
ends.

The cargo feature is off in `default` and in the web build, so release builds leave it out, with
the Render and Profiler sections: the spans pass through every tracing layer on each enter and
exit, and the counting allocator adds atomics to every allocation, even while the table records
nothing. In native release builds on
an Apple M4 Max (macOS, benchmark autopilot, frame limiter off, five interleaved rounds), process
CPU per frame rose from 39.75 ms without the feature to 40.57 ms with it and recording off
(+2.1%, every run above every run without it) and 43.65 ms with recording on (+9.8%); at a 60 FPS
cap frame time did not change. With the feature on, macOS rendering is broken whether or not the
table records, as it is in a `tracy` build. Turn it on with
`--features performance-profiler` natively (`tracy` turns it on too), `python3
apps/bevy-explorer/build-web.py --performance-profiler` or
`WASM_FEATURES=livekit,social,performance-profiler just wasm` on the web. On the web
Bevy's `tracing-wasm` layer, which writes the engine's log to the browser console, also marks and
measures every span on the page's performance timeline, entries nothing clears: in a web build
with the feature, the page's memory and main-thread time grow over the session, and the table's
times include that cost. With the feature, a native session-log line
logged inside a system carries its spans (`schedule{name=Update}:system{name=...}:`).

A row is one scope since the last reset: its kind (`ecs_system`, `schedule`, `render_graph_node`,
`bevy_internal`, `explorer_span`), call count, self time, inclusive time, longest call and the
smoothed self time per frame (an exponential moving average over 60 frames). The sampler's
pauses do not touch the table. Self time excludes
the child scopes entered on the same thread: a schedule run on the main thread whose systems run
on the task pool keeps their time, since the systems are not its children on that thread. Sort by
`self-time` (default), `inclusive-time`, `max-single-call` or `call-count`.

The section also shows the allocations per frame, count and bytes, from the counting allocator
the feature wraps the allocator in (`perf/allocation_count_per_frame`,
`perf/allocated_bytes_per_frame`; a reallocation counts once, with the bytes it grew by): the
first place to look for per-frame churn. The wrapper costs two shared atomic adds per
allocation on every thread.

### Memory and limits (`/debug_memory`)

The engine's memory reading and its pressure tiers (`common::memory`), the peak during the
current sample, the scenes' JavaScript heaps summed (used, limit, external bytes and the
number of reporting scenes; on the web only where the browser has `performance.measureUserAgentSpecificMemory()`),
and the current parcel scene's visible textures and meshes with their CPU-side bytes.
**Simulate Warning pressure** and **Simulate Full pressure** set the session limit from the
current use so the pressure tiers and the cache trimming they drive can be exercised;
**Stop simulating** restores the platform's capacity.

## The issue signal

While sampling, one frame of a second or more (a freeze), or 10 s of sampled frames whose mean frame
rate is under 15 FPS, is a performance issue (`src/perf/performance_issue.rs`). Frames outside
sampling and frames of a minute or more (a suspend) discard the window. One issue per episode: after
an issue nothing is reported until a whole window passes at 15 FPS or more. Each measured issue logs
one line at warn level under the target `perf`, with the frame-time breakdown and the bottleneck,
and the HUD offers the player to report it: a toast with **Report** and "Don't show this again",
not shown while a popup is open or on an unattended run. A warning is not a benchmark exception; an e2e run greps its
log for `[perf]` to catch a regression.

The Performance section shows the detector's window, its episode latch and the last issue.
**Simulate a freeze** (`/simulate_freeze`) feeds it a 2.5 s frame, whatever the latch; that issue
is logged at info level, never as a `perf` warning.

## Tracy

For a timeline of every span, run a build with the `tracy` feature, which adds Tracy's wire layer
to the same spans the in-app profiler reads:

```sh
# start the Tracy client (https://github.com/wolfpld/tracy, the version bevy's tracing-tracy pins) first
just native-tracy --realm <realm>
```

Tracy shows the main thread's schedules and systems, the task pool's systems, the render world's
nodes and, on Vulkan and DX12, GPU zones per pass (`bevy_render`'s `tracy_gpu`); each frame ends
at Bevy's frame mark after present. `trace_tracy_memory` (a Bevy feature, add it to the `tracy`
feature list to use it) attributes allocations. For a Chrome-format trace instead, build with
Bevy's `trace_chrome` and set `TRACE_CHROME=<file>`; open it in `chrome://tracing`.

## The benchmark's numbers

The autopilot's CSV holds every frame's CPU and GPU time (`benchmark.md`, *Files*). When the
measured phase ends the engine logs two `perf_summary` lines: the CPU and GPU p99 and hiccup
counts over the whole phase with the threshold in effect, the peak engine memory, the JavaScript
heap sum, the entity count, the sample count and each content type's Bevy variant load counts;
then, in a `performance-profiler` build, the
top 30 scopes by self time over every frame of the phase, focused or not (the profiler's table,
reset when the phase starts; the line is empty without the feature). The report
shows them as *Hiccups per run*, *Peak memory*, *Top scopes* and *Scene / Wearable / Emote loads
from variants* (`benchmark.md`, *Reading the results*).
