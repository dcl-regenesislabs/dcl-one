# Dispatch Bevy PR benchmarks to the existing fleet through GitHub Apps

- Status: Accepted
- Date: 2026-12-02

## Decision

The private `decentraland/performance-testing` repository owns laptop registration, scheduling
and measurement. Dcl-one's only access to the benchmark fleet is a GitHub App dispatch of an
eligible PR revision. Runner access belongs to performance-testing. Each laptop serves one
job at a time.

A GitHub-hosted job on dcl-one's default branch identifies an open, same-repository PR that
has the `performance-suite` label and a successful Explorer CI run with its web artifact. That
CI result automatically triggers dispatch.
A second hosted job uses the `main`-only `performance-testing-dispatch` environment. It checks
the run, PR head, label and artifact again before minting the App token and sending the PR number,
full head SHA and exact web artifact ID.
The private workflow verifies the artifact against its source CI run and mirrors that exact ID.

The `dcl-perf-dispatch` App has Actions write access to `decentraland/performance-testing`.
The `dcl-perf-results` App has Actions read and pull requests write access to `decentraland/dcl-one`.
Hosted jobs use the results App in the private repository's `dcl-one-results` environment and
mirror the inputs so the laptops can use read-only credentials scoped to their benchmark job.
A separate hosted job reads the report as data and updates the *Performance* section of the
existing dcl-one PR status comment.
The private harness also accepts a manual PR run on `main` and authenticates artifact reads and
result publication with the same results App.

## The label is temporary

The `performance-suite` label is not part of the intended design. The benchmark should run for
every PR that changes the Explorer. The fleet cannot take that yet: each laptop serves one job
at a time and performance-testing's other benchmarks use the same queue, so dispatching every
eligible build fills the queue and delays or cancels the runs behind it. Until the fleet has the capacity, a
PR asks for its benchmark with the label, and only a labelled PR pays for an optimized web
build. Remove the label condition, from the dispatcher and from Explorer CI, when it does.

## Rollout

With `BEVY_PERF_REMOTE_ENABLED` unset or false, dcl-one sends no dispatch. Setting it to
`true` enables dispatch and optimized web builds for labelled PRs. The private workflow compares the current
PR head with main. The pilot runs that comparison on one laptop. An existing optimized
`pull_request` CI artifact permits a manual private pilot while dispatch is off. For a pilot
through dcl-one, enable the flag after both workflows are merged and the dispatch environment
is restricted to `main`. Label and build the pilot PR and confirm the private run starts automatically
with that head and artifact and publishes the result in the existing PR status comment.
See the [benchmark guide][guide] for setup and rollback.

[guide]: ../../rendering/bevy-explorer/docs/guidelines/benchmark.md#remote-pr-benchmarking
