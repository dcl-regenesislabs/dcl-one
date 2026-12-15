# Avatar preview renderer

The Explorer's avatar look as a standalone wasm module: wearable resolution, materials,
toon shading and outline from the Explorer crates, built single-threaded so any page can
embed it without cross-origin isolation. It is what the shop and the creator hub will show
for avatars, wearables and emotes, replacing the Unity renderer slot of
`decentraland/wearable-preview`. Architecture:
[ADR 2026-11-05](../../docs/adr/2026-11-05-avatar-preview-renderer.md).

## Layout

- `Cargo.toml`: its own workspace. Explorer crates come in by path from
  `../bevy-explorer/source/crates`; the patch tables repeat the Explorer's pins for the crates this
  graph has, so both resolve the same engine fork (a pin this graph never uses would go into
  `Cargo.lock` as unused, in an order that changes between runs, which `--locked` refuses). `Cargo.lock` is seeded from the Explorer's (a fresh
  resolution fails on the yanked `core2 0.4.0` that `multihash-codetable` needs).
- `.cargo/config.toml`: wasm flags without shared memory or atomics. `DCL_ONE_ROOT` comes
  from the repository root's cargo configuration.
- `src/lib.rs`: the module. `start(canvas, baseDomain, onEvent)` boots the shared plugins,
  points the collectible resolver at the catalyst and waits for the first `outfit` command.
- `src/host.rs`: the host surface, below.
- `src/audio.rs`: plays the sounds the Explorer's emote code asks for (its `AudioEmitter`s),
  following the emote's pause and stop and the host's sound toggle (a mute by volume, so turning
  sound back on lets a sound under way be heard again).
- `src/stage.rs`, `src/shadow_catcher.wgsl`: the light rig and the floor that shows only the
  avatar's shadow, so a transparent canvas still grounds it on the host page; the scene
  boundaries' cylinder and grid floor (`src/grid_01.png`, the Unity renderer's grid texture,
  copied unchanged from `decentraland/unity-explorer` (Apache-2.0) at `49c16449018602a57c4f222aada4edf39582b5e2`,
  `avatar-preview-renderer/Assets/Textures/`).
- `web/preview.js`: the `wearable-preview` iframe contract over the host surface.
- `web/compare.html`: wearable-preview's Unity renderer (`ref=<origin>`, default production) and
  this one side by side with the same preview options, with sliders that tune the light rig live.
- `web/harness.html`: embeds the page in an iframe from another origin, as the shop does, and
  lists the messages it sends (`?target=<origin>&page=<file>` plus the preview's own query).
  `web/blank.html` is a transparent page for checking the embedding itself.
- `tools/contract-check.mjs`: drives a page in headless Chrome like a host (waits for `load`,
  posts controller requests, saves the canvas, the screenshot and the page). `PROBE_JS`
  evaluates an expression in the page at the end, or from the start with `PROBE_EARLY=1`;
  `INIT_JS` runs before the page's own scripts (hiding `navigator.gpu` tests the WebGL2
  fallback); `TIMELINE` captures the page at set seconds after it opens.
  `--scenario <file>` drives the page through a scenario file instead (`tools/scenarios/`: `update`
  (with `blob`, a repository file sent as a wearable the way Sites' creators pages send a draft,
  with an optional `category`, `hat` by default, under its file name or an `id`),
  `blobFrom`, `call`, `probe` and `waitMs` steps, then `equals`, `resolves` (a call answered
  without an error), `rejects`, `sameAs` and
  `differsFrom` (two results are, or are not, equal: two screenshots are the same bytes),
  `alphaZero` (a screenshot's corners, bottom row, edges or top fifth are fully transparent) and
  `alphaSome` (something is drawn there) expectations on their results), saves each screenshot a step
  returns as `<outPrefix>-step<index>.png`, and exits 0 only when every expectation holds.
  The `update-replaces` scenario reads the page's debug log, so it runs with `debug=1` (its `query` sets it).
- `tools/package.py`: lays a build out for publication (below): the page, and every file it loads
  under a content-hashed name; `--max-wasm-gzip` fails it over a size limit.
- `tools/serve.py`: serves `web/` with `Cache-Control: no-cache` for iteration, or with `--dist <dir>`
  a packaged build at the paths and with the cache headers Sites gives it.
- `web/ui/`: the Unity renderer's control icons, cursors and font (see its README).
- `web/index.html`: the page, with the Unity renderer's controls laid out over the canvas; `?debug=1` or the backquote key shows the console and the commands on screen.
- `build.sh`: `wasm-pack build --target web` with the Explorer's toolchain (`nightly-2026-04-15`),
  twice: `web/pkg` for WebGPU and `web/pkg-gl` for WebGL2 (`--features webgl2`), since the engine
  holds one backend per module. `./build.sh` is the shipping build (size-first release profile,
  wasm-opt, minutes); `./build.sh --fast` the iteration build (tuned dev profile, no wasm-opt, a
  larger module that never ships); `--webgpu-only` skips the WebGL2 module. Both packages include
  `content_cache.js`, which the page installs before starting the engine. `AVATAR_PREVIEW_OUT`
  overrides the output root (default `web`); `DCL_ONE_ROOT` overrides the source repository root,
  and `WASM_PACK` overrides the build executable.

## Build and run

```
./build.sh
python3 tools/serve.py
```

Open `http://localhost:5300/`, or embed it in an iframe as a host embeds `wearable-preview`. The
page loads the WebGPU module where the browser offers a WebGPU adapter and the WebGL2 module
otherwise; `?backend=webgpu` or `?backend=webgl2` forces one. The WebGL2 module leaves out what
WebGL2 cannot do: the depth and normal prepasses (so the avatar has no outline), MSAA (FXAA
smooths the edges instead) and the scene-bounds cell table, which a preview never reads. It
filters shadows with hardware 2x2 sampling instead of the Gaussian 13-tap filter, whose shader
code Chrome on Windows (Direct3D's HLSL compiler) is slow to compile on a cold start.

`?flags=` takes camera pipeline switches for diagnosis: `nobloom`, `nomsaa`, `sdr` (no HDR),
`clearsurface` (an explicit transparent surface clear).

Release profile: `opt-level = "z"`, fat LTO, `panic = "abort"`, `wasm-opt -Oz`. Measured
(2026-11-10, `gzip -9`): the WebGPU module 24.8 MB raw, 8.4 MB gzip; the WebGL2 module 25.7 MB raw,
8.7 MB gzip. An avatar on screen 3.2 s after the page opens, served locally (2026-11-06).

## The host surface (`src/host.rs`)

The module exports `start(canvas, baseDomain, onEvent)` and `preview_command(json)`.
Commands, as JSON objects with an `op`:

| `op` | fields | effect |
| --- | --- | --- |
| `outfit` | `bodyShape`, `wearables[]`, `skin`, `hair`, `eyes` (`#rrggbb`), `forceRender[]` (categories no other wearable hides), `hideFace` (no eyes, eyebrows or mouth) | the avatar; the first one spawns it |
| `item` | `urn` (or null), `bodyShape`, `skin`, `hair`, `eyes`, `keepHead` | the wearable shown on its own: a second avatar wearing only it, its body hidden (but the head, for a facial feature), framed once before `load` |
| `boundaries` | `shown` | the scene boundaries: a cylinder 1 m round and 3 m tall on a grid floor, framed with the avatar |
| `view` | `item`, `instant` | the item on its own, or the avatar wearing it; a switch glides the camera across and starts the view over. `instant` switches at once, keeping the turn, zoom and pan it leaves, and an instant switch back to that view puts them back |
| `camera` | `alpha`, `beta` (radians), `radius` (m), `fov` (degrees), `orthographic`, `target[3]`, `autoRotate`, `autoRotateSpeed`, `interactive`, `dragSpeed` (radians a drag across the panel's height turns the subject), `lockAlpha`, `lockBeta` (the vertical drag: the item's tilt and the avatar view's orbit), `lockRadius`, `zoomMin`, `zoomMax`, `zoomStart` (factors over the framed view, closer is larger; a reset starts at `zoomStart`), `zoomScale` (extra zoom over the zoom and its range, fitted views included; steps keep their size), `autoCenter` (bring a fitted subject's middle onto the view axis), `fitSubject` (fit the avatar whatever its size, the builder view), `offset[3]` (metres across and up the screen and back from the subject, in every view, in place of the last offset and the drag pan; a reset or a view switch keeps it; the profile modes' fixed view stands without it) | the orbit camera; unset fields keep their value |
| `zoomBy` | `radius` (m) | a step in the Babylon preview's metres (its orbit stands 3.5 m off), positive pulls back, within the zoom range |
| `background` | `color` (`#rrggbb` or null for transparent) | the clear colour |
| `emote` | `urn` (a urn or a base emote name), `loop` | plays on the avatar |
| `stopEmote` | | the emote and its sound stop |
| `pauseEmote`, `resumeEmote` | | hold the emote where it is, or let it run on |
| `seekEmote` | `seconds` | move the emote within its clip, keeping it paused or running |
| `sound` | `enabled` | emote sound on or off (off mutes what plays, on lets it be heard again) |
| `light` | `illuminance` (lux), `ambient`, `exposure` (stops), `yaw`, `pitch` (radians, relative to the camera), `shadow` (0..1, the floor shadow), `shadowReach` (metres), `glow` (the floor glow, a factor of the renderer's) | the light rig; unset fields keep their value. The toon shading ignores ambient light: `exposure` is what brightens or darkens the avatar |
| `collectible` | `kind` (`wearable` or `emote`), `urn`, `definition` (an entity definition json, by url), `files` (name to url) | an item not on the catalyst; send it before the outfit or emote naming the urn |
| `screenshot` | `id`, `width`, `height` (optional) | a PNG: with a size, rendered off screen at exactly that size (up to 4096 a side) by a camera following the live one, its vertical framing kept and the requested aspect setting the width, without the floors and the scene boundaries; without, the canvas as it is. Fails with `requestFailed` while a load is under way |
| `metrics` | `id` | the item view's wearable alone: its triangles, distinct materials and textures, its meshes (`meshes` and `bodies`) and `entities` 1. Fails with `requestFailed` `No requested item is loaded` when there is no such item or its model has not loaded, and `The preview is reloading` from an outfit command until `load` or while a mesh is not in place |

Events reach `onEvent` as JSON strings with a `type`: `load` (the avatar is dressed and
visible), `error {message}`, `emote {event, urn, time, length, sound}` (`event` is `play`,
`end`, `interrupted`, `pause`, `resume`, `loop` or `playing`, the last about ten times a second;
`sound` is whether the emote has any, once its definition has loaded), `screenshot {id,
png}` (base64), `metrics {id, triangles, materials, textures, meshes, bodies, entities}`, and
`requestFailed {id, message}` for a request that could not be answered.

## The iframe contract (`web/preview.js`)

The page speaks the `@dcl/schemas` preview protocol: options from the URL (`contract` with
`item` or `token`, `profile` (an address, `default`, `defaultN` or a profile entity hash),
`bodyShape`, `urn`, `skin`, `hair`, `eyes`, `emote`, `camera`, `projection`, `zoom`,
`zoomScale`, `offsetX/Y/Z`, `cameraX/Y/Z`, `autoRotateSpeed`, `disableAutoRotate`,
`background`, `disableBackground`, `disableDefaultEmotes`, `peerUrl`, `marketplaceServerUrl`,
`env`, `type`, `mode`, `lockAlpha`, `lockBeta`, `lockRadius`, `disableSwitcher`, `disableFace`,
`disableDefaultWearables`, `showSceneBoundaries`, `showAnimationReference`, `shadow`, `glow`) and from
`update` messages; `ready` at boot, `module_loaded` once the engine's module is downloaded and
compiled (a host may time the engine's start from there rather than through the download),
`started` once per page when the engine is up (its render device exists and its frames run),
`load {renderer: "bevy"}`, `error {message, fatal?}`, `emote_event` (`animation_play`,
`animation_end`). A host sees `ready`, then `started`, then the first `load`; the content is
resolved while the engine starts, and its errors wait for `started`. An `error` before `started`
is a start failure: the module did not load, `start()` threw, or the render device could not be
created, and `started` never follows. An `error` after `started` is a content error (a model that
fails, a failed profile or item lookup, a definition the engine refuses) unless it carries
`fatal: true`. `fatal: true` marks an error from the page's fatal path (a failed start, a panic in
the engine, an error thrown from the engine's module), before or after `started`: the renderer
has stopped and draws nothing more. It is posted once, and no `error` follows it; a content error
never carries the field. Other scripts' errors (Chrome's ResizeObserver notice, an extension's)
are not the engine's and are not posted. A host treats a fatal error that arrives before the
first `load`, whether before or after `started`, as a failed start, falling back to another
renderer if it has one. When the previewed item's own model
(a wearable shown on its own; the draft sent as `blob`; without `blob`, every item the host
sends as a definition (`blobs`, `url`, `base64`); the one item of a page that names exactly one item
and no definitions; or an emote that is one of these) fails to load, `error` ("the requested
item's model could not be loaded: <urn>", or "the requested emote's ...") comes in place of that
update's `load`; `getMetrics` then rejects as with no item, `getScreenshot` still answers, and a
later `update` with a good model loads as usual. A model that is still loading is waited for. A worn
wearable whose model fails (one of a profile's or the defaults', one of two or more items the
page names, which make an outfit, or a definition sent beside `blob`, which dresses that draft) is
left out and its
category falls back to the body's default, and `load` follows. An emote whose model fails and that
is none of these (one of several urns a page names, which no host sends today, an emote definition
sent beside a `blob` wearable, or a named `emote`) is skipped: the avatar is framed without it and `load` follows. `load` comes once what the update
asked for is ready: an update that leaves the outfit as the avatar already shows it (an emote draft
on the same avatar, the same options again) needs no build and loads once its emote plays, and a
good model sent under the urn of one that failed is built again. `controller_request` dispatched to `scene`
(`getScreenshot`, `getMetrics`, `changeZoom`, `panCamera`, `changeCameraPosition`,
`setUsername`, `cleanup`), `emote` (`play`, `stop`, `isPlaying`, sound getters) and
`physics`, with `controller_response` back. Profiles resolve on the page through
`/lambdas/profiles/{id}`, so the engine only receives urns. Outside the profile modes, the avatar's body
shape is the page's `bodyShape`, else the profile's, else the male body. So an item shown on its own with neither
(the Shop's item view, the creators' wearable drafts) is drawn from its male representation, and
its screenshots and `getMetrics` counts come from that one; an item made only for the female body
then locks the view to it. With a profile, `disableDefaultWearables` leaves the profile's wearables
off: only the requested items are worn, on the profile's body and in its colours unless the page
names its own (`skin`, `hair`, `eyes`), and `disableFace` hides the face. So the creators' emote
draft options (`profile=default`, `disableDefaultWearables`, `disableFace`, `skin=000000`) give a
black, bare, faceless mannequin.

A profile the catalyst does not have (`/lambdas/profiles/{id}` answers 404, or has no avatar for the
address; a profile entity hash whose content answers 404 likewise) draws a stock profile and posts
`load`, so a host that shows a person's avatar always has one to show. The stock profile is picked
from the lower-cased id, so the same id always draws the same avatar (`profile=default` stays
random). This holds for any id the catalyst answers with a 404 or no avatar, except
`default1`..`default159`, the stock profiles themselves: one of those missing posts `error`. Any
other failed lookup (network error, a 5xx answer) posts `error` too. Builder mode, which takes only
a body shape from a profile, never posts `error` for it: when the lookup gives no body shape (a
missing profile, a missing stock profile, a failed lookup, or a shape that is not one of the two),
it keeps its male body.

Emote names map to the catalyst's base emotes (`clap`, `dab`, `dance`, `money`, `wave`,
`fist-pump`, `head-explode`) or to the poses in `web/emotes/` (`fashion`, `fashion-2..4`,
`love`, `walk`, `run`, `jump`). `url`, `base64`, `blob` and `blobs` items (unpublished wearables and
emotes, as the Builder sends them; `blobs` is a list of definitions like `blob`, sent in `update`
only, as files cannot travel in the URL) register with the engine through the `collectible` command:
their files map to their urls, `data:` and `blob:` included, and an id that is not a urn maps to
`urn:decentraland:off-chain:base-avatars:preview-<id>` (or `base-emotes` for an emote). They are
worn together, in the Unity renderer's order (`url`, `base64`, `blob`, then `blobs`): a later one
takes its category from an earlier one, and an item sent twice (the same id in `blob` and `blobs`)
is worn once. Beside a `blob`, the drafts in `blobs` (and any `url` or `base64` item) are pieces of
its outfit: one whose model fails is left out and `load` follows; only a failing `blob` is an
`error`. Without `blob`, each of them is the page's own item. An `update` without `blobs` takes
them off, as it replaces every override. With
several of them on the avatar, `getMetrics` rejects as with no item: it measures the item view's
one wearable, where the Unity renderer sums every item the page sent (1300 triangles for a hat and a
shirt sent together). `setSpringBonesParams` reaches each of them by its id, and a sized
`getScreenshot` captures the view as it is.

A transparent background (`disableBackground`) presents the canvas with premultiplied alpha,
so the host page shows through around the avatar, with the avatar's shadow on it.

The look follows the Explorer's lobby preview (its noon sun, about 7000 lux, raised to 8000, and the ambient its
camera layer overrides to) and the Unity renderer's framing and light placement, measured with
`web/compare.html`: the camera and the key light stay put and the subject turns under them, and the bloom
is the Unity renderer's: only what is brighter than white (emissive parts), at its intensity and
scatter, sized by the view as Unity's is. The default background is
wearable-preview's `#4b4852`. Open difference from the Unity renderer: its colours are deeper and
more saturated.

## Parity with the Unity renderer

The target is the Unity renderer's behaviour, not only its look. In place so far:

- marketplace mode's controls, drawn over the canvas as its UI is (`web/ui/`, its 700x700
  reference scaled to the panel): the emote play/stop pill and the mute button for an emote
  item (mute only when it has sound), the loading spinner (`disableLoader`), the thumbnail frame
  (`showThumbnailBoundaries`), its cursors; `hideControls`, and the framing options the
  wrapper hid them for (`zoom`, `wheelZoom`, `showThumbnailBoundaries`, `camera=static`);
- its interaction (its `DragRotator` as of `decentraland/unity-explorer` #10731, measured on
  `wearable-preview.decentraland.org`): the camera stays put and the subject turns in front of it,
  under a light fixed in the world; a drag follows the pointer at 180 degrees a panel height in
  every mode (0.28 degrees a pixel on a 640 pixel panel), and a flick coasts on briefly (its speed
  falls to about a third every 0.15 s); a vertical drag on the avatar view orbits the camera about
  the framed subject, from 10 degrees below where it starts to 40 above (down shows the avatar
  from above), in marketplace and builder modes, unless `lockBeta`; auto-rotation (0.2 rad/s)
  resumes a second after the last drag, in marketplace mode only and not while an emote item plays,
  and only then does a tilt level back; right drag pans within 2 m; the wheel zooms between 1/1.5
  and 2 times the framed distance; input in marketplace and builder modes only;
- its zoom options, by its rule (`ZoomRange`) after the Babylon preview's: `zoom` (0..100) is the
  closest view, `wheelZoom` how far the wheel pulls back from it, `wheelStart` (100 the closest,
  50 by default) where the view starts, `zoomScale` extra zoom over the rest, in every view (the
  builder's fitted view, and the item view, included; it can come in an update, as the creators'
  editor sends it); `changeZoom` and `changeCameraPosition`'s radius step in Babylon's metres within
  that range, unscaled;
- its `panCamera({x, y, z})`: an absolute offset in metres, across and up the screen and back from
  the subject, in every view, on top of the page's `offsetX/Y/Z`; each call replaces the last one
  (missing axes are 0) and any right-drag pan, and the offset stays through updates and view
  switches. It moves the view as far on screen as the renderer's does: its cameras stand 7 m off,
  so the pull-back is scaled by the camera's distance over 7 m, and it scales the item of the item
  view to a set size (its largest side to 70% of the narrower side of a 20 degree view at 7 m), so
  the offset across the item view is scaled by the item's size over that one. The profile modes'
  camera is never panned: it stands without the offset, which applies again in the other modes;
  `disableAutoCenter` aims at the subject's own origin (an avatar's feet) instead of its middle,
  the offsets acting from there;
- its floor: the shadow catcher and, under it, the glow around the feet at the renderer's strength
  (the light rig's `glow`, 1), in marketplace and builder modes; the profile modes show the shadow
  alone; wearable-preview's `shadow=off` and `glow=off` take either away, from the URL or an
  `update` (the creators' thumbnail editor passes both in its frame's URL, as its capture has
  neither);
- its framing of avatars too big for the default view, set once before the avatar is seen: after the
  avatar or outfit changes, the page keeps its loading state while the preview waits for the outfit
  and the emote, steps the paused emote through its clip, measures the skinned surface at each pose
  and sets the camera; `load` follows and the camera then moves only for the user. The fit raises or
  lowers the view but the avatar always turns about its own vertical axis.
- its item view: one wearable on its own (not an emote, nor several items), standing 5 m to the
  avatar's left as in the renderer, its body hidden and casting no shadow, with its own glow under
  it (each view shows its own floor); centred and fitted to its height and its widest turn with a 5%
  margin, and turning on both axes: a vertical drag tilts it up to 30 degrees either way, a
  downward one bringing its top forward, and the tilt holds where it was left unless the view
  auto-rotates. A switch glides the camera from
  one subject to the other in 0.3 s, eased, as the renderer blends its cameras. The view switcher
  (`disableSwitcher` hides it) is the Shop's design rather than the renderer's (Figma's
  segmented-switch-icon md: on the avatar, then the item alone, 16px in from the top right, a
  radio group). The view it opens on: a view picked on the switcher, which holds for that item
  while the page's `type` stays the same; else `type`; on a page with neither `mode` nor `type`,
  the view its subject calls for: the avatar when the page names a urn, an item by `url` or
  `base64`, drafts sent as `blobs`, or a profile, else the item (a draft sent as `blob`, a
  marketplace item); on a page that names its `mode`, the one last picked (kept in the page's
  storage, as the renderer keeps it), else the item. A page with neither `mode` nor `type` that offers no switcher
  (`disableSwitcher`, or controls hidden by `hideControls`, `zoom`, `wheelZoom`,
  `showThumbnailBoundaries` or a static camera, as the creators' thumbnail editor mounts it) opens
  on the item, since its visitor cannot pick a view. An item with no representation for the
  avatar's body shape locks the view to it, shown in the body shape it was made for, with the
  renderer's tooltip. The previewed items' categories are force-rendered on the avatar.

- its screenshots: `getScreenshot(width, height)` renders the view off screen at exactly that size
  with the live look and vertical framing, no controls, and nothing under the subject (no floor
  shadow or glow, no scene boundaries; the live view keeps them). The background is the live
  one: with `disableBackground` the subject stands alone on a transparent background, as the
  renderer's; otherwise the background colour fills it, and in authentication mode the platform
  is still drawn under the avatar. On a page that names neither `mode` nor `type`, a
  sized screenshot of a wearable that has an item view captures the item view, whichever view the
  visitor last picked. When the page shows the avatar, the visitor sees the item view for the few
  frames of the capture, then the avatar again with its turn, zoom and pan as they were;
  overlapping screenshots share one switch. A sized capture waits (up to 3 s) until the spring
  bones in view have come to rest, so hair switched into view is captured where it settles, not
  as it falls. A view change during that capture, and an update during any sized capture (the
  latest one), reach the engine when the last capture ends, its wait included; a sized capture
  asked while an update is being applied starts once that update's whole run has ended (its
  profile, item and emote lookups included), or after 15 s if a lookup hangs. The camera
  calls (`changeZoom`, `panCamera`, `changeCameraPosition`) made during any sized capture reach the
  engine when the last capture ends, after the view is back, so the captured camera stays put and
  the switch back from a held item view does not undo them; an update held by the same capture
  comes after them, and its camera reset drops their zoom (an offset stays), as an update right
  after them would without a capture. Without a size,
  the canvas as it is; an invalid size, one over 4096, or a request while loading fails as the
  renderer's does.
- its metrics: `getMetrics()` counts the previewed wearable's own model, not the avatar, the
  item's hidden body or the stage, and rejects with `No requested item is loaded` when there is
  none, the text hosts read as "the model is not in yet". From an `update` until its `load` it
  rejects with `The preview is reloading`, the text hosts ask again on: the page while it applies
  the update, the module from the outfit command on (`tools/scenarios/metrics.json` checks no
  item, a hat, the t-shirt read while it loads and after it; `metrics-creators.json`, with the
  creators pages' options, checks no item and a hat). Only the item view's wearable counts: an
  emote item, several items, builder mode or a facial feature (eyes, eyebrows, mouth: drawn as
  masks on the body's head, not as a model of its own) have none.
- its spring bones: the Explorer's simulation swings the extra bones of the avatar's wearables
  (hair, tails, capes), ranked from the preview's camera; the item on its own (the item view) holds
  its bones as modelled, as the renderer shows it, so its screenshots never wait for them.
  `physics.setSpringBonesParams(item, params)`, as the creators pages call it (the item's urn or
  the id of the definition they sent, in any case, which reaches a definition sent as
  `<id>:<content hashes>` for an unsaved model file too, also one sent after the call, and `@dcl/schemas` `SpringBoneParams` by bone name for the model
  shown), puts the params in place of the ones the item declares: read as the Explorer reads
  a wearable's `springBones` metadata (a bone takes its own entry, else that of the nearest joint
  of the item's skin above it, else the default; values out of range are clamped), on every
  subject that wears the item, now and after a reload. It resolves once the engine holds them,
  whether or not the item is loaded yet; a bone the item does not have is ignored. An id is
  matched by the urn the page makes of it, where every character other than a letter, a digit, `_`
  or `-` becomes `-` and case is ignored, so `item.1` and `Item-1` name the same item (the
  creators pages' ids are UUIDs). Each call that changes a value restarts the swing from the pose
  the bones hold at that moment. With `?debug=1`,
  `window.__preview.springBonePoses()` reads where each chain ends against the bone it hangs off,
  which `tools/scenarios/spring-bones.json` measures during a turn (the item view has none).

- its builder mode (the publishing tool, which takes its thumbnails from it): not the profile's outfit, but the
  page's own items and the requested urns (the page's win a category), dressed with the renderer's
  base wearables where nothing covers a category (the face's too unless `disableFace`, which also
  clears the face's features), the body shape asked for, else the profile's (as wearable-preview passes it on), else male, the builder's skin `#cc9b76` and
  black hair and eyes; only an emote of the page's own plays. Its view fits the avatar whatever its
  size, as the renderer's builder camera does;
- its scene boundaries (`showSceneBoundaries`, `showAnimationReference`): the translucent cylinder,
  1 m round and 3 m tall, on its 4 m grid floor, which stands in for the shadow and glow; the
  avatar's framing grows to take it in.
- its profile mode: the profile's avatar as it is (`default1` without a `profile`; urns and items
  are not worn), from the renderer's fixed profile camera: 7 m in front at a 20 degree lens, looking
  8.3 degrees down at 0.9 m, never fitted to the avatar. A drag still turns it; no zoom, pan or
  auto-rotation.
- its authentication mode (the auth dapp's sign-in and quick setup pages): profile mode on the
  renderer's platform, the gold disc with the glowing rim the avatar stands on and turns with
  (`src/platform/`), at its 0.7 scale 0.0813 m down. Its colour and glow are calibrated against
  the renderer's captures (`platformBase`, `platformEmission` on `web/compare.html`), as this
  light rig and tonemapping are the toon avatar's.
- its jesus mode (the download page): profile mode from a camera 0.32 m higher, the avatar
  floating in the renderer's own looping animation (`web/emotes/particles.glb`, whatever `emote`
  says), with glowing specks rising off random vertices of its posed surface (`src/effect.rs`, a
  preview feature with no Explorer counterpart; tuned on `web/compare.html`).

A named default emote plays once in the marketplace, then the avatar idles; it loops in the
builder.

### Accepted differences from wearable-preview

Measured against `wearable-preview.decentraland.org` with `unity=true`, the renderer the Sites pages
get today, with the same options. These stay as they are:

- Rarity background: a marketplace item (`contract` with `item` or `token`) sits on its rarity's
  colour there unless the page sets `background`; here on `#4b4852`.
- Texture-only wearables (an `eyes`, `eyebrows` or `mouth` item made of images): there the item view
  draws them flat on the background; here the item view shows nothing.
- `dcl://base-avatars/<name>` in `urn`: there the load fails (`Could not resolve urn`); here the urn is
  left out and the avatar loads without it. A urn with a token id after the item id resolves on both.
- Without a profile, the avatar there wears the stock profile `default1`'s outfit and colours on the
  page's body shape (else male); here it wears only the requested items and the base body.
- `cameraX`, `cameraY`, `cameraZ`: there a change of turn, tilt and distance from the Babylon
  preview's default camera (`cameraY=1` alone leaves the view as it is); here an absolute camera
  position (`cameraY=1` alone puts the camera inside the avatar), whose distance from the target
  `zoomScale` divides, as it divides every view's.
- `showThumbnailBoundaries` turns the floor's shadow and glow off there; here the floor stays
  (`shadow=off` and `glow=off` take it away on both). There the two are read from the URL only,
  once; here an `update` can set or clear them too.
- `nftServerUrl` in an `update`: read there as the marketplace server, ignored here (it is read from
  the URL).
- A page with neither `mode` nor `type` that offers no switcher and names a urn (`disableSwitcher`,
  or controls hidden by `hideControls`, `zoom`, `wheelZoom`, `showThumbnailBoundaries` or a static
  camera): there it opens on the avatar; here on the item, since its visitor cannot pick a view.
- The look: the avatar has a dark outline there, around the silhouette and along inner edges such as
  hair strands, which the WebGL2 module has none of and the WebGPU module draws only faintly; edges
  are smoothed by FXAA in the WebGL2 module. The canvas renders at the page's CSS pixel size, so on
  a high-density screen (a phone at device scale 3) the avatar's edges are visibly stepped, where
  the renderer draws at device pixels; and on a narrow phone panel the renderer frames the avatar
  larger.

Still to come: configurator mode, the Unity renderer's avatar creator (`Scripts/Configurator/` in
`decentraland/unity-explorer`'s `avatar-preview-renderer`, read at
`149b712d392420603c83b773a6d2f0463cb4685b`). It is a wizard drawn by the renderer,
not a preview: steps greeting the user by the name `setUsername` sets, a first step of preset
avatars, then wearables by category from lists of its own, body shape and skin, hair and eye
colours from fixed palettes; a camera per body region (head, upper body, lower body, full body)
chosen by the category, with mobile spacing; a short clip on each pick (by category, a wave on a
body shape change) and, on confirming, the floating animation with a burst of particles in place
of the platform. It answers the host with three messages: `customization-done` (body shape,
colours, the chosen urns and whether the user skipped), `avatar-customization-step` (the step's
index) and `element-bounds` (a named UI element's rectangle on screen, on request).

Waiting on the Explorer: the preview renders what the Explorer's crates render, so a feature the
Explorer lacks waits for it there. Social emotes (the Explorer reads no `startAnimation` or
`outcomes` and plays no second avatar; its comms protocol reserves the fields) come once the
Explorer has them.

The emote controller follows the Unity renderer: `goTo` on a stopped emote starts it and holds
it at that time, `play` resumes a paused one, and emote events wait for `load`.

Not supported yet: social emotes.
`mode=configurator` renders as the marketplace does for now, and `setUsername` is accepted and
ignored.

## Publication

The preview ships in the Explorer's web build
([ADR 2026-11-25](../../docs/adr/2026-11-25-avatar-preview-served-by-sites.md)). The web job of
`.github/workflows/bevy-explorer-ci.yml` compiles both modules from the same commit as the engine
(`apps/bevy-explorer/build-web.py`), caches them by their inputs (`tooling/play-artifact.py
preview-inputs`: the engine's inputs and this crate; a page or packaging change reuses them) and
packages them with `tools/package.py` into the play artifact's `avatar-preview/`. Pull requests
build the modules without wasm-opt; `main` builds them optimized and fails over 10 MB gzip per
module. Sites serves:

- `/avatar-preview/`: the page, revalidated on every visit;
- `/assets/avatar-preview/`: everything it loads, under content-hashed names, cached for good.
  A module directory is named by the hash of its contents (the glue imports its snippets by
  relative path); `preview.js`, the emotes and the page's images by the hash of their bytes.

To see a packaged build as Sites serves it:

```
./build.sh && python3 tools/package.py /tmp/avatar-preview && python3 tools/serve.py --dist /tmp/avatar-preview
```

## Embedding it

A host switches to this renderer by setting its `wearable-preview` origin to
`<site>/avatar-preview` (no trailing slash: hosts filter messages by origin); the options, messages
and controller RPC are `wearable-preview`'s. For example, `decentraland/shop` embeds it through
`decentraland-ui2`'s `WearablePreview` and takes that origin from `VITE_WEARABLE_PREVIEW_URL`, which
switches its item pages (by contract and item or token id), outfits (by profile and urns) and promo
tiles. Items resolve through the marketplace API the host names (`marketplaceServerUrl`, else by
`env`), profiles through the host's `peerUrl`, whose domain also becomes the engine's catalyst.

## What it renders today

One avatar through the Explorer's own renderer (`avatar::AvatarRenderPlugin`, the `avatar`
crate without its `explorer` feature): body shape and wearables resolved through
`collectibles` over the catalyst's `entities/active` and `contents` endpoints, hides, face
masks, skin and hair tints, the scene material with the toon and outline tags, the idle
animation and emotes by urn or base name, and the wearables' spring bones.

## Verifying without a browser window

Windows Chrome can be driven headless from WSL over the DevTools protocol
(`--headless=new --enable-unsafe-webgpu --remote-debugging-port`). Read the canvas with
`toDataURL` from the page; `Page.captureScreenshot` shows WebGPU canvases black. With
`?debug=1` the page keeps every host message in `window.__messages`, so a driver can post
`controller_request`s and read the responses.

## Next work

1. Hosts: the dcl-one Shop's preview origin pointed at `/avatar-preview`; then the production
   Shop, Marketplace and Builder, once it is proven there. `decentraland/shop` sends `mode` only
   with its Unity flag on.
2. Social emotes, once the Explorer renders them.
