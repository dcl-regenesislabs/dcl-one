# Mesh-sharing benchmark

Measures what #2816 claims: a mesh repeated across scenes is converted, uploaded to the GPU and
given a collision shape once, not once per scene. It compares the merge base with the PR head
on synthetic scenes, on native and on web. glTF sharing (#2191) and load-time CPU are out of
scope.

## What it measures

`/mesh_bench_stats`, a console command that `mesh_bench_stats.patch` adds to both builds, answers
one JSON object:

| Field | Meaning |
|---|---|
| `uploaded_meshes`, `mesh_gpu_bytes` | `Mesh` assets whose usage includes `RENDER_WORLD`; bytes = vertex count × vertex stride + index bytes |
| `main_world_meshes`, `main_world_mesh_bytes` | `Mesh` assets that keep main-world data, and their bytes |
| `collision_shapes_built` | collision shapes built from a mesh since start (`gltf_container::collider_shape`) |
| `collision_shapes_live` | distinct shapes the colliders hold |
| `scenes_live`, `live_scenes`, `gltf_containers`, `gltf_containers_loaded` | that a cell has loaded |
| `process_rss_bytes`, `gpu_bytes` | engine process memory, and GPU memory where the platform reports it (a sanity check) |

The mesh readings move only with the change; process memory is dominated by textures. The
counters move into the engine in #3091, after which the benchmark needs no patch.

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
| Rounds | 5 per cell and build, builds interleaved, one warm-up run per build and platform discarded |

K = 0 (no shared data) and S = 1 (no second scene) are controls: both builds must agree there.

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
reading is taken once two readings 2 s apart agree. A run that times out is recorded as failed,
with the reason.

## Run it

From a checkout of the PR branch:

```sh
rust-script rendering/bevy-explorer/source/local-harness/mesh-sharing-bench/bench.rs
```

`bench.rs` fetches `origin/main`, checks out `HEAD` (the PR) and its merge base with
`origin/main` as detached worktrees under the output folder, applies the patch to both, builds
native and web for both, builds the scene project, generates the content of all 15 cells, runs
the matrix and writes the report. A build is skipped when its output exists for the same commit
and patch. Before each build and each run it waits while another Explorer client, sidecar,
`rustc`, `wasm-opt` or `wasm-bindgen` is running.

| Option | Default |
|---|---|
| `--out DIR` | `rendering/bevy-explorer/source/target/mesh-sharing-bench` |
| `--pr REV`, `--base REV` | `HEAD`, its merge base with `origin/main` |
| `--platforms native,web` | both |
| `--rounds N` | 5 |
| `--cells S:K,S:K` | all 15 |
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

Expected run time: the four builds take 1 to 2 hours from a cold cache. The matrix is 300 runs
plus 4 warm-ups, 1 to 2 minutes each: about 5 to 10 hours. `--platforms` and `--cells` run a
part.

## Outputs

In the output folder:

- `report.json`: `meta` (the two SHAs, the patch's SHA-256 and text, the toolchain, the
  features, the OS and GPU model, the start and end times), `warmups`, and `cells`, one entry per
  run with its four readings and `status` (`ok`, or `failed` with `reason`); `expected.mesh_bytes_b`.
- `report.md`: `rust-script format_report.rs report.json > report.md`, which `bench.rs` runs at
  the end. Per platform and reading, base against PR with the expected difference; the controls;
  the retention after unloading; the pass rules below; the patch.
- `run.log`: every client's and driver's output.

The terminal shows the report's summary and the paths of the three files. The worktrees and
builds stay for the next run.

## Pass rules

- Every non-control cell: Δ uploads and Δ collision shapes equal −K·(S−1); Δ mesh GPU bytes
  equals −K·(S−1)·b within 1 %.
- Controls: Δ = 0.
- Main-world mesh bytes: Δ = 0 (otherwise the claim about RAM changes, and the report says so).
- Retention: after unloading, every mesh reading returns to the pre-load baseline on both builds.
- Sanity: PR process memory is not above the base beyond the run-to-run spread in any cell.

## Files

| File | |
|---|---|
| `bench.rs` | the runner (rust-script) |
| `cell.mts` | one run of one cell, through the end-to-end driver |
| `generate.mts` | the meshes, the `.glb` files and the cell folders; `--validate DIR` checks every `.glb` under a folder |
| `scene/` | the SDK7 scene every generated scene runs |
| `mesh_bench_stats.patch` | `/mesh_bench_stats` and the shape counter, applied to both builds |
| `format_report.rs` | `report.json` to Markdown (rust-script) |
