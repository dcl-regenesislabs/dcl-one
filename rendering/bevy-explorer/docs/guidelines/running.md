# Running and testing

The dev loop is the `justfile` in `rendering/bevy-explorer/source` (`just --list`).
Distributables are built by repository-root `apps/bevy-explorer/Makefile` and
`.github/workflows/bevy-explorer-desktop.yml`. Commands below run from
`rendering/bevy-explorer/source` unless another directory is named.

## Node

Every JS tool goes through nvm: `source ~/.nvm/nvm.sh && nvm use <version>` first. `react-web`,
the bridge scene and the auth-server scenes need Node 24. Scenes and the SDK toolchain default
to 20. A scene installed without its lockfile silently drops `fsevents`; copy the template
lockfile in.

## Native

```
just setup-cef                                   # once
just native-debug --realm <about-url> --position x,y
```

`just native-debug` bundles the HUD when stale and runs the client. A plain `cargo run` boots to
a login screen with no HUD. Both binaries must build: `cargo build --package dcl_deno_ipc`,
then `cargo build`. This loop is verified on macOS, the only platform where the client falls back
to `~/.local/share/cef` at runtime; on Linux the loader needs `LD_LIBRARY_PATH` (see
`source/readme.md`), and on Windows the desktop workflow's staging shows what CEF needs; there
`CEF_PATH` takes a Windows path, and `just` runs from Git Bash (see [Platforms](platforms.md#native)).

A `--realm` (or a `--deep-link`'s realm) that is not Decentraland's or the deployment's own asks
first: the client holds the world on the home realm and the HUD shows its launch gate, where
Continue travels to the realm and Exit quits. Trusted without asking: a world name; loopback on any
scheme; over https only, the three named `decentraland.org` hosts, any host under
`decentraland.zone` and a host under a custom `--base-domain`; and the realm provider, worlds server
and catalyst the client resolved (`common::trusted_realm`); the HUD also looks the realm up in the
catalyst server list before it asks. `--preview` and `--editor` never ask, and neither does a run
with nobody to answer (`--autopilot`, `--testing`, `--system-scene`). A `--content-server` does not
change the question: its override reaches the realm when Continue takes the player there. The web page
applies the same rule to `?realm=` before the engine loads, with no exemption a link could set. It
reads the server list only from a catalyst the gate does not ask about itself: with an untrusted
`baseDomain`, `gateway` or `catalyst` in the link nothing is fetched before the player answers.

The gate can stop asking about a value. Behind Advanced, "Always allow" remembers each exact
`name=value` pair on the gate, on this device, when the player continues with it ticked. The next
launch carrying exactly that pair does not stop on it; any other value of the same parameter does. Four
kinds of row are asked about every time: one with no value of its own (`sceneJs`), a `gateway` value the
Explorer refused, a `systemScene`, since it replaces the Explorer's interface and whoever serves that
address later would take the session over, and an `http://` or `ws://` address that is not on this
machine, since on another network someone else answers as that host. The pairs are kept with the HUD's
stored values (the engine's `hud-prefs.json` on desktop), at most 50 of them, and Settings lists them
in the Gameplay tab, where Forget All makes
each ask again. On desktop the engine does not read the list: it still starts with the world held
on the home realm for a `--realm` it does not trust, and the HUD then travels there without asking.

For an isolated native session, set `DCL_PROFILE_DIR` to an absolute directory before launching.
Config, logs and content cache use that directory instead of the OS profile. Temporary
embedded-browser data continues to use the process's temporary directory. Relative or empty
values fail before opening the profile. With the variable unset,
the client uses its normal OS profile. Automation runs should place the directory beneath
their temporary workspace; this does not redirect explicit scene exports to local projects.

With Nix, `nix develop .#explorer` from the repository root has the tools and libraries of this
loop on Linux and macOS, and one Cargo build directory for every worktree (see `source/readme.md`).

### Wayland and X11

On Linux one binary has the two window systems. The window is on Wayland when `WAYLAND_DISPLAY`
names a reachable session, and on X11 otherwise; `WAYLAND_SOCKET` is cleared and its descriptor
closed at startup before threads start so the window and the HUD's browser always use the same
backend. When the Wayland
session cannot be reached (a variable left from another session, or no `libwayland-client`) and
`DISPLAY` is set, the client says so and starts on X11. The check is the connection only: a session
that answers but cannot make the window has no fallback, and the client stops. To force X11 on a
session that has Wayland, start the client with `WAYLAND_DISPLAY= WAYLAND_SOCKET=` (or
`WAYLAND_DISPLAY=` empty).

On a Wayland window:

- The `Fullscreen` window setting uses borderless fullscreen (`WindowMode::BorderlessFullscreen`)
  because Wayland has no exclusive fullscreen mode.
- The compositor's cursor does not follow the gamepad pointer or the console's cursor steps:
  Wayland lets no client move the pointer, so gamepad cursor warps are skipped there (and console
  cursor steps log `could not set cursor position`). Use X11 for a gamepad pointer.
- The HUD's browser has no clipboard of its own. The engine copies for it, and types the text of a
  paste when it sees Ctrl+V or Shift+Insert on the window. A paste key that the console plays
  (`/press_key`) pastes nothing in the HUD.
- The session's clipboard takes a copy only after a real key or button event.

### Gateway routing

For a deployment serving the APIs on one origin, run `just native-debug --gateway https://example.org`.
The native client and HUD use that origin's service prefixes, including `/comms-gatekeeper` and
`/camera-reel-service`. The peer's `/content` and `/lambdas` are at the root. To use the gateway
virtual host, pass `--gateway https://gateway.example.org`. A hostname beginning with
`gateway.` selects this layout. Every other hostname selects the apex layout.
The client uses the virtual host's service aliases
(for example `/peer/content`). For a service base under a gateway alias, the signature covers
the path after the alias. For example, `/social-api/v1/communities` signs `/v1/communities`.
A bare `/social-api` signs `/social-api`, while `/social-api/` signs `/`. A service base at the
gateway root and a direct-origin URL both keep the full public path. If the gateway URL includes
a mount prefix, configure the front proxy to strip that prefix before forwarding.

`--base-domain example.org` selects which deployment's backend-supplied `profile-images` URLs are
eligible for routing. Only HTTPS image URLs on that exact host qualify.

The HUD bridge reads the engine's service URLs through `getServiceUrls()`. Explicit service
flags take precedence over gateway defaults. For example, `--events https://events.example.org`
selects that backend for both the Events panel and community events. `--camera-reel` selects
the photo API. `--reels` selects the public share page where a photo link opens. On the
integrated web client, Sites supplies its origin's service URLs at boot.

On desktop, native HTTP Fetch from the bundled bridge or an operator-selected
`--system-scene` can reach loopback and LAN services outside preview, including through
an explicit HTTP service override. The HTTP client blocks link-local and metadata addresses.

Ordinary and authoritative hosted scenes use their own address policies. Native scene
WebSockets follow the same rule as native Fetch: preview (on desktop or on an authoritative
server launched in preview), the bundled bridge and an operator-selected `--system-scene` on
desktop may use `ws://` and reach loopback and LAN addresses; every other scene, including
every non-preview scene on the authoritative server, needs `wss://` to a public address.
Link-local and metadata addresses stay blocked in every mode. TLS
certificates are checked against the operating system's trust store.

Native scene Fetch ignores automatic proxy settings, including proxy environment variables.
It requires a direct connection on networks that mandate an HTTP proxy.

On web, a scene's Fetch and WebSocket go through the same permission, the same limits (five
requests and thirty-two sockets a scene, the caps on what a socket buffers and receives, and on
a scene server the request deadline and response size) and the same `wss://` rule. The browser
resolves names and makes the connections, so the address rule covers what a URL itself says:
an address written in it, or `localhost`, is refused where native would refuse it. A name
that resolves to a private address, and an address a redirect leads to, are left to the
browser's own local-network protection. A request carries no cookies and no referrer. The
client follows redirects; a scene server fails a request that is redirected. None of this
applies to a page opened with `sceneJs`, which runs scenes outside the scene container.

Use HTTPS for remote deployments. Plain HTTP sends signed headers and any request
credentials in cleartext.

The gateway flag leaves Pulse, social RPC, Ethereum RPC, storage and Credits on their explicit
overrides or base-domain defaults. The default base domain is `decentraland.org`.
Pulse also accepts the `PULSE_SERVER` environment variable. Configure a private deployment with
`--pulse-server <host[:port]>`, `--social-rpc wss://example.org/social-rpc` and
`--ethereum-rpc wss://example.org/rpc` as appropriate for that deployment. Storage and Credits
are the headless server's alone, so only the headless binary takes their flags. Storage
delegates authorize an origin, so select the intended storage origin explicitly with
`--storage https://storage.example.org`. A server sends its scenes' storage requests there
itself, since scenes reach storage only through the engine. It takes HTTPS, or an in-cluster
service over HTTP in the form `http://<name>.<namespace>.svc.cluster.local[:port]`; with any
other storage value the server runs and answers its scenes' storage requests as unavailable
([scene storage](security.md#scene-storage)). A server that pays scene Credits signs its Credits
requests the same way: set `--credits https://credits.example.org` when it is not the base
domain's, over HTTPS only. Storage and Credits hostnames must resolve to public addresses, as a
scene's own requests must; an in-cluster storage service may resolve to private addresses
instead. The authentication page and public Reels links
also keep their configured destinations, set with `--auth-page https://example.org/auth`
and `--reels https://example.org/reels` when needed.

The web client takes the same gateway as `?gateway=<url>`. Both HUD hosts route their own requests
with the segments from the engine's service table (`library/explorer-core/lib/gateway.ts`) and
hand the gateway to the engine; both sign the paths a `gateway.` host forwards. A link with any
gateway other than `https://gateway.<base>`, with no port or path, for a
session on `decentraland.org` or `decentraland.zone`, stops on the untrusted-launch prompt; on
`/play`, the page's own origin outside those domains is trusted too. A gateway with a path is never trusted,
since a node proxies other hosts under `/_scene/<host>`. A `decentraland://` link selects one with
`gateway=<url>`. The native client accepts from a link only such a gateway of its base domain,
since a link reaches it without a prompt, and refuses to start with any other. An explicit `--gateway` takes precedence over the link's.
A gateway also carries feature flags, as `--gateway` does: its `/feature-flags` is one document
for everyone, so a session with a gateway has no per-player A/B or rollout group. `/play` without
`?gateway=` reads the flags service directly, keeping them; pass `--feature-flags` (or
`?featureFlags=`) to keep them with a gateway.

With Python 3 and Node.js 24 installed, run
`cargo test --locked -p common gateway_routes_match_deployment -- --ignored` from the
Explorer workspace to compare its resolved routes with the HUD resolver and the rendered nginx maps.
This also checks signature paths, the intentionally separate RPC and storage defaults, and that
the HUD's `?gateway=` resolves to the same endpoints as `--gateway`.

To package, follow the [desktop workflow](../../../../.github/workflows/bevy-explorer-desktop.yml):
pinned Rust, protoc, CEF and platform libraries, including `CEF_PATH`. With those installed:

```sh
sh scripts/gen-ts-bindings.sh
corepack pnpm@12.21.0 --dir react-web install --frozen-lockfile --ignore-scripts
corepack pnpm@12.21.0 --dir react-web/bridge-scene install --frozen-lockfile --ignore-scripts
corepack pnpm@12.21.0 --dir react-web/bridge-scene --filter @dcl/hashing build
corepack pnpm@12.21.0 --dir react-web run bundle:native
corepack pnpm@12.21.0 --dir movement-scene install --frozen-lockfile --ignore-scripts
corepack pnpm@12.21.0 --dir movement-scene run export-native
cargo build --release --locked --package dcl_deno_ipc
cargo build --release --locked
```

The workflow also stages the CEF helper, runtime libraries, assets and sidecar. Follow its
platform packaging steps, then launch the packaged executable with `--realm <about-url>
--position x,y`. A Cargo build alone does not bundle the HUD or package those runtime files.

### Native Network inspector

Explorer engineers and deployment integrators can inspect selected native Rust HTTP
transfers in Chrome DevTools. These requests run outside the embedded browser and do not
appear in its Network panel. Start the desktop client with
`just native-debug --network-devtools 9223`, open `http://127.0.0.1:9223/json/list`, and open
its `devtoolsFrontendUrl` in Chrome. Attach before reproducing a transfer: the target retains
no history for future subscribers. The headless executable does not start this target.

The target reports methods, request paths, final response status, elapsed transfer time
and consumed body bytes. Full normalized paths retain content hashes and identifiers;
URLs are capped at 4,096 characters. Userinfo, query strings, fragments, headers and bodies
are excluded. Any values embedded in the path remain visible. The target is read-only,
binds only to loopback and accepts Chrome DevTools origins or local clients without an Origin
header. It supports at most eight concurrent clients and disconnects a slow subscriber
instead of delaying requests.

Observed transports are content-budget downloads (including asset and catalog blobs),
active-entity POSTs, font metadata, realm `/about` and `/scenes`, the catalyst's profile
batches (`/lambdas/profiles` and `/lambdas/profiles/metadata`), signed comms login and gatekeeper
adapters. Each admitted retry has its own trace; the
existing scheduler permit remains held through the response body. A status-only response
reports zero consumed body bytes. Redirects show the initial request and final response,
without intermediate hops.

Coverage is limited to these transports. Direct reqwest callers such as wallet sign-in,
world access and profile uploads do not appear. Native scene and HUD Fetch run in a separate
process and need IPC event forwarding to join this target. Cache hits, admission wait time,
deduplicated readers, initiators, incremental body events and DNS/TLS timing are also outside
the transfer traces. The web client continues to use the browser's Network panel.

## Web

`just wasm` builds the wasm package and the sandbox worker bundle, then starts the page dev
server and the bridge and movement scenes' live previews (:8100, :8101), which the page runs in
place of the exports a build ships. The page boots the engine from `deploy/web/engine/pkg/`. Kill any stale
dev server on the ports first; a reused one serves the old build.

For the distributable, run `make web` in repository-root `apps/bevy-explorer`
(`python3 build-web.py` without Make). It builds the engine wasm, sandbox worker and HUD into `apps/bevy-explorer/dist/web`; it
does not start a dev server. `make web-dev` skips wasm optimization. Import the artifact
with `python3 tooling/fetch-play.py --from-build apps/bevy-explorer/dist/web` from the
repository root, then follow the root README to run Sites. Sites serves it under `/play`
with its HUD host, `apps/bevy-explorer/src/play`, which runs the same shared HUD as `react-web`; see
`rendering/bevy-explorer/README.md` for what each host keeps. Full DevTools logging needs DevTools open before the page loads.
The engine console lives in the app iframe.

To try a pull request's web build by hand, take its CI artifact (`bevy-explorer-web-<sha>`,
built from the PR merged with main) and serve the folder on loopback with the headers the dev
server sends (`coiHeadersExceptAuth` in `react-web/vite.config.ts`): none on the shell page,
`Document-Isolation-Policy` on `app.html`, the isolation headers on everything else. The app
frame is isolated, so drive it with the [web driver](#test-commands) rather than a page script;
its window must stay visible, or Chrome throttles it. `?guest=1` signs in the engine's plain
guest: the HUD's guest sign-in goes through thirdweb, which refuses origins it does not list. The HUD focuses the chat field on
arrival, so release it (`/press_key Escape`) and check `keyboardClaimed` in `/world_state` before
holding a movement key; a scene's own dialog can hold movement too. `/performance_state` gives the
slowest frame and the frames over 50 ms of each 1,000 frames, and `/instantiation_state` what the
spawner and glTF processing take, what primitives and materials charged the last frame and how
many of them wait.

## Headless

```
cargo run --bin headless --no-default-features --features headless,livekit -- <args>
```

Check the bin and feature every time; the wrong bin exits 0 through a pipe. Run it against a
real scene before pushing anything touching shared systems, because a `Res<>` from a plugin the
headless build skips panics only at runtime.

## The console

The console (`crates/console`) is the debugging surface in every build: `/help` lists
commands: `/time`, `/crdt_snapshot`, `/new_entity` and the rest, plus the preview-only
commands registered with `add_preview_console_command`. On web the same surface is reachable
from the browser console through `window.engine`, which lives in the app frame (`app.html`),
not the shell page: pick the app frame in the DevTools context selector first.

## Runtime debug panel

Launch the desktop client with `--debug-panel` or open the web page with `?debugPanel=1`
to show the lower-right bug button. Click it to toggle the panel.
In any build, open **Sidebar settings (•••) → Debug panel** or enter `/debug` in chat.
Use `/debug help` to list the sections available in this client and `/debug <section>`
to open one directly. Search matches both section titles and controls. Expand the
sections you want to watch. Collapsing a section stops its queries. Download totals and
connection rates include traffic from before you opened the panel. Current Scene charts
show up to 256 completed ticks from the player's current parcel scene. Entering a different
scene starts its own history.
The panel stays open while you play in the world: you can walk, look around, click the world
and use the HUD while its readings update. A menu page or the lobby covers it until the page
closes. Leaving the world or opening a scene's full menu closes it. Close it with its close button, the bug button, `/debug`, the
Sidebar entry or Cancel (Escape), which closes any popup, menu page or side panel first.
Pulse and LiveKit rooms show one connection button. It changes from **Disconnect**
to **Connect** when paused, and is disabled when there is no controllable connection.

World and Scene Loading show where the player is and which load stage is active.
Deployment shows the Sites build serving `/play` and the commit the page's `catalyst` service reports, which is
this deployment's APIs only behind its own gateway; it reads once each time it is expanded. The Explorer's own build
is Performance's client version.
Performance and Memory and limits expose the engine's measurements and budgets: the sampled
frame-time snapshots, the frame-time breakdown and the memory tiers; a `performance-profiler`
build adds Render and Profiler, Bevy's per-pass render timings and the scope profiler
([profiling](profiling.md)).
In **LOD**, **Debug imposters** colors the visible 3D proxies by the requested tile, so two
neighbors sharing a fallback bake are distinguishable. Turning it off restores the original
shaders. In any build, `/debug_imposters [true|false]` sets the same session toggle and replies
with `debug imposters: true` or `debug imposters: false`. `/lod_state` reports `debug_imposters`
along with tile counts, asset counts and VRAM.
The room, voice, rendering, media and avatar sections appear with the plugins that
supply them. When several readings need the same scene, peer or sample, the panel
shows the cause once. Expand the reading count to see which fields it affects.
Numeric groups show a separate cell for each value. Development-only mutations
require preview mode. To add a section, follow the [plugin recipe](recipes.md#a-plugin-section-in-the-runtime-debug-panel).

![Entity Requests in the Windows development build, with separate minimum, mean and maximum values for scene and avatar batches](runtime-debug-panel.png)

## Test commands

> **Implementation and acceptance:** the web driver, HUD automation helper and native
> automation modules are checked in. Verify command registration at the target revision
> and record runtime evidence in the task report before claiming acceptance on a platform.
> The [web driver README](../../source/local-harness/web-driver/README.md) describes its
> requirements and invocation; source availability alone is not a test pass.

End-to-end tests drive the client through the console, the HUD included, so one spec runs on the
web and on the standalone, with no Playwright
([ADR](../../../../docs/adr/2026-10-29-explorer-tests-through-the-console.md)).

State, in every build:

- `/world_state`: JSON with `inWorld` and its parts (signed in, world hold, realm connected, out
  of world), the position, and `arrivals`, the player's returns to the world. Every teleport and
  realm change takes the player out of world first, so a test reads `arrivals` before one and
  waits for it to grow with `inWorld` (`/teleport --wait` waits for the landing and the scene). `keyboardClaimed` is whether a text field (the HUD's or a
  scene's) holds the keyboard: while it is true keys are typed and resolve no action, so a test
  waits for it to turn true after filling a field and false after leaving one (null where the
  client takes no input).
- `/teleport_state`: the landings on a named spawn point as JSON, the Teleport debug section's
  readout: `pending`, the name the landing under way looks for (or the realm change that has yet
  to start one), and `last`, the `name` the player's last such landing looked for with `found`,
  whether its scene had a spawn point of that name. `/teleport <x> <y> [realm] --spawn <name>`
  asks for such a landing.
- `/teleport x y [realm] --wait [--timeout-seconds S]`: teleports, then answers JSON once the
  player has landed (`arrived`) and the parcel's scene is ready and drawn: `sceneReady`,
  `sceneHash`, `title`, `sceneState`, `ticksWaited` (scene ticks during the wait),
  `renderedFrames` (frames drawn since the scene was ready: 2 when it settled on a ready scene,
  the first of them presented; 0 otherwise), `settleMs`, `settled` and, while the scene is
  blocked, `blocked` (what holds it, sorted: `frozen`, `gltfs loading`).
  A parcel with no scene settles on landing (`sceneState:"none"`, a `warning`), and so does a
  parcel whose scene refuses the player, a scene or world ban, since that scene is not loaded for
  them (`sceneState:"refused"`, no `sceneHash`, a `warning`); a failed or broken scene ends the
  wait at once with `settled:false` and a `warning` naming its state, and so does a frozen one
  once its glTFs have loaded; the timeout (60 s by default, at most 300, counted from the command, a
  realm change included) answers `settled:false` with a `warning` naming what it waited for; one
  that expires before the teleport request is answered (during a realm change, say) has no
  `sceneHash`. Without `--wait` it answers at once, and `--timeout-seconds` without `--wait` is an
  error.
- `/reload --current --wait [--timeout-seconds S]` (or `/reload <hash> --wait`): reloads the scene
  and answers once the new instance runs, shows its content and a frame with it was presented:
  `reloaded`, `sceneHash`, `sceneState`, `ticksWaited`, `renderedFrames`, `settleMs`, `settled`, a
  `hint` that the scene starts from scratch (its counters and scene-UI ids are new), and a
  `warning` when the wait expired or the new instance failed, broke or froze (`the scene is
  frozen; it will not become ready`), with `settled:false`. A ready scene is `running`: past tick 5 with nothing blocking it (its
  glTFs loaded), which is when its content replaces its stand-ins and a teleport releases the
  player; until then it is `starting` or `blocked`. A teleport also releases the player onto a
  scene that will load no further (broken, or frozen with its glTFs loaded), which is the scene a
  wait gives up on. `/reload` with neither a hash nor `--current` reloads every scene and
  takes no `--wait`.
- `/scene_loading_state`: JSON of how scene loading stands. Of the parcel scene under the player:
  `playerParcel`, `outOfWorld` (the player has not landed; the scene under them loads first),
  `sceneHash` (known once the parcel's pointer has resolved, before the scene spawns; null on an
  empty parcel or one whose scene refuses the player), `stage` (its load stage, or why there is
  none), `state` (`loading`, `failed`, `starting`, `blocked`, `broken`, `running`, `none` on an
  empty parcel, or `refused` when the parcel's scene refuses the player; `stage` and `state` name
  one classification), `blockedBy` (what holds it: `frozen`, `gltfs loading`) and `isReady`
  (`state` is `running`), the scene readiness the two `--wait` commands above wait for; a
  teleport's wait also needs the player landed. Every `null` has its reason in `unavailable`. Of
  every scene: counts by load stage (`spawned`, `definition`, `crdt`, `javascript`, `failed`,
  `running`, `blocked`, `broken`), `gltf`, `preloads`, `texturePreloads`, `current` and
  `settleWaits` (the `--wait` commands still waiting). The scene's title (`name`), SDK version
  and tick are in `/current_scene_state`, which reads the scene once the player has landed.
  `firstRing` is the latest arrival (`/world_state`'s `arrivals`) whose first ring, the player's
  scene and every scene within one parcel of the player, has been ready, and `sinceReadyMs`;
  `null` before one. A driver timing a teleport from outside waits for `firstRing.arrival` to
  reach the teleport's arrival and dates it as the reply's time less `sinceReadyMs`. A
  destination already loaded, or an empty parcel, is ready on its first frame in world.
- `/avatar_state [all|<address>]`: avatars as selected (body shape, wearables, emotes, forced
  slots), as rendered (built or not, wearables by category, hidden categories), the files it
  could not be built from (`loadFailures`: bodies and wearables its builds leave out, `fetches`
  for wearables whose fetch failed in the last pass, `noBody`
  when neither its body nor the default body could be built) and the emote
  each plays (with `idle`: whether a triggered emote may take over, which a scene's non-idle
  movement animation does not let it), as a JSON array; the player's by default. The HUD's preview avatars are tagged
  `preview`. Rendered URNs are normalised (lowercase, default wearables included); selected ones
  are as written. The HUD uses `/avatar_state --panel` for a single local-player report.
  It shows the completed model while a replacement loads and explains missing readings.
- `/avatar_demo [spawn <n>|clear|cap [n|all]|layout <grid|around>|seed [n]|catalog [urns]|emote <name>|...]` (scene preview
  only): local demo avatars with random base wearables, up to 1024. `catalog <urn,urn,...>`
  adds wearable URNs to a catalog the random looks (`spawn`, `randomize`) draw from instead;
  `catalog` alone empties it. `layout grid` (the default)
  stands new ones in a 32-wide grid in front of the player, each row filled from straight ahead
  outwards; `layout around` fills a disc centred
  on the player, nearest first, so part of the crowd is behind the camera.
  `seed <n>` gives the avatar at each position the same look in every session of one build, so
  two runs compare the same crowd; `seed` alone goes back to a new crowd each time.
  `cap <n>` sets Max Avatars for the session only (1 to 1025), past the setting's range (1 to 100), and
  `cap all` sets no cap, as the player's Unlimited Avatars setting does, so real players hide no demo avatar: either wins
  over the Max Avatars and Unlimited Avatars settings, which show it disabled while the config file keeps the player's
  values, until `cap` alone goes back to the setting. The reply is JSON: `count`, `built` (demo avatars whose build finished), `shown` (not
  hidden) and `drawn` (a mesh in some view this frame), `cap` (the one in force, `"all"` for none), `sessionCap`
  (what `cap` set, else `null`),
  `layout`, `seed`, `maleOnly`, `wearables`, `catalog` (its size), `emote`; the avatars a `clear` or `remove-random`
  removes are not counted in its own reply. The Avatar debug section of the debug panel shows
  the counts and sets the cap, layout and seed. The E2E package's `avatar-sweep` drives it.
- `/spring_bones [true|false]`: spring bones, the swing of a wearable's own bones (hair, tails,
  capes): `enabled` (an argument sets it for this run: the Jiggle Bones setting shows it
  disabled, and the config file keeps the player's),
  `simulated_avatars` of at most `max_simulated_avatars`, `simulated_chains`, and for the player's
  built avatar `player_simulated`, `chains`, `joints` (spring bones in them) and `longest_chain`,
  each `null` with a reason in `unavailable` until the avatar is built. The player is simulated
  first, then the avatars nearest the camera and in front of it. The Spring bones debug section
  reads it.
- `/run_overrides [clear <field>|clear all]`: the values this run uses in place of the
  player's, as JSON `{"overrides": [{"field", "run", "player"}], "summary"}` (no avatar cap is
  `"all"`; the debug panel's Run overrides section shows `summary` and clears them all): from the settings launch flags (`--fps`,
  `--vsync`, `--no_fog`, `--threads`, `--impost`, `--impost_multi`, `--bake`, `--sysinfo`,
  `--scene_log_to_console`), the console commands that set a setting (`/fps`, `/scene_threads`,
  `/fog`, `/impost`, `/impost_multisample`, `/spring_bones`, `/avatar_demo cap`), Auto Graphics (shadows, render scale
  and bloom while lowered) and the host (`/session_graphics`). Their settings show the run's value, disabled; the config file keeps
  the player's, and a preset or setting changed meanwhile changes the player's. A field has one
  override: a later one replaces the earlier (the host's `/session_graphics fps 30` replaces
  `--fps`), and `clear`, or ending the later one, gives the player's value back, not the earlier
  one's.
- `/chat_history [count]`: the last chat messages sent and received (200 kept), oldest first,
  with the sender's address and `messageId`, and `total` counting every message so far. Commands,
  emote markers and direct messages are left out; `/dm_history` has those.
- `/time [hours] [speed] [--force] [--resume] [--day-cycle]`: the time of day. Bare, it reports
  `time H:M -> H:M, speed S (elapsed: <seconds since midnight>)`: the time the sky shows. While
  the scene the player stands in holds it (`/sky_state` `sceneLocked`), the minimap's Night/Day controls are off
  and a `/time` without `--force` moves the clock, not the sky. With the "Allow overriding
  scene controls" setting on nothing is locked and a time the clock is stopped at here wins
  until a scene's time arrives again or the clock runs again. `--force` (with a time) beats a scene's time whatever the setting, until the next
  `/time` that sets a time or a speed; `--resume` runs the clock again and hands the sky back.
  `--day-cycle` does the same and also puts the clock at the time the day cycle has reached: the
  cycle starts at 10:00 with the engine and runs on at its own speed while the clock is stopped
  or set elsewhere. The minimap's Auto switch sends it when turned on.
  `/sky_state` adds `timeSource` (`skybox`, `scene` or `clock`), `dayCycleHour` (the cycle's
  time, where `--day-cycle` returns), `sceneLocked` and `overrideAllowed`, the Skybox debug
  section's readings.
- `/permissions_in_force`: the permissions whose effect acts on the player now, as JSON:
  `inForce`, a list of `scene` (the hash of the scene that causes it, a portable's or a
  neighbour's included) and `type` (`ForceCamera` while the scene holds the camera,
  `HideAvatarsNametags` while it hides the player's avatar, passport or nametag,
  `SetLocomotion` while it changes or blocks the player's movement). The HUD's permissions
  popover lists the ones of the scene the player stands in under "In force now".
- `/voice_state`: the mic (`available`, `enabled`, and `sceneBlocked` while the scene the player
  stands in turns nearby voice off or its room refuses the player) and, in LiveKit builds, each voice room's state
  and the addresses speaking.
- `/nametag_state`: the nametags, as JSON: `visible` (the `/nametags [bool]` toggle, which the
  nametags key, N by default, flips in the world and in photo mode; the value stays when photo
  mode closes), `shown`,
  `sceneAvatars` (of those shown, the tags over a scene's avatars), `plates` (of those shown, the
  tags with a scene's `AvatarNametag` plate) and `hidden` (the tags that
  don't show), `atlas` (the glyph atlas' distance-field and colour page sizes, in
  pixels), `bubbles` (the chat bubble setting) and `tags`, one per shown tag: `player` (an
  address, `local`, or null for an avatar with no wallet), `sceneAvatar` (the tag is over an
  avatar a scene made with `AvatarShape`), `nameShown` (false for a tag that is its plate alone:
  the avatar has no name, or a scene's area hides it), `plate` (null, or the plate's `label` and
  its `labelColor`, `backgroundColor` and `borderColor` as `#RRGGBB`), `name` and `suffix` (empty
  for an avatar with no name), `verified`,
  `official`, `voice` (`off`, `idle`, `speaking`, `hushed`), `distance` from the camera in metres,
  `opacity`, `scale` (metres per tag unit), `position` (all four as the shader works them out), `headOffset` (metres over the head bone for
  an avatar at a scale of one; null until the avatar is built) and `bubble` (null, or its `kind`,
  `mention` and message `length`; never the message).
  `/nametag_bubble <local|all|address> <nearby|community|dm> <message>` shows a message in a chat
  bubble over the nametags it names, locally only; `/chat_bubble_text <message id> <message>`
  replaces the text of the bubble showing that message, for tests (the HUD's translations come
  through `SystemApi::SetChatBubbleText`); `/nametag_official <address> [bool]`
  reads or sets, for the session, whether a wallet's nametag carries the official badge.
- `/reaction_state`: the situational reactions, as JSON: `world` (the Chat bubbles and
  reactions setting lets them show over avatars), `screenLane` (the Chat Reactions setting
  passes them to the HUD), `picked` (the local user's picks that played, which no peer's
  reaction moves), `outbox` (the local user's picks not yet sent), `refusedPicks`, `sent`
  (messages put on a room's transport, one per emoji per send: none with no room to carry it),
  `received` (peers' messages), `queued` (the reactions waiting to play, and the senders with any
  waiting or inside the gap after their last), `played`, `particles` (alive, drawn as of the last
  frame, and waiting for their emoji's glyphs: to be rastered, or for room in a full atlas),
  `atlas` (the size in pixels of the glyph atlas page the emoji are drawn from), `streamed` (the
  reactions passed to the HUD) to `subscribers` streams, and `dropped` by cause: `blocked`,
  `duplicate`, `unknownEmoji`, `rateLimited`, `queueFull`, `particleCap`, `notShown` (reactions
  that played with no particle, nothing being drawn over their player: no avatar or a hidden
  one, far from the camera, or the local user in first person) and `noGlyphs` (reactions that
  played with no particle, their emoji not laid out or with no glyph in colour). The counts are
  of the session.
  `/reaction_send <emoji>` reacts as the local user, the way the HUD's Reactions button does: the
  reaction is sent to the players nearby and reported to analytics, and an emoji the wire has no
  index for does nothing. The debug panel's "React with a heart" runs it.
  `/reaction_simulate <local|nearest|address> <emoji> [count]` takes a message as if that player
  had sent it, through the checks a peer's message passes, and sends nothing to anyone; it
  replies with the `target` taken and the emoji's wire `index`.
  `/reaction_atlas_rebuild` has the reactions' glyph atlas rebuilt at its next upkeep, as a
  glyph that finds no room in it does: its textures are replaced, the glyphs no particle shows
  are freed and every particle alive gets a mesh for the new page; an atlas with no glyph to
  free is left as it is. It replies with nothing. The debug panel's "Rebuild the glyph atlas"
  runs it.
- `/nearby_mutes`: the wallets whose nearby voice the account muted (`muted`, the first 32 of
  `count`), the `account` and where its saved list stands (`load`: `idle` signed out, `loading`,
  `loaded`, `failed`). `/nearby_mute on|off <address>` mutes or unmutes one, as the profile
  menu's Hush and Hear do, and saves it on the social service.
- `/connectivity_state`: `connectionLost`, `probing`, `everConnected`, `suppressed`,
  `sessionEnded` (another sign-in of the account ended the session, under
  `alfa-stop-on-duplicate-identity`) and `rooms` (`scope`, `state`, `retryAt`). Scope names
  identify realm, scene or private chat rooms, and `pulse` the avatar connection, without adapter
  URLs or credentials. A Pulse, realm, scene or island row still connecting after 30 s reads
  `not_connected`, unless the realm has no multiplayer by design or the world is held. `/connectivity_retry` requests immediate recovery and a new
  reachability check; terminal admission failures and intentional pauses stay stopped.
  The Connectivity debug section exposes both. The HUD's Connection Lost alert has Retry and
  Exit Application buttons; recovery dismisses it, while Exit leaves the Explorer and the alert stays up meanwhile.
  `sessionEnded` opens Session Ended.
  Room states share the same calculation as voice and room diagnostics: first admission is
  `connecting`, a refused dial is `failed`, and pauses and terminal refusals retain their
  specific labels. Room diagnostic `attempts` counts failures since the last stable reset.
  The HUD receives initial and changed snapshots over the SystemApi bridge stream and sends
  Retry through that bridge; the console commands remain available for diagnostics.
  The [modal reference](connection-lost-modal.md) records Unity assets, dimensions and platform differences.
- `/bevy_variants`: the abgen Bevy variants client as JSON: `base` (the variants origin, `null`
  when off or waiting for the endpoint flag), `baseSource` (what set it), `state` (on, off and
  why, waiting for the endpoint flag, or waiting for the GPU's texture formats), `formats` (the
  variant formats this build takes and those it does not), `manifestCounts` (manifests loaded,
  none, failed, not eligible and pending), `manifests` (each entity's manifest state: scene,
  wearable or emote), `served` (variants downloaded and read from the cache), `loadsByKind`
  (per scene, wearable and emote: the textures and `.glb` models whose latest read a variant
  answered, of all such files, each counted once and with variants off too, where `served`
  counts every serve, reloads included), `servedByFormat`
  (the same per format: `ktx2-bc`, `glb`, and `glb-br` on web), `fallbacks` (files that loaded
  their original instead), `fallbacksByFormat` (those whose chosen variant failed, per format)
  and `recentFallbacks` (the last 20, with the file, its entity and the reason).
- `/scene_topics`: the **Scene messages** debug section's routing, topic-traffic and policy
  readings. `sceneRooms`, `room`, `running`, `isolated` and `subscribedScenes` describe routing.
  `published`, `publishDropped`, `received` and `receiveDropped` count topic packets, including
  rejected banned senders in both received and dropped. `bannedSenderDrops`, `filteredInboundCrdt`,
  `filteredOutboundCrdt` and `invalidMessages` cover the engine's message policy across channels;
  `binaryPayloadLimit` is 13,269 bytes on egress. Counters are cumulative since startup, and
  filtering counts packets whose CRDT records changed.
- `/scene_profile [seconds]`: the functions the script of the scene the player stands in
  spent its time in, the Scene Script Profile debug section's reading
  ([what it measures](scene-container.md#where-a-scenes-script-time-goes)).
- `/item_purchase_state`: the scene item purchase (`openExplorerUi` with `EU_ITEM_PURCHASE`) as
  JSON, the Scene item purchase debug section's source: `hudListeners` (HUDs subscribed to
  requests; with none, a request is answered `REJECTED_FEATURE_DISABLED`), `active` (the request
  in flight: `state` waiting for the HUD or confirmation open, `scene`, `item` as the parsed
  `contract:id` or "not a collection item", `requestId`), `last` (the same for the last request
  that ended, with its `outcome`) and `closedOwed` (the scenes whose verdict is written and whose
  `closed` event is still to come; such a scene's next request is `WAS_ALREADY_OPEN`). No price,
  balance, wallet or scene-written text appears. `/item_purchase_cancel` drops the request in flight: an open one reports
  `Dismissed` to its scene, and the HUD's confirmation stays up with its later reports ignored.
- `/explorer_ui_state`: the menu pages scenes open (`openExplorerUi` with a fullscreen panel) as
  JSON, the Scene-opened menu pages debug section's source: `open` (the menu page the HUD reports,
  `Shop` included), `keyListeners` (HUDs taking the key actions that open the other pages; with
  none, those pages are answered `REJECTED_FEATURE_DISABLED`) and `shopListeners` (HUDs
  subscribed to Shop requests; with none, `EU_SHOP` and `EU_SHOP_NAMES` are answered
  `REJECTED_FEATURE_DISABLED`), `pending` (the request the HUD has
  been asked for and has not shown or refused: `ui`, `scene`, `requestId`), `tracked` (the same
  for the page a scene opened that is still showing, whose `closed` event is owed) and `last`
  (the last request answered, with its `verdict`).
- `/home_state`: the home as JSON, the Home debug section's source: `account` (the signed-in
  wallet address, the key of its home; `null` before sign-in and for a guest with no account),
  `pinned` (that account's home as
  `<realm> x,y`; `null` when it has none), `startup` (the home the engine starts in: the stored
  sign-in's account's, else the last account's), `lastAccount` (the account a home was last read
  for) and `unadopted` (true while the config still holds a home kept for no account, which the
  first account to sign in takes). Reading it writes nothing. `/home_clear` takes the signed-in
  account's home back, and refuses when no account is signed in or the account has no home. The
  HUD is not told: its home pin and Set as Home stay on until it reads the home again (the lobby
  opening, a Set as Home press, a reload).
- `/ban_block_state [address]`: the ban and block status as JSON: the local user's address, the
  social blocks (`state` live or unavailable with its `reason`, `blocked`, `blockedBy`), the
  platform ban (`state` unknown, checked or failed, `isBanned`, `source`, `reason`,
  `matchedOn` for a record the gatekeeper withheld, `customMessage`, `expiresAt`,
  `checkedAgoSecs`, `error`), the local user's scene admission
  (`state` unknown, allowed or refused, `scope` platform, world or scene, `message`, `sceneId`,
  `retainedRefusals`: scene id, scope and `retryDue` in elapsed engine seconds, from the active
  room or its saved deadline while away),
  the scene room's lists (`state`, `sceneId`, `bannedAddresses`, `sceneAdmins`, while the room is
  connected) and, with an address, its `lookup` (`isBlockedEitherWay`, `direction`,
  `bannedInScene`, `adminPermissions`). Every `null` reading has its reason in `unavailable`,
  keyed by field path. `/block_user <address>` and `/unblock_user <address>` change the blocks
  through the social service and answer once it has; `/ban_block_refresh` re-checks the
  platform ban now.
- `/entity_screen_position <entity> [--bounds]`: where a scene entity is on screen, in the
  coordinates `/click_at` takes, `null` behind the camera, with the same point `normalized` (0 to
  1 of the window, as `/click_at --normalized` takes it) and the window's `screen` (`width`,
  `height` in logical pixels, `scale`). The scene is the one `/set_scene`
  picked, else the player's; the entity is as `/scene_entities` lists it. `--bounds` aims at the
  centre of its visible meshes instead of its origin.
- `/screenshot [--max-width N] [--jpg] [--world-only]`: the primary window's frame, read back at
  the end of the frame it was rendered in. Alone, the reply is raw base64 PNG at full size (no
  `data:` prefix; the scene editor's thumbnail reads it). With any option it is JSON: `image`
  (base64), `format` (`png`, or `jpg` at quality 75), `width`, `height`, `frame` (the size
  captured, device pixels), `screen` (as `/entity_screen_position`'s), `parcel`, `worldOnly`,
  `blendWaitMs`, and `caption`, e.g. `640x325 (screen 1600x813, frame 3200x1626) full-view
  capture at parcel (149,149)`. `--max-width` (64 to 1920) scales down, never up, on the CPU:
  off the main thread natively, on the engine's own thread on the web, where a large encode can
  cost a frame. `--world-only` hides the native HUD and every scene's window UI while the
  capture runs (UI drawn to a texture stays); what `/show_ui` chose, before or during the
  capture, shows when it ends. Every capture, the bare one included, first waits two frames,
  then while the camera is in a timed transition (a virtual camera handing back, a mode area;
  an instant cut is none), at most 1.5 s: the caption then ends `, waited N ms for the camera
  blend` or `, camera still blending after N ms -- the frame may be mid-transition`, `N` being
  `blendWaitMs`. On the
  web the capture is the engine's canvas, never the page's HUD, and the reply's `info` says so.
  One capture runs at a time, a single frame or a sequence: another fails with
  `{"refused": "a capture is already in progress (<holder>); retry when it completes", "cause":
  {"holder"}}`, the holder `screenshot` or `screenshot --count`.
- `/screenshot --count N [--interval-seconds S] [--max-width N] [--jpg] [--world-only]
  [--dir <path>]`: a sequence of `N` frames (1 to 20) `S` seconds apart (0.05 to 2, default
  0.5; the burst spans at most 20 s), each scaled to `--max-width` (default 640).
  `--interval-seconds` and `--dir` need `--count`. The schedule
  runs from the first frame. At most six frames wait at the window's full size for the encoder:
  while six do, the next is not asked for, so an encoder that falls behind makes later frames
  `late` instead of holding every frame in memory. Natively the frames are files in
  `--dir` (created on the IO task pool before the first frame; a relative path is the client's
  working directory's; one that cannot be created ends the capture with a refusal) or a new
  `captures/capture-<ms>` folder in the client's cache, and `directory` and each `path` are
  absolute. A `--dir` that already holds frames is written over from `frame-000`; the capture
  deletes nothing, so an earlier, longer sequence's higher-numbered frames stay, and the reply
  then carries `staleFrames` (their count) and a `warning`: read only the paths in `frames`, or
  give each sequence its own folder. The web client
  cannot write the host's disk, refuses `--dir` and keeps the frames in memory (the last sequence
  only), `capture://<n>/frame-000.png`, which `/screenshot --frame <path>` returns as raw base64
  (`--frame` takes no other flag). JSON
  reply, no image: `directory`, `stored` (`disk` or `memory`), `count`, `format`, `worldOnly`,
  `requestedIntervalSeconds`, `meanIntervalSeconds` (null for one frame), `late` (frames taken
  more than half an interval after their time), `screen`, `parcel`, `note`, and `frames` (`index`,
  `path`, `width`, `height`, `bytes`, `atSeconds` from the first, `intervalFromPreviousSeconds`,
  `engineFrame`, `tick` of the scene `/set_scene` chose, else the one under the player, `late`).
  It shares the gate and the camera
  wait with a single frame.
- `/screenshot --state` (no other flag): captures nothing and replies the capture gate as JSON,
  the Frame capture section of the debug panel:
  `holder` (`screenshot`, `screenshot --count` or `none`), `framesTaken` and `count` of the running
  capture, `worldOnly`, and the `framesInMemory` and `bytesInMemory` the last in-memory sequence
  keeps.
- `/photo_mode [on|off] [button|shortcut|console]`: the camera reel's in-world camera as JSON:
  `active`, the primary camera's `position`, `storage` (`[current, max]` photos kept, meaningful
  once `storageLoaded`), `phase` (`idle`, `capturing`, `encoding` or `uploading`), this session's
  `captures`, `uploaded`, `failed`, `lastPhotoId` and `lastError`, and `requested` (the `on`/`off`
  asked for, else `null`). While on it adds `yaw`, `pitch`, `roll`, `fov`, `cursorLocked`,
  `hudHidden` and `source` (what opened it); while off, `unavailable` names why (off, or a scene
  controls the camera). With `on` or `off` it opens or closes the mode, which lands a frame
  later; the second word is the source the analytics record, `console` by default (the HUD's
  buttons pass `button`). The debug panel's "Photo mode" section binds it.
  `--position x y z`, `--look-at x y z` and `--fov F` (Decentraland world coordinates, degrees
  from 10 to 120) place the photo camera, opening photo mode first when it is closed (with `on`
  or no state; not with `off`), and reply the same state once the camera is there, with `placed`
  (where it landed, Decentraland world coordinates, where `position` is the engine's), `settled`
  and `settleMs`. A part not given stays as it is; aiming levels the roll. `--timeout-seconds S`
  (5 by default, at most 300, only with a pose flag) bounds the landing: when photo mode has not
  opened by then, a scene camera or leaving the world keeps it closed, or a later request closes
  it first (`/photo_mode off`, the photo mode key), `settled` is `false` and `warning` says why. Refused, `{"refused", "cause"}`, before anything opens: a position
  more than 50 m from the player (`cause.limit` `reach`), a scene holding the camera
  (`cause.holder` `scene`), the player out of the world, or another pose still landing
  (`cause.holder` `photo_mode --position`). The debug panel's "Photo mode" section binds
  `--position`, `--look-at` and `--fov` too, one flag an input.
- `/take_photo [button|shortcut|console]`: a photo in photo mode, captured from the window, cut to
  the photo frame, encoded and uploaded to the camera-reel service; the reply is the same state,
  and a refusal names why (mode off, a photo in flight, the storage unknown or full, the capture
  effect playing).
- `/delete_photo <id>`: deletes one of the player's camera-reel photos; the reply is
  `{"deleting": id}`, a finished deletion frees a slot in `storage`, and a refused one (another
  owner's, or absent) lands in `lastError`. The E2E capture scenario restores with it.
- `/open_deep_link <url>` (standalone): applies a `decentraland://` place link (realm, position)
  as `--deep-link` does at launch, and answers once the realm or the teleport is set. Sign-in links
  are not handled. A realm the launch would have asked about is refused, with the reason: a
  running client has nothing to ask a link with. That covers every catalyst but the client's own,
  since the command does not read the server list.

- `/tree_wind [true|false]`: whether the landscape's trees, bushes, grass, flowers and reeds sway
  in the wind. Still, they stand in their rest pose, so two frames of them agree whenever they
  were taken; the visual scenarios hold them still for their frames. The debug panel's
  "Landscape" section toggles it ("Tree wind").
- `/landscape [ground|trees|grass|impostors] [true|false]`: the landscape layers as JSON:
  `ground`, `trees` and `grass` (each layer's toggle; `grass` covers the grass, flowers and
  reeds), `treeCount` (the trees, bushes and stones drawing a model or an impostor), `treeLods`
  (those in range by what they draw: model, impostor, nothing; one drawing both around its
  switch counts as each), `grassParcels` (empty parcels
  carrying grass), `grassTufts` (grass tufts in their meshes), `loadDistance` (the scene load
  distance), `landscapeDistance` (how far the landscape reaches, in m), `treeWind` (whether the
  landscape sways, as `/tree_wind` sets it), `impostors` (whether distant trees and bushes draw
  their impostors; without, they are culled once past their model's range) and `groundTextures`
  (`loading`, `loaded` or `failed`: the ground, sand and cliff textures; until one loads, or if it
  fails, its part of the ground or cliffs is drawn in a flat colour). With a layer and a value it
  shows or hides that layer, or switches the impostors, in preview mode only. The debug panel's
  "Landscape" section binds it.
- `/scene_logs [count] [--since seq] [--severity trace|debug|info|warn|error] [--client]
  [--panel | --all-scenes]`: the active scene's log lines (the debug panel's parcel with `--panel`,
  or every loaded scene labelled as `[scene:<label>]` with `--all-scenes`, which conflicts with
  `--panel`), oldest first, from each scene's ring of its last 1000 lines. Every line, of any scene
  and of the client, takes its `seq` from one counter. The first line is a header `latestSeq=N
  dropped=N source=scene` (`scene+client` with `--client`, ` omitted=N` when `count` or the
  `--all-scenes` exact 512 KiB rendered byte budget left older lines out):
  `latestSeq` is the newest seq given out, to pass as the next read's `--since` (only lines after
  it), and `dropped` counts the lines after the cursor that were evicted before this read (exact
  without `--since`; with it, the most it can be). A `/reload` starts the scene's ring again: the
  new scene's lines take later seqs, so the cursor still selects only them, but the lines the old
  scene wrote after the cursor are gone and `dropped` does not count them. `count` keeps the
  newest lines (20, or all with `--since`). `--client` adds the engine's own warnings and errors
  from a ring of the last 1000 (and with `--all-scenes`, its info lines from a separate ring of
  the last 1000). Every returned line (scene or client) is cut at 4096 bytes, scrubbed of
  credentials on read, and has control/line-separator/bidi characters escaped; scene labels are
  truncated to 64 bytes with brackets and control characters escaped. On the web a client line
  logged while its ring is being read or written is
  not kept, and a read whose cursor it follows counts it in `dropped`. Every line reads
  `<seq> [<time>] [scene] <severity> <text>`, `<seq> [<time>] [scene:<label>] <severity> <text>`
  or `<seq> [<time>] [client:<target>] <severity> <text>`. A scene line's time is the scene's own
  clock, in seconds since it started; a client line's is the engine's, in seconds since launch: the
  two clocks differ, and the seq gives the order across them. A text's further lines are indented
  four spaces.
  `--severity` is the least severity shown. A scene's lines are `info` (its `console.log`) or
  `error` (what it writes with `console.error` or throws, and what the engine reports about it),
  so `--severity error` reads every failure of the scene; the client's lines are `warn` or
  `error`. So `trace`, `debug` and `info` show the same lines. With `--client`, a failure the
  engine reports about a scene reads twice: once as the scene's `[scene] error` line and once as
  the engine's own `[client:scene_runner] error` line.
- `/media_state`: the loaded video players and audio streams as JSON, the Media player debug
  section's reading. On the web each row also carries the source's reopen state:
  `retryAttempt` (reopens since its last 5 s of playback), `retryFailures` (failures since the
  source was created), `retryDelaySeconds` (the wait before the scheduled one, else null),
  `retryGaveUp` and `lastError`.
- `/auto_graphics_state`: Auto Graphics' reading (enabled, phase, rung, the shadows, render scale and bloom it
  lowered, the last frame, CPU and GPU medians (`gpuMs`, null when no frame had a GPU time), the display's
  frame time, the seconds left of the warm-up,
  `waitingForBoundary` (a descent in which no rung helped ended, or something else ended one of
  its overrides, and none is tried until the next boundary), and the messages the controller raised). `/auto_graphics_notice` raises a sample message
  (shadows off, 70%, not counted) without changing any setting, to check the HUD's Auto Graphics toast.

On the web only:

- `/media_retry_delay [ms]`: the wait before a failed media source's first reopen
  (2000 by default; later waits double from it, 5 reopens at most) as `firstDelayMs` and
  `maxReopens`; with `ms`, sets it first for every source failing from then on. For tests that
  would otherwise wait the full 62 s schedule.
- `/scene_loop_state`: the scene loop's scheduling as JSON, the Scene Loop debug section's
  reading ([scheduling](scheduling.md)): `mode`; for the last loop, `deadline` (where its
  deadline came from) and `budget` (ms from its start to its deadline); `handoffGap` (ms from
  the last handoff to the render worker to the next frame's start); `tail` (the frame tail's
  90th percentile and the reserve with its margin, ms) and `tailFrames` (frames measured, of
  32); `lateness` (the 90th percentile of the last second's timed waits for replies, ms); and
  `woken` (`count` and `scenes`, the titles of the scenes whose relays wake on the engine's send;
  null in a mode that does not wake the relays). `unavailable` says why a reading is null.
- `/scene_loop_mode <both|relay|deadline|legacy>`: switches the scheduling mode without a
  reload, as `?sceneLoop=` sets it at load; the engine's loop takes it at its next frame and
  each relay at its next step. The reply names the mode; an unknown name fails with the list.

Movement:

- `/movement_state`: the active locomotion settings, the last completed movement step's
  `requested`, `actual` and `external` velocities in SDK axes, whether the player is on the ground
  and its height over it, and whether a tap of the walk key toggled walking on (`walkToggled`) (the
  debug panel's Locomotion section).
- `/move_player_to <x> <y> <z> [duration] [--camera-target x y z] [--avatar-target x y z] [--wait
  [--timeout-seconds S]]` (preview only): moves the player to a Decentraland world point, over
  `duration` seconds or at once, as a scene's `movePlayerTo` does and through the same mapping
  (`RpcCall::move_player`): `--camera-target` turns the camera along the line from the new position
  (the feet) to a point, and `--avatar-target` turns the avatar to face one (the camera target
  without it). The camera takes that direction in every mode, so the point is not centred from the
  eyes or from an orbiting camera. Without `--wait` it replies `moved to (x, y, z)` or, with a
  duration, `arrived at (x, y, z)`. With `--wait` it replies JSON once the player has moved, stands
  on the ground and has been still (under 0.3 m/s) for 0.25 s: `position` (Decentraland world
  coordinates), `parcel`, `settled`, `settleMs`. A move to a point in the air has not settled until
  the player lands. When `--timeout-seconds` runs out first, `settled` is `false` and `warning`
  names what it waited for: the move, the landing or the stillness. It defaults to 10 s after the
  duration, held to 300, and takes at most 300. `settled` says the player is still, not that the
  scene there is ready: the move does not wait for a scene that has not loaded, and the player can
  settle before its colliders exist. For a ready scene use `/teleport --wait`. A move another move
  replaces fails with `move cancelled` either way. The player removed while it waits fails with
  `the player was removed`.
- `/camera_mode first_person|third_person|drone`: sets the player's zoom level, as zooming in or
  out does (the drone level is third person to scenes). It replies JSON at once, `before`, `after`
  and `changed`; the camera then blends to the level as it does after a zoom (`/camera_state`
  `blending`, whose `level` and `levelInEffect` use the same names: `first_person`,
  `third_person` and `drone`). It is refused, `{"refused", "cause"}`, while photo mode holds the camera
  (`cause.holder` `photo_mode`) and while a scene's camera mode area or virtual camera does
  (`cause.holder` `scene`, with the scene's `scene` title, `sceneHash` and the `mode` it holds:
  a level or `cinematic`). The debug panel's "Camera" section binds it as "Zoom level".

Scene animations:

- `/scene_animations` (JSON: the `models` that animate and how many are `withAnimator`; the
  clips `playing`, `stopped` by their scene and `finished`; `finishReports`, the ended clips
  reported to their scenes; and up to 32 `clips`, each with its `scene`, `entity`, `clip`,
  `state`, `weight`, `speed`, `seekSeconds`, `durationSeconds` and `looping`). The debug panel's
  Scene animations section shows the counts. A clip that ended reads `finished` until its
  scene writes the Animator again: `stopped` after a write that keeps its state stopped, and
  `playing` after one that plays it again.

The HUD and input:

- `/hud_list [role]`, `/hud_read`, `/hud_click`, `/hud_fill`, `/hud_wait`: a HUD control by role
  and accessible name. The selector is JSON `{"name", "role", "index", "exact"}` or just the name;
  `/hud_fill` adds `"text"`, and `/hud_wait` adds `"state"` (`visible`, `hidden`, `enabled`,
  `actionable`, `ready`) and `"timeout"` in ms (10000 by default). A click needs the control
  `actionable`: visible, enabled, not covered, no longer moving (a running CSS animation or
  transition on it or a box around it; `"reason"` says `still moving`) and no pointer lock taking
  the click (photo mode's camera holds the pointer until the right button frees it), and several
  matches need an `index`. `"busy"` is true inside a region that says it is still loading (`aria-busy`), such as
  the Backpack's `Catalog` grid or `Places results` while a query is in flight; `ready` waits for a
  control out of every such region. `/hud_fill` answers with the field
  as the typing left it. The page's side is `library/explorer-core/lib/hudAutomation.ts`.
- `/hud_login <identity> [--name <name> --look <n>] [--guest] [--default-on-error] [--realm <realm>]
  [--position <x,y>]` (web, and only while a test runner drives the browser: the page registers it
  when `window.__dclTrustedInput` is present): sign in through the HUD's own flow with an
  AuthIdentity encoded as `/login_identity` takes it. The HUD takes it as the page's stored sign-in
  and goes in as its Jump In does, so it leaves its start page, which `/login_identity` alone never
  makes it do; the sign-in accepts the terms the welcome page asks for, the pick names and dresses
  a first login's profile (needed for an account with no profile yet; an existing one keeps its
  own), and the destination is picked from the lobby as a link's would be, which releases the held
  world. Replies `{"address", "guest", "phase"}` (`lobby`, `entering` on the way to the destination,
  `picking` or `world`) once the sign-in has landed and the page is done, or fails with its error.
  The command is `library/explorer-core/lib/hudAutomation.ts` (`LOGIN_COMMANDS`, `provideHudLogin`); the
  session provides the sign-in in `library/ui/apps/hud/features/session/useEngineSession.ts`.
- `/hud_logout` (web, under a test runner as `/hud_login` is): sign out through the HUD's own
  flow, the engine included, back to the HUD's start page, where `/hud_login` takes a sign-in
  again; a `/hud_login` still waiting for its answer fails with `signed out`. The engine's
  `/logout` never reaches the HUD, which stays signed in and refuses a new `/hud_login`.
  `/logout --forget` also drops the sign-in the engine keeps, so the next start opens on sign-in;
  the HUD's Sign Out sends it, and a cancelled sign-in sends `/logout` alone. A sign-in
  the engine still holds keeps the next one waiting (`a sign-in is still finishing`) until the
  engine answers it; one it never answers needs a page reload.
- `/press_key <code> [--state down|up]`, with the key named as `KeyboardEvent.code` names it, and
  `/click_at <x> <y> [--button left|right|middle] [--normalized]`: logical pixels from the top
  left, or 0 to 1 of the window with `--normalized`. It replies JSON: `x` and `y` in pixels,
  `normalized`, `button`, `screen` and, on the web, `input` (`trusted` or `synthetic`).
- `/hover_entity <entity> [--bounds] [--frames N] [--timeout-frames N]`, `/hover_entity --clear`
  and `/click_entity <entity> [--bounds] [--button <action>] [--event click|down|up]
  [--timeout-frames N]`: hover or click a scene entity of the active scene by id through the
  pointer pipeline, on native and web alike. The pointer ray is aimed from the camera at the
  entity, and a click presses the key or mouse button bound to the action, any scene input action
  by its lowercase SDK name (`pointer`, the default, `primary`, `jump`, `action_3`, ...). The reply is
  JSON: `hit` (`entity`, `container`, `scene`, `playerDistance`, `cameraDistance`, or `null`), the
  hover `entries`, the pointer `events` the scene got (`event`, `button`, `tick`) and a `diagnosis`
  (`null`, `blocked by entity <id>`, `entity not live`, `input held by the HUD`,
  `timed out waiting for target|hover|tick|release`). `--event down` keeps the press
  held until `--event up` or `/hover_entity --clear`; other pointer commands are refused meanwhile
  (`src/automation/pointer.rs`). `--frames` is at most 1800, and a hover's deadline is never
  shorter than its frames plus 3, whatever `--timeout-frames` says.
  A blocked outcome is a resolved reply with `diagnosis` set, not a failure.
  [Interaction](interaction.md) has every option and reply field.
- `/debug_pointer [true|false]` (preview only): show, hide or (without an argument) toggle the
  pointer target in the debug overlay, and reply JSON with what the pointer targets now: `kind`
  (`scene_entity`, `ui`, `avatar`, `nothing`), `container`, `scene`, `mesh`, `inPlayerScene`,
  `hitPoint`, `playerDistance`, `cameraDistance`, `entries`, `rayFromScreenCenter`,
  `aimedByCommand` and `ray`. It
  presses and hovers nothing ([Interaction](interaction.md#reading-the-pointer-target)).
- `/raycast_stats` (JSON: the capped tier's `budgetMs`, `ran`, `deferred` and `spentMs`, and the
  uncapped tier's `uncappedRan` and `uncappedSpentMs`, each for its last frame with raycasts to
  cast) and `/raycast_budget [ms|auto]` (show the capped budget, a tenth of the target frame, or
  override it from 0 to 10 ms; `auto` ends the override).

The accepted design makes these commands the client's agent surface in every build,
so agents and tests share the same interface. Its native implementation asks the page where
a control is, then clicks through CEF and types key by key (`src/react_hud_cef/automation.rs`),
always `trusted`, and `/press_key` and `/click_at` feed the engine the window's own input events
(`src/automation.rs`). On the web, `engine.js` runs the HUD and input commands in the page. There
they get real input when a DevTools client has installed `window.__dclTrustedInput` (the web driver
does, see below); elsewhere (the DevTools console, a page script) they fall back to DOM events,
which prove the HUD's handlers but not the browser's input path, and give a page script nothing it
lacks. `/hud_click`, `/hud_fill` and `/click_at` say which in `"input"`: `trusted` or `synthetic`.
Arguments are split on whitespace, and a double-quoted run is one argument, with `\"` and `\\`
escaping inside it (`/chat nearby "two  words"`); a command typed in the chat input splits the
same way. A command that takes JSON (the HUD commands, `/set_component`) takes the rest of the
line split on whitespace alone, so runs of spaces inside the JSON collapse to one. The [conventions ADR](../../../../docs/adr/2026-11-17-console-command-conventions.md)
has the rules every automation command follows. The preview-only
commands (`/jump`, `/speed`, `/move_player_to`, the debug dumps) stay preview-only.

On the web, `/hover_entity`, `/click_entity`, `/raycast_stats` and `/raycast_budget` go to the engine
through `engine_console_command` and write Bevy input events, unlike `/press_key` and `/click_at`,
which go through the page's trusted input; they need no DevTools client.

**The loopback console contract.** The design requires every native build, including headless client mode, to carry a
JSON-RPC server that runs console commands from outside the process, off unless the client is
started with `--automation-token <token>` (`--automation-port <port>`, 15702 by default; the
environment's `DCL_AUTOMATION_TOKEN` and `DCL_AUTOMATION_PORT` stand in when the flags are
absent). It serves two methods on `127.0.0.1` and none of Bevy's own: `dcl/console`
(`{"command": "/teleport 10 20", "token"}` answers `{"id"}`) and `dcl/console_result` (`{"id",
"token"}` answers `{"done": false}` until the command has answered, then `done`, `ok` and
`output`). Both need `token` to match, and refuse every call without it. A test reaches the
standalone through it, with no browser, and the web client through the web driver's `console`.
The headless client registers the state commands that have meaning without a window
(`/world_state`, `/chat_history`, `/voice_state`), not the HUD, input or screen-position ones;
`/avatar_state` is not among them, since no avatar is selected without rendering.

**Trusted input on the web: a stable contract.** A DevTools client that drives the page (the web
driver in `local-harness/web-driver`, or a Playwright or Puppeteer script through `exposeBinding`
and its own mouse and keyboard) installs `window.__dclTrustedInput(json)` in every frame of the
page's origin. The page keeps the finding: `/hud_click`, `/hud_fill`, `/press_key` and `/click_at`
locate the control and call the hook with one JSON string, `{"id", "op", ...}`:

| `op` | fields |
| --- | --- |
| `click` | `x`, `y` (CSS pixels in the calling frame's viewport), `button`: `left`, `right` or `middle` |
| `key` | `code`, `key`, `keyCode` (Windows virtual key code), `text` (optional), `location` (0, 1 left, 2 right), `state` (optional, `down` or `up`; absent presses and releases) |
| `insertText` | `text` |

The client performs the input on the top-level page (offsetting `x` and `y` by where the calling
frame sits, since the app frame is out of process) and then evaluates
`window.__dclTrustedInputDone(id, error)` in the frame that asked, `error` a string or `null`. A
key with `state` `down` stays held, with its modifier applied to every event until its `up`. The
page waits 10 s for the answer and then fails the command. Nothing else about the runner is part
of the contract.

## Debugging

- **Capture the whole web log.** The engine runs in a worker inside the app frame, and
  DevTools only records a worker from the moment it is attached. Open DevTools on an empty tab
  first, tick "preserve log" on Console and Network and "show timestamps", then type the URL.
  Attached late, the console holds only the last ~1500 lines. The Chrome extension sees only
  the top frame, never the engine.
- **Change the log filter while the client runs.** `/log_filter <directives>` replaces the
  whole filter, in `RUST_LOG` syntax (`/log_filter info,comms=debug,scene_runner=trace`): start
  with a bare level, or targets no directive names log nothing. `/log_filter` alone replies with
  the startup and current filter, and `/log_filter startup` restores the startup filter. An
  invalid directive rejects the whole string. The debug panel's Log levels section shows both
  filters, applies directives and resets. The filter applies to every layer, so a filter that
  drops `bevy` or `webgpu_build` during a profiling session also drops Tracy's frame marks and
  the profiler's spans, and one that drops `webgpu_build` drops benchmark log lines.
- **The startup filter is compiled in on wasm.** `RUST_LOG="ipfs=debug,scene_runner=info"
  wasm-pack build ...`. Natively `RUST_LOG` replaces the whole filter, so prefix `info,` or
  the scene runner's info lines vanish.
- **Regression hunts start with the dependency bumps.** Diff `package.json`, both lockfiles
  and SDK channel moves before the code; a regression that lives in `node_modules` is invisible
  to a code-path sweep. Get the exact appearance of the reported symptom (misaligned, wrong
  size, stale, missing?) before committing to a diagnosis, and check a confirmed bug against
  that description before declaring it the cause.
- **When reading keeps saying "this should work", trace it.** Bugs that show only on the
  first occurrence or first state transition are the usual case. Treat black-box clues from the
  reporter ("a delay doesn't help") as constraints, not noise.
- **Shader geometry.** Add a toggleable debug colour early: recolour fragments by the suspect
  quantity (sign of a dot, a uv, which tile was picked) and look. Weight-blend the debug
  output the way the real shader does, or it shows artifacts the render never produces.
- `/player_position` reports z, and parcel y is `floor(z / 16)`, not `floor(-z / 16)`. That
  sign slip has looked like a hung console RPC before.
- The `tracy` cargo feature adds Tracy's wire layer for native profiling; the in-app readings and the capture steps are on the [profiling](profiling.md) page.

## Testing gotchas

- **Out-of-bounds culling can't be tested against localhost.** A loopback realm forces
  show-out-of-bounds on regardless of `--preview`. Point the client at the same preview server
  by LAN address, `--realm http://$(ipconfig getifaddr en0):<port>`, and continue past the launch
  gate, which asks about a LAN address. Colliders follow the same
  switch: a run that shows out-of-bounds geometry keeps its colliders on, and any other run turns
  off a collider that leaves the bounds and counts it in the debug panel's Scene Content section,
  and cuts collider queries to the space each scene is drawn in.
  A local scene server is always a preview run, so it keeps those colliders on while a client
  pointed at the LAN address does not.
- **The bridge scene's build output is not what the engine loads.** After any bridge-scene
  source change run `pnpm run export-native` (native) or `pnpm run bundle` (web) from
  `react-web/bridge-scene/`, or the client runs the stale scene from the exported folder.
  The movement scene is the same: a native run loads `assets/movement-scene` when it exists
  (`pnpm run export-native` in `movement-scene/`), else the world `movecontroller.dcl.eth`; to
  run a scene under development without exporting, pass `--portables` with its preview server.
  The web dev server needs neither export: it runs both scenes' live previews.
- **Local SDK builds install through overrides, never `file:` paths** in a scene's
  `package.json`. The `@dcl/sdk` tarball carries internal `file:` references that break once
  moved.
- **Wasm clippy is not a CI gate** and fails on known warnings in the livekit web code. The
  wasm build is the gate; see contributing for when it's required.
- **Pulse locally** is a .NET server built from source. `.NET` lives under `~/.dotnet` on
  macOS; port 5000 is taken by AirPlay so override `HttpService__Port`; ENet needs
  `BindHost: "::"`.

## Tests

- `cargo test --all`, not `cargo test -p <crate>`. The full workspace unifies `serde_json` with
  `preserve_order` from `deno_core`, so a per-crate run can pass on map ordering that the
  workspace run breaks. Parse JSON in tests; never compare serialised strings.
- A passing test logs no `ERROR`, so one in the output means a failure. An ECS fixture builds
  only the resources and entities its systems use, and calls `test_logging::init()` (a
  dev-dependency) instead of adding `LogPlugin`: the harness captures the logs and prints them
  when the test fails. Capture follows the test thread and threads it spawns; logs from Bevy's
  process-wide global task pools go to whichever test initialized them first, so pass
  `--nocapture` (with `RUST_LOG`) when inspecting pooled async work or a passing test.
- `av::test::test_ffmpeg` needs network access: it fetches an HTTPS video to check the decoder
  in the binary that also links libwebrtc. The other AV tests read a local source.
- `react-web`: `pnpm test` runs the checked-in Vitest suite. The Playwright visual/engine
  gate specs and configs are absent from this public checkout; the corresponding package
  scripts do not establish suite availability. See `react-web/review.md` for the optional
  tiers and report them as not run unless the authorized test workspace supplies them.
- `local-harness/presence` tests presence isolation and needs
  `Transport__PeerTimeoutMs=8000` on the server. The scene-teardown harness
  `local-harness/scene-kill` is not included in this public checkout.
- `local-harness/benchmark` is the benchmark's runner and report, a binary with its own tests (the
  stream protocol, the server's security rules, the report on fixtures, the page's sender and the
  reset page under node when it is installed); see [Benchmark](benchmark.md#the-runner).
- `local-harness/web-driver` drives the web client in Chrome for end-to-end tests, with no
  dependency: `node --test local-harness/web-driver/driver.test.mjs` checks its real input against
  the installed Chrome, with the app frame in and out of the page's process.
- `crates/perf_output/tests/gpu_timestamps.rs` and `gpu_frame_time.rs` need a GPU, so their tests
  are `#[ignore]`d and CI skips them. Run each per backend, as [Benchmark](benchmark.md#gpu-time)
  lists:
  `WGPU_BACKEND=dx12|vulkan cargo test -p perf_output --test gpu_timestamps -- --ignored --nocapture`,
  and the same with `--test gpu_frame_time`.
- There is no visual regression suite for the 3D side. Rendering PRs carry before and after
  screenshots instead.
