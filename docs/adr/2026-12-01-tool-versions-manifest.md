# ADR: Tool versions are written in one manifest

- Status: Accepted
- Date: 2026-12-01

## Context

The repository builds and tests with top-level tools: the Rust toolchains (a stable release for
native builds and the backend, a nightly for the web Explorer), Python, Node, pnpm, protoc, CEF,
wasm-bindgen, wasm-opt, Chrome and the like. Each version is repeated wherever a consumer needs
it: workflow steps, the Explorer's justfile, build and install scripts, `packageManager` fields,
`rust-toolchain.toml`, `.node-version`, `.nvmrc` and the setup guides. A version change has to find
every copy by hand, and a tool missing on a machine shows up only when the step that runs it
fails.

## Decision

**`tooling/versions.toml` is the single place where top-level tool versions are written.** Each
tool has one entry, keyed by name, so two toolchains of one kind sit side by side: its version,
how a found version is compared, the areas that need it, the command that prints its version,
and its install command per platform.

**Scope: top-level tools only.**

| What | Where its version lives |
| --- | --- |
| Toolchains and system tools (Rust, Python, Node, pnpm, protoc, CEF, wasm-bindgen, wasm-opt, Chrome, ...) | `tooling/versions.toml` |
| Library dependencies (crates, npm packages, Python packages) | each project's or workspace's own manifest and lockfile (`Cargo.toml` and `Cargo.lock`, `package.json` and `pnpm-lock.yaml`, ...) |
| Component source pins | beside their components: `upstream.lock.json`, `abgen-release.lock`, `livekit-release.lock`, the UUAV lock, and the toolchain files of UUAV and of vendored code (`library/uuav/rust-toolchain.toml`, `library/vendor/rusty_enet/rust-toolchain`) |

**The doctor reads only the manifest.** `tooling/doctor-dcl.rs` (through `tooling/doctor-dcl.sh`,
`tooling/doctor-dcl.ps1` or `make doctor`) checks a machine against it per area, installs a
missing tool after the user confirms the printed command, and its `pins` command compares the
copies the manifest lists with it. The doctor is a standard-library Rust file, run through
rust-script on a workstation and compiled with `rustc` alone in CI. Python is one of the tools it
checks rather than its runtime, so a missing or older Python (a system `python3` without
`tomllib`) is reported instead of stopping the check.

## Consequences

- Another file may hold a tool version only as a copy generated from the manifest or by reading
  the manifest. A copy written by hand is drift.
- The manifest's `[[copies]]` list names each copy that consumers still read, including the Nix
  development shells and the setup guides. `doctor-dcl pins` fails when a listed copy differs
  from the manifest, no longer fits its pattern or is gone; a copy the list does not name is not
  checked, so a new copy is added to the list in the change that writes it. The repository
  structure workflow runs `pins` on every pull request and push to `main`. A version change
  edits the manifest and every listed copy in one change.
- `tooling/package-manager-check.py` keeps checking that every project pins pnpm with the pinned
  release's integrity (`PNPM_SHA512`); its `PNPM_VERSION` is a listed copy until it reads the
  manifest.
- Inside a Nix development shell the flake supplies the tools, so the doctor reports what the
  shell provides and installs nothing there.
- Consumers move onto the manifest per area (Explorer, catalyst, sites) in follow-up work:
  workflows, the justfile and the build scripts read it, tools that need a native pin file get one
  generated from it, and the setup guides link to it instead of naming versions. That work is done
  when `pins` finds no copy left besides generated files.
