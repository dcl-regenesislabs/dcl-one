# ADR: Gate shared scene host startup on its confinement report

- Status: Accepted
- Date: 2026-12-08

The native Explorer and headless server each run scenes in one shared sidecar. The guest
boundary limits individual Wasmtime scenes. Linux Landlock and seccomp also constrain the
process that holds those guests.

The sidecar loads its declared runtime assets, connects to the engine, and applies the OS
policy while it has one thread. It sends a readiness report before accepting scene messages.
V8 initializes before the report when selected. Wasmtime initializes on first use under the
applied policy. The engine captures the host's stdout and stderr and forwards bounded,
sanitized diagnostics in every mode. The engine bounds the startup wait and the first frame's
size, checks the reported policy against the requested mode, and admits scene commands only
after that check. A second readiness report ends the connection. In orchestrated mode, shared-host
loss still exits the engine so the supervisor can recover the scene.

Desktop, standalone headless and orchestrated headless default to confinement off. Desktop
exposes its opt-in as `DCL_SCENE_HOST_SANDBOX`. In headless mode, `--scene-host-sandbox require`
requires seccomp, `no_new_privs` and Landlock filesystem ABI 3 or later. A refusal exits with
EX_CONFIG (78).

Production `sdk-multiplayer-server` launches a Linux x64 engine in the `node:24` image and
already passes `--orchestrated`. The production kernel's Landlock ABI is unverified. Coupling
required confinement to orchestration would make a launcher update sufficient to trigger
exit 78 on every engine start on an incompatible node. The image's Node version does not
establish which ABI its host kernel provides.

The required-mode fixture exercises scene Fetch and WebSocket on a confined shared host.
Headless Smoke and the Linux ARM64 image smoke explicitly require confinement. The managed scene
pod opts in only once the [scene-node preflight](../../apps/bevy-explorer/README.md#scene-node-preflight)
passes on its target nodes.
