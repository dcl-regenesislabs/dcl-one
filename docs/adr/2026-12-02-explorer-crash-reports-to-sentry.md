# ADR: Desktop Explorer crashes are reported to Sentry

Status: Accepted

## Context

The desktop Explorer reported a crash on the next launch, as a Segment `Explorer Error` carrying the
tail of the crashed run's log. That report has no stack trace and no grouping. A native crash (V8,
ffmpeg, a GPU driver) leaves no trace beyond the log, and a run that crashes before the report goes
out loses it. The web Explorer reported only the trapped worker's error message.

## Decision

- The desktop Explorer reports crashes to Sentry through the Rust SDK (`sentry`), from
  `analytics::crash_sentry`, behind the `crash-reports` cargo feature: the desktop client's default
  features include it, the headless server's do not. The project is a build-time value,
  `BEVY_SENTRY_DSN`; a build without it starts nothing.
- Reports require the terms accepted before the run starts, read from the saved config. A run that
  starts without accepted terms reports nothing, including crashes after the user accepts them.
- A panic is captured in the app process with its stack, its text scrubbed. At most 10 panics a run
  are sent: a panic the app survives (a scene's, a task's) can repeat.
- Native crashes are sent as minidumps only by a build with `BEVY_SENTRY_MINIDUMPS=1`. A minidump
  holds unscrubbed process memory: the stack can hold the session's ephemeral signing key and comms
  and API tokens, and on Linux the dump also holds the environment and command line, which carry the
  automation token when one is set. A build sets the variable only when all of these hold:
  - the notice the user accepts covers sending process memory, approved by the product and legal
    owners, with that approval recorded here;
  - the Sentry project stores native crash reports only as long as triage needs them, scrubs IP
    addresses, and restricts access to the engine team.

  Until then, native crashes reach the next run's Segment report only.
- With minidumps on, a reporter process (the same binary run again, marked by a variable) writes and
  sends them. `main` starts Sentry before any app-only work, so the reporter process never reaches
  it.
- Sentry keeps a scope per thread, so the app keeps the session (wallet, realm, parcel, session id,
  environment, GPU, feature flags, changed settings) and the last 100 log lines at info and above in
  process-wide state, and puts them on each event in `before_send`. The session comes from the
  analytics crash snapshot (`analytics::crash`), which the crash marker also reads. The log lines
  come from one ring of raw lines (`analytics::crash::RecentLogLayer`) that the web watchdog's report
  reads too; a line is scrubbed only when a report is built from it. With minidumps on, one
  background thread sends the reporter process the new lines and the session's changes every
  250 ms; a logging thread never waits on it.
- Reports attach the whole lines in the session log's tail: the last megabyte from the reporter
  process, the last 256 KB from a panicking thread. The benchmark log's
  scrubber (`perf_output::scrub`) runs over every line, breadcrumb, event message and exception
  value. It removes the credentials it knows: comms access tokens, auth chain signatures, identity
  keys, fields named as tokens, secrets or passwords, URL user info, credential query values,
  `livekit-video` stream tokens, and `Bearer` and `Basic` authorization values. Percent-encoded
  names and other secrets a log line might hold are not detected. The user's home folder is written
  `~`, in report text and in the event's module paths.
- The wallet address is the Sentry user id; the log attachment can hold other players' addresses.
  The SDK sends no IP address (`send_default_pii` off).
- Sentry groups reports by their symbolicated stack. The desktop workflow builds with line tables
  and uploads the binaries' debug files when it has the Sentry token; an upload that fails warns and
  does not fail the build.
- The Segment `Explorer Error` stays. The crash marker (`analytics::crash_marker`) holds the crashed
  session's common fields, rewritten off the frame when they change, and the next run sends the
  report at startup under those fields, with the crashed log's newest whole lines that fit the
  item, scrubbed the same way. On the web, the crash watchdog's report carries the newest
  log lines that keep the item under Segment's 32 KB limit.
- `/debug_crash panic|native` crashes the client on purpose to check a report, in a preview run
  only.

## Consequences

- With minidumps on, the reporter process doubles the process count of a desktop run.
- On Linux, linking `crash-handler` interposes `pthread_create` so that every thread gets a 16 KB
  alternate signal stack. This applies to every binary built with `crash-reports`, the CEF helper
  included, as it shares the client's package.
- Every log line at info and above is copied into the ring while Sentry runs, and on the web in
  every run. That cost is not yet measured.
- The web Explorer has no Sentry reports: its crash reports remain Segment events.
- Native crash capture relies on the reporter's signal and exception handlers, installed before V8 and
  CEF start. A later handler that does not chain to them hides those crashes.
