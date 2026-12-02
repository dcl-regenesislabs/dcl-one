# ADR: Desktop Explorer crashes are reported to Sentry

Status: Accepted

## Context

The desktop Explorer reported a crash on the next launch, as a Segment `Explorer Error` carrying the
tail of the crashed run's log. That report has no stack trace and no grouping. A native crash (V8,
ffmpeg, a GPU driver) leaves no trace beyond the log, and a run that crashes before the report goes
out loses it. The web Explorer reported only the trapped worker's error message.

## Decision

- The desktop Explorer reports crashes to Sentry through the Rust SDK (`sentry` with its `minidump`
  integration), from `analytics::crash_sentry`. The project is a build-time value,
  `BEVY_SENTRY_DSN`; a build without it starts nothing.
- Reports require the terms accepted before the run starts, read from the saved config. A run that
  starts without accepted terms reports nothing, including crashes after the user accepts them.
- A panic is captured in the app process with its stack. A native crash is written as a minidump and
  sent by a reporter process, the same binary run again with a marker variable. `main` starts Sentry
  before any app-only work, so the reporter process never reaches it.
- Sentry keeps a scope per thread, so the app keeps the session (wallet, realm, parcel, session id,
  environment, GPU, feature flags, changed settings) and the last 100 log lines at info and above in
  process-wide state, and puts them on each event in `before_send`. It sends them to the reporter
  process as they change. Both report kinds attach the last megabyte of the session log.
- The benchmark log's scrubber (`perf_output::scrub`) runs over breadcrumbs, event messages,
  exception values and the log attachment. It removes the credentials it knows: comms access
  tokens, auth chain signatures and identity keys. Other secrets a log line might hold are not
  detected.
- The log attachment has the home folder written `~`. A minidump is not scrubbed: it holds raw
  stack memory, module paths (with the OS user name) and, on Linux, the process environment and
  command line. The Sentry project keeps minidumps only as long as triage needs them.
- The wallet address is the Sentry user id; the log attachment can hold other players' addresses.
  Reports go out only under the accepted terms, as the Segment events do. The SDK sends no IP address
  (`send_default_pii` off); the Sentry project should not store the connection's address either.
- Sentry groups reports by their symbolicated stack. The desktop workflow builds with line tables
  and uploads the binaries' debug files when it has the Sentry token.
- The Segment `Explorer Error` stays. The crash marker holds the crashed session's common fields,
  rewritten off the frame when they change, and the next run sends the report at startup under
  those fields. On the web, the crash watchdog's report carries the newest log lines that keep the
  item under Segment's 32 KB limit.

## Consequences

- The reporter process doubles the process count of a desktop run while Sentry is on, and every
  breadcrumb and session change is a message to it.
- On Linux, linking `crash-handler` interposes `pthread_create` so that every thread gets a 16 KB
  alternate signal stack. This applies to every binary that links `analytics`.
- The web Explorer has no Sentry reports: its crash reports remain Segment events.
- Native crash capture relies on the reporter's signal and exception handlers, installed before V8 and
  CEF start. A later handler that does not chain to them hides those crashes.
