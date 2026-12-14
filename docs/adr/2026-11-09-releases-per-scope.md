# ADR: Releases are cut per scope by a manual workflow, under a prefixed tag

- Status: Accepted
- Date: 2026-11-09

## Context

One repository holds deliverables that ship on their own cadence: the SDK packages, the protocol
package, the Explorer desktop and headless builds, the Catalyst images. GitHub releases are
repository-wide: one list, one "Latest" badge, and `--generate-notes` ranges over every merged
pull request. The Explorer workflows already cut their own releases from `workflow_dispatch`
under `bevy-explorer-desktop-v*` and `bevy-explorer-headless-v*` tags; the SDK had no release path
from here ([SDK ADR](2026-10-26-sdk-in-dcl-one.md), follow-up 1).

## Decision

- A scope releases through its own `workflow_dispatch` workflow, run from `main`. The run builds,
  tests, publishes, then creates the tag and the release itself with `gh release create`; a tag
  push triggers nothing. A scope's version either lives in the tree or is a dispatch input, as
  the scope's packaging dictates; a rerun of a released version stops before any write.
- Tags are `<scope>-v<version>`; a scope that is an npm package tags as the package, `<package>@<version>`,
  as `@dcl/inspector` and `@dcl/asset-packs` do. Scope releases pass `--latest=false`; the "Latest" badge is kept
  for a future release of every scope at once. Release notes range over the scope's paths since
  the previous tag with the same prefix, not over the repository.
- One dispatcher can later release several scopes from a single run by starting each scope's
  release run.
- The SDK releases from `.github/workflows/sdk-release.yml`, which also publishes `next` from `main`
  and the `auth-server` dist-tag from the branch of that name; it calls
  the build jobs of `.github/workflows/sdk.yml`, the SDK's CI, and keeps the publish job in its own
  file, since npm matches the workflow that was started. Its manual run takes the version as an
  input, as upstream takes it from the release tag, and stamps it into the manifests before packing
  (the tree keeps a placeholder). It publishes `ecs`, `js-runtime`, `react-ecs`, `sdk-commands` and
  `sdk` in dependency order through npm trusted publishing (dist-tag `latest`, `rc` for a
  prerelease version) and releases as `@dcl/sdk@<version>` with the tarballs attached;
  `playground-assets` is built and tested but not published. The SDK embeds the protocol at its
  commit ([SDK ADR](2026-10-26-sdk-in-dcl-one.md)), so it needs no protocol release; the notes
  name the `library/protocol` commit it was generated from.

## Consequences

- npm trusts a publish by repository, workflow filename and environment, not by branch, and a
  branch can edit a workflow. So the job that publishes `@dcl/*` uses the `npm-release`
  environment, which only `main` and `auth-server` may deploy to (a repository setting), and each
  package's trusted publisher requires it. The environment is the gate, not the filename. A branch
  the environment admits can publish any dist-tag by editing its copy of the workflow, so
  `auth-server` is a protected branch that takes pull requests only. `@dcl/protocol`
  publishes through the same environment, so it relies on that protection too.
- PR previews cannot pass that gate: a pull request's run is not a run of those branches, and npm rejects
  trusted publishing from `pull_request_target`, which GitHub also blocks by default in public
  repositories. So previews publish from the pull request's own run to separate packages,
  `@dcl-regenesislabs/*`, whose trusted publishers name `sdk.yml` and no environment. Any branch
  of this repository can publish anything to those names; nothing should depend on them beyond
  trying a pull request. A fork's pull request is skipped.
- One exception: the Explorer's bridge scene builds with a preview, because it sets
  `PostProcessing`, which no release of the SDK exports
  ([SDK ADR](2026-10-26-sdk-in-dcl-one.md)). Its `package.json` names one exact preview version
  and its lockfile holds each package's integrity hash, so a later publish to those names cannot
  change what the scene installs; npm does not let a published version be replaced. Moving the
  pin to another preview is a reviewed change to that scene. The exception ends when the scene
  builds from a release of the SDK (SDK ADR, follow-up 3).
- SDK and Explorer compatibility is by commit, not by a shared protocol version: a scene built
  with `@dcl/sdk` from a commit assumes the components `library/protocol` had there.
- The Explorer workflows keep their tag prefixes; moving them to `--latest=false` and the image
  workflows off bare `v*` tags follows this scheme.

## Follow-ups

1. A versioned protocol release from `.github/workflows/protocol-release.yml`, which publishes
   `@dcl/protocol@next` from `library/protocol` today, under `protocol-v<version>`, for the
   consumers outside this repository (Godot and Unity take the proto files, TypeScript services
   take `out-ts`); it needs a version scheme.
2. A release-everything dispatcher that starts each scope's release run and creates the one
   release that claims "Latest", listing the scope versions it shipped.
