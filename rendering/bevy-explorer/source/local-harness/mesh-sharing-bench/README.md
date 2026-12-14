# Mesh-sharing benchmark

Measures how many times a mesh repeated across scenes is converted, uploaded to the GPU and
given a collision shape, and whether those meshes and shapes are released when the scenes
unload. It compares two builds, a branch head and its merge base, on synthetic scenes, on native
and on web. glTF sharing and load-time CPU are out of scope.

## What it measures

`/mesh_bench_stats`, a console command that `mesh_bench_stats.patch` adds to both builds, answers
one JSON object:

| Field | Meaning |
|---|---|
| `uploaded_meshes`, `mesh_gpu_bytes` | the scenes' `Mesh` assets whose usage includes `RENDER_WORLD`; bytes = vertex count × vertex stride + index bytes, recorded when the mesh is added |
| `main_world_meshes`, `main_world_mesh_bytes` | the scenes' `Mesh` assets that keep main-world data, and their bytes |
| `other_meshes`, `other_mesh_bytes` | every other `Mesh` asset whose usage includes `RENDER_WORLD`, for reference |
| `collision_shapes_built` | collision shapes built from a mesh since start (`gltf_container::collider_shape`) |
| `collision_shapes_live` | distinct unscaled shapes the glTF colliders hold; a collider rescaled once has dropped its own |
| `scenes_live`, `live_scenes`, `gltf_containers`, `gltf_containers_loaded` | that a cell has loaded |
| `process_rss_bytes`, `gpu_bytes` | engine process memory, and GPU memory where the platform reports it (a sanity check) |

Process memory is dominated by textures, so the mesh readings are the ones to compare. The
patch edits engine files and applies only while they keep their current shape; it is removed
once the engine has these counters (#3091).

## The scenes

Each cell of the matrix is S scenes at adjacent parcels around the spawn (`0,0` outwards, at
most two parcels away), each placing 10 generated meshes in two glTF containers with
visible-mesh physics colliders (`scene/`). K meshes are byte-identical in every scene
(`assets/shared.glb`), 10 − K are the scene's own (`assets/unique.glb`). Every mesh is a sphere
of 2,499 vertices (position, normal, UV) and 14,400 16-bit indices whose data follows from a
seed, so the geometry of a cell does not depend on K: only the sharing does. One mesh is
b = 108,768 bytes. A marker scene with no models stands 768 m away at `0,48`.

| Axis | Values |
|---|---|
| Scenes S | 1, 5, 10 |
| Shared meshes K of 10 | 0, 1, 2, 5, 10 |
| Builds | merge base, PR head |
| Platforms | native, web |
| Runs | each cell once per build and platform, a fresh client each time, the builds taking turns going first |
| Process memory | 5 rounds per build, interleaved, in S = 10 K = 10, S = 10 K = 0 and S = 1 K = 10, on native |
| Warm-up | one run per build and platform, discarded |

That is 88 client launches: 30 cell runs and 2 warm-ups per platform, and 24 further memory
rounds on native. The counters (uploaded meshes, mesh bytes, collision shapes) are fixed by the
build, so one run per cell reads them; process memory varies run to run, so it gets its rounds
in the three cells that bound it: the most sharing, the most scenes with no sharing, and one
scene. A memory round reads only the baseline and the load. Process memory on the web counts
the engine's heap, not the process; its single reading per cell is shown, not judged.

K = 0 (no shared data) and S = 1 (no second scene) are controls: both builds must agree there.

A mesh counts as the scenes' when it has their geometry's size, b bytes: `cell.mts` passes b to
the command (`--scene-mesh-bytes`). Meshes that are not the scenes' (the guest's avatar, its
wearables, its nametag, a scene's LOD) can appear or stay between readings, so they are counted
apart, in `other_meshes`. Every reading is compared per run, as the run's `loaded` minus its
own `baseline`.
Expected differences, PR − base:

| Reading | Merge base | PR | Expected Δ |
|---|---|---|---|
| Uploaded meshes | 10·S | 10·S − K·(S−1) | −K·(S−1) |
| Mesh GPU bytes | 10·S·b | (10·S − K·(S−1))·b | −K·(S−1)·b |
| Collision shapes built | 10·S | 10·S − K·(S−1) | −K·(S−1) |
| Main-world mesh bytes | X | X | 0 |
| After unloading | baseline | baseline | 0 |

The largest cell (S = 10, K = 10) saves 90 uploads, 9.3 MiB of mesh data.

## One run

`cell.mts` runs one cell with one build through the end-to-end driver
(`apps/bevy-explorer/e2e/driver`): a loopback realm serves the cell's scenes and the marker; a
fresh client signs in as a guest at the marker, sets the load distance to 100 m
(`/scene_distance 100 20`) and reads the stats (`baseline`); it teleports to the block and waits
until every scene runs and every glTF container has loaded (`loaded`); it teleports back to the
marker and waits until the scenes are gone (`unloaded`); it returns once more (`returned`). A
memory round stops after `loaded`. A reading is taken once two readings 2 s apart agree. A run
that times out is recorded as failed, with the reason.

Native signs in with the client's own `--guest`, the HUD's auto guest-login; the driver sends no
sign-in of its own. The web signs in a guest through the HUD (`/hud_login`).

## Run it

From a checkout of the PR branch:

```sh
rust-script rendering/bevy-explorer/source/local-harness/mesh-sharing-bench/bench.rs
```

`bench.rs` fetches `origin/main` and takes `HEAD` (the PR) and its merge base with
`origin/main`. Per platform it keeps one detached worktree under the output folder: it checks out
the merge base, applies the patch, builds, and copies what the client needs to
`artifacts/<platform>/base`; then it checks out the PR head in the same worktree, applies the
patch again and builds again, so only the crates that differ and their dependents recompile, and
copies that to `artifacts/<platform>/pr`. Then it builds the scene project, generates the content
of all 15 cells, runs the plan and writes the report. A build is skipped when its artifact
exists for the same commit, patch, profile and features. Before the builds and before each run
it waits while another Explorer client, sidecar, `rustc`, `wasm-opt` or `wasm-bindgen` is
running.

Both builds use one profile, recorded in `report.json`. Native builds the `bench` profile,
defined on the command line (`--config profile.bench.inherits="ci-test"`): the Test Suite's
settings, workspace crates at opt-level 1, dependencies at 3, 16 codegen units, instead of the
release profile's single codegen unit. The web runs `build-web.py --no-opt` with its release
profile given the same settings by a Cargo config file above the web worktree, and skips
`wasm-opt`. The readings are counts and bytes, which optimization does not change. Native and
web build at the same time on a machine with 64 GiB of RAM or more.

| Option | Default |
|---|---|
| `--out DIR` | `rendering/bevy-explorer/source/target/mesh-sharing-bench` |
| `--pr REV`, `--base REV` | `HEAD`, its merge base with `origin/main` |
| `--platforms native,web` | both |
| `--cells S:K,S:K` | all 15 |
| `--memory-rounds N` | 5 |
| `--memory-platforms native,web` | native |
| `--native-features LIST` | the client's default features (both builds take the same) |
| `--parallel-builds`, `--sequential-builds` | parallel from 64 GiB of RAM |
| `--skip-build`, `--rebuild` | build what is missing |

Prerequisites, on macOS, Linux or Windows:

- [`rust-script`](https://crates.io/crates/rust-script) and rustup with the toolchain the desktop workflow
  pins (`.github/workflows/bevy-explorer-desktop.yml`, read at run time); the web build takes
  its own toolchain from `apps/bevy-explorer/build-web.py`.
- What a native release build needs, as the [running guide](../../../docs/guidelines/running.md)
  lists it (protoc, CEF through `just setup-cef`, the platform libraries), and what `make web`
  needs (`apps/bevy-explorer/build-web.py`); Node 24 with corepack; Python 3; bash (Git Bash on
  Windows).
- Google Chrome, a GPU and a visible window: the web client runs headed, as the end-to-end
  suite runs it.
- `dcl-scene-cli`: `DCL_SCENE_CLI` or the PATH; otherwise `bench.rs` builds it from the
  catalyst workspace.
- Network access for the builds and for the guest sign-in; the scenes are served on loopback.

### Expected run time

Estimated for an Apple-silicon laptop with 32 GiB of RAM, from a cold build cache; not yet
measured.

| Step | Estimate |
|---|---|
| Native merge base: bindings, HUD bundle, sidecar and client (dependencies dominate) | 18 min |
| Native PR head: HUD bundle, `scene_runner` and its dependents, link | 6 min |
| Web merge base: installs, wasm, HUD build and tests, bridge bundle | 20 min |
| Web PR head: the same with an incremental wasm build | 10 min |
| Scene project and content (with `dcl-scene-cli` installed) | 2 min |
| Native: 30 cell runs and 2 warm-ups, about 70 s each | 37 min |
| Native: 24 memory rounds, about 40 s each | 16 min |
| Web: 30 cell runs and 2 warm-ups, about 100 s each | 53 min |

| Case | Builds | Runs | Total |
|---|---|---|---|
| Cold, builds one after the other (under 64 GiB) | 56 min | 106 min | about 2 h 40 min |
| Cold, native and web built together (64 GiB or more) | 34 min | 106 min | about 2 h 20 min |
| Builds kept from an earlier run | 2 min | 106 min | about 1 h 50 min |

A cold run exceeds 2 h. What drives it: the 32 web launches (53 min, of which about half is
starting Chrome, the engine and the HUD's sign-in before the first reading), and the two cold
merge-base builds (38 min), whose time goes to the dependencies the profile keeps at opt-level 3.
`--platforms` and `--cells` run a part.

## Outputs

In the output folder:

- `report.json`: `meta` (the two SHAs, the patch's SHA-256 and text, the toolchain, the build
  profile, the features, the OS and GPU model, the memory cells, rounds and platforms, the number
  of client launches, the start and end times), `warmups`, and `cells`, one entry per run with
  its `kind` (`full` or `memory`), its readings and `status` (`ok`, or `failed` with `reason`);
  `expected.mesh_bytes_b`.
- `report.md`: `rust-script format_report.rs report.json > report.md`, which `bench.rs` runs at
  the end. Per platform and reading, base against PR with the expected difference (the median
  and range where a cell has more than one run); process memory at the marker; the controls; the
  retention after unloading; the pass rules below; the patch.
- `run.log`: every client's and driver's output.

The terminal shows the report's summary and the paths of the three files. The worktrees and
artifacts stay for the next run.

## Pass rules

Each Δ is between the builds' medians of the per-run differences from the run's own baseline.

- Every non-control cell: Δ uploads and Δ collision shapes equal −K·(S−1); Δ mesh GPU bytes
  equals −K·(S−1)·b within 1 %.
- Controls: Δ = 0.
- Main-world mesh bytes: Δ = 0 (otherwise the claim about RAM changes, and the report says so).
- Retention: in every run, every mesh reading after unloading equals that run's baseline, on
  both builds.
- Sanity, in the three memory cells: PR process memory is not above the base beyond the
  run-to-run spread.

## Files

| File | |
|---|---|
| `bench.rs` | the runner (rust-script) |
| `cell.mts` | one run of one cell, through the end-to-end driver |
| `generate.mts` | the meshes, the `.glb` files and the cell folders; `--validate DIR` checks every `.glb` under a folder |
| `scene/` | the SDK7 scene every generated scene runs |
| `mesh_bench_stats.patch` | `/mesh_bench_stats` and the shape counter, applied to both builds |
| `format_report.rs` | `report.json` to Markdown (rust-script) |
