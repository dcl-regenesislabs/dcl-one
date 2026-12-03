# Security

## The model

Scene code is untrusted. The JS op surface is not a security boundary and cannot be made one:
JS is too leaky. An allowlist in the sandbox does not stop a scene reaching an op through the
deno object or by reloading the wasm bundle. All security is memory protection:

- Scene code never has access to engine memory.
- The signing key never lives in a process that runs scene code.
- Privileged operations exist only as messages on the `SystemApi` channel, and the engine
  decides who holds a sender for it.
- The engine stamps which scene sent each message; a scene's identity is never read from the
  message itself.

How this lands on each platform:

| | Native | Web |
|---|---|---|
| Scene isolation | V8 isolates inside the `dcl_deno_ipc` sidecar process, one process for all scenes | One sandbox worker per scene, each with its own wasm memory |
| Engine boundary | Process boundary; the sidecar talks to the engine over a pipe | The `dcl_wasm` relay runs in the engine's memory and copies messages wasm to wasm |
| Signing key | Engine process (`wallet`) | The shell page, a separate process from the app page; the engine asks it for each signature through `wallet::remote_signer` |
| SystemApi sender | Given to the scene the engine marks `is_super`; the engine forwards what the sidecar sends | Held by the engine-side relay for the one scene the engine marked super; any other scene that sends a `SystemApi` message is ended |

The native sidecar is one trust domain: the engine trusts it as a whole and relies on V8
isolation between scenes inside it.

## Rules

**Privilege is granted in Rust, never checked in JS.** Anything a scene must not be able to do
by default goes over `SystemApi`, not `RpcCalls` (every scene has that queue). Do not add
allowlists, op filters or "is this the system scene" checks in `sandbox_worker.js` or any other
JS; they are not a guard and future code may come to rely on them. On web the relay already
validates the caller (`crates/dcl_wasm/src/inner/relay.rs`, the `ToEngine::SystemApi` arm). If
caller validation ever needs extending, extend the relay. When reviewing a new scene capability
ask: what stops this in Rust if the scene reaches the op directly?

**The signing key stays in a process that runs no scene code, and signing stays in the
engine.** On native the wallet lives in the engine process and never goes to the sidecar. On web
it lives in the shell page, and the engine asks the shell for each signature. A scene that needs
a signed request supplies method, URL and body only; the engine builds the signed metadata
(realm, profile, scene) from its own state. Do not add a path that hands a scene, the sidecar, or
the app page anything derived from the key, and do not let scene-supplied metadata into a
signature.

**On web, the HUD never touches `localStorage`.** The app page and the sandbox workers share an
origin with the shell page that holds the key. The first `localStorage` read loads the origin's
whole storage area into the app process, where scene code runs. `app.html` throws on any access
in shell mode; HUD preferences go through `library/explorer-core/lib/prefs.ts` (IndexedDB). Only the shell
(each host's shell, such as `react-web/src/shell/main.ts`, and the sign-in code it owns) may read it. The same reasoning applies to
anything secret: it must not be in the app process at all.

**Scenes reach no origin storage**, on native or web, system scenes included: no
`sessionStorage`, IndexedDB, Cache Storage, OPFS or file system. A scene's `localStorage` is the
engine's, scoped to the scene and the signed-in player. Before loading modules or scene code,
`scene_global.js` removes every property outside the worker allow-list from the worker global,
its prototype chain up to `Object.prototype`, and `navigator`. Startup stops if an unlisted
property cannot be removed. The sandbox installs the policy-controlled `fetch` as the worker's
only fetch binding. `createSceneFetch` builds every request it sends, direct or routed through
the node, with `credentials: "omit"` and `cache: "no-store"`. Native scene fetch also has no
HTTP cache, and browser scene requests leave the page's cache untouched. The wrapper strips
the `X-IPFS` header for pages still controlled by an older service worker that uses it for
content caching. Request routing and the five-send limit use functions captured at load.
`WebSocket` uses the browser's handshake and can carry the target host's cookies. On native the runtime registers no
storage extension besides that `localStorage`. Any other state a scene must keep goes through
an engine API that scopes it, not a browser store.

Web scenes retain the browser globals `URL`, `URLSearchParams`, `Headers`, `Response`,
`Blob`, `FormData`, `ReadableStream`, `Event`, `EventTarget`, `atob`, and `btoa` for
compatibility with existing scenes. The native runtime does not install these as globals.

**On native, never `Path::join` or `PathBuf::push` with a component from outside.** Content
hashes, content-map keys, entity ids, scene file names, URLs, RPC arguments: anything that
arrived from a content server or a scene. `join` replaces the base when the right side is
absolute, no `..` needed, and `Path::is_absolute` is not a sufficient guard on Windows (`C:x`
and `\x` both discard the base). Use `JoinRelativeExt::join_relative` from `common::util`,
which returns `None` for prefix, root and parent components. Asset paths are contained by
`content_file_path` and `resolve_content_uri` in `crates/ipfs/src/ipfs_path.rs`; bevy's own
`UnapprovedPathMode` is set to `Allow` deliberately, because its check only admits paths under
the executable's assets directory and the ipfs cache lives elsewhere.

**Always ask whether new functionality should exist in headless mode.** The headless build is
the authoritative scene server. It runs scene code with no user present, and it is never a
system scene. A capability the server can never legitimately use (opening a URL, writing the
clipboard, anything that touches the host OS or a page) must be excluded from the headless build
at code level, not merely denied by the permissions table: a config-driven deny is one edit away
from being an allow. The scene promise still gets answered, with a denial.

**On native, V8 callbacks must never panic, and the stack-trace callback runs no scene code.** Scene
code reaches the isolate's stack-trace and WebAssembly-result callbacks without any op, and a
panic there aborts the sidecar. `crates/dcl_deno/src/js/isolate_hooks.rs` replaces deno_core's:
stack text is built from data properties with bounded strings, so a scene's own
`Error.prepareStackTrace` is not called, and a compile result is settled without assuming the
promise is still usable while the scene is terminated.

**On the scene server every hosted scene is a portable.** `reconcile_scene_rooms` (in
`src/bin/headless.rs`) re-inserts any wanted scene missing from `PortableScenes`, so a
scene-callable path that adds or removes portables (`spawn`, `kill`, `exit`) refuses in
`server_mode()` and answers the promise with a denial; otherwise a tenant scene restarts itself
in a loop on the shared engine.

**Every scene asks through one permission path: the stored rules, then the per-use prompt.**
A new kind of scene or portable (a smart wearable, say) resolves there too, with no gate that
answers first from a manifest or an up-front grant; the per-use prompt shows the player what is
asked each time. Fetch and WebSocket go through that path on native, where `dcl_deno` asks
`Fetch` and `Websocket` per use (`crates/dcl_deno/src/js/fetch/mod.rs`,
`crates/dcl_deno/src/js/websocket.rs`). Web keeps its existing behavior without these prompts
for scene compatibility. Changing web permission gating requires a separate policy decision.
WebSocket handshakes use the browser's WebSocket transport.

**A native scene has its own heap cap and ArrayBuffer budget.** Crossing either requests
termination of that scene (`crates/dcl_deno/src/js/mod.rs`, `array_buffers.rs`). Backing stores
count toward the budget until V8 frees them, including stores awaiting collection. A request
of at least 64 KiB is refused if it would push the count past twice the budget. Smaller requests
bypass the budget ceiling. Every scene-reachable path that requests a large store must handle
refusal. Keep `ImageData` out of the scene globals because its allocation can abort the sidecar
on failure. The budget excludes buffers V8 adopts from Rust memory, Blob parts, resizable and
growable buffers, and WebAssembly memory.

## Network capabilities

Use engine-assigned scene identity for permission grants. Native Fetch and WebSocket use the
[Explorer address checks](../../source/crates/common/src/util.rs). The Catalyst forwarder for
routed web Fetch uses the [guarded `dcl-http` client](../../../../library/dcl-http/src/lib.rs).
Check the addresses each Rust transport actually dials, including addresses selected after a
redirect where supported. Keep link-local and metadata addresses blocked. State the scope of each
transport and platform in the [running guide](running.md).

Scene connections may reach `198.18.0.0/15`, because fake-IP proxies (Clash, sing-box, Surge)
resolve every hostname into it. On a machine running one, the proxy resolves and dials the real
target itself, so the address check covers only IP literals there. Scenes block the local-use NAT64 prefix
`64:ff9b:1::/48` because its IPv4 address layout is site-specific. On networks that use
this prefix for DNS64, scenes cannot reach IPv4-only destinations through that translator. The address check cannot identify a network's custom NAT64
prefix. For those prefixes, the translator controls access to the underlying IPv4 network.

The native scene HTTP client ignores automatic proxy settings so the engine checks
the addresses it dials. Native scene Fetch fails where an HTTP proxy is required
for outbound connections. This policy is separate from the backend URL guard.

On the web, the service worker adds a `Content-Security-Policy` to the
sandbox script's response that allows `eval` and wasm while blocking script, module, worker and
font loads. The [sandbox policy check](../../source/deploy/web/engine/sandbox_policy.js) verifies
that a `data:` module import fails before the worker takes a scene. If the check fails, the host
waits briefly for the service worker to take control and retries once. A sandbox that still lacks
policy after the retry drops the scene without running it. The HUD shows a notice without blocking
the session.
New sandboxes can start as soon as the current service worker controls the page.

For signed service routing, verify the path the destination actually checks against the real
proxy rewrite. Reject paths whose interpretation can shift the request to another service
during URL normalisation or proxy decoding. Validate untrusted path parameters as single
segments before building the URI. Backends may trust a forwarded path only on a connection
from a trusted proxy that overwrites the client-supplied header.

## Scene signed fetch

For `signedFetch` and `getHeaders`, scene-runtime Rust hashes the UTF-8 bytes of the
snapshotted body before queuing the signing request. An empty string produces the SHA-256
digest of zero bytes. An absent or null body omits the digest. The engine accepts a supplied
digest only if it is exactly 64 lowercase hexadecimal characters. It places the digest in
`hashPayload` and builds the scene, realm and delegation claims from trusted state. The
launch domains `decentraland.org`, `decentraland.zone` and `decentraland.today` select
`org`, `zone` and `today` respectively. Other domains use `org`.

Body-bearing calls require a signer that returns a valid body hash in its signed metadata. If a
new scene runtime is paired with an older engine that does not supply one, the call is rejected
before `signedFetch` sends a request. Bodyless calls retain their existing compatibility. The
signature binds the normalized request path. Callers using `getHeaders` must send the same method,
URL and body they supplied for signing.

A service that relies on a signed body must require `hashPayload` and compare it
with the SHA-256 of the bytes it receives before it processes the request.

## Reviewing the scene sandbox

Apply the [security rules](#rules) and trace the changed path from scene code to its effect.
Always use the shared checks below. Use the web checks for browser workers and their WASM relay,
and the native checks for the Deno/V8 sidecar in desktop and headless builds. Apply both when a
change affects shared code or reaches both execution targets. For each target and mode, record
which checks apply, which evidence is missing, and why any check is out of scope.

### Shared contracts

- **Authority and storage.** Verify engine-assigned identity and Rust authorization at the receiver,
  including `SystemApi` access and the signing-key boundary. Verify `localStorage` stays scoped
  to the scene and signed-in player, with access denied when player identity is unavailable or
  the runtime is an authoritative scene server. For signed requests, follow the
  [signed Fetch contract](#scene-signed-fetch) through the destination and any service rewrite.

### Web scene workers

- **Worker startup and memory.** Follow the service-worker-controlled bundle and effective CSP
  through loading, redirects and startup failure. Keep scene code from running without required
  policy. Inspect scene, worker and navigator capabilities for modules, network and origin storage.
  Check per-scene WASM memory and relay ownership when the worker or relay changes.
- **Browser storage.** Review the worker's
  [OPFS backing store](../../source/crates/dcl_wasm/src/inner/local_storage.rs). Verify that startup
  opens scoped handles before the worker removes origin storage APIs. A worker that starts signed
  in retains only the player's file handle. The sole retained directory exception is for workers
  that start before sign-in. That handle spans the scene's player files. The first storage request
  after sign-in consumes it for a one-time asynchronous open. The request returns an error while
  the file opens. A failed open leaves storage unavailable for that worker. Keep the origin root
  and shared files out of scene reach. Verify that every operation uses `dcl_js::storage_address`
  and checks the player bound to the open file. Operations deny missing identity, scene-server mode,
  or a mismatch with the player whose file is open.
- **Browser transports and APIs.** Check policy-controlled scene Fetch on direct and routed paths,
  including omitted ambient credentials and no use of shared caches. Review the browser WebSocket
  handshake separately, including destination cookies. Retain supported worker APIs and message
  scheduling such as `MessageChannel`. Use Chromium regressions for the affected worker and loader
  paths. See [Web platform guidance](platforms.md#web).
- **Routed Fetch.** Follow the browser route into the Catalyst
  [node forwarder](../../../../services/catalyst/src/scene_proxy.rs) where used. Verify the host
  allowlist and guarded public DNS and dial policy. Verify that it returns the upstream 3xx status,
  drops `Location`, and follows zero redirects. Review both header allowlists. Forward request
  `authorization` and `x-identity-*` headers only to approved destinations. Keep browser cookies
  and node-internal headers out of upstream requests. Strip `Set-Cookie` and upstream CORS grants
  from responses. Check the per-client-address forward budget and request and response body bounds.
  Verify the concurrency permit lasts until the response ends or is dropped. Check both browser
  and Catalyst forwarder coverage when the change affects both sides.

### Native scene runtime

- **Desktop and headless sidecar.** Review Deno op registration, Rust argument validation, and
  V8 and Wasm callbacks through isolate termination. Review upstream bindings and local overrides
  when pins or vendored files change. Check timers, scheduler fairness, V8 heap, off-heap and Wasm
  allocations, host memory, IPC and pending work. Trace receiver ownership, capacity release and
  failure containment for the applicable host placement and process boundaries.
- **Native storage.** Review the sidecar's
  [SQLite store](../../source/crates/dcl_deno/src/js/local_storage.rs). Verify its directory
  comes from the engine's scene storage identity and each operation scopes keys by player address,
  including listing and clearing. Check the directory and database access under the native host
  policy when host placement or OS confinement changes.
- **Native transports by mode.** Review Fetch and WebSocket policy for the dialled destinations,
  following applicable DNS, redirects and proxy paths. For desktop prompts, compare what is shown
  with the transport's destination. WebSocket shows its parsed origin. Fetch shows the supplied
  request URL. Record the missing parsed origin in Fetch's prompt as a presentation gap. Review
  authoritative headless policy without a player prompt, including disabled automatic Fetch
  redirects and excluded desktop-only capabilities. Verify preview and desktop system-scene
  private-network exceptions separately from ordinary desktop and authoritative production policy.
- **Native host startup and isolation.** For host changes, check the production child environment,
  IPC admission and cancellation before privileged side effects. The [shared sidecar](#the-model)
  relies on V8 isolation and starts without an in-host OS policy or readiness handshake. The
  [image smoke](../../../../apps/bevy-explorer/image-smoke.py) exercises container restrictions.
  Review newly introduced startup controls as changes to that baseline. Check Landlock or seccomp
  where the reviewed Linux headless configuration uses them. For required in-host confinement,
  verify that startup fails closed before V8. When a readiness handshake is present, verify scene
  assignment waits for it. For image enforcement, require evidence from the production image launch
  with the claimed controls enabled.
- **Native build and CI.** Check each prebuilt `librusty_v8` archive against the consuming workspace
  and target. Explorer's [native Nix package](../../../../infra/packages/bevy-explorer-native.nix)
  derives the version from the [Explorer lockfile](../../source/Cargo.lock). Verify that
  `v8Hashes.x86_64-linux` matches the archive for that target. For Catalyst, compare the
  [Nix archive default](../../../../infra/packages/librusty-v8.nix) with the
  [Catalyst lockfile](../../../../services/catalyst/Cargo.lock). Check the selected platform hashes.
  For an archive change, use build evidence that consumes the revised archive on the affected
  target. Examples are `nix build .#bevy-explorer` on x86_64-linux, `nix build .#catalyst`, and the
  [Catalyst Rust tests](../../../../.github/workflows/development.yml) when they use the scoped
  archive. Review Deno versions and sources in the consuming Cargo lockfile. For runtime changes,
  use native Test Suite for affected operating systems and Headless Smoke when the headless path
  changes. See the [native platform guidance](platforms.md#native).

### Review evidence

Follow the [review bar](review.md#what-a-review-covers) for what was built, run or read. Record
the PR base and head SHAs, affected platform and host mode, and the limits the reviewed production
path exercises. Distinguish controls on `main` from controls inherited from stacked changes.
Verify inherited controls at the recorded base. Report skipped or missing evidence as coverage
gaps. Apply the review bar's severity to observed defects. Confirm the live PR base and head
SHAs still match those recorded before issuing the verdict. For approval, merge or rollout claims,
cite evidence separately from CI.

## Reporting

Do not disclose a security problem in a public issue or PR. Use the private reporting
channel in Decentraland's [published security policy](https://github.com/decentraland/governance/blob/master/SECURITY.md),
including the affected revision, impact and reproduction details. Coordinate publication
of the fix and any reproduction with the maintainers; keep private findings out of public
PR descriptions until disclosure is agreed.
