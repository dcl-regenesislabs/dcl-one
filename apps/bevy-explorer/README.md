# Bevy Explorer app

Builds and publishes the Explorer in `../../rendering/bevy-explorer/source` (its own Cargo
workspace and `target/`); artifacts go to this app's ignored `dist/`.

`src/play` is the Sites `/play` web host: its entry points, shell and the host modules behind
`@hud-host` and `@shop-host`. Sites compiles it, and nothing here builds it
([ADR](../../docs/adr/2026-11-30-play-web-host-in-bevy-explorer.md)); its
[README](src/play/README.md) covers its tests and checks.

## Build locally

Prerequisites: the [Explorer README](../../rendering/bevy-explorer/source/readme.md)'s platform
libraries, Rust, protoc, Node 24, pnpm (`corepack enable`). Web also needs `nightly-2026-04-15` with `rust-src` and
`wasm32-unknown-unknown`, and wasm-pack (CI takes 0.15.1 from the flake's `bevy-tools` package);
desktop needs FFmpeg and the pinned CEF.

CI uses `build-web.py --shared-build`: Cargo compiles the engine and scene runtime together,
then the lockfile-matched wasm-bindgen emits two separate modules. `install-web-tools.py`
checks the release archives' SHA-256 and the binding generator's version against Cargo.lock.
Optimized builds retain the release compilation settings and run wasm-opt. Unoptimized PR
builds use 16 codegen units; the larger modules trade download size for compilation speed. The
two settings give every crate a different hash, so each has its own wasm target cache. Main
fills the unoptimized one in the job `web-pr-target`, which runs `build-web.py --no-opt
--target-only` (the Cargo steps alone: the two modules and the bindings test build) and saves
one entry for each set of engine inputs. A PR restores main's entry; when main has none for the
PR's dependencies, the PR saves one entry of its own, once; a PR from a fork saves none.
Linux web CI takes protoc, clang 21, pkg-config and ALSA/udev development outputs from
the flake's cached `bevy-web-tools` package and installs no apt build dependencies. Its
pkg-config search path points to that package. Native Linux packaging retains distribution
libraries to preserve Ubuntu 22.04 tarball compatibility.

Package installation overlaps compilation, and each command reports its elapsed time. Native
build-tool thread pools default to at most 16 threads; `RAYON_NUM_THREADS` overrides that cap.
Portable bridge exports resolve their relative content URL against the served realm, including
when the app is mounted under a gateway path. CDN publication reuses the compiled scene.

The bridge denies dependency lifecycle scripts explicitly. The SDK hook launches another
package manager, esbuild uses its installed platform binary, and protobufjs's hook only
checks version conventions. The SDK build and static export validate these installations.
The production bridge bundle runs the pinned Oxlint correctness checks with warnings treated
as errors. The SDK's runtime packages stay pinned; its CLI uses the patched esbuild and the
maintained hashing 1.x implementation. Hash fixtures preserve the pinned SDK's byte and stream
content identifiers, while existing hashing 3.x consumers remain unchanged. The bridge's
`.dclrc` disables CLI analytics. Failure-path HUD tests assert their exact console diagnostics;
unexpected messages still fail those tests.

```sh
make web          # engine WASM, scene WASM, sandbox guard, HUD tests, bridge scene -> dist/web
make web-dev      # same, skipping wasm-opt
make headless     # headless engine + sidecar -> dist/headless/native
python3 build-headless.py --target x86_64-unknown-linux-gnu
```

Windows has no `make`, and `python3` there is a Microsoft Store stub: run `python build-web.py`
(`--no-opt` for `web-dev`) from PowerShell or Git Bash, or `make web PYTHON=python` where make is
installed. It needs Git for Windows: the bindings script runs in Git's bash, never WSL's.

Native dev loop: in the source directory, `just setup-cef`, then `just native-release` or
`just native-debug`. For packaging, follow the checked-in
[desktop workflow](../../.github/workflows/bevy-explorer-desktop.yml) and
[native build guide](../../rendering/bevy-explorer/docs/guidelines/running.md#native).
Importing into Sites (production requires the main CI artifact):
[Explorer integration](../../rendering/bevy-explorer/README.md#native-builds-and-hud-updates).

Windows CI caches the pinned sccache executable separately from compiler results. Cache setup
is optional; only a successful setup enables the compiler wrapper. The guarded stats step
records cache results, while the action's unconditional post-job annotations are disabled.
A download outage therefore falls back to direct compilation without skipping tests.

CI caches WASM outputs in `.cache/bevy-engine`; a restore that fails its identity, inventory or
checksum check fails the build. Native CI uses Rust 1.99.1 and `protoc` 36.2: Linux takes it from the
flake's `bevy-tools` package (`install-tools.sh` checks the major), Windows and macOS install the
release archive `install-protoc.py` pins. The Test Suite, the graphical scenes and the desktop
packages take CEF from `install-cef.py`, which downloads the archive of the pinned build by name and
checks its SHA-256; a new `cef` crate version needs the new build and digests there, and the same
build in `infra/packages/bevy-explorer.nix`. See the current
measurement evidence in the task report before claiming time savings.

Analytics: every environment reports to one Segment source, keyed by `BEVY_SEGMENT_WRITE_KEY` (a
repository variable; unset, the engine keeps the key it shared with the mobile client). Every event
carries `environment`, `prod` or `dev`, and the data stack filters on it. Only a run against
`decentraland.org` is `prod`: on the desktop a release build whose resolved `--base-domain` is
`decentraland.org` (a debug build or the zone staging domain is `dev`), on the web (always a release
build, one npm version on every site) a page whose host is exactly `decentraland.org` (any
subdomain, including the `cdn.decentraland.org` PR previews, `decentraland.zone` and localhost are
`dev`). The desktop workflow sets `BEVY_ANALYTICS_DEV=1` for a build of any ref but `main` or a tag,
so a QA build pointed at `decentraland.org` is `dev`. Setting the variable builds nothing by itself:
the key ships with the next web build on `main` and the next desktop `workflow_dispatch`. It is part
of the compiled engine's cache key, so that build recompiles the WASM. Eligible hosted `dcl.dev`
events carry `deployment=dcl_dev` and retain `environment=dev`.

## Actions and outputs

| Root workflow | Work | Outputs |
| --- | --- | --- |
| `bevy-explorer-ci.yml` | Selected engine checks and consumer build dependencies | Web app, tested Linux headless package, platform packages and APIs/Sites images, the `benchmark` runner for each *Test Suite* platform (Windows, macOS, Linux) |
| `bevy-explorer-benchmark-dispatch.yml` | After successful PR CI, rechecks the current head and web artifact ID, then automatically dispatches the PR-versus-main benchmark through `dcl-perf-dispatch` | Link to the private run in the hosted job summary. See the [benchmark guide](../../rendering/bevy-explorer/docs/guidelines/benchmark.md). |
| `bevy-explorer-ci-status.yml` | After each `bevy-explorer-ci.yml` run of a PR that selected an explorer job | The *Build* and *Tests* sections of the PR's [CI status comment](#bevy-explorer-ci-status) |
| `bevy-explorer-scenes.yml` | Graphical scene tests (main pushes, nightly 03:17 UTC, manual) | Verdict, logs, screenshots |
| `bevy-explorer-desktop.yml` | Manual Linux/Windows AMD64 packaging | Desktop archives |
| `bevy-explorer-headless-build.yml` | Reusable platform compilation; Windows, macOS and Linux ARM64 run beside Linux smoke | Engine + sidecar archives; platform npm tarballs |
| `bevy-explorer-headless.yml` | Publish the four required platform packages after CI, plus Linux ARM64 when it passed; explicit manual builds include Linux | Headless npm packages; manual prerelease |
| `apis-sites-compile.yml` | Reusable compilation of the APIs and the Sites apps beside the web producer | Cache entries that the image builds restore |
| `apis-sites-images.yml` | Reusable image builds after the web producer; publish after complete CI | Tested AMD64/ARM64 APIs and Sites images |
| `bevy-explorer-images.yml` | Images from a successful main CI run | Web and headless (Linux AMD64/ARM64) |
| `bevy-explorer-rollout-manual.yml` | Roll out a CDN version at `decentraland.zone/play` or `decentraland.org/play` by hand | Rollout records |
| `bevy-explorer-upstream.yml` | Daily upstream check and drift report | Run summary; drift artifact |

`tooling/bevy-ci.py` selects engine and image jobs per changed input. Unknown engine inputs and
manual Explorer dispatch select all engine checks. Image-only edits reuse a matching completed
web producer and do not select native compilation. On main, the macOS, Windows and Linux ARM64 headless packages build
alongside Headless Smoke; its stripped, tested Linux binaries also supply the Linux x64 npm package.
*Relay wake in the browser* runs the `dcl_wasm` crate's wasm tests in headless Chrome: a scene
worker's `Atomics.waitAsync` ends on the engine's send. It runs when that crate, the workspace and
vendored crates it reaches by path, the protocol, the Bevy fork's patch series, the workspace's
Cargo files, the web tools, the build cache tools or this workflow change; on main it compares with
the web build's latest successful main execution. Integration guards compare its list of crate
directories with `Cargo.lock`, so a new path dependency fails there until the list names it. The
Test Suite runs the same crate's host tests.
*Movement scene* type-checks the movement scene (`rendering/bevy-explorer/source/movement-scene`) and
runs its unit tests in Node.js. It runs when the scene's directory or this workflow changes; on
main it compares with the web build's latest successful main execution.

The build jobs (*Test Suite*, *Headless Smoke*, *Clippy*, *Relay wake in the browser*, *Movement scene*, the web build) start beside *Integration guards* and the
format checks. When one of those checks fails on a pull request from this repository, the *Stop the build jobs*
job cancels the run; a pull request from a fork runs to the end, because its token cannot cancel a run.

The *APIs + Sites compile* job starts beside the web producer. It compiles the APIs and the Sites
apps and saves them to the Actions cache; it reads nothing from the web build. Image builds use
`needs` to start after that job and after the selected web producer completes. GitHub holds the
job without allocating a runner; imports and publication receipts use `--wait 0`. The image build
restores the compiled packages, so it imports the web build and assembles the images. When the
compile job saved no entry (a rerun, or a `main` that moved before the save), the image build
compiles the packages itself. Manual/tag image builds require an already available matching producer.

### Bevy Explorer CI status

A pull request that changes the explorer gets one `🚦 Bevy Explorer CI` comment, kept by the
[`bevy-explorer-ci-status`](../../.github/actions/bevy-explorer-ci-status/action.yml) action, with a section
per writer:

| Section | Written by | Holds |
| --- | --- | --- |
| *Build* | `bevy-explorer-ci-status.yml` | The web app and the headless engine with their artifacts, the web app's PR preview on the zone services (a row with the publish job's time, for a PR from this repository), and the `benchmark` runner per platform |
| *Tests* | `bevy-explorer-ci-status.yml` | *Test Suite* per platform and *Headless Smoke*, with job times |
| *Performance* | `dcl-perf-results` from `decentraland/performance-testing` | The private benchmark updates this section of the existing comment with status and the PR-versus-main report |
| *SDK* | `sdk.yml` | For a PR from this repository that changes the SDK: the command that installs its preview packages. Such a PR gets the comment with this section alone when no explorer job reports |

`bevy-explorer-ci-status.yml` runs after each `bevy-explorer-ci.yml` run (`workflow_run`), in the
base context with write permission, and checks out only the action. It resolves the pull request
(`resolve-comment-pr.sh`: the run's own, else the open pull request whose head is the run's
commit) and whether the run's *Changes* job selected an explorer job (`explorer-run-selected.sh`:
*Test Suite*, *Headless Smoke*, *Clippy* or the web build not skipped). A run that selected none,
such as a backend-only change, leaves the pull request without a comment. When the run is
requested, both sections go to pending; when its test jobs, or its build jobs, end while the run
goes on (`explorer-section-ended.sh`, a wait with a limit in a job without write permission),
that section is written from the jobs. The build section does not wait for the preview
publication: its row says publishing until the completed run links the preview. The preview is
served from `cdn.decentraland.org`, which has no sign-in page: there MetaMask and Coinbase sign in
with the browser wallet on the Explorer's own page, for a day and for that tab only, since every
package on that origin reads its `localStorage`; the social methods and WalletConnect are refused
with a message (`library/explorer-core/shell/walletLogin.ts`). When the run
completes, both sections are
composed from its jobs and artifacts (`explorer-ci-sections.sh`). A completed run that ran no test
job reads the newer runs of this workflow for the head commit of an open pull request: while one
has not ended, the tests section links it as pending; when one has ended, the run writes no tests
section, so it does not replace the results of that run. A cancelled run of a commit the
pull request moved past writes nothing. `automation` and `inworld` sections are allowed for suites
to come; they appear the first time one writes.

Each write replaces only its sections (the pending and completed-run writes set build and tests
together), strips marker-shaped lines from a body, truncates a section over 12000 characters,
re-reads to confirm the write and collapses duplicate comments (`upsert-ci-status.sh`). The
scripts' tests (`test-*.sh`, against a stubbed `gh`) run in CI's *Integration guards*.

On main, a new push does not cancel a running CI run: it waits, replacing any run already waiting,
so each completed run tests every earlier commit. A manual dispatch or re-run on main also waits
and can replace a waiting push; to re-test main, push or dispatch rather than re-running an older
run. To publish after the newest main run failed, use "re-run failed jobs" on it within 3 days,
the retention of its image artifacts: the APIs + Sites images publish once the run passes,
including image builds kept from an earlier attempt while the web artifact they imported is still
the run's. After the web package is published, any retry that re-runs the web jobs, "re-run all
jobs" included, fails, because npm refuses the version again. Otherwise push, or dispatch: a
dispatched run on main publishes nothing (no web package, rollout, headless packages or images);
once it passes, run `apis-sites-images.yml` on main with `publish` for the images. A pull request
push replaces that pull request's running run. Image and headless publishers run on successful
main CI completion. They verify the source repository, workflow, SHA, attempt, complete platform
matrix and artifacts before publishing. The launcher takes its version from the platform packages
it pins (the four required ones, and Linux ARM64 when it was built and published), never the
callback run ID. The Linux ARM64 headless lane, package and image,
is optional until it has passed on main once: when it fails, the four other packages and the
AMD64 headless image still publish, without ARM64. Seven places declare that and must change
together when it becomes required: `HEADLESS_OPTIONAL_JOBS` and the optional artifact name in
`consumer_source` (`tooling/bevy-ci.py`), `OPTIONAL` in `headless-packages.py`,
`OPTIONAL_PLATFORMS` in `tooling/image-publish.py`, `continue-on-error` in
`bevy-explorer-headless-build.yml`, the `linux-arm64` publish in `bevy-explorer-headless.yml`, and
the `headless-arm64` gate and the two `continue-on-error` lines in `bevy-explorer-images.yml`. The
build steps of the two optional jobs have a limit below their job's: a step that exceeds its limit
fails the job, while a job that exceeds its own is cancelled. An APIs + Sites or headless release is superseded only by a
newer main run that changed that component and succeeded or was re-run (an earlier attempt may
have published); a newer first attempt still waiting or failed does not. Any failed consumer build
also fails the coordinated run and prevents automatic publication; graphical acceptance is still a
separate verdict. The standalone manual build/release entrypoints remain available.

### Scene-node preflight

Before enabling required confinement for managed multiplayer, create and run a Kubernetes Job
on the tainted scene node pool. Pin the Linux ARM64 candidate by its immutable image digest and
use the same node selector, tolerations and container security profile as the production scene
pods. Run the candidate's bundled `dcl_deno_ipc --sandbox-self-test --require`. Require exit 0
and a report with `holds: true`, `ubuntuCaBundleReadable: true`, seccomp and `noNewPrivs` enabled,
and Landlock enforced. A supported kernel needs Landlock filesystem ABI 3 or later and Landlock
enabled in its LSM list.

Start the same candidate with `--orchestrated --scene-host-sandbox require`. Wait for the
`scene-host-sandbox` report, a scene tick and successful certificate verification on scene HTTPS
and secure WebSocket requests. Record the digest, node image and kernel, runtime security
profile, self-test report and scene results in the [scene node rollout issue](https://github.com/decentraland/dcl-one/issues/2781).
Once the preflight passes, add `--scene-host-sandbox require` to the managed scene pod's
`engine_args` in [pods.rs](../../services/catalyst/multiplayer/src/pods.rs). Repeat the preflight
when the image digest, kernel, node image or runtime profile changes.

For timing queries, image jobs now appear under `Bevy Explorer / CI` as `APIs + Sites / build (...)`;
non-Linux package jobs use `Headless packages / build (...)`. Linux package compilation is the
`Headless Smoke` job; count it once rather than adding a second compilation series.
Graphical tests do not run automatically on PRs or block builds; check their verdict and
readiness (evidence supplied for the task) before claiming graphical acceptance. Manual dispatch accepts a
chosen ref; use `--ref main` for main validation. The default `full` suite runs all 14 scenes;
`snapshots` selects three diagnostic scenes and cannot establish acceptance. `scene-tests.txt`
lists every scene and the assertions it currently allows to fail (`tooling/bevy-ci.py scene-suite`
turns it into the runner's `--test_scenes` argument); a run passes only when every failure is
listed, so a new failure still fails main. The step summary (`scene-summary`) reports the counts,
unlisted failures and listed assertions that pass again, which should then be removed. Graphical
acceptance holds while the list is empty.

The graphical job has a 100-minute limit; scene execution has 20 minutes, leaving time to upload
logs and captures. Same-ref runs are serialized without cancelling the active run. Pushes compare
`before..head`; nightly dispatch retries all scenes even on unchanged main. Failed main assertions
still allow dependency-cache saves. Artifacts contain logs, screenshots and Cargo timings.

The harness retains player simulation but renders only 256×256 snapshot windows, skipping the
unused sky cubemap. Native UI is hidden and the background clock is frozen; scene lighting and
scene-authored time overrides remain active. Captures wait for completed render frames without
pending shader pipelines. Native video textures are held until GPU readback, then queued updates
resume. References keep their CPU pixels; invalid images fail comparison. The embedded references
(`crates/assets/src/assets/images/screenshots`) are this runner's own captures with the native UI
hidden; independent runs agree above 0.99999, well inside the scenes' 0.9995 threshold. After an
intended rendering change, regenerate a reference from the run's scene-test artifact: save
`<name>.png_output.png` as `<name>.png.png` (the runner writes a missing reference there itself).

## Naming and publication

Components: `bevy-explorer-web`, `bevy-explorer-desktop`, `bevy-explorer-headless`, `bevy-explorer-benchmark`. Artifacts:
`<component>-image-linux-<arch>-<sha>` and `<component>-<os>-<arch>-<sha>` (`linux|windows|macos`,
`amd64|arm64`, full dcl-one SHA).

Images publish only from a successful main CI run to `QUAY_BEVY_EXPLORER_WEB_REPOSITORY` and
`QUAY_BEVY_EXPLORER_HEADLESS_REPOSITORY` (secrets `QUAY_USERNAME`, `QUAY_TOKEN`), tagged
`sha-<sha>`, `sha-<sha>-<arch>`, `main`; only products that succeeded in that run publish. Global `v*`
tags do not trigger Bevy CI. Resolve each product's tag independently; never derive one product's tag
from the other's revision. Pin deployments to `quay.io/<org>/dcl-one-<component>@sha256:<digest>`:
replays can overwrite tags. Desktop/headless `publish` creates a prerelease tagged
`bevy-explorer-<component>-v0.1.0-<run-number>`.

## npm packages

| Package | Published by | Contents |
| --- | --- | --- |
| `@dcl-regenesislabs/bevy-explorer-web` | `bevy-explorer-ci.yml`, `publish-web` job | The `deploy/web` that `package-web` stamps and rebuilds from the web job's tested artifact, addressed to `https://cdn.decentraland.org/<package>/<version>`; the movement scene goes to the CDN only (`.npmignore`) |
| `@dcl-regenesislabs/bevy-headless-server` + `-darwin-arm64`, `-darwin-x64`, `-linux-arm64`, `-linux-x64`, `-win32-x64` | `bevy-explorer-headless.yml`, `publish` job | Launcher, engine and `dcl_deno_ipc` sidecar |

`decentraland/oddish-action` stamps `0.1.0-<run id>.commit-<sha>`: `next` from main, `latest` from a
manual headless run on main, a chosen `publish-tag` from a branch. npm trusted publishing (OIDC): each
of the seven names must list `decentraland/dcl-one` and its workflow on npmjs.com. Before the npm
publish, `decentraland/actions/cdn-deploy` uploads the web package over OIDC without a rollout;
once a main build's npm publish succeeds, the `rollout-web` job rolls that version out at
`decentraland.zone/play`, unless the `next` dist-tag already names a newer run's version: the CDN
broker also accepts older versions, so a re-run of an older run rolls nothing out (unless oddish
could not read the dist-tags when it published and moved `next` back). It fails when it cannot
read the dist-tags. Retry with "re-run failed jobs": the upload skips a version already on the
CDN, and a failed rollout re-runs alone. The check reads `next`, not what the zone serves: after a
manual rollout, the rollout of the run that `next` names rolls its version out again, whether it is
re-run after a failure or was still queued behind the manual one.

The headless `publish` job publishes the four required platform packages, then `-linux-arm64`,
then the launcher, pinned to the platform packages this release has. npm accepts a trusted
publisher only for a package that exists, so `-linux-arm64` needs one publish by hand (a
placeholder version) before its trusted publisher can be set. Until then npm rejects its publish:
the job warns in its log and summary, and the release has the four other platforms and a launcher
that does not name `linux-arm64` (on that platform the launcher exits 78 and reports that the
release has no build for it). The first headless release after the setup includes it.

A published release never gains Linux ARM64: its launcher is already published without it.
Re-running the failed ARM64 job, or the `publish` job, keeps the run ID and so the version; the
publish then leaves the ARM64 package out with a warning. To release it, wait for the next main
build of the headless engine, or run `bevy-explorer-headless.yml` on main with `publish` (that
release takes `latest` and creates a prerelease).

Same-repo PRs publish under the `pr-<n>` dist-tag. The CI status *Build* section links the exact
package version for the run after checking its CDN completion marker's commit against the web
checkout SHA. It uses the PR tag to look up the version if the run lacks a usable package artifact
or was dispatched manually.
A PR publish failure does not fail the build, and closing the PR removes the tag (the trusted
publisher needs "npm dist-tag"). A `pr-<n>` version is for testing only, never for a rollout;
a PR that compiles the engine skips wasm-opt unless `BEVY_PERF_REMOTE_ENABLED` is `true` and
the PR has the `performance-suite` label. The
automatic rollout takes only main builds, so `publish-tag` builds need "Manual CDN rollout".
Before archiving `decentraland/bevy-explorer`, verify one `next` of each package and re-adapt
`apps/bevy-explorer/src/play`.

## Container runtime

Web: port 8080, UID/GID 101; serves the app at `/` (a gateway must keep engine, bridge-scene,
movement-scene and service-worker paths same-origin). Headless: UID/GID 1000, writable `/data` and `/tmp`; supply realm,
scene, admission and deployment settings explicitly (no Catalyst or LiveKit included).

Run the headless image with a read-only root filesystem, all capabilities dropped,
and bounded tmpfs mounts. The engine writes logs and cached content to `/data`.
The scene hosts create their sockets in `/tmp`.

```bash
docker run -i --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /tmp:rw,nosuid,nodev,noexec,size=512m \
  --tmpfs /data:rw,nosuid,nodev,noexec,size=1g,uid=1000,gid=1000 <image> \
  --orchestrated --scene-host-sandbox require
```

Keep the container runtime's seccomp profile active. If it blocks the `landlock_*`
or `seccomp` system calls, extend the profile to allow those calls. The engine exits with status `78`
if the shared scene host cannot apply the required sandbox. Block cloud
metadata endpoints and internal networks at the container's network boundary.
See [Scene host sandbox](../../rendering/bevy-explorer/source/deploy/headless/launcher/README.md#scene-host-sandbox).

For a Docker deployment, use these same container restrictions for the self-test in the
[scene-node preflight](#scene-node-preflight). Pass `--init` so the scene host runs as a child process.

```bash
docker run --rm --init --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /tmp:rw,nosuid,nodev,noexec,size=512m \
  --tmpfs /data:rw,nosuid,nodev,noexec,size=1g,uid=1000,gid=1000 \
  --entrypoint /usr/local/bin/dcl_deno_ipc <image> --sandbox-self-test --require
```

## Profile picture parity

`profile-image-parity.py` compares the pictures `avatar_render` writes with the ones production's profile
image service wrote for the same profile entity. It is a check to run by hand after a change to the
renderer's cameras, pose or sampling: it needs a GPU for the renderer and the network for production's
pictures, so CI does not run it. It uses the Python standard library only.

```sh
python3 profile-image-parity.py --out /tmp/parity --avatar-render dist/avatar_render \
    --address 0x... --address 0x... --max-scale-error 0.02 --max-offset 3
```

For each wallet it fetches the active profile entity from `--catalyst` (default
`https://peer.decentraland.org`) and takes `avatars[0].avatar` of the raw content entity, as production does.
It fetches `face.png` and `body.png` of that entity id from `--reference` (default
`https://profile-images.decentraland.org`), writes the payload and runs the binary at 1x and at 4x per side
(the 4x pictures are the fit's source, so scaling does not blur the silhouette; `--no-large` skips them and
fits from the 1x pictures). Production's pictures are kept under `--out/reference` by entity id. `--profiles` takes a file
of addresses, one per line, or a JSON list of `{"entity", "avatar"}` objects. Without `--avatar-render` it
compares existing folders: `--prod`, `--bevy` and `--bevy-4x` hold `<label>_face.png` and `<label>_body.png`
(`--bevy-4x` defaults to `--out/bevy-4x` only when `--bevy` is not given, so 1x pictures are never fitted
against another run's 4x pictures). A label from a `--profiles` file is used in file names: letters, digits,
`.`, `_` and `-`, not starting with a dot. The reader takes 8-bit PNGs; a grey or RGB picture with a
transparent colour (`tRNS`) is refused, since both renderers write RGBA.
The renderer takes its engine cache from `DCL_PROFILE_DIR`.
All profiles go to one renderer process (a start costs several seconds), and the renderer stops every entry
when one avatar fails to load, so a single broken profile leaves the whole batch without pictures. The command
then exits 2 and prints which profile the renderer's log names; remove that profile and run again.

Measured for each shot, in `result.json`, with a sheet per profile (production, renderer, silhouette overlap
as red, cyan and white; face above body):

- **fit**: the uniform scale and shift that map the renderer's silhouette (alpha above 0.5) onto production's
  with the largest overlap, and the overlap before and after. The offset is where the picture's centre lands, in
  picture pixels (`centre_dx`, `centre_dy`), so a centred render that is 1% small reads as scale 0.99 and no
  offset; the raw transform, anchored at the top-left corner, is `dx`, `dy` in `result.json`. Scale 1 and offset 0
  mean the framing is production's. The search is coarse to fine and takes a few seconds per picture. Where
  several placements overlap almost equally (a flat maximum, common on face shots) the reported scale can vary
  by about 0.01 and the offset by a pixel. `--close PX` closes gaps first, for wireframe avatars.
- **edges**: pixels with 0 < alpha < 255 per edge pixel, and the colour of those pixels divided by the opaque
  pixels beside them: about the alpha when RGB is premultiplied, 1 when straight. A picture without edge pixels
  has no edge figure (`null` in `result.json`); with `--max-edge-delta` that counts as a failure, not a pass.

Brightness and colour are not compared, because the renderer's pictures are lit as the Backpack preview, not as
production's. Exit codes: 0 when everything was measured and no tolerance given on the command line is exceeded
(`--max-scale-error`, `--max-offset` on the centre offset, `--min-overlap-before`, `--min-overlap-after`,
`--max-edge-delta`, `--expect-encoding`); 1 when one is exceeded; 2 when something stopped a measurement: a
usage error, a failed fetch or render, or a picture that is missing, malformed or the wrong size.
`--ignore p1/face` measures a picture without gating it. Its tests run with the rest of `tooling/tests`.

## Headless scene metrics

The native scene runtime samples counters and memory after completed updates, at
most once per five seconds. The headless emitter reports fresh observations about
every ten seconds as `@scene-stats` JSON, with `observed_at_ms`, `sample_seq`, an
execution identity and a monotonic `window_s`. Baselines belong to the scene
entity; restarted executions start fresh and stalled updates leave gaps.

`dcl_types` owns the shared counter payload. Native sampling and flushing run in
`dcl_deno`; web stats flush after the shared CRDT send returns, in the `dcl_wasm`
wrapper. The shared `dcl_js` operation updates counters but schedules no telemetry.

`cpu.run_ms` preserves fractional milliseconds and covers `onStart`/`onUpdate`
scene-thread CPU on Unix, including host-side fetch, websocket and renderer-response
work performed on that thread during those callbacks. It excludes other threads
and module loading. The first sample window includes module loading and the initial
CRDT send so startup counters have a matching interval; its CPU numerator still
covers only `onStart`/`onUpdate`. Non-Unix
builds omit CPU time and duration buckets because their runtime timer measures
wall time; update counts remain available. Heap usage,
V8 external memory and retained CRDT payload bytes are separate measurements,
not total scene RSS. Process RSS and cgroup memory are measured by the server.
Fetch status/duration/in-flight counts, open sockets, inbound comms and completed
update CPU buckets provide additional context.

Changes to `SceneResourceCounters` require publishing the headless engine and
`dcl_deno_ipc` sidecar from the same build, then updating the server's exact
`@dcl-regenesislabs/bevy-headless-server` dependency. Coordinate the server and telemetry schema rollout before updating that pin; resolve deployment-specific revisions and acceptance evidence from the current records supplied for the task. Review alerts on `scene_stats_reporting_scenes`: stalled
scenes stop producing samples and leave that count after 60 seconds. The server preserves source
windows through OTLP; receive-timed legacy observations cannot establish CPU
utilization. Metrics serialization, execution baselines and CPU bucket tests run with:

```sh
cd rendering/bevy-explorer/source
cargo test --locked --no-default-features --features headless --lib headless::stats
```
