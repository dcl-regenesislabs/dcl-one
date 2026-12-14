# @dcl-regenesislabs/bevy-headless-server

Decentraland authoritative scene server, powered by the [bevy explorer](https://github.com/decentraland/bevy-explorer)
engine. A drop-in replacement for `@dcl/hammurabi-server`: same CLI contract, native binary
instead of Node + Babylon.

```bash
npx @dcl-regenesislabs/bevy-headless-server --realm http://localhost:8000
```

The Decentraland SDK spawns this automatically for scenes with `authoritativeMultiplayer`
enabled; you rarely need to run it by hand.

## Options

| Flag | Meaning |
| --- | --- |
| `--realm <url>` | Realm to serve. Required. |
| `--position <x,y>` | Parcel to load. Defaults to `0,0`. |
| `--production` | Production mode; disables preview-only behaviour. |
| `--tick-hz <n>` | Scene tick rate. Defaults to 60. |
| `--pulse-realm <key>` | Pulse realm to announce verbatim — the key sdk-commands mints for a local preview. Standalone only; an orchestrated engine takes one per scene on `add-scene`. |
| `--pulse-server <host:port>` | Pulse server to join. Defaults to the production server; a zone deployment passes the zone one. |
| `--base-domain <domain>` | Deployment domain the backend hosts (comms gatekeeper, worlds, ...) are composed from. Defaults to `decentraland.org`; a zone deployment passes `decentraland.zone`. |
| `--timeout <secs>` | Exit cleanly after N seconds. |
| `--scene-host-sandbox <off\|on\|require>` | Shared host confinement on Linux. Defaults to `off`. |

`--scene-id`, `--private-key` and `--env` are accepted for hammurabi compatibility and ignored.

## Orchestrated mode (multiplayer-server)

`--orchestrated` starts the engine in multi-scene worker mode: no realm needed, scenes are
added and removed over stdin (JSON lines) with pre-minted comms adapters, and control
events come back on stdout with the `@bevy-ctl ` prefix.

Orchestrators that manage the process themselves can skip the CLI and resolve the engine
path programmatically:

```js
const { resolveBinary } = require('@dcl-regenesislabs/bevy-headless-server')
spawn(resolveBinary(), ['--orchestrated'], { stdio: ['pipe', 'pipe', 'inherit'] })
```

## Scene host sandbox

One native scene host runs all of the engine's scenes. It connects to the engine, applies the
requested policy, and sends a readiness report before accepting scenes. Wasmtime initializes
on first use. V8, when explicitly selected, initializes before the report. The engine starts no
scene until that report satisfies the selected mode. The orchestrated engine exits if it loses
the shared host. The engine captures the host's stdout and stderr and forwards bounded,
sanitized diagnostics in every mode.

`off` leaves OS confinement disabled. On Linux, `on` applies the available policy and fails if
the host cannot apply it. `require` needs seccomp, `no_new_privs` and Landlock filesystem ABI 3
(Linux 6.2 or later, or a kernel with the ABI backported). Landlock must be enabled in the
kernel's LSM list. Required confinement that cannot be established exits with code `78`.
In orchestrated mode the `starting` event names the requested mode in `sceneHostSandbox`. The
`scene-host-sandbox` event gives the host's Landlock, seccomp and `noNewPrivs` status for an
enabled mode.

The filesystem policy targets the managed Ubuntu image. The sidecar command
`dcl_deno_ipc --sandbox-self-test --require` checks the policy and verifies that the Ubuntu CA
bundle at `/etc/ssl/certs/ca-certificates.crt` can still be opened after confinement.
On another Linux distribution, an enforced policy can hide the system trust store and cause
scene HTTPS or secure WebSocket verification to fail. For orchestrated deployment, validate the
candidate image and target nodes through the [scene-node preflight](../../../../../../apps/bevy-explorer/README.md#scene-node-preflight)
before passing `--scene-host-sandbox require`.

## How the binary is delivered

The engine ships as five platform packages (`darwin-arm64`, `darwin-x64`, `linux-arm64`,
`linux-x64`, `win32-x64`) listed under `optionalDependencies`; your package manager installs only the one
matching your machine. Each contains two files that **must stay in the same directory** —
the engine execs its scene-runtime sidecar from its own location.

Set `DCL_BEVY_SERVER_PATH` to an absolute path to use a pre-installed engine instead
(useful for Electron hosts that bundle their own copy).

Exit code `78` reports a configuration failure, such as an unsupported platform, missing binary,
invalid arguments or unavailable confinement. A caller that requests `--scene-host-sandbox require`
must treat exit `78` as a startup failure. Any fallback must enforce the same confinement policy.

## Linux runtime dependencies

The engine links the graphics/audio stack even when running headless:

```bash
sudo apt install libasound2 libudev1 libgl1 libx11-6 libxext6
```

On Ubuntu 24.04 and later the ALSA package is `libasound2t64`. Both Linux engines are built on
Ubuntu 22.04 and need glibc 2.35. A `linux-arm64` package is published only for builds whose
ARM64 lane passed; a release without it exits with code `78` on that platform.
