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
| Scene isolation | V8 isolates inside `dcl_deno_ipc` sidecar processes: one process for all scenes by default; one process per scene with the headless server's `--scene-hosts per-scene`. The launcher gives the sidecar an empty stdin and routes its stdout and stderr to the engine log. The engine's own standard streams carry the headless control channel | One sandbox worker per scene, each with its own wasm memory |
| Engine boundary | Process boundary; the sidecar talks to the engine over a pipe | The `dcl_wasm` relay runs in the engine's memory and copies messages wasm to wasm |
| Signing key | Engine process (`wallet`) | The shell page, a separate process from the app page; the engine asks it for each signature through `wallet::remote_signer` |
| SystemApi sender | Given to the scene the engine marks `is_super`; the engine forwards `SystemApi` only from the sidecar running that scene, while it runs. On the desktop every scene shares the sidecar that runs the system scene, so this separates nothing there; it does where scenes get their own sidecar | Held by the engine-side relay for the one scene the engine marked super; any other scene that sends a `SystemApi` message is ended |

The engine validates every frame the native sidecar sends: a frame it cannot read ends that
sidecar, and a sidecar speaks only for the scenes the engine gave it. Scenes that share a sidecar
rely on V8 isolation between them. With `--scene-hosts per-scene` no two scenes share one, and
losing a sidecar ends only its scene (`crates/dcl_deno_ipc/src/pool.rs`). Both processes run
under the same OS identity. Restricting arbitrary native code also requires OS sandbox policy.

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

**The engine validates each host's frames and authority.** A frame over the size limit, cut
short, read too slowly, or undecodable ends the connection. The engine decodes with
MessagePack's bounded default nesting. The bundled host ends an ordinary scene that exceeds
its 4,096 open reply-channel limit. An oversized or unencodable response ends its source scene.

Host readers reserve twice the frame length against a 3 GiB accounting budget before reading
its body. Capacity is released when the decoded message is handed on or its read is abandoned.
Smaller frames can proceed while a larger reservation waits.

The engine accepts the connection from the process it started. It delivers responses only for
scenes it assigned to that host and honors `SystemApi` only while the host's system scene is
live. A killed scene's final responses can arrive for a short retention period. The engine drops
new immediate RPCs and snapshot comparisons for that scene. It counts responses for unassigned
scenes, unauthorized `SystemApi` messages, and IPC data from hosts in
`dcl_deno_ipc::rejected_host_messages`, with one warning per connection.

A per-scene host waits for space in the renderer's bounded response queue. Shared headless drops
a response when the queue is full. Desktop ends the shared connection. The engine also ends a
host that takes more than 10 seconds to read a frame.
`crates/dcl_deno_ipc/src/engine_ipc_tests.rs` checks the engine side of the connection.

Opening more reply channels than the connection can hold ends the connection. When the
shared allowance is full, the host defers unpublished reply-bearing RPCs. They become
ineligible for dispatch after two seconds in the deferred queue. A blocked pipe can delay
the writer's next check. The queue holds at most 32 RPCs and 1 MiB of encoded requests per scene, and
1024 RPCs and 8 MiB across ordinary scenes in each host. The system scene has a separate
queue allowance of 64 RPCs and 2 MiB, subject to the same per-scene queue limits, and first
access to reserved reply capacity. The renderer limits each host connection to 65,536 reply
channels. The bundled host limits ordinary scenes to the first 61,440 slots so 4,096 remain
available for the system scene. The system scene may use any otherwise available slot.
The host reclaims capacity when the renderer acknowledges dropping the sender.

The byte and call bounds cover deferred calls. The ordinary and system registration queues
hold up to 1,024 and 64 registrations respectively. Each scene can have at most 32
registrations waiting in ingress. The writer releases the ingress permit when it takes the
registration. A scene at its limit leaves room for other scenes, and tick queues use separate
capacity. System API submissions and channel-close notices use
separate unbounded ingress queues.
The host serves queued scenes in turn and preserves each scene's deferred RPC order. Tick
frames retain their channel-free RPCs in order and can carry the earliest reply-bearing RPCs
that fit. The host queues surplus reply-bearing calls separately. Notifications in a tick can
reach the renderer before an earlier call held in that queue. If a standalone channel-free
call needs room in a full queue, the host can refuse still-unpublished calls
in that scene's queue to keep the channel-free call in order. On timeout or queue overflow,
the host reports overload before dispatch. It discards queued calls whose scene unloads
or whose caller cancels. An already deferred request can be refused if its scene reaches
the per-scene reply limit while it waits. Trusted system streams report overload when first read.

A native subscription receipt confirms the host wrote the registration to the renderer
pipe. The engine validates and delivers that frame separately. Its response channel uses
the shared or per-scene delivery policy above. Registrations after the pipe write share that
downstream response queue and the ordinary reply-channel accounting. There is no separate
registration pacing budget between pipe write and renderer dequeue. Permission checks,
subscription installation, and stream delivery follow those steps.

**On web, the HUD never touches `localStorage`.** The app page and the sandbox workers share an
origin with the shell page that holds the key. The first `localStorage` read loads the origin's
whole storage area into the app process, where scene code runs. `app.html` throws on any access
in shell mode; HUD preferences go through `library/explorer-core/lib/prefs.ts` (IndexedDB). Only the shell
(each host's shell, such as `react-web/src/shell/main.ts`, and the sign-in code it owns) may read it. The same reasoning applies to
anything secret: it must not be in the app process at all.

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
`crates/dcl_deno/src/js/websocket.rs`); on web they are deliberately ungated, because scene code
there can always reach the page's raw `fetch`, so a check on them would be bypassable.

## Network capabilities

Use the existing engine-assigned scene identity and the transport's Rust address policy when
granting scene network access. Verify that the dialled addresses are checked, including
addresses selected after a redirect where the transport follows redirects. Keep link-local
and metadata addresses blocked. State the scope for each transport and platform in the
[running guide](running.md).

On web, scene `fetch` uses the sandbox's `createSceneFetch` (`deploy/web/engine/scene_fetch.js`).
The sandbox removes the browser's `fetch`, `WebTransport`, `FontFace` and `fonts` from the worker
global's entire prototype chain. The service worker adds a `Content-Security-Policy` to the
sandbox script's response that allows `eval` and wasm while blocking script, module, worker and
font loads. Before taking a scene, the sandbox checks that a `data:` module import fails
(`deploy/web/engine/sandbox_policy.js`). If the check fails, the host waits briefly for the
service worker to take control and retries once. A sandbox that still lacks policy after the
retry drops the scene without running it. The HUD shows a notice without blocking the session.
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

## Reporting

Do not disclose a security problem in a public issue or PR. Use the private reporting
channel in Decentraland's [published security policy](https://github.com/decentraland/governance/blob/master/SECURITY.md),
including the affected revision, impact and reproduction details. Coordinate publication
of the fix and any reproduction with the maintainers; keep private findings out of public
PR descriptions until disclosure is agreed.
