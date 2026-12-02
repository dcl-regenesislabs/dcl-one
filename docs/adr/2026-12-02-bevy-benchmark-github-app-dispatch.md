# Dispatch Bevy PR benchmarks to the existing fleet through GitHub Apps

- Status: Accepted
- Date: 2026-12-02

## Decision

The private benchmark repository owns laptop registration, scheduling and measurement. When
remote PR benchmarking is enabled, dcl-one delivers an eligible PR revision through GitHub
Actions workflow dispatch. The existing laptop registrations serialize measurements on each
machine.

A GitHub-hosted job on dcl-one's default branch identifies an open, same-repository PR and a
successful Explorer CI run with its web artifact. A reviewer approves the exact PR head SHA in
a protected environment. The job checks the run, PR head and artifact again before minting the
dispatch App credential. The dispatch contains the PR number and approved head SHA. The
private workflow resolves its own artifacts for that revision.

The dispatch App has Actions write access to the private benchmark repository. A separate
results App has Actions read and pull requests write access to dcl-one. Hosted jobs use the
App keys and mirror the inputs so the laptops can use read-only credentials scoped to their
benchmark job. A separate hosted job publishes results without executing downloaded binaries.

## Rollout

Remote dispatch is opt-in. In remote mode, CI builds optimized PR web artifacts and the direct
dcl-one workflow leaves PR status to the remote benchmark. The rollout starts with a PR
comparison against main. App setup, artifact selection and report publication must pass a
physical-laptop pilot before enabling dispatch. See the [benchmark guide][guide] for setup and
rollback.

[guide]: ../../rendering/bevy-explorer/docs/guidelines/benchmark.md#remote-pr-benchmarking
