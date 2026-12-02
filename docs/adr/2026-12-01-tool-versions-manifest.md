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
and its Windows install command.

**Scope: top-level tools only.**

| What | Where its version lives |
| --- | --- |
| Toolchains and system tools (Rust, Python, Node, pnpm, protoc, CEF, wasm-bindgen, wasm-opt, Chrome, ...) | `tooling/versions.toml` |
| Library dependencies (crates, npm packages, Python packages) | each project's or workspace's own manifest and lockfile (`Cargo.toml` and `Cargo.lock`, `package.json` and `pnpm-lock.yaml`, ...) |
| Component source pins | beside their components: `upstream.lock.json`, `abgen-release.lock`, `livekit-release.lock`, the UUAV lock, and the toolchain files of UUAV and of vendored code (`library/uuav/rust-toolchain.toml`, `library/vendor/rusty_enet/rust-toolchain`) |

**Each platform gets its tools from the manifest's versions in its own way.**

- Linux, macOS and the Linux CI lanes take their tools from the Nix development shells
  (`nix develop`, [development](../development.md)); the flake does not read the manifest, and
  its Node and pnpm come from nixpkgs (Consequences).
- Windows, which Nix does not run on natively and which the desktop Explorer and the Creator Hub
  ship to, uses windoctor: `tooling/windoctor.rs`, through `tooling/windoctor.ps1` or
  `make windoctor`. It reads only the manifest, checks a machine against it per area, including
  the Windows-only tools (the Visual Studio C++ Build Tools, the Windows SDK, LLVM for
  `LIBCLANG_PATH`, the shared FFmpeg build and the Explorer's target directory rules), and
  installs a missing tool after the user confirms the printed command. It is a single Rust file
  run through rust-script, with its direct dependencies (`anyhow`, `clap`, `serde`, `toml`) pinned
  exactly in its embedded manifest; without a lockfile, their own dependencies resolve at build
  time. A tool whose version is `any` (Git, just, wasm-pack, CMake, Chrome, ...) is deliberately
  unpinned: its install takes the current release.
  Python is one of the tools it checks rather than its runtime, so a missing or older Python is
  reported instead of stopping the check.

## Consequences

- Another file may hold a tool version only as a copy generated from the manifest or by reading
  the manifest. A copy written by hand is drift.
- Workflows, the Explorer's justfile, build and install scripts, `packageManager` fields,
  `rust-toolchain.toml`, `.node-version`, `.nvmrc`, the Nix files and the setup guides still hold
  hand-written copies of these versions, and nothing checks them against the manifest yet. A
  version change edits the manifest and its copies in one change.
- `tooling/package-manager-check.py` keeps checking that every project pins pnpm with the pinned
  release's integrity (`PNPM_SHA512`); its `PNPM_VERSION` is a copy until it reads the manifest.
- Tools the flake takes from nixpkgs at the pinned commit (protoc, binaryen, Node) are not yet
  compared with the manifest.
- Consumers move onto the manifest per area (Explorer, catalyst, sites) in follow-up work:
  workflows, the justfile, the build scripts and the flake read it, tools that need a native pin
  file get one generated from it, and the setup guides link to it instead of naming versions. That
  work is done when no file besides the manifest writes a tool version by hand.
