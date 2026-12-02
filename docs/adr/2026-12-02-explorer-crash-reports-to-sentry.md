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
- The app keeps both processes' scopes stamped with the session's wallet, realm, parcel, session
  id, GPU, feature flags and changed settings. Log lines at info and above are breadcrumbs. Both
  report kinds attach the last megabyte of the session log. Credentials are removed from breadcrumbs
  and attachments with the benchmark log's scrubber.
- Sentry groups reports by their symbolicated stack. The desktop workflow builds with line tables
  and uploads the binaries' debug files when it has the Sentry token.
- The Segment `Explorer Error` stays. The crash marker holds the crashed session's common fields, and
  the next run queues the report at startup under those fields. On the web, the crash watchdog's
  report carries the last 24 KB of log lines.

## Consequences

- The reporter process doubles the process count of a desktop run while Sentry is on.
- The web Explorer has no Sentry reports: its crash reports remain Segment events.
- Native crash capture relies on the reporter's signal and exception handlers, installed before V8 and
  CEF start. A later handler that does not chain to them hides those crashes.
