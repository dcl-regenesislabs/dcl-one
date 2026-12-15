# Decisions

Things chosen on purpose in a way that looks like an oversight, or that deliberately differ from
the Unity client. Check here before proposing a change in one of these areas. Each entry says
what was decided and why; the PR or issue has the detail. Add to this page whenever a review
ends in "we don't do that", so the next person doesn't have to rediscover it.

## Deliberate divergences from Unity

- **Toon MASK wearables.** Unity alpha-blends after the cutoff, so thin masked lines look
  fine there and fat and black here. Bevy stays glTF-spec-correct (MASK is binary). We don't
  match.
- **Toon avatars are fogged.** Like everything else; Unity's toon computes a fog factor its
  fragment never applies.
- **Toon avatars take only the sun.** No point or spot light reaches them, as in Unity, whose
  toon additional-light loop is commented out.
- **The toon ambient floor is the sky envmap's irradiance.** It stands in for Unity's
  spherical harmonics, read up and down, and without the world's dielectric factor, as Unity reads
  `ShadeSH9` raw. Avatars in shade sit about 4% above a white world surface; that matches Unity
  and is not to be removed.
- **Without the sky envmap, toon avatars take the view's flat ambient.** Such a view (the
  Backpack preview, a photo booth) has no Trilight ambient. The Backpack is lit flat, and so are
  the pictures `avatar_render` takes: a booth has no light of its own, and the cameras that
  render it carry the flat ambient.
- **The HUD's avatar cut-outs are drawn with no post-processing, and the system scene asks for
  it.** The cameras of the lobby's avatar, the Backpack's, a passport's and an outfit's thumbnail
  carry `PostProcessing` with `TONEMAP_NONE`, which on a texture camera means no curve, none of
  the engine's grading and no bloom, as unity-explorer's avatar preview camera renders with
  post-processing off: a white wearable comes out white, and a bright one does not glow over the
  page. The engine has no rule of its own for these cameras. The minimap sets no `PostProcessing`
  and keeps the engine's processing, and so do the pictures `avatar_render` takes. Such a camera
  draws to a 16-bit float texture, which `/texture_camera_screenshot` reads as sRGB
  (`common::frame`).
- **The Backpack, the outfit thumbnails and the passport ask for a flat ambient of 2.2 light
  units at the default ambient setting**, which scales it as it scales any scene's override. The
  toon avatar is fully lit from a quarter of a unit. An emote's prop is a PBR mesh, which the flat
  ambient lights at 0.45 of its base colour for each unit, so 2.2 units draw it in its own
  colours, lifted by the ambient's reflection term (0.03 to 0.08 in linear light, by roughness),
  which shows on dark colours.
- **Face features are lit by the ambient alone.** As Unity's facial shader: no sun and no bands,
  so they are brighter than the body at noon and darker at night. A view without the sky envmap
  takes the noon horizon colour, since its flat ambient would light them several times over. They keep
  the body's outline, which Unity's face shader does not draw.
- **The toon outline is a screen-space line, not an inverted hull.** It keeps Unity's colour,
  width falloff and 8 m cutoff. Kept differences: the cutoff is per mesh, not per avatar; an
  overlap shallower than the edge threshold gets no line, so a curved surface draws none on
  itself; creases inside the silhouette darken, which the look relies on; an orthographic
  view (the Backpack) skips the cutoff, in place of Unity's preview flag; an alpha-blended
  mesh draws no line, since the line reads the depth and normal prepass and a blended mesh is not
  in it (it would trace the edges of the scene behind); and a single-sided mesh seen from its
  back draws nothing, where Unity's hull, made of back faces, fills its shape with the outline
  colour (the Epic Arrival Shield's particles, seen from the front). As with Unity's hull, the
  line never covers a mesh's emission, so a glowing mesh glows to its edge.
- **A hovered avatar glows through the shared highlight pass.** Unity's colour, opacity, width
  and 0.1 s fade, through the pass scene entities use, so the glow shows through what stands in
  front and ignores the camera dither and the ghost reveal. The avatar's opaque and alpha-tested
  meshes glow, except those of a wearable with `outlineCompatible: false`; as in Unity, an
  emote's props do not. Kept difference: an avatar shown with `ShowOnlyWearables` glows like any
  other.
- **An emote's props fade with the avatar's body.** A prop is drawn with scene materials that
  carry its avatar's camera dither, so it fades under the same switch as the body (each mesh's
  dither centres on that mesh's own origin): a remote player's or a scene-placed avatar's prop
  fades when the camera comes close, and the player's own prop, like the player's own body,
  never does. A scene-placed avatar's prop is clipped by its scene as the body is. Unity fades
  the wearables only and leaves a prop opaque. As in Unity, a prop takes no toon shading, no
  outline and no hover glow. The stop that keeps the avatar's hover glow off a prop also keeps
  off a scene's own pointer-hover highlight, so a scene-placed `AvatarShape` the scene highlights
  glows without its prop.
- **Day and night (#1467).** The time of the scene the player stands in holds the sky: over
  the running clock, over a time set from the HUD and over `/time`, which still move the clock
  and show once no scene sets the time. The minimap's Night/Day controls are locked
  meanwhile. The "Allow overriding scene controls" setting (off by default) unlocks it: the scene's
  time still takes the sky when it arrives, a time the player stops the clock at after that
  wins, and the scene's time is back when it arrives again (on return, in another scene, or
  when the scene changes it) or when the clock runs again, the minimap's Auto switch included. No
  override is kept for a scene. The day cycle keeps its own time while the clock is stopped or
  set elsewhere: turning Auto on (`/time --day-cycle`) skips the sky to the time the cycle has
  reached, so Auto always means the same sky and never carries on from the hour picked.
  `/time --resume` only runs the clock again, from the time it was left at: the scene editor's
  Play carries on from the sky its Pause held. `~system/Runtime.getWorldTime` tells every
  scene, next to the time, whether a scene holds it, the clock's speed and whether the clock
  sets the sky, so that the minimap and a scene that shows the time of day read one source. Two
  exceptions. `/time --force` beats a scene's time whatever the setting, until the next `/time`
  that sets a time or a speed: the scene editor lights a stopped scene with it. A portable's
  time comes after the scene's, wins only over a running clock and never locks the menu: a
  portable follows the player everywhere, so the player's own stopped time beats it.
  `transitionMode` in scene.json is ignored. HUD and `/time` skips take the nearest
  direction; SDK `SkyboxTime` keeps its own mode. `/time` reports the effective time.
- **Scene environment components.** Skybox cloud speed accepts finite negative values for
  reverse rotation, as the public protocol specifies. Unity's environment profile at
  `c78b1f0c59545b0d3b1ff43e109fa63997267850` clamps negative speed to zero. Missing overrides
  retain this renderer's time-of-day atmosphere, lighting and quality settings; component
  compatibility does not imply identical default pixels across renderers. A sky image changes
  the visible sky while the authored color bands continue to drive ambient lighting: an
  authored zenith, horizon or nadir replaces the sky, equator or ground colour of the Trilight
  ambient, and the sky preset keeps the bands a scene leaves out. A scene's fog density is in the
  sky preset's units, so it goes through the same conversion to bevy's falloff, and it takes the
  place of the `/fog` density while the scene is active.
- **Scene colour gradients are linear (#1293).** Sun, sky, fog and cloud gradients are read as
  linear colours, as `gradient.proto` specifies for `ColorKey.color`, with values above 1
  allowed. A Sun key above 1 is scaled back to 1 for the hue, and the light is multiplied by its
  largest channel. Unity's environment profile at `0a8bafca9e62ced7f34ac182158b11edd0c842a4`
  puts the Sun gradient straight into the light colour, which it decodes as sRGB: the same key
  gives a darker, more saturated hue there, and a key of (2, 2, 2) lights the scene about 4.6
  times rather than 2. We follow the protocol.
- **A root light source replaces what it sets.** Point and spot light intensities are scaled to
  the sky preset's light unit (the default 16000 is 8 units). A `LightSource` on a scene's root
  entity replaces the sun's colour and, when it gives an intensity, the sun's intensity as lux,
  unscaled: the Unity client creates no light for a light source without a type, so there is no
  unit to match, and scenes already set it in lux here. Without an intensity the sky preset's
  light stays: the lamps' default of 16000 is not applied to the sun, where it is over four
  times the preset's noon.
- **The light sets with the sun.** From sunset until the swing to the moon, and from the swing
  back until sunrise, the directional light stays on the sun's arc below the horizon while the
  intensity curve fades it, as in Unity. It grazes walls from under the horizon and floors get
  no direct light; at most a tenth of a light unit points upward. It is not clamped to the
  horizon.
- **Emissive strength.** Unity never parses `KHR_materials_emissive_strength`; bevy honours
  it, spec-correctly, on scene glTFs. Content authored against Unity can glow (the Nekko cat at
  65x). Dropping the extension is not the fix for scenes; the long-term answer is still open. A
  glTF emissive factor of 1 draws five times as bright as a lit white surface, and the strength
  multiplies that. Wearables are the exception: an avatar drops the strength, as Unity does, and
  draws a factor of 1 at 12.5 times a lit white surface, so a wearable glows as its creator saw
  it in Unity.
- **A wearable asks for its glTF vertex colours.** A scene glTF's `COLOR_0` multiplies its base
  colour. Unity's avatar shader takes no vertex colour, so a published wearable can carry any:
  one whose vertices are black would draw black, not its texture. An avatar drops the attribute
  from the meshes of a wearable unless its metadata sets `data.useVertexColor` to `true`; the
  body is a wearable and answers for its own meshes. The absent flag is compatibility for the
  wearables published before it existed, not the default for new ones: the creator tools are to
  set it to `true` on every new wearable, and do not write it yet. Unity does not read the flag.
  Emote props keep their colours. See the
  [decision record](../../../../docs/adr/2026-11-30-wearable-vertex-colour-opt-in.md).
- **A Material that names a glTF keeps the glTF's rules.** An SDK unlit material is opaque
  unless it has an alpha texture, whose brightness scales the alpha, and an SDK PBR emissive
  colour is drawn as it is, as in Unity. A glTF's own unlit material cuts out or blends through
  its texture's alpha, and its emissive factor is tinted by its base colour texture. The
  material the engine writes to a scene for a glTF has to draw the same once the scene sends it
  back with one field changed, and the SDK fields cannot say either thing. So a Material with a
  `gltf` reference reads `alpha_test`, the diffuse alpha and the emissive by the glTF's rules;
  one without it, which includes `GltfNodeModifiers`, reads them by the SDK's. The imposter
  bake applies the same alpha-texture and emissive rules, so a scene keeps its look when its
  imposter takes over.
  A normal map follows the texture, not the reference: an SDK `bumpTexture` has its green
  channel pointing down the image and a glTF's normal map up, so the glTF's own normal map
  keeps its orientation when it comes back, and a bump texture the scene puts in its place is
  read as the SDK's.
- **Bloom is off or on, and scatters at 0.5.** Unity's quality presets name 0.3 (Low, where
  bloom is off), 0.5 (Medium) and 0.6 (High). At 0.3 the glow around a bright surface here is
  about half as strong as Unity draws it, and 0.5 matches its captures (`BLOOM_SCATTER`). The
  setting has one level: a saved config that names an earlier one (Low or High) reads as On.
- **Alpha test and blend premultiplies the whole base colour.** The alpha multiplies the base
  colour before lighting, and a metal's reflectance is its base colour, so a transparent metal's
  reflections thin with it where Unity keeps them. Keeping them needs the diffuse and specular
  terms split inside the lighting functions.
- **Sky preset curves are linear.** The fog colour, light colour, light intensity and Trilight
  ambient keys are interpolated linearly; Unity's curve tangents are not carried.
- **The sky below the horizon is the horizon colour.** The sky is Unity's lookup by day
  phase and elevation (`stylized_sky.wgsl`), and as in Unity the elevation clamps at the
  horizon, so the sky holds the horizon colour from a few degrees below the horizon down; the
  horizon noise can lift directions just under it (direction y above about -0.1), as in Unity.
  The sky does not fade to black there. A scene's authored sky colours blend over that colour,
  not over black. The reflection map is unaffected: it reads directions under the horizon from
  their mirror image above it unless a scene authors a nadir. One difference from Unity: the
  horizon noise is sampled at its full resolution: the image has no mip chain, and the cube's
  compute shader has no screen derivatives to choose a mip from.
- **The screen draws the sky per pixel; the cube serves the rest.** As Unity's skybox, the
  sky material (`StylizedSkyMaterial`) evaluates the sky for every pixel, so the cloud strips
  and the disc keep their detail; it replaces bevy_atmosphere's skybox material, which shows the
  cube, on every skybox. The compute model draws the same sky into the 1024 cube, one texel in
  64 a frame, for the reflections, the ambient and the stars' cloud cover: its refresh smears
  scrolling cloud and its texels soften the disc's edge, which those uses do not show. The
  strips ship at 1024 by 128, a quarter of their authored 4096 by 512 (about 2.8
  texels a degree around the sky, against 11): the wasm build resizes any image over 1024 to fit
  (`reduce_image_sizes`), so larger files would only add to the download and to startup, and
  the clouds look right at that size on web. Native uses the same files; it is not released, so
  its sharper strips are not worth a second set.
- **The stylized sky is the sky for every scene, `PBSkybox` ones included.** Unity switches a
  sky that a scene controls (any `PBSun`, `PBSkybox` or fog) to its Legacy look; here the
  scene's values override the StylizedV1 lookup instead, and a scene with none sees the preset.
  Each `PBSkybox` field maps as follows:
  - `zenith`, `horizon`, `nadir`, `rim` replace the lookup's colour in their band, with
    pole, horizon and rim weights; the rim follows the horizon when unset, and an authored nadir
    colours the lower sky.
  - `clouds.color` is the lit colour of the three cloud strips. The shadowed colour is that
    colour times one number: the luminance (Rec. 709) of the preset's shadow over that of its
    lit colour at that phase, at most 1. The strips keep the preset's contrast and the authored
    hue, and a shadow is never brighter than the lit colour; the preset's own shadow tint
    (blue at sunrise) is not carried over.
  - `clouds.opacity` scales every strip.
  - `clouds.speed`, in radians per second around the sky, replaces the three preset speeds:
    one speed turns every strip together, backwards when negative, and the strips carry on from
    where they were.
  - `stars.brightness` scales the stars (see "Stars are added over the sky").
  - `PBSun.visible = false` hides the sun and the moon; the stars stay.
  - `skybox_texture` shows the panorama instead, with no clouds or stars.

  Unity's environment profile at `0a8bafca9e62ced7f34ac182158b11edd0c842a4` writes the cloud
  values to the old cloud cubemap's material, which the strips do not read. The strips are
  fixed art sampled at their full resolution: they have no mip chain. That loses nothing at
  1024 wide: the screen magnifies the strips, even about 70 degrees up, as far as the overhead
  strip is seen (about 8 texels a degree of arc there). The horizon noise is still minified,
  about 8 times in V, with no mips; Unity samples it with gradients and mips, so it aliases a
  little more here. The growth flow the preset switches off is not
  ported. `/cloud <cover> [speed]` is the user's own setting on top: cover multiplies every
  strip's opacity (the scene's opacity times it), speed scales the strips' scroll and the horizon
  noise's drift, so `/cloud 0 0` clears the strips and holds them and the horizon noise in a
  fixed pose (the shader time is 0 and every scroll 0). A non-finite value is refused, and cover
  is held to 0 to 1. The shader time wraps at 500 s, one repeat of the horizon noise at the
  preset's speed. A scene's values still apply while it is active; the star twinkle ignores the
  speed.
- **A scene's sun direction draws the sun's whole disc.** Unity switches a sky that a scene
  controls (any `PBSun`, `PBSkybox` or fog) to its Legacy look, which computes no celestial
  path. Here a scene-controlled sky stays on StylizedV1. A scene that fixes the sun's direction
  gets the sun's disc, the sun's colour and the halo at that direction at every hour: no moon
  crescent, where Unity's Legacy look draws a sun-coloured crescent there at midnight, and no
  Legacy sun opacity curve. The disc still dips out through the two windows in which the light
  swings between the sun's arc and the moon's.
  A scene's `PBSun.color` tints the disc: the authored hue at the brightness the disc has
  without it (the sun's ramp at the phase, or the moon's along its rise to set), times the
  authored colour's brightest channel when that is above 1. Unity feeds the colour raw, but the
  preset's disc is HDR (about 10 at noon), so a raw white would dim the sun about tenfold; a
  black colour gives a black disc.
- **Stars are added over the sky, not drawn under it.** The stars are Unity's Stars v2 and
  shooting stars (`SkyLut_Stars`), with the preset's values. Unity draws them inside its sky
  shader, so the clouds and the disc cover them. Here they stay a pass of their own at screen
  resolution, added over the frame wherever nothing was drawn and faded by the sky cube's
  alpha, its cloud cover: the disc and its halo do not hide a star behind them. The dim patches
  read the horizon noise with Unity's seam-safe derivatives, but the image has no mip chain
  here, so every sample is its top level. A scene's `PBSkybox` star brightness scales the
  preset's stars from the protocol's default of 4.62; below that default it thins the shooting
  stars by the same factor, down to none at 0, and above it their rate stays the preset's. A
  scene that shows a panorama gets neither. Unity gives a scene-controlled sky its Legacy look,
  which has no Stars v2.
- **Render scale compositor.** At scale 1 the world camera draws to the window and carries the
  UI, at no extra cost. Below it, the world renders to an image that a 2D camera composites onto
  the window with FSR EASU; bevy's CAS at 0.92 stands in for RCAS; the UI rides the compositor
  at full resolution; `/screenshot` captures the window. The primary camera always keeps the
  depth prepass (the jump marker reads it); the normal prepass, and both on texture cameras, only
  while the avatar outline is on or the camera has SSAO (native only).
- **Render Resolution stops at 100%.** Unity's Resolution Scale moves in the same 10% steps
  but reaches 120%. The compositor only upscales, so the range is 50–100%. A saved value
  between steps or outside that range moves to the nearest step in it once, when the saved
  settings are migrated, so the slider shows what is rendered.
- **Auto Graphics lowers graphics slowly, never raises them before a boundary, and lowers
  shadows first.** The setting is saved and off by default; what it lowers holds for the
  session only. While it is on and no host set a
  render scale for the run, a controller (`visuals::auto_graphics`) moves down a ladder built from
  the player's settings: the shadows off (the sun's, and the scene lights' shadow casters:
  `ShadowSetting::Off` sets both), then the render scale in 10% steps down to 50%, then bloom
  off, each rung only when the player has that setting on. The order is what measured the most
  frame time on the web in Genesis Plaza: shadows off took 7 to 9 ms, 50% render scale about
  9 ms, bloom off about 5 ms once shadows were off, and fog, imposters, sky reflection, depth of
  field, lens flare, avatar outline and anti-aliasing less than the run-to-run spread. Lowered
  values are run overrides of shadows, render scale and bloom: never saved, with their settings
  shown disabled while lowered. Each override records who set it: the controller ends only the
  overrides it owns; a host's, the console's or a launch flag's override of the render scale,
  shadows or bloom stops it (even at the value it applied) and stays; and an outside end of one
  of its overrides (`/run_overrides clear`) stops it until the next boundary.
  - It reads the frame's wall time, the CPU timers and the GPU time of the frame-time
    breakdown. Where the GPU time is present, a descent needs its median over the reading to be
    at least the CPU side's; where it is absent or unreliable (a browser on macOS, an adapter
    with no GPU time) the wall time and the CPU timers decide alone, and that path is the one
    measured to help. The breakdown's bottleneck verdict is not used: it names the frame-rate
    cap or the present wait before it looks at the GPU time, and a GPU-bound frame shows up
    natively as present wait.
  - Descents are slow. A new controller (start, after a boundary, after a settings change)
    reads nothing for 30 seconds. A descent starts when the median frame times of the last two 30 second readings are over
    the target by 20% of it between them (one reading 20% over starts it alone, one marginal
    reading does not), the CPU side is under 85% of the frame, the GPU time (where
    present) is at least the CPU side. Each rung is then read over 10 seconds after a 1 second settle, and
    the descent ends on the first rung whose frame is shorter than where the descent started
    (by the larger of 1.5 ms and 6%). A frame near its target is not enough by itself: after a
    descent that started just over the threshold it shows the frame eased, not that the rung
    did it. The gain is measured across rungs because frames snap to the display's refresh, so
    one rung alone may change nothing. Nothing
    waits after a kept rung: its own reading counts as the one before, so the next 30 second
    reading on it can start the next descent, about 40 seconds a rung while the frame stays
    over the target. Since graphics are never raised, a longer wait would only keep the player
    on a slow frame. A descent in which no rung helped stays
    on the lowest rung and none is tried until the next boundary: a trial cannot tell a rung's
    effect from a change of load under it, and an unclear result costs quality until the next
    teleport rather than frame time. It returns to where it started only when it shows the
    frame pinned at the display's refresh (below).
  - It never raises graphics before a boundary: a frame held at its cap shows no headroom, so
    a climb could only be tried as a visible trial. The player's graphics come back at a
    boundary: a loading screen or teleport, leaving the world (signed out, held before it or
    without a realm), a change of a setting the ladder is built from, the setting turned off,
    or a host's session render scale; the given-up state is reset at the same boundaries. Walking
    into another scene without a loading screen is not a boundary: the lowered rung and the
    given-up state stay. The lowest rung announced stays for the session, and is cleared when
    the setting is turned off or the ladder inputs change. An inactive viewport or an unfocused
    window only pauses the controller: it drops the reading in progress and ends a descent on
    the rung it started from.
  - On the web a frame whose main schedules take longer than one refresh cannot get shorter by
    lowering graphics, which the CPU check covers only when the CPU side is most of the frame.
    That check has a known blind band: the CPU side counts as most of the frame from 85% of it,
    and on the web the scene loop expands to fill about one target frame when scenes are busy,
    so frames between roughly 1.10 and 1.18 times the target can read as CPU-bound and are not
    acted on.
  - Where the display's refresh is unknown (the web), a frame pinned at a common refresh
    period and over the target, which a full descent in which no rung helped did not shorten,
    is taken as the display's rate and becomes the effective target; a frame clearly shorter
    than that period clears it, and it survives a boundary.
  - The HUD shows two messages for a run of descents, not one a rung: one when a rung lower
    than the lowest the player was told about for this ladder is kept (graphics are being
    lowered), and one where it ended, which names what is lowered: a reading on a rung that
    starts no descent, or the lowest rung. The same depth is not announced again after each
    teleport.
- **Sun shadows keep bevy's default bias.** Unity's `DepthBias` (1.75 or 1.56 texels, times
  URP's soft kernel radius 2.5) is a depth bias, not a normal bias, and carried over as bevy's
  normal bias it offset each lookup about half a metre on Low at 60 m, dropping thin and contact
  shadows. On the 1024 map, acne showed below a normal bias of 0.5 on Low and about 1 on High
  (Genesis Plaza, low sun), so both qualities keep bevy's 0.02 m depth and 1.8 texel normal
  bias.
- **Sun shadow map is 2048, and Low's one cascade stops at 40 m.** Unity's main shadow
  resolution is 1024. High's four cascades each cover a slice of the shadow distance: at 100 m
  and 200 m, 2048 per cascade looked the same as 4096 and the frame took about 10 ms less (web,
  Apple M1, Genesis Plaza); 1024 saved 2 ms more and softened the contact shadows. Low's single
  cascade spreads its map over the whole shadow distance, and the bias is in texels. From 20 m
  to 60 m, 2048 looked the same as 4096 with the sun at 10:00 and at 15:00, and at 20 m took
  about 6 ms less. At 100 m with the sun at 15:00, the shadows of a crowd 5 to 10 m from the
  camera were mostly gone on 2048 and all gone on 1024. With a low sun, past about 75 m the
  avatar's shadow was a smudge at the feet on 2048 and gone on 1024. 4096 kept them, but no
  preset reaches that far on Low, and a size that follows the setting reallocates the map as
  the distance crosses the line. So the map is 2048 for every setting and is never resized,
  and Low's cascade stops at 40 m (`SUN_LOW_MAX_DISTANCE`) whatever the shadow distance; past
  it the far shadow floor (next entry) applies, and High reaches further. Spot-light shadows
  and the lobby stage light share the sun's shadow texture array, so they are drawn at the
  same size.
- **Sun shadows hold a floor past the shadow distance.** URP fades the shadow out completely at
  the shadow distance. We fade over the same squared-distance curve, but towards a partial
  shadow (`CASCADE_FAR_SHADOW` in `shadow_softening.wgsl`) that holds past the distance, so the
  worst-case change between near and far is smaller. Fading to no shadow looked worse about
  half the time.
- **Low shadows keep hardware 2x2 filtering.** Unity's soft shadows filter every quality. Low is
  the Medium preset's shadow quality and the filter applies per view, spot shadows included, so
  Low keeps bevy's `Hardware2x2` (one PCF sample) instead of `Gaussian` (nine) to stay cheap on
  weak GPUs and web. High uses `Gaussian`.
- **Jump marker reads the depth prepass.** Like Unity's projector, the blob (`BlobShadow.mat`)
  is projected onto the surface below, so it follows slopes, steps and ledges; a flat quad
  cut into rising ground. A depth bias does not fix that: it offsets the quad's depth test,
  so a bias that clears a metre of slope also draws it over anything that close, and the
  blob stays flat rather than lying on the ground. Bevy's own decals do not fit either:
  clustered decals are true box projectors but need bindless textures, so they do not run
  on WebGPU or macOS, and `ForwardDecal` is a flat quad with a depth fade, so it has the
  same slope limits in a softer form. The projection reads the primary camera's
  depth prepass, which the camera therefore keeps; without one the marker draws nothing.
  Keeping it costs nothing new: the camera already renders it on native and web, and it
  saves the main pass shading hidden opaque pixels. It also enables later work: decals,
  soft edges where transparent surfaces meet geometry, and GPU occlusion culling.
  The box runs from 0.1 m under the feet, so the blob never darkens the avatar, to 1 m
  below the ground under the player's centre, so ground falling away by up to 45 degrees
  across the footprint still catches it. The ramps follow the shadergraph, except that
  grounded means within 0.2 m of the ground, as for the animation, and the opacity rises
  over the next 0.2 m instead of the last metre: with the projector's 0.5 fade factor,
  Unity's ramp left the blob nearly invisible before the player landed.
- **Scene and download priority without distance buckets.** unity-explorer ranks scenes and
  asset loads by distance buckets and a bucket-indexed tick-rate table. We keep the aging
  scheduler and measure raw squared distance from the player to the nearest point of a scene's
  nearest parcel (not its corner); a scene behind the rendering camera counts four times
  farther in the tick queue (no once-a-second cap, no frozen far scenes). Request slots go to
  the head of the best-ranked queue (one per scene, wearable or emote hash, and one for requests
  with no hash): the player's own wearables and the emotes they play or have equipped, then the
  player's scenes,
  then the other avatars' wearables and emotes, then the
  other scenes, the last two by parcel ring, in front before behind, then raw distance; then
  requests no scene or avatar owns (no hash, or a hash nobody holds), oldest first; last, the
  downloads of a scene that has left.
  Scene roots and avatars register their hashes through component hooks; the publisher writes
  the values in place. See the
  [ADR](../../../../docs/adr/2026-11-02-explorer-nearest-first-priority.md).
  The same key orders scene spawns, which come in loading waves of at most six
  ([ADR](../../../../docs/adr/2026-11-09-explorer-scene-streaming.md)).
- **Voice chat (private calls and community streams)** keeps the call statuses and guards, the
  3 × 2000 ms re-dial budget, the 1 s hang-up-before-join delay and the server's 60 s ring.
  - The `Microphone` key is `T`, Unity's `Talk` key. The chat opens with `Enter`, so the chat
    panel has no default key. The `Microphone` key drives the call mic while a call is connected
    and the nearby mic otherwise, as Unity's `T` does. Nearby, a press opens the mic and its
    release closes it. In a call, a press shorter than 0.5 s leaves the mic open and a longer one
    is push-to-talk. A press while the mic is open closes it on release. A community listener's
    `T` does nothing, since a listener can't speak.
  - With Hear others off in the nearby voice popover, nearby voice is off by the player's choice:
    the `Microphone` key and Speak open nothing, nothing tells the player so, and a mic that was
    open closes without the mic off sound. In a scene that turns nearby voice off, the press is
    still the scene's refusal, with its toast. The call mic is unaffected. The choice is the
    engine's `Hear Nearby Voice` audio setting, saved with the rest and also listed in Settings;
    the popover switch writes it. Don't keep a copy in the HUD or mute by zeroing Voice Volume.
  - A nearby voice fades on its own curve, not the scene-sound rolloff: full volume to 3 m, half
    at 8 m, silent from 16 m (`Rolloff::NearbyVoice`). Its distance is the speaker's from the
    listening player and its side is read in the camera's frame. Don't measure from the camera:
    a third-person camera sits about 4.5 m behind the avatar, so a player beside you would be
    quieter and less to that side than one further ahead. Any positioned sound, a voice, a scene
    sound or a movement sound, fades to the centre inside half a metre of the listener and is
    centred when nobody hears it, so neither flips ears on a few centimetres. Voices pan at
    strength 0.75 (`NearbyPanning`), not 1: from the player, anyone beside you is fully to one
    side at any distance up to 16 m, and at 1 the far ear would hear nothing. Speakers beyond
    the audible range are silent but still subscribed; the decode band another client uses is
    not copied.
  - A nearby mic the `Microphone` key opened plays the mic on/off sounds at 0.2 of the System
    volume, so quick presses stay quiet; one Speak opened, and a call's, play them in full.
  - While the nearby mic is open the popover says "Release [T] to stop speaking" during a key
    press and "Press [T] to stop speaking" otherwise, with the bound key's label. It follows
    the mic state poll, so it can trail the key by up to 1 s.
  - Don't start a call's mic from a stored setting. It goes up on the call's first connect for
    both sides of a private call and a community speaker whose room metadata allows it. Don't turn it back on
    after a re-dial: what the user chose since then stands.
  - Don't keep a muted mic's track published. Muting unpublishes it, so no audio leaves a muted
    user. In a stream `MuteSpeakerFromCommunityVoiceChat` is still sent, so every client shows the
    same state (a focus pause is the exception, below).
  - Don't leave a speaker's mic up when a moderator mutes it. The gatekeeper's mute only sets
    `muted` in the speaker's room metadata and leaves the track published, so this client takes
    the mic down and keeps it down across a re-dial. A speaker who raises the mic gives the
    room two seconds to reflect the unmute. If the room still shows the speaker muted at the
    deadline, the mic goes down again. Demotion takes effect immediately. `decentraland/unity-explorer` at
    `9bc94865ce347f29ae47f5db907d7fa57603e42c` only shows the muted icon, so a speaker it runs
    keeps publishing.
  - Don't play calls at the nearby-voice volume. Calls and community voice streams follow
    `Voice Chat Volume` and nearby players `Voice Volume`, both scaled by `Master`.
  - Don't rebuild a microphone route to change its input. On the web, Settings › Sounds ›
    Microphone (`config.audio.microphone`) moves each live track in place with livekit's
    `setDeviceId`, under the same publication. An unplugged input is left to livekit, which
    restarts the track on the system default; once the page lists the chosen input again, the
    track moves back. The page reports the input each track captures from. Native capture uses the
    system's default microphone.
  - Don't loop the call tune in the audio layer, which has no loop: the one-shot clip is
    re-triggered every 3.056 s (its length) while ringing.
  - Don't auto-subscribe the voice room. Like every room it joins with `auto_subscribe: false`,
    and the voice module subscribes to each microphone track itself.
  - Don't also play someone the user shares a voice room with (a call or a stream) through
    nearby voice: their spatial track is unsubscribed while they share it.
  - Don't skip the re-dial when the user is alone in the room. A stream's creator before anyone
    joins, or a caller whose partner is still connecting, would lose the call to a network blip.
    A call that has really ended has its room deleted, and that disconnect ends the call without
    a re-dial.
  - Don't count the user's own call room for the community chat's "Live Voice Stream" banner: it
    shows the backend's participant count for the stream (1 for a stream known only from its
    start update, until the next read). Don't let it catch clicks while the chat is unfocused: it
    is hidden, not just transparent.
  - Don't wait for an update about the user's own stream. Expected: once the user's stream starts
    it shows as live (rail icon, chat banner, sidebar badge, scene banner) with current counts.
    Actual: the social service leaves the starter out of the stream's STARTED update, and neither
    update carries counts; ENDED reaches everyone, the ender included. So the bridge re-reads the
    live list when the user's own stream is entered or left.
  - Don't let a ringing private call carry on next to a stream: joining or starting a stream
    while one rings refuses it first, and the stream starts a second later.
  - Don't leave a stream running with nobody in it: one whose start succeeds after its creator
    left (or moved to another stream) is ended with `EndCommunityVoiceChat`.
  - Don't hold a hung-up private call in an ending state. One whose id is known ends at once,
    and `EndPrivateVoiceChat` is sent behind it. With the social link down the request waits for
    the reconnect (up to 30 s of backoff), and an ending state would keep the nearby mic off and
    refuse new calls all that time. That request is not retried if it fails. A call whose start
    is still in flight at sign-out is not ended by the client either: its reply comes back after
    the account's link is gone, so the end goes out on the next account's link, where the server
    refuses it (only a party ends a call), or on none. The server ends both anyway: leaving the
    room makes the gatekeeper delete a private room, and a closed social socket ends that user's
    pending call (`social-service-ea` `logic/subscriptions/lifecycle.ts`, mirrored by the
    catalyst).
  - Don't ring a call again on reconnect. A call left ringing when the social link dropped is
    rejected on reconnect (one the user placed is ended), and the reconnect's own report of it is
    ignored: the server tells only the caller about a reject, so a second ring would never stop.
  - Don't show the "stream in this scene" banner to guests: they can't join.
- **A scene can turn nearby voice off.** `featureToggles.nearbyVoiceChat` in `scene.json` is on
  when absent, not a string, empty or `enabled` (any case); any other string turns nearby voice off for a player
  standing in that parcel scene. An empty parcel and a portable experience never do.
  - The setting is the scene's request for the `DisableVoice` permission, asked once per visit.
    The permission allows by default; a player who refuses it for the scene, the realm or
    everywhere keeps nearby voice there, and the use shows in the HUD's permissions popover
    like any other. Nothing is turned off while the player has not answered. A question the
    player leaves the scene without answering is withdrawn, and records no use. A teleport
    that lands in the same scene is the same visit.
  - Don't leave the mic open: entering closes it, the `Microphone` key and the HUD cannot open it,
    and leaving does not reopen it. Each refused open counts in `MicState.refusals`, and the HUD
    toasts "Nearby voice chat unavailable in this scene." when the count goes up.
  - Don't play nearby players or show their speaking badge there. Their tracks stay subscribed, so
    hearing returns on the way out.
  - Don't touch calls and community streams: their mic, audio, badges and mic on/off sounds are
    unaffected.
  - Don't offer Speak there: the nearby voice popover still opens, with Speak disabled and the same
    hint, so hearing and volume stay adjustable; the minimap header lists "Nearby voice disabled".
    A ban that turns it off is marked there too ("The minimap marks a scene or world ban").
  - A scene room that refuses the player as banned (a platform, world or scene ban, as
    `SceneAdmission` reads the refusal) turns nearby voice off the same way. The room asks again
    every 15 s, since an unban reaches only the players inside it; an admission, or a new scene,
    realm or wallet, lifts it without reopening the mic. A recheck with no answer (a network
    error, a 503) keeps the refusal. The interval bounds both the gatekeeper requests from a
    player who stays banned and the wait before an unban is noticed. Platform bans recheck here
    too: the platform ban-status poll (every 300 s) reads the ban but never admits the room
    again. unity-explorer suppresses on any 401 or 403 from the scene room and lifts it on the
    room's next connect or disconnect; its scene room asks again every 5 s while refused.
- **The mic pauses while the Explorer lacks focus** (the primary window natively,
  `document.hasFocus()` on the web) while the Mute Mic in Background setting (Sounds, on by
  default) is on, so it never captures while the player is in another app or tab: it stops
  capturing and publishing for nearby voice and calls alike, and resumes when focus returns.
  The mic setting does not change, and neither pause nor resume plays the mic on/off sound.
  The HUD shows the paused mic off: the call panel at once, the nearby mic toggle at its next
  mic state poll (up to 1 s).
  - In a community stream no `MuteSpeakerFromCommunityVoiceChat` is sent for the pause, so
    other clients keep showing the paused speaker unmuted while no audio arrives; the mute
    entry above holds only for a mute the player chooses.
  - With the setting off, the mic stays live without focus, for nearby voice and calls alike.
  - unity-explorer's setting of the same name pauses only the nearby mic.
- **Blocked and scene-banned players are not heard nearby.** A player blocked in either
  direction, or banned by the connected scene room, carries `BlockedOrBanned`, and their nearby
  voice track is unsubscribed while it lasts; unity-explorer keeps the track and creates no audio
  source. Calls and community streams still carry them. Scene bans apply without the
  `alfa-banned-users-from-scene` flag unity-explorer reads, as in Nearby chat.
- **Saved mutes for nearby voice** follow unity-explorer's: the profile menu's Hush and Hear, the
  list kept by the social service (`/v1/mutes`), a mute that holds for the session when saving it
  fails, a saved list that only adds to what the user did before it arrived, and a muted player
  silenced but still subscribed, with the hushed badge in place of the speaking bars. These differ:
  - The list belongs to the account. A change of account drops it and reads the new account's;
    unity-explorer reads it once at start and keeps it for whoever signs in next.
  - `nearby_voice_user_mute` is sent for the user's Hush or Hear only; unity-explorer also sends
    it for every mute read from the saved list.
  - Muting oneself is refused, as the service refuses it; the menu never offers it.
  - Changes are saved one at a time, in the order the user made them, and only once the saved
    list has been read: the service applies each request on its own, so a Hush and a Hear sent
    together could land in either order, and a row removed while the list is read page by page
    makes the next page skip one. unity-explorer sends each change as it is made, cancels the
    one in flight when the next is made, and does not wait for the list.
  - A saved list that cannot be read is read again from the first page after 2, 4 and 8 seconds;
    after that it stays unread until the account changes. unity-explorer repeats a single page
    request up to twice on a transient network error and does not read the list again.
  - Hush and Hear are on the profile card's default and friend menus, for a blocked user too, as
    unity-explorer's user menu has them; the request, blocked-list and community-member menus
    do not carry them.
  - Don't apply it to calls or community streams: as in unity-explorer it is nearby voice only.
- **Videos and streams have their own volume.** unity-explorer
  (`04c7a938ba06bffab6450070e49b5b6645b94bc5`) plays a scene's media players at the world
  volume, the `In-World Music & SFX` slider. Here `Streaming Volume` sets the video players,
  audio streams and livestreams that scenes play, and `Scene Volume` sets scene sounds only, so
  a player can quiet one without the other. A saved configuration without a streaming value
  starts at 100 and does not copy the saved Scene Volume: a missing value takes its default, as
  for every other setting. A player who decreased Scene Volume sets the new slider once.
- **Profiles from the centralized catalyst.** unity-explorer switches between the
  asset-bundle registry and a catalyst with `USE_CENTRALIZED_PROFILES` and reads a remote
  player's catalyst from their LiveKit metadata. We read the base-domain catalyst's lambdas:
  `POST /lambdas/profiles` for full profiles and `POST /lambdas/profiles/metadata` for the compact
  tier, which falls back to full where the route is missing, as unity-explorer forces full on a
  catalyst. No flag, and no catalyst named by another player. For now, when that catalyst is on
  `decentraland.org` or `decentraland.zone`, whose catalysts lack the compact route, compact reads
  go to that deployment's asset-bundle registry instead. This path is to be removed once those
  catalysts serve the route. See the
  [ADR](../../../../docs/adr/2026-11-04-explorer-profiles-from-the-catalyst.md).
- **Overlapping profile saves (#1453).** The engine applies editor patches in arrival order.
  Each upload carries the edits accepted before it starts, and those callers share its result.
  Later edits build on the last confirmed profile. The local avatar previews them immediately,
  while peers and the player's Passport read the confirmed version. [Profile ADR](../../../../docs/adr/2026-11-04-explorer-profiles-from-the-catalyst.md)
- **Own profile versions never repeat.** unity-explorer's `SelfProfile` numbers an edit one above
  the profile it holds, so after a failed publish puts the old profile back, the next edit reuses
  the failed version. A failed deploy may still have reached the server, and a peer that read it
  skips any other profile under that number, so our next edit goes above every version this session
  gave the account (`CurrentUserProfile::bump_version`).
- **Community chat (#223).** A community packet is taken only from the server's message
  router, which checks membership and stamps the author; unity-explorer also accepts one
  straight from a peer under the peer's own identity. Community history is stored like a DM's
  and trimmed to 200 messages and 1000 records per community; unity-explorer keeps it in memory
  and persists DMs only. A community tab's input is blocked while the private chat room is not
  joined or the router is not in it, as a DM's is for an unreachable partner. Leaving a
  community (or being removed) deletes its stored history and settings, and the communities an
  account had chats for are remembered per account so a leave while logged out does the same.
  The notification ping has a default in the Chat settings tab and a per-conversation override
  with a "Default" choice; a flood of lines on one conversation is one sound (400 ms). The
  member-of list is read up to 10 pages of 100 (unity-explorer reads one), and one pair of clips
  serves focused and unfocused channels alike, played by the bridge scene from its own content.
- **Blocked users in chat history (#296).** Live chat and reactions from anyone blocked in
  either direction are dropped on every channel. Community history still stores them and
  leaves them out of each read while the block lasts, so an unblock brings them back;
  unity-explorer stores no community history. A new DM or DM reaction from them is not stored,
  since a DM history is never trimmed. A DM thread stored before the block is read back whole:
  hiding it would reveal that the other side blocked you, who is otherwise shown as offline.
- **Situational reactions.** An emoji picked from the chat's Reactions button rises over the
  avatar with unity-explorer's numbers (lifetimes, speeds, sizes, the follow, the sway, the size
  curve) and travels as its rfc4 `Reaction`, with these differences. The particle fades by alpha,
  as it is drawn in the blended pass; unity-explorer dithers. It is drawn over blended meshes
  too, so its place against the nametag does not flip as it sways. As in unity-explorer it is drawn over
  solid geometry with no depth test, so a player who reacts behind a wall shows where they
  stand; other players' are drawn within 25 m of the camera and the local player's at any
  distance. None is drawn over an avatar that is hidden (by a scene, by the avatar limit, by a
  block or with nametags off): it would show where the avatar stands. Nor is the local player's
  own in first person, where it would rise from inside the camera and cover the view. A
  reaction that plays while none would be drawn over its player gets no particle, and so asks
  nothing of the glyph atlas; it still reaches the HUD. The Chat bubbles and reactions setting
  at None turns the particles off with the bubbles, those in flight too; unity-explorer's
  reactions read no setting. The emoji is the engine's colour font's, not unity-explorer's
  atlas tile, and is laid out in that font: in a text font an emoji whose base character the
  font has (©, ™, ‼) would come out in one colour.
  Only the indices that name an emoji are taken (unity-explorer takes any under 4096 and draws
  the blank tiles), and an emoji with no index is not sent or shown. A message's copy by the
  other room is told by its stamp and its index together, and the stamps sent only move on: the
  sender's uptime as a float stops telling two messages of one send apart after a few hours. What
  a sender may send is counted on the sender's own entity, so a player who leaves or is blocked
  takes their waiting reactions with them; unity-explorer plays them out. A sender's reactions
  play 0.2 s apart whichever messages they came in; unity-explorer starts the gap afresh for a
  message that finds none of theirs waiting, which lets a sender of one-reaction messages play
  twenty a second. In the HUD, Cancel closes the bar, the full picker takes the bar's place
  while it is open, and a pick with no index still becomes a recent emoji. The
  reactions on screen scale with the HUD, are solved to where each ends and animated to there,
  fade in place under reduced motion and are drawn in the system's emoji.
  `reaction_visualization` is sent for a change of the setting only, never for the value a
  session starts with. unity-explorer also sends it when its settings controller first applies
  the saved value and that differs from its settings asset's (`chatReactionsEnabled`, true), so
  it can send one `state: false` in a session where the player changed nothing: the two clients'
  counts of the event are not alike.
- **Community creation and editing.** The form follows unity-explorer's (fields, limits, texts,
  the content check's two refusal screens, every HTTP 400 read as the check's answer), with
  these differences. CANCEL on the refusal screen asks "Discard this community?" first, as the
  form's own CANCEL does; unity-explorer closes at once. A refused edit says "Your Community
  Couldn't Be Updated"; unity-explorer says "Created" for edits too. A failed delete shows its
  message on the community card, like the card's other actions, instead of as a toast. A
  picture saved by an edit is kept by the HUD for the session, as unity-explorer's image cache
  does, since its URL does not change and the CDN (CloudFront on .org) ignores a version query.
  The places picker links the LANDs and Worlds the user owns or operates, as unity-explorer's does.
  An edit sends `placeIds` only when the linked places changed, and the service keeps them when the
  field is absent; unity-explorer sends them on every save. When the community's linked places
  could not be read, the picker and its remove buttons are disabled, so a save cannot replace them
  with a partial list; unity-explorer leaves them editable. Linked places the places service does
  not return (a disabled one, say) are kept on every save without being shown, and the community's
  places are read a page at a time; unity-explorer reads one page and would unlink the rest. As in
  unity-explorer, the picker also lists LANDs the user only operates, which the service refuses to
  link: the save fails with the generic error. That a moderator can unlink only the places they own
  is a HUD rule, as in unity-explorer; the service checks ownership only of places being added.
  On the card's Places tab, owners and moderators get unity-explorer's ADD PLACE tile (it opens the
  edit form) and delete on the places they own, asked first. A failed delete shows its message on
  the card, like the card's other actions, instead of as a toast. unity-explorer's variant of the
  PLACES tab button for owners and moderators is not ported.
  On the card's Members tab, a row opens the member's passport and carries unity-explorer's
  friendship buttons; its ⋮ opens unity-explorer's member menu: View Profile, Chat, Call, the
  owner's and moderators' actions (Demote or Promote Moderator, Make Community Owner, Remove
  Member, Ban) with unity-explorer's rules and confirmations, then Block and Report, then Invite
  to Community. Gift sits after Call, greyed for a blocked member (see the gifting entries below). Chat is
  always offered in-world: unity-explorer greys it
  only while its chat area is down. unity-explorer's row shows no presence, so neither does
  this one; "N Mutual Friends" is not shown because no members API returns the count. A failed
  action shows its message on the card instead of as a toast, and the tab lists the first 100
  members without unity-explorer's paging.
  The Communities page's browse grid is unity-explorer's: 20 communities a page, the next read as
  the grid's end comes into view, the name searched on the server a second after typing stops (at
  once on Enter), and each card's Public or Private, Join, Request to Join or Request Sent (Cancel
  Request on hover, on the card too), its description on hover, and the first three of the user's
  friends in it. A sent or cancelled request shows at once, before the community is read again,
  and a failed join or request from the grid is toasted. Whether a join request is
  pending comes from the user's own join requests, read when the grid's first page loads and when a
  closed community's card opens, and kept from the request's answer, as unity-explorer's. The
  card always shows its member count; unity-explorer shows it only behind its members-counter
  flag. Live streams show as a card's LIVE chip and the grid's Streaming filter, not as
  unity-explorer's separate Voice Streaming section (for an invited card, see Community invites
  below). A failed read shows unity-explorer's error toast
  and leaves the grid empty, with no count, where unity-explorer leaves its spinner running. A
  card shows no spinner while its join or request runs. My Communities is every membership, read
  apart from the grid; when that read fails the list stays as it was and the page asks again the
  next time it opens, without unity-explorer's "error loading My Communities" toast.
- **Community invites and join requests.** As unity-explorer: the browser's Invites & Requests
  opens Invites, Requests Received (only for a user who owns or moderates a community; one group
  per community, each request with ACCEPT, REJECT and the member menu without owner actions) and
  Requests Sent, each titled with its count, and "No pending invites or requests." when all are
  empty. Its counter is the invites plus the requests received, and Requests Received's title
  counts the same totals. Unlike unity-explorer, opening the page reads only the counter (each
  read's total, one row asked for); the section is read in full when it opens, and again after
  any answer or cancel and when an invite or request notification arrives while the page is open
  (the counter alone until the section has been opened). A section that cannot be read says so,
  with RETRY. Only private communities are read for join requests, a
  community's first 100 (the service's page cap); one whose read fails is left out, and the list
  fails only when none could be read. A card the user is invited to offers Accept and Reject
  (asked first) instead of Join in the grid, and ACCEPT INVITE and REJECT INVITE on the community
  card. The card's Members tab gives owners and moderators MEMBERS, BANNED (with UNBAN), JOIN
  REQUESTS (private communities, with its counter) and INVITED (with CANCEL). Invite to Community,
  in the user menus, the member menus and the passport but not the voice panel's, lists the
  communities the user may invite the person to, is hidden when there are none, and is read again
  after an invite. It opens beside its row, on the left or upward where there is no room, and from
  the keyboard (a keyboard click on the row focuses its first community, Tab moves through them);
  Cancel closes it before the menu around it. Clicking an invite, a request received or a request accepted notification opens the
  community's card, and every opening of a card reads its community again, so an invite or an
  accepted request that arrived since shows. An accepted request also reads My Communities, the
  grid and that open card again. Call in the member menu closes the card first, as Chat does.
  Answers and an unban are toasted when they fail. A request takes one answer at a time, released
  when that answer settles, and a request answered here never comes back from an older read.
  Differences: a Members section that cannot be read says so, with RETRY (unity-explorer keeps
  what it showed and tries again on the next read, so a first read that fails looks empty); each section reads its first 100 rows without paging, as the Members list does;
  the section shows a spinner, not unity-explorer's skeleton cards, while it loads; and a row's
  buttons are disabled, with no spinner, while its answer runs.
- **Community announcements.** As unity-explorer: the card's ANNOUNCEMENTS tab reads 10 a page,
  the next as the list's end comes into view, newest first. Owners and moderators get the composer
  first ("Any Announcement to share with your Community?", 500 characters counted as UTF-16 units,
  so most emoji take two, with a counter shown once there is text, the chat's emoji panel and `:` suggestions, a POST button held with a spinner
  while it posts), then a separator. The owner deletes any announcement and an author their own,
  asked first ("Are you sure you want to delete this Announcement?", DELETE and CANCEL); a
  moderator cannot delete another member's. Anyone who sees the list likes and unlikes, one
  request at a time for each announcement, and the count changes once the service answers. The
  author shows a verified mark or their #tag, and the official mark when the post comes marked
  `isOfficial` by the social API. A post or a delete reads the first page again. Every failure is
  toasted with unity-explorer's four texts. A member who sees no announcements reads "No
  Announcements here yet!". A private community's announcements are not read for someone who
  isn't a member (the service refuses them); their tab stays empty. Differences: POST stays off
  for a draft of only whitespace, and the text is posted without leading and trailing whitespace
  (unity-explorer enables POST for any text and sends it as typed; the service refuses a post that
  starts with whitespace); a failed post stops the button's spinner (unity-explorer
  leaves it spinning); and the official mark comes with the post, not from the client: this
  node's social API marks each post (`isOfficial`, a field the Foundation's API doesn't have)
  when its author is in the explorer feature flags' `alfa-official-wallets` list (`wallets`
  variant, first CSV line), which unity-explorer reads itself. Against the Foundation's social
  API, which sends no such field, no post shows the official mark.
- **One answer to "banned or blocked?".** The `ban_block` crate is a facade: it reads the
  social client's block sets and comms' scene admission and scene-room lists through one
  `BanBlock` system parameter and owns only the platform-ban check, where unity-explorer keeps
  `IUserBlockingCache`, `ApplicationBlocklistGuard` and `RoomMetadataCurrentScene` apart. A
  blocked pair is blocked in either direction, as there. The last block sets stand across a
  social reconnect until the next snapshot (unity-explorer also resets only on the next
  `GetBlockingStatus`). The platform ban is read from the gatekeeper's public, unsigned
  `GET /users/{address}/bans` (unity-explorer signs the same request, which the endpoint does
  not need), on sign-in, on a realm change, on `/ban_block_refresh`, when the HUD asks
  (`SystemApi::CheckPlatformBan`, answered with the status once a check started after the
  request ends; that check waits out any `Retry-After`, and the HUD takes a wait past its 30 s
  call timeout as no answer) and, as a periodic chance to
  notice a ban while the client idles, every 300 s (unity-explorer checks at start-up only; no
  push reaches an idle client here, and the period promises no freshness, as a failed check
  fails open, as there, and the state says so instead of guessing; a failed check keeps a ban
  already known, past its `expiresAt` too, since the local clock lifts no ban; once a known ban's
  `expiresAt` passes it is checked again once, after any `Retry-After`); a ban whose record the
  gatekeeper withholds (a device match) is still a ban. The endpoint matches the address only,
  so a device ban shows only as a platform-scoped refusal of the scene adapter: that refusal
  marks the platform ban. The endpoint's "not banned" does not lift it while the refusal stands:
  it asks the gatekeeper for that scene's room again, and the gatekeeper's admission lifts it, so
  a ban that expired or was lifted ends without a scene or realm change. Until then the notice
  shows the refusal's ban, which carries no reason or period. The local user's scene
  ban is the refusal of the
  scene adapter, read from its status and body (the gatekeeper's 403 for a platform or scene
  ban, the worlds server's 401 for a platform or world ban), where unity-explorer treats any 401
  or 403 as forbidden access. The player is not moved out of a scene that refused them, as
  there. Other players' scene bans and
  the admins come from the room's metadata and count only while the room is connected, as there.
- **Scene message trust is enforced in the engine.** Room metadata rejects banned senders
  across the string bus, binary bus and topics. New rooms without metadata grant ordinary peer
  permissions. Preview and local scene development trust peers, as Unity Explorer does for
  local scene development, so shared VideoPlayer sources sync without room admins; bans still
  outrank that trust. Metadata arrives as full snapshots. Missing or non-array lists retain
  their last good values defensively; explicit arrays apply their valid addresses and warn about skipped entries; an empty array clears
  its list. An entirely unusable non-empty ban array retains known bans; an entirely unusable
  admin array clears admin trust.
  Binary SDK CRDT batches and state responses exclude VideoControlState and the combined physics
  force/impulse components in both directions; incoming VideoPlayer edits require a trusted
  development realm, a room admin or the authoritative server. This protects the video source;
  peers can still move, hide or delete its entity. An untrusted state response omits VideoPlayer, so late joiners need a trusted sender to
  supply it. Filtering covers SDK envelopes 1 and 3. Auth-server SDK envelopes are
  opaque: those clients accept CRDT only from the authoritative server, but local-only component
  filtering for that generation is unverified. Malformed recognized CRDT packets are dropped.
  Outgoing binary payloads are limited to 13,269 bytes, reserving a sender-length byte and 42
  address bytes in Unity Explorer's 13 KiB receiver frame. Incoming binary payloads retain the
  30,000-byte bus limit for older peers. Strings retain 30,000 bytes; topics retain 13 KiB.
  Rejecting banned senders' scene messages is a deliberate divergence from Unity Explorer's
  scene pipe, which gates component trust through admin status and does not check its ban list.
- **Scene bans retain their admission owner.** A recognized scene/world refusal or local ban
  in room metadata unloads the matching parcel scene, without moving the player or unloading
  portable experiences. Refusals persist per scene across parcel changes within the wallet and
  realm session; only fresh admission for that scene clears its refusal. The shared room credential
  lifecycle rechecks admission with a minimum fifteen-second ban retry delay and honors longer
  server delays. A transient failure cannot clear a known ban. Successful fresh admission
  restores the scene while the player stays on or returns to its parcel. Leaving and returning
  preserves the retry deadline, including a longer server delay. A removed scene-room participant
  requests fresh admission; other room types retain their existing denial behavior. Preview,
  local and headless scene lifecycles are exempt from local-player unloading. Teleport arrival
  onto a refused parcel completes without waiting for the deliberately absent scene root.
  A ban here takes from both clients: Unity Explorer's minimap mark and closed scene room, and
  an unloaded scene, which Unity Explorer keeps on screen. Unloading is the deliberate
  divergence: an owner who bans a player keeps the place from them, and refused scene scripts
  do not run while the player is nearby. The place goes whole: a refused scene has no near or
  far stand-in (`scene_lod`), which would otherwise show its models and block the player for as
  long as the ban stands, and the avatars of the remote players standing on its parcels are
  hidden, nametag included (`PlayerModifiers::hide`, set in the per-player walk of
  `update_avatar_modifier_area`), since they reach the client through the island and not
  through the room that refused it; Unity Explorer shows both. A player who walks out of the
  scene shows again. Only the avatar is hidden: those players still show on the map's People
  layer, and their avatar still answers the pointer for scenes, though it offers no passport.
  The gatekeeper keeps the banned player out of the scene room, and the island still carries
  them both ways. Standing in the scene, the banned player hears no one, since the refusal
  turns nearby voice off ("A scene can turn nearby voice off"), and still reads the Nearby
  chat of the players in it; from a neighbouring parcel, where nearby voice is on again, they
  hear the scene's players without seeing them. The clients in the scene drop the banned
  player's voice and chat by the room's ban list (`is_addr_banned_in_scene`,
  `BlockedOrBanned`). Imposter tiles, drawn from 100 m, still include a refused
  scene: they are baked across scenes. The ban is learnt only from the refusal of the scene
  the player stands on, so a banned player still sees the scene from a neighbouring parcel until
  they first step onto it in each wallet and realm session. A later platform refusal is
  reported independently of the retained scene/world ban, so device bans reach platform status
  even while the user stays on a scene that already refused them.
- **The minimap marks a scene or world ban.** While `SceneAdmission` reads the current scene's
  refusal as a scene or world ban, `ban_block` streams its scope to the HUD
  (`GetSceneBanStream`) and the minimap header shows a mark named "Banned from this scene" (or
  "world") beside the scene restrictions, so a ban reads apart from a scene that turns nearby
  voice off. The mark follows the current scene: it goes on a neighbouring parcel, returns with
  the retained refusal and leaves on a fresh admission. Once the world shows, a notice says why
  for 10 s each time the mark appears, as unity-explorer's tooltip does
  (`SHOW_BANNED_TOOLTIP_DELAY_SEC`), and not again while it stands. The scene room the
  refusal keeps selected reads as denied, which the multiplayer status leaves out while the
  ban stands, so the notice is not covered by a second, vaguer one.
  Differences: the notice is a toast, since the minimap here can be hidden and unity-explorer's
  cannot; its text says the scene stays unloaded, which unity-explorer's does not ("You will not
  be visible to others in this scene or be able to participate in the Nearby chat"); a world ban
  has its own wording; the mark needs no `alfa-banned-users-from-scene` flag. A platform ban
  shows no mark: it has its blocking notice. The text is not adapted for preview and local
  scenes, which are exempt from unloading.
- **Realm entry refused during a platform ban.** The realm change reads `PlatformBanStatus`
  (`common::platform_ban`) and, while a platform ban is known, refuses every request ("You are
  banned from Decentraland"), so the lobby's pick, a link held for the
  terms and an in-world realm change all stay where they are and nothing loads or connects. A ban
  learnt while a change waits on world access (a world's password prompt) stops it with the same
  answer; one learnt after the realm's own fetch has started does not stop that change. The
  HUD reads the same ban from one stream: before the world it covers the lobby, welcome page,
  picker or loader with a blocking notice that a sign-out or a "not banned" answer closes, and a
  ban answered during the first entry keeps it open over the world (B1); a refused in-world
  travel shows the same notice, dismissible, and the player stays put (B5). A ban learnt after the
  first world entry opens nothing until a travel is refused or the player clicks the ban's
  notification: the click has the engine check again, and the blocking notice opens only while
  the ban still stands, so a notification kept after the ban was lifted opens nothing. A ban
  warning's notification opens Support, and a lifted ban's leads nowhere. An open notice words
  the period again each minute. Differences from
  unity-explorer, which checks once in its login flow and ends on a terminal blocked screen with
  Exit and Support:
  - Entering does not wait for the first check: an unknown or failed check lets the player in,
    and a ban answered later refuses realm changes from then on. unity-explorer awaits the request.
    The check starts at sign-in, before the lobby shows, so a ban is normally known before the
    pick; a launch straight to a link's destination can enter first and the gatekeeper's own
    refusal of the scene adapter then applies.
  - In-world realm changes are refused too, which unity-explorer does not check.
  - Sign Out instead of Exit: the web has no application to exit.
  - A notification's re-check that fails keeps a ban already known and opens the notice;
    unity-explorer takes a failed request as not banned and opens nothing.
  - The notice words the period as unity-explorer does (hours under a day, else days, rounded
    up) and adds the ban's custom message.
- **Pulse only.** unity-explorer falls back to LiveKit-only after five failed start-up attempts,
  through dual-transport proxies and LiveKit broadcast targeting. Here Pulse is the only
  avatar-state transport and none of that exists, so a retryable failure is retried without limit.
  Movement and emotes go to Pulse alone, with no copy to a scene's `authoritative-server`: a
  server of this engine reads avatar state from Pulse and drops it from byte transports
  (`global_crdt.rs`). Profile announcements still go to that participant on every LiveKit room
  as well, because the server consumes them there (`lib.rs` `Broadcast::copy_to_auth_server`).
  When a peer's Pulse membership ends, its avatar and nametag disappear, its avatar collider is
  removed, and it leaves Nearby and the map's People layer. Overlapping SDK player triggers see
  an exit when the collider is removed and an enter if it overlaps again on rejoin. Peers can
  stay in the LiveKit room for voice and Nearby chat. Nearby resolves @mention links
  through its roster, so an @mention of a room-only peer
  cannot open that peer's profile. Chat lines look up sender names by wallet in the profile store
  and fall back to a shortened address when no name is available. The next Pulse join places the
  avatar at its new pose immediately.
- **Pulse refusals set a floor under the next wait.** Server full (disconnect code 6) waits at least
  60 s, the pre-auth limits (7, 8) and the per-IP connection cap (17) at least 10 s, the per-IP
  scene-listener cap (18) 10 s doubling to 5 minutes, and all five are retried, as the Pulse
  server documents. unity-explorer applies its 10 s and 60 s waits only to a session that was
  already accepted, and ends Pulse on codes 17 and 18, which it does not know (`reconnect.rs`).
- **A rejected Pulse handshake is retried, and a realm change ends a terminal stop.** A rejection,
  or no answer within 10 s, closes the connection and the next attempt is a new one on the
  backoff; a ban, an eviction, misbehaviour or an unknown code stops Pulse until the realm changes,
  or for a scene listener, which follows no realm, until restart. unity-explorer stops Pulse on a
  rejection and on those codes until a new sign-in, which has no counterpart here: the account is
  fixed once in the world. It has no response timeout: it waits, and the server's pre-auth
  deadline ends the attempt with AUTH_TIMEOUT, which it retries.
- **A scene listener retries a rejected announcement, which the Pulse server documents as
  terminal.** Codes 15 and 19 (an invalid AoI, or one over the parcel budget) and 16 (an
  oversized or corrupt packet, such as an oversized announcement) end a player's session for good
  but send a listener back to the backoff with a 10 s floor (`reconnect.rs`). The server's
  guidance is not to reconnect, because the same message would be refused again; a listener's is
  not the same message: each attempt announces the scenes it hosts by then, and the limits the
  server applies to it, such as a whitelist entry lifting the parcel budget, can change without a
  restart on either side. A listener refused at the handshake backs off from 10 s to one attempt a
  minute; one accepted and then refused on an update retries every 10 s, since the acceptance
  resets the backoff.
- **A landing on a spawn point faces its `cameraTarget`, with two cases kept apart from
  unity-explorer.** The avatar, level with the ground, and the camera turn to the target, which is
  relative to the scene's base parcel as the spawn position is. A `--bounds` landing that gives
  the spawn point way drops its target, where unity-explorer keeps the target of a landing it
  moves. A target at the landing spot turns nothing, and one straight above or below it turns only
  the camera, where unity-explorer looks north. A reload hold keeps the facing.
- **Teleports and emotes are paced.** The client lets out 10 a second with a burst of 8, half of
  what both servers allow for them, and keeps only the latest teleport and the latest emote command
  while that is spent. Overrunning the servers' budget ends the session for good, and a scene that
  repositions the player every frame would do it; unity-explorer has no limiter (`pacing.rs`).
  The native driver also holds teleports and emotes while 8 reliable messages are
  unacknowledged, and holds inputs once traffic has been in flight for 600 ms with no
  acknowledgement arriving, so what a stall delivers at once stays within the servers' bursts.
  The count is ENet's, so resyncs, a fragmented handshake and announcements count too: a burst of
  them holds a teleport or emote for a round trip, which ENet's acknowledgements, not tracked per
  message, cannot tell apart. A realm change withdraws a held teleport, as it does the pacer's.
  WebTransport exposes no acknowledgements, so the web build has no such gate (`native.rs`).
- **The native uplink is probed every 250 ms, and inputs are spaced on a long round trip.**
  ENet's own ping waits 500 ms after the last acknowledgement and only while nothing reliable is
  in flight; probing only then as well keeps one probe out and an acknowledgement once per round
  trip. Above a 600 ms round trip a working link then reads as stalled every cycle (inputs held
  22% of the time at 800 ms, 48% at 1.2 s, 68% at 2 s, in the simulation), and at 300 ± 100 ms
  one lost probe holds inputs for up to 300 ms, which 2% loss does about every 10 s. A ping every
  250 ms whatever is in flight removes both (no hold up to a 2 s round trip, none in two minutes
  of that loss), but the gate then closes about a round trip and 600 ms after a stall begins
  rather than within a second, and a stall that queues what was sent meanwhile delivers it at
  once: 18 inputs at a 1.2 s round trip and 36 at 3 s against the servers' burst of 16. So from a
  smoothed round trip of 600 ms inputs are spaced so that a round trip and 600 ms hold at most 8
  (6.7 a second at 600 ms, 3.1 at 2 s, at most 12 delivered at once up to 3 s). Holding inputs
  whenever the uplink is unconfirmed on such links, the other way to stay within the burst, stops
  movement for most of each round trip; spacing keeps updates regular, which observers smooth.
  A teleport that goes drops an input queued before it and still waiting for its spacing: sent
  after it, that pose would snap observers back before the next input. The input is newer than
  the teleport when the teleport waited in the pacer; Pulse then keeps the facing from before the
  teleport until the next input, about a second at most. An emote leaves the input waiting.
  The rules run over simulated ENet links in `native/link_sim_tests.rs`.
- **The client never sends what the Pulse server refuses for good.** A one-shot emote longer than
  60 s goes out without a duration and ends with an explicit stop, and inputs and teleports from
  outside the parcel grid are not sent (`lib.rs`, `pulse/mod.rs`).
- **A second device on the same wallet takes over; Pulse tells the old one.** Pulse ends the older
  session with `DuplicateSession` and the gatekeeper removes it from its island room; on
  `DuplicateSession` a player ends its island connection for good: the realm's rooms end in the
  identity-conflict state, which nothing retries, and a realm change starts them again, as it ends
  Pulse's terminal stop. A removal from the island room on its own stays a transient failure. The
  archipelago leaves the older socket open and sends it nothing more: it replaces, and tells with
  `Kicked`, only this device's own stale socket (same session key). `already_connected` is set in
  both cases, so it is only logged. A newer device that never reaches Pulse tells the older one
  nothing through Pulse (`archipelago.rs`, `pulse/plugin.rs`).
- **The scene-room request always signs as the explorer.** The engine's own gatekeeper requests
  carry `signer: dcl:explorer` and the comms-handshake intent; only fetches a scene makes sign as
  `decentraland-kernel-scene` (`lib.rs`, `restricted_actions`).
- **IPv6 when no IPv4 address resolves.** The native driver connects to the first IPv4 address and
  falls back to the first IPv6 one, on an IPv6 socket, only when there is none. unity-explorer
  fails without an IPv4 address, and the servers bind IPv4 by default.
- **One Pulse subject per wallet.** A newer join for a wallet replaces the subject it held: the
  avatar snaps to the newcomer, or leaves the older subject's realm when the newcomer joined in
  another. unity-explorer keeps the older subject and promotes it if the newer one leaves. Both
  servers evict a wallet's older session once the newer one authenticates, so the older subject
  is always a session already gone, and promoting it would show its last pose and ask for a
  resync the server never answers. One gap is accepted: the .NET server keeps the older session
  visible for up to 5 s after the eviction, so an observer that first sees both then can hear the
  older join last. The avatar then follows the dead session and leaves with it, and the live one
  shows again only once it re-enters that observer's view. dcl-one's server removes the older
  session before the newer one is visible, so it never happens there.
- **Pulse reconnect waits are jittered.** Every wait, from the 3 s after a drop to each backoff
  step and refusal floor, is scaled by a random factor between 0.8 and 1.2; unity-explorer's waits
  are exact. Clients that fail together, every client of a restarting server or many behind one
  address, would otherwise come back at the same instant. The servers hold at most 512 connections
  waiting to authenticate, 32 per address, so the excess is refused (codes 8 and 7), and the 10 s
  floor would send every refused client back together again. The Pulse server's documentation
  calls jitter mandatory for those codes.
- **Scene raycasts are capped only outside the scenes the player is in.** The system scene, every
  portable and the scenes the player stands in run all their raycasts every frame, with no cap;
  every other scene shares a tenth of the target frame (1.67 ms at 60 fps, 0.69 ms at 144),
  nearest scene first, and what does not fit waits for a later frame. unity-explorer instead caps
  the current scene at 3 ms and runs no other scene's raycasts. We differ because scenes drive
  frame-sensitive logic from ray results: `movement-scene`, the default avatar movement driver,
  runs its ground and wall checks on continuous `RS_AVATAR` rays, and for it a slower frame is
  better than a late answer. A share of the target frame, not a fixed time, keeps the cap the same
  part of the main thread at any frame rate. See [Interaction](interaction.md#scene-raycasts).

- **The player camera turns at this engine's look speed, through unity-explorer's easing.** Each
  zoom level eases its yaw and pitch as unity-explorer's axes do: the acceleration and
  deceleration times are its own, and the speed is kept per second, so a long frame turns by the
  motion it carried. In first person the pitch eases to 0.87 of its speed over the last tenth of
  its range, what unity-explorer's slowdown keeps at 60 fps. unity-explorer brakes the speed once a
  frame there, so it slows more the higher the frame rate; a fixed share slows alike at any. The
  third-person and drone pitches do not slow: unity-explorer's slow only while a frame moves their
  0 to 1 axis by more than Cinemachine's damping cutoff, which at 144 fps and above it never does.
  The mouse, the gamepad stick and the camera keys turn 0.005 radians per input unit after the
  sensitivity settings. unity-explorer's mouse gain, a tenth of a degree per unit, is not used:
  what one unit of mouse motion is in each client (raw device counts or accelerated points,
  physical or logical pixels, the web build's pointer-lock movement) has not been compared, so the
  same gain may not turn the same. One Pointer sensitivity setting scales both axes, where
  unity-explorer has a horizontal and a vertical slider. The Camera smoothing setting stays: Smoothed is unity-explorer's easing,
  Raw turns at once and Drunk keeps its heavy filter.
- **The camera's field of view does not widen while running.** unity-explorer adds up to 15
  degrees in first and third person while the avatar runs.
- **The zoom levels have no gamepad D-pad or stick binding.** unity-explorer steps the level with
  D-pad up and down and cycles it with the right stick pressed down. Here the D-pad is the scene's
  actions 1 and 3 and the right stick turns the camera, so the bumpers step the level, as they
  zoomed before, and the cycle is the V key only.
- **A tap of the walk key toggles walking.** unity-explorer walks only while the key is held. Here,
  on every platform, a tap of the walk key (left Ctrl, `IaWalk`; let go within 0.25 s, as a
  right-button tap toggles the camera lock) turns walking on until the next tap, and a hold walks
  while the key is down. The reason is the web: forward is W, and Ctrl+W closes the browser tab, so
  a player who taps Ctrl and then holds W never forms the chord. Scenes see the result as the key
  at their root: the engine reports `IaWalk` down to the scene roots when walking starts and up
  when it stops, so a scene's root events show it held while walking is toggled on. An entity's
  pointer events hear the key itself: its down and up go with the key, and a drag or drag lock that
  the press starts ends when the key is let go, not at the next tap. Unbinding the key stops
  walking toggled on. With two inputs bound, a hold lasts until the last is let go. The toggle
  reads the key where scenes do: while a HUD surface (a menu, photo mode) or a text field holds
  input, a tap toggles nothing and scenes hear nothing of it; walking toggled on before stays on.
  Photo mode's camera slows only while the key is held, so walking toggled on before photo mode
  does not keep the camera slow. Any short press toggles, including one that starts a chord meant
  for something else (Ctrl+wheel, Ctrl+click, Ctrl+Tab), and a press that starts in the world and
  ends under a HUD surface; nothing beyond the avatar's pace and `/movement_state` shows the state.
  Known limits of reporting the toggle as the key: the engine sends a scene's root input events
  only to the scenes around the player, so a scene the player enters while walking is toggled on
  does not see `IaWalk` held, and a scene left behind does not get its up. A scene that reads
  `IA_WALK` at its root as a button (its down events) sees a down only on every second tap. The
  SDK's `isPressed` takes the latest down or up from the scene's root and its entities together, so
  in a scene with an entity that listens for the up of `IA_WALK` (or of any button), the up of a
  tap reads the key let go while walking stays toggled on. The scene roots get the toggle's down
  and up whatever entity took the key, so in such a scene a hold's down and up each come twice,
  once at the root and once at the entity. The toggle alone does not remove the hazard: a tap of
  Ctrl to stop walking while W is held is still Ctrl+W. So on the web, while a bound Ctrl is held
  (a bound Cmd on macOS, where Cmd+W closes the tab and Ctrl+W closes nothing), the shell asks
  before the page goes (the browser's own dialog, whose words a page cannot change). A chord the
  browser keeps (close or open a tab or window, restore a tab, step through tabs) never reaches the
  page, so the HUD tells the player what happened from what the chord did: the shell asked and the
  player stayed (the shell tells the HUD as it asks), or the page was hidden or lost the focus with
  the bound modifier held. It says so once the player is back on the page. The question takes the
  focus, so after it the hold counts until the page sees the modifier let go or pressed anew (its
  keyup or keydown, or a key or mouse event without it). The notice follows the hold, not the
  chord. The shell asks however the page goes with the modifier held (Ctrl+W, a mouse close, a
  reload, Back) and cannot tell which, so after its question the notice names Ctrl+W as one of the
  modifier's shortcuts, not as the chord pressed; a focus loss with Ctrl held (another window
  clicked, Ctrl+Shift+Esc) gets the Ctrl+T one. In fullscreen (F11, Ctrl+Cmd+F on macOS) the
  browser keeps only its fullscreen keys, so those chords already reach the engine.
- **In fullscreen on the web, a single Escape does not leave fullscreen.** The browser leaves
  fullscreen on Escape before the page hears it. Here the shell locks the bound keys and Escape
  while the page is fullscreen (`navigator.keyboard.lock`, Chromium only), for every player in
  fullscreen whatever they bind, so that Escape reaches the engine as Cancel: a Cancel that frees a
  locked cursor, ends a scene text field's focus or closes a HUD surface (the debug panel too) does
  only that, and a Cancel with none of those to do leaves fullscreen. So from a locked cursor the
  first Escape frees it and the second leaves. Holding Escape, or pressing the fullscreen key (F11,
  Ctrl+Cmd+F on macOS), always leaves fullscreen. Escape is locked whatever Cancel is bound to, so
  with Cancel moved to another key, that key, the fullscreen key or a held Escape leaves
  fullscreen. A browser that refuses the list of bound keys gets Escape alone locked.
- **A scene camera transition takes at most 60 s.** A virtual camera's `defaultTransition` time,
  or the time its speed gives over the distance, is capped at 60 s; a time or speed of 0, a
  negative or a value that is not a finite number is instant. Unity applies neither. Without the
  cap an infinite or very long time kept the camera and its post-processing blend from ever
  reaching the virtual camera; a scene that wants a slower move animates the virtual camera's
  entity.
- **The Camera Zoom sensitivity setting scales photo mode only.** The player camera reads which
  way the wheel turned, not how far, so the setting has nothing to scale there.
- **Photo mode follows the engine's cursor convention.** unity-explorer's in-world camera has its
  own Lock/Unlock cursor actions. Here right-click toggles the lock as everywhere else, left-drag
  looks while the cursor is free (Unity's drag), and Escape closes photo mode. The gallery key (K,
  as in Unity) closes photo mode and opens the gallery, where Unity's K only closes it.
- **Photo mode's Shoot hint names the bound key, and Shoot refuses while busy.** unity-explorer
  prints a fixed `[SPACE BAR]` under Shoot; here the hint follows the `TakePhoto` binding and
  reads `SPACE BAR` only for the Space key, so a rebind shows the key that takes the photo.
  Unity keeps a Shoot click made during the capture effect and takes the photo when the effect
  ends; here the button keeps its look but ignores the click (`aria-disabled`), as the engine
  refuses a photo while one is in flight.
- **Left-drag camera: reticle at the centre, no per-frame cursor warp.** unity-explorer's
  left-button drag hides the cursor, shows its crosshair at the press point and warps the OS
  cursor back to the press point every frame. Here the drag holds the engine's `"camera"` cursor
  lock, as the right button does: the reticle is at the screen centre (both HUDs draw it there
  while locked), and the cursor is not moved each frame. A page cannot move the cursor, and
  Pointer Lock gives the same end state on web: the browser restores the pointer where the lock
  began. Natively, where the window confines the cursor instead of locking it, the cursor
  reappears where it drifted during the drag, not where the press was.
- **Left-drag camera: a drag that starts on a HUD panel or scene UI never turns the camera.**
  Whether a press may turn the camera is decided once, at the press: a press over UI or within
  10 px of a window edge stays an ordinary press for its whole hold, even if the drag then
  leaves the UI. unity-explorer checks every frame. UI refuses because scene UI content scrolls
  by dragging without reserving the pointer, so a drag on it must stay the scene's.
- **Left-drag camera: the release after a drag reaches no entity.** While the drag turns the
  camera nothing is hovered, scene UI included, up to and including the release, so `PetUp`
  after a drag goes to no entity. The cursor is still locked at the screen centre on that frame,
  and an entity under the reticle did not get the press. Natively the hidden cursor is only
  confined and keeps moving, so a scene UI button it ends over did not get the press either.
- **Left-drag camera follows the pointer binding, gamepad included.** The pan starts from the
  `IaPointer` action, not the left mouse button itself, so with the setting on, holding the
  pad's pointer button (LT) and moving the right stick turns the camera instead of moving the
  virtual cursor. unity-explorer's drag is fixed to the left mouse button. Following the action
  keeps the pan on whatever the player binds to the pointer, as every other pointer action is.
  On web a pad press gives the page no user activation, so the browser refuses the pointer
  lock; a pan pressed on the pad then turns the camera without it, and only a lock that was
  granted and then dropped ends it. A pan pressed with a mouse button or key still ends when
  the browser refuses the lock, as when Escape released it less than a second before.
- **Left-drag camera: no pan under any scene camera.** While a scene's camera is active the
  left drag never turns the camera, even when the scene allows manual rotation
  (`allow_manual_rotation`) and the right button still turns it there. The scene owns the view
  there, so the left button stays the scene's press.
- **Left-drag camera: a scene's drag capture wins.** When the press is captured by an entity that
  listens for `PetDrag` or `PetDragLocked`, the press never turns the camera: the scene asked
  for the drag. unity-explorer has no such capture. Drags that do not use `PetDrag` are taken
  over once the motion passes the start threshold, with the setting on: `PetDown` followed by
  reading `PrimaryPointerInfo` until `PetUp`, a global `isPressed` read with the pointer info,
  and drawing or box-select on empty ground. From then on `screen_coordinates` is the screen
  centre, `isPointerLocked` reads true, nothing is hovered and `PetUp` reaches no entity. As in
  unity-explorer. A scene opts out with a `PetDrag` or `PetDragLocked` listener on the collider
  that wins the press, including a large invisible collider for drags on empty ground.
- **Left-drag camera starts on motion since the press.** unity-explorer starts the pan when one
  frame's mouse motion exceeds 1 px, motion from before the press included. Here the pointer
  motion counts from the frame after the press and accumulates while the button is held, and
  the pan starts once the total exceeds 1. That motion is the pointer analog input, so it is
  scaled by the pointer sensitivity setting rather than measured in pixels. A still click stays
  a click, and a slow drag still starts at a high frame rate, where one frame's motion is tiny.
- **Photo mode has no gamepad toggle, and its pan is on the D-pad.** unity-explorer opens the
  in-world camera with the pad's East button and pans with the bumpers (and `dpad/y`). Here East
  is the scenes' secondary action and nothing is reserved outside photo mode, so a pad binding
  would open the camera from inside a scene's own action; the toggle is C, the rail's Camera
  button and `/photo_mode`, like the other HUD hotkeys. Inside photo mode the bumpers already zoom
  (the player camera's binding), so pan is D-pad up/down.
- **Photo mode is not feature-flagged.** unity-explorer gates the camera reel behind
  `alfa-camera-reel`; the Gallery already ships ungated here and photo mode does the same.
- **A photo's `screenRect` is sent and dropped.** Each visible person carries the rectangle they
  cover in the saved image, as unity-explorer computes it; the catalyst's camera-reel service parses
  the metadata into a struct without that field, so it is not stored. Kept for parity with the
  upstream service's clients.
- **The photo viewer (#2073).** Its layout and numbers follow unity-explorer's, with four
  differences. The info panel shows a loading view while a photo's details load; unity-explorer
  never shows one. The owner's name opens their passport; unity-explorer's owner button cannot be
  reached. A person's row is disabled for guests, because the
  profile store cannot tell a profile that is missing from one still loading, which is the case
  unity-explorer disables. Jump In treats a photo as taken in a World when the HUD's `worldOfRealm`
  accepts its realm, so hyphenated ENS names and Worlds-server realm URLs count, where
  unity-explorer's test is `^[a-zA-Z0-9.]+\.eth$` and sends those photos to a Genesis City parcel.
- **The Gallery's photo grid.** A thumbnail fills its cell, shows a 4px orange outline and a 16x41
  options button on hover, and the Gallery's scroller fades its top and bottom 50px beside a 14px
  white handle, as unity-explorer's do. Three differences are kept. Keyboard focus draws the same
  outline and shows the options button, since every HUD control is reachable from the keyboard;
  unity-explorer's thumbnails answer the pointer only. The options menu's icons are 20px, the icon
  slot of the shared menu, where unity-explorer's are 22px. Selecting several photos to download or
  delete, and RETRY for a page that failed to load, exist only here.
- **The Gallery's header and empty state.** The band, the storage meter, the storage-full mark and
  the empty state follow unity-explorer's layout, with four differences. The storage-full text
  names the account's own count and limit (`500/500` for a full account limited to 500, `612/500`
  after a limit was lowered), where unity-explorer always writes `500/500`. Its tip has no pointer towards the mark. The
  word "camera" in the empty state is emphasised text and no control: unity-explorer lays a button
  over it that does nothing. The bar's fill is the design system's ruby-to-yellow gradient, a
  shade apart from unity-explorer's.
- **Where the camera reel's notices show.** Over the Gallery's header band and over the opened
  photo, as in unity-explorer, and the opened photo's info panel opens as it was last left. Three
  differences. A notice that is up while the info panel slides stays where it was shown;
  unity-explorer's moves with the photo. The notices of the lobby's Gallery, of the passport's
  Photos tab, of anything shown while a passport or a dialog is over the Gallery or the opened
  photo, and of anything shown after the Gallery closes join the HUD's stack at the top of the
  screen, since those surfaces have no band of their own. The delete and download notices of a
  selection are notices of their own, which unity-explorer has none of: with another notice on
  their row they stack under it.
- **The third-person and drone cameras collide with scene geometry.** Each is pulled in front of
  the scene colliders on both `CL_PHYSICS` and `CL_POINTER` and of the terrain, with unity-explorer's
  camera radius, distances and easing times. The layer rule is unity-explorer's, kept so a scene
  behaves the same in both clients: a physics-only collider, often an invisible wall, lets the
  camera through, where the avatar and the photo camera stop at any `CL_PHYSICS` collider. A
  collider stops the camera only inside the space its scene is drawn in. The shoulder offset
  moves the pivot before the collision and eases (0.2 s in, 0.5 s out, never past the centre),
  where unity-explorer shifts the camera after the collision and shortens the shift at once,
  which jumped the camera sideways as a wall came in range and most of all in corners.
- **A mesh that holds a camera obstacle does not fade; everything else between the camera and
  the player does.** While camera collisions are on, a scene mesh whose own entity holds a
  collider on both `CL_PHYSICS` and `CL_POINTER` is drawn opaque: the camera stops in front of
  it. Every other scene mesh, the grass and avatars fade in the cone between the camera and the
  player, because the camera passes through them and they would hide the player. That includes
  a mesh whose collider is off for the player (an item attached to an avatar, anything under
  the scene's player or camera entity) and a glTF wall whose collider is a separate `_collider`
  node: the wall drawn is another mesh with no collider, so it still fades where it comes near
  the line of sight. With `/camera_collisions false` nothing is exempt. The fade is the cone
  alone. Scene meshes near the camera used to fade across the whole screen as well, for a
  camera that passed into geometry; it now stops in front of obstacles, so that fade only made
  nearby meshes it does not enter see-through, and is gone for every mesh, with collisions on
  or off.
- **The photo camera stops at scene geometry instead of sliding.** unity-explorer moves a capsule
  character controller, which slides along walls; here the move is swept and refused whole when
  the camera's sphere would cross a scene collider. A collider the camera starts inside (the player
  camera passes through physics-only colliders, so photo mode can open in one) does not block it,
  so it can leave.
- **No camera-to-player dither in photo mode.** unity-explorer keeps fading what stands between the
  camera and the avatar; here the fade showed in the photos, so the dither depth is zero while the
  mode is on and the player camera's depth comes back when it closes.
- **The photo camera looks through the player camera's settings.** unity-explorer turns it by a
  rotation speed times the frame time, which depends on the frame rate and ignores the sensitivity
  setting; here the pointer delta goes through the Pointer sensitivity and Camera smoothing
  settings and turns at the player camera's look speed scaled by 0.17, which matches the Unity
  feel at 60 fps. Smoothed is the light filter here, not the player camera's axis easing.
- **The photo camera's wheel zoom is per line, and a held zoom button zooms per second.**
  unity-explorer scales the scroll delta by 50 everywhere but macOS, per frame; here a wheel line
  (16 pixels of a trackpad's scroll, on every platform including web) zooms as Unity's 60 fps frame
  would, and a held bumper zooms at Unity's per-second rate, so neither depends on the frame rate.
- **What a scene is doing to the player is listed with its permissions.** A held camera, a
  hidden avatar or passport and changed movement all happen under a permission that allows by
  default, so nothing asks. The permissions popover lists them under "In force now" for the
  scene the player stands in, and each row opens that scene's rule, so the player can refuse
  it there. There is no separate restrictions list.
  - The engine reports a start and an end on the permission-used stream (`inForce`), read
    from the effect itself, not from the grant: a granted camera permission with no camera
    held lists nothing. A stream that attaches is sent everything in force.
  - Each effect is reported under the scene that causes it, recorded where it is applied
    (`PrimaryCamera.scene_override_owner`, `PlayerModifiers.hide_scenes` and
    `locomotion_scenes`), so the row's rule is the one that controls it. A hidden nametag
    counts like a hidden avatar or passport.
  - Movement is listed only while a setting or a block is on: an area with nothing set, or an
    input modifier whose flags are all off, lists nothing.
  - A row opens a stored rule, never "This visit": that answer forgets the rules of every
    level and would not end what the scene is doing.
  - The popover lists the scene the player stands in. What a portable experience or a
    neighbouring scene's area does to the player is reported under that scene and is not
    shown there; `/permissions_in_force` has it.
  - A rule changed from the row applies from the next visit to the scene.
- **Smart wearable permissions are asked on use, not at equip.** unity-explorer asks once, when a
  smart wearable is equipped (or at login for one already worn), to allow the permissions its
  `requiredPermissions` declares, and refuses what it did not declare. Here a smart wearable is a
  portable like any other: each restricted action goes through the stored rules and the per-use
  prompt, which shows what is being done (the URL to open, the realm to change to). So
  `requiredPermissions` is ignored, and nothing is asked before the scene starts. `fetch`
  and WebSocket go through the same path per use on both platforms, and are allowed unless
  the player has stored another rule. The exception is a web page opened with `sceneJs`,
  which runs scenes in the worker's own engine and asks for neither. On web, WebSocket
  handshakes use the browser's WebSocket transport. The sandbox's Content Security Policy
  blocks module loads.
- **`portableExperiences: disabled` pauses every listed portable.** unity-explorer unloads smart
  wearables while the player stands in a scene that disables portable experiences and loads them
  again on leaving. Here every portable the player can see (not startup ones, not the HUD's scene)
  is paused through `RendererSceneContext.blocked` and its UI is hidden, so it keeps its state
  across the crossing and nothing has to remember a portable that is not running.

- **Donate is on `/play` only, and for web3 sign-ins only.** unity-explorer offers it to any
  signed-in player through its wallet. Here only the Sites `/play` web shell holds a wallet that can
  sign a transfer, so the Explorer's own HUD shows no Donate. MANA is shown to web3 wallet
  sign-ins only (AGENTS.md), so an in-app (managed) sign-in sees no Donate either, and the shell
  refuses one that asks. See [the ADR](../../../../docs/adr/2026-11-12-play-shell-signs-tips.md).
- **The Donate panel is drawn by the web shell, over the app.** The amount is confirmed where the
  wallet is, and the shell resolves the creator itself; the HUD names the place only.
- **An unclear tip outcome is shown as processing, with no Try again.** unity-explorer's error
  view always offers Try again. Here a failure that may have reached the chain (the relay's answer
  lost or a 5xx after signing, a transaction not yet mined) shows the tip as processing and watches
  it; Try again appears only after a clear failure (the wallet declined, nothing was signed, the
  transaction reverted), so a player never tips twice. A tip still unconfirmed after 30 minutes
  stays "still being processed" with no retry, and opening Donate again shows it until it settles.
  There is no fallback to a transaction from the wallet: the relay's refusal fails the tip, and
  trying again signs the same nonce (pinned), so at most one can land; once that nonce is used, the
  next send signs nothing and watches the failed attempts until one is seen mined.
- **The MANA price comes from the deployment.** unity-explorer reads the MANA/USD rate from
  CoinGecko; the panel reads the catalyst's price service (`/price/api/v3/simple/price`), which
  answers in the same shape.
- **The shell reads the creator from the deployed scene, and offers no tip to oneself.** The tip
  goes to the wallet the scene names as `creator`, as in unity-explorer, and a scene that names
  none has no Donate. unity-explorer takes that address from the places service; here the shell
  reads the scene's own metadata from the node's content routes, because this places service
  fills `creator_address` with the deployer or the World's owner for every place. A World picked
  on the map shows Donate only when all of its scenes name the same creator. unity-explorer also
  offers Donate to the creator in their own scene; here it is hidden and refused.
- **Donate's buttons.** The minimap's uses unity-explorer's tip icon, beside the collapse button;
  the map's place panel has it in its row of actions, between Home and Share, as there. The fourth
  amount choice reads OTHER, and the minimum reads "Tips must be ≥ 1 MANA".
- **Gifting is on `/play` only, for web3 and managed sign-ins, never a guest.** As with Donate, only
  the Sites `/play` web shell holds a wallet that can sign the transfer, so the Explorer's own HUD
  offers no Gift; it still shows the gift-received popup, which signs nothing. Both wallet kinds
  sign the gasless meta-transaction, so both may gift; a guest can't, as in the Shop. See
  [the ADR](../../../../docs/adr/2026-11-16-play-shell-signs-gifts.md).
- **The shell asks for a second confirmation.** unity-explorer's picker SEND GIFT starts the
  transfer. Here it opens the shell's "Send Gift to" step (the item and the recipient's name and
  address as the shell read them, SEND GIFT and CANCEL), and only that press signs: an email or
  social account's wallet signs with no prompt, so the app frame alone must not be able to move
  items. The shell also re-reads the token's owner on chain, checks the collection is the
  marketplace index's on the build's chain and that the recipient is another account, and signs
  nothing else (the guard). Closing it before the wallet signs cancels the gift.
- **"Gift Sent" shows once the relay takes it.** As in unity-explorer. A token moves only once,
  so a gift can't be sent twice; an answer lost on the way is settled by the token's owner, and
  TRY AGAIN after a refusal signs the same nonce. There is no fallback to a transaction from the
  wallet.
- **Ethereum items are listed, and refused on SEND.** unity-explorer lists every on-chain item
  and its transfer of a `collections-v1` item can't succeed; here the picker lists them too and
  SEND shows "Cannot send this item as a gift because it's not a transferable NFT.", since the
  relay serves Polygon only.
- **Pending gifts are kept by the shell, per account, for a week.** unity-explorer keeps them in
  its player preferences. The app frame has no storage here, so the shell keeps them; the picker
  hides a token only while the owned catalog still lists it with the `transferredAt` it had when
  sent.
- **The slow-transfer link opens `/shop`'s Activity page.** unity-explorer links the Marketplace's
  activity; here the Shop's Activity page is that page.
- **The menus on another player share one surface and head.** The profile card, the community
  member menu and the passport's options draw unity-explorer's user menu
  (`d9096c099187f170538490b1c661c16486bfd453`): 250px wide with no rim (the member menu keeps
  its 1px rim, as there), the head (the 60px picture, the name, the wallet, the friendship
  button), and the card's rows in its order: Mention, View Profile, Chat, Call, Hush or Hear,
  Gift, Jump to Location, Invite to Community, then Report and Block past a separator. The
  differences:
  - unity-explorer blends in linear light, so its translucent whites are restated for the
    browser: its white 5% separator is white 20% here, its white 30% tag and wallet white 50%
    and its white 10% copy icons white 30%.
  - The friendship button is the shared `FriendCTA`: a 2px ring that turns the primary colour
    under the pointer and a 700 label, where unity-explorer draws 1px, pure red and 600.
  - A copied name or wallet says so in its own line; unity-explorer shows a notice over the
    menu.
  - The list Invite to Community opens keeps the default menu surface.
  - The head shows no DCL Foundation mark: the card's data does not say whose wallet is official.
  - Which rows each list's menu offers is unchanged (a request's: View Profile, Block, Report;
    a blocked user's: View Profile), and so is where the menu opens.
- **Where Gift is offered.** The profile card of chat names, nametags and the friend row (after
  Hush or Hear), the community member menu (after Call; greyed for a blocked member either way),
  and another player's passport options (before Block; the picker replaces the passport). The
  voice-stream panel's menu has none, as in unity-explorer. As there, a guest recipient is offered
  Gift too. A picker error is a toast and the
  picker stays open; unity-explorer closes its picker on SEND before it can show the error.
- **A gift is reported as sent when it is confirmed in the shell.** The four gift events
  (`sent_gift`, `successful_gift`, `failed_gift`, `canceled_gift`) carry unity-explorer's
  properties. unity-explorer reports `sent_gift` as its transfer view opens from the picker; here
  the shell's confirm step comes first, so `sent_gift` goes out on SEND GIFT there, and again on
  each TRY AGAIN the player confirms. Closing on the confirm step reports nothing, since no
  transfer started; closing before the wallet signed reports `canceled_gift`. The shell cannot
  reach analytics, so it tells the HUD how each transfer went and the HUD reports it. The sent and
  received popups play unity-explorer's gift sound, and the gift toast its own.
- **The HUD's controls sound by what they are, not one by one.** A rule on the HUD's root
  (`library/ui/apps/hud/features/sound/uiSounds.ts`) gives every button a highlight and a press,
  a button named "Close…" or "Dismiss…" the softer press, a tab its own press, a switch its on
  and off, a menu's button the menu opening and a slider its step; unity-explorer assigns a clip
  to each control. The clips, volumes and pitch ranges are unity-explorer's. The differences:
  - Every control sounds once. unity-explorer leaves some silent (the camera reel's buttons) and
    plays some twice (the profile widget in its menu, which carries two sounding components).
  - One press clip serves the generic press and the tab's: unity-explorer's two are the same
    sound in two sample formats. The tab's has no pitch variation, as there.
  - An emote slot highlights with the buttons' pitch range (0.05); unity-explorer gives it 0.069.
  - A slider step repeats at most every 100 ms, so a fast drag does not restart the clip on
    every value; unity-explorer has no floor.
  - A menu's toggle row or a dropdown option taken from the keyboard is silent: no click reaches
    the rule. A button pressed from the keyboard sounds.
  - The sign-in screens are silent until the bridge scene, which plays the clips, is running.
  - The full-screen pages share one opening and one closing sound, from the first page opening
    to the last closing; going between pages is the page list's tab press alone.
  - The debug panel's controls and the scene editor's are silent.
  - A double click that puts an item on presses the card twice before the item sounds;
    unity-explorer's second click plays the equip clip alone. Selecting an emote slot presses
    as a button; unity-explorer plays the equip clip there.
  - The map's click sounds on a marker and on a click that picks a parcel; unity-explorer plays
    it on every click on the map. The zoom buttons highlight as buttons.
  - A search field sounds as its text changes, at most every 100 ms. unity-explorer plays the
    same clip as the field takes the focus, on Enter and on its clear button; here the first
    two are silent and the clear button presses as a button.
  - A notification's toast sounds as it shows, a friend request, an accepted one, a badge, a
    completed Credits goal and a gift each with unity-explorer's clip. Friends coming online
    within 100 ms of each other sound once.
  - Not ported: the backpack's own highlight and press clips for its items and slots (they
    sound as buttons), and its outfit save and delete clips.
- **The emotes wheel opens as B is pressed, and its digits are the quick emotes' bindings.**
  unity-explorer toggles the wheel as B is released, and B held with a digit plays that slot
  without showing it. Here B held with a digit opens the wheel and the digit plays from it, so
  the wheel shows for that moment. A slot's number is the engine's quick emote, bound by default
  to the numpad key and the top-row digit and rebindable like any action, where unity-explorer
  fixes the digits. The digits 1 to 4 are also scene actions 3 to 6: a quick emote plays only
  while the wheel is open, and a scene gets neither the press nor the release of a key pressed
  on the open wheel, so Settings shows no conflict for those four default pairs. A quick emote
  on any other scene action's input is marked as a conflict, and a saved table whose digit the
  player gave to another action keeps it. The engine learns that the wheel is open from the HUD,
  about a frame after the wheel shows: one of the digits 1 to 4 pressed in that gap plays its
  emote and also reaches the scene as its action, press and release. The wheel's centre button
  covers the whole hole and lightens under the pointer, with no highlight sound, where
  unity-explorer's is smaller and shows nothing, and a slot that holds no emote neither
  highlights nor sounds, where unity-explorer's does.
- **The gift tile's corner glyph is the generic one.** The shell's "Preparing Gift for" tile shows
  the marketplace index's item category (wearable or emote), not the item's own.
- **The Credits balance shows on `/play` only, and not for a guest.** The lobby's top bar and the
  rail's Shop panel show the account's Credits in full (`1250`); the Shop's header shows the same
  balance shortened (`1.25K`). The balance is read
  signed as the account, which only the Sites `/play` web shell can do, so the Explorer's own HUD
  shows none. unity-explorer shows the balance to a guest too and answers a press with its
  upgrade-account prompt; here a guest has no balance to read, and the amount is left out.
- **Buy Credits is the web shell's dialog, on `/play` only.** BUY CREDITS in the rail's Shop
  panel, the lobby's Credits, the Shop's Credits pill and the purchase dialog's "Buy credits" open
  it: the packs, the payment page in another tab, then the Credits once the order is granted. The
  pack order is signed with the login, which only the Sites `/play` web shell holds; no wallet
  signs, so any account that is not a guest can buy. Elsewhere, and for a guest, BUY CREDITS opens
  the web Shop's credits page. The order is watched as unity-explorer watches it (every 1.5 s for
  a minute, then every 10 s for ten more), and closing the dialog stops nothing: a payment made
  after is still granted, and the balance is read again. Two differences: an unknown pack says to
  reload the page, not to restart the client, and an order the watch never saw paid says no
  payment was seen yet, where unity-explorer keeps its waiting step. The signed-in HUD reports
  aggregate top-up stages from the shell through the consent-gated engine. A poll timeout
  leaves the outcome unknown. A grant requires provider evidence. Closing the waiting dialog
  records a background handoff, and a later confirmed grant can still count. See the
  [Explorer analytics event map](../../source/crates/analytics/parity.md).
- **The Shop's header shows MANA only to a buyer who can pay in it.** Beside the Credits, the
  header shows the MANA the buyer holds on the chain the Shop settles on, to two decimals and
  never rounded up, and none under 0.01 MANA or when the read fails, as unity-explorer's does.
  It follows the one rule for MANA here (a web3 wallet sign-in with `shop-mana-in-world` on),
  so an in-app (managed) sign-in sees no MANA balance, where unity-explorer shows it to any
  account while its MANA payments are on.
- **Media reopens on the web.** The web backend keeps unity-explorer's counts and delays: a
  failed URL source is reopened up to 5 times, 2, 4, 8, 16 and 32 s after each failure, the count
  restarts when the scene changes the source, and a source that gave up stays failed until the
  source changes. It differs in five ways:
  - *States between reopens.* unity-explorer reports `VsError` after every failed attempt; here a
    scheduled reopen reports `VsLoading`, so `VsError` means the source gave up or is failed and
    paused.
  - *Failures during playback.* unity-explorer reopens only a source that failed to open; here an
    element error at any time starts the schedule, and a live stream that ends (its feed dropped)
    counts as a failure rather than a normal end, so a stream whose feed drops reconnects without a
    scene reload. A reopened source that is not live resumes where it failed, or where the scene
    seeked meanwhile.
  - *Count restart.* unity-explorer clears the count as soon as a reopen opens; here it restarts
    only after 5 s of playback since the last failure, so a source that keeps failing at the same
    point gives up.
  - *Pause.* unity-explorer reopens a failed source whether or not it plays; here a failed source is
    reopened only while the scene plays it, so a paused screen requests nothing. A failure while
    paused, or before the scene first plays the source, counts and reports `VsError`. The next play
    reports `VsLoading` and reopens once the current delay has passed since the failure, so toggling
    playback never reopens faster than the schedule, and a pause keeps the count. A pause during a
    loading reopen lets it load, as a paused first open does. A live stream resumes at its live
    edge, not at a saved position.
  - *The screen.* unity-explorer renders black whenever a player is in `VsError` or `VsNone`; here
    the image turns black when the source gives up or a non-looping source ends, and keeps the
    last frame while a reopen is pending, so a short drop shows no black flash; the failed source
    is detached meanwhile. A non-looping source that ends reports `VsNone`, as in unity-explorer.
    A source the scene clears (an empty `src`, such as the Admin Toolkit's Deactivate) shows black
    at once on native and web, whatever played before.

  Native (FFmpeg) has no reopen: its first error ends playback. A non-looping source that ends
  there reports `VsPaused` and keeps its last frame, where the web reports `VsNone` and clears it.
- **The map's markers are HUD elements, not a rendered scene.** unity-explorer draws its map and
  markers with a camera into a texture; here the atlas and every marker are elements of the HUD
  page, placed from the map camera's position and zoom. The seven zoom levels, the marker sizes at
  each, the clustering grid, the draw order and the hover and appear timings are the same. Culling
  and pooling have no counterpart, and a click goes to the topmost marker under the pointer.
  The sea around the city is one image, rendered once from unity-explorer's sea shader and placed
  under the satellite map like its tiles; its water stands still, where unity-explorer animates
  it every frame. Nothing on the map is drawn per frame.
- **The minimap draws the full map's layers.** As unity-explorer's, it shows live events,
  points of interest, other players, the home pin and the route, and the full map's Layers panel
  switches them on both, from one read the two maps share; the minimap has no category pins or
  markers setting of its own. A destination's pin stands on the minimap's edge in its direction,
  as unity-explorer's. unity-explorer's minimap doesn't zoom and moves the pin to the edge past a
  fixed distance (about eight parcels); this one zooms, so the pin moves to the edge exactly when
  the destination leaves the visible map. It is the full map's destination pin, and the minimap
  being square, it runs along the square's edge rather than a circle. Scene map pins are on
  both (below). The header's heart marks the place the player stands in as a favourite; in
  a World, the World's scene there.
- **Scene map pins come only from portable experiences.** The engine reads `MapPin` only from
  scenes running as a portable (from the launch option or console, spawned by a scene, or a smart
  wearable's) whose scene.json also declares `isPortableExperience: true`, and streams them to the
  HUD (`getMapPinsStream`); every other scene's pins are ignored, and no flag turns them on for
  other scenes. unity-explorer reads them from any scene that declares `isPortableExperience:
  true`, however it was loaded, and from every scene under `alfa-map-pins`; here a parcel scene or
  World that declares it can't put pins on its visitors' maps. The Layers panel's Quest Mini-Games
  switch (on by default, for the session) shows or hides them on the full map and the minimap. A
  pin stands on the centre of its parcel, its position rounded halves to even; it is never
  clustered, its title and description are not drawn, and a click opens the place panel for its
  parcel. It always shows the default quest pin: the pin's texture is not read, so a scene can't
  make the HUD request a host of its choosing. unity-explorer loads the scene's own icon only
  under `alfa-map-pins-custom-icons`, and otherwise always shows its default pin. The title is cut
  to 100 characters. The pin doesn't pulse.
  The global portable experiences run as unity-explorer's do: once the session's flags are read,
  the worlds `alfa-global-portable-experiences` lists (its `csv-variant` payload's first row; today
  the quests' `globalpx.dcl.eth`) join the startup portables beside the movement controller. Only
  world names are taken from the payload, never a url. They join a session that names no portables
  of its own (`--portables` / `?portables=` keep to their list), and not the scene editor or a
  preview, so no quest runs or pins the map while building a scene, nor tests or the autopilot.
  Unlike the other startup portables they load beside the world rather than ahead of it, as
  unity-explorer starts them without waiting, and they are left out of the page's `?portables=`,
  so a reload follows the flag again. A flag that is off or unreadable runs none;
  `?ff=-alfa-global-portable-experiences` turns them off for one session.
- **Arrival is checked on every position report.** unity-explorer checks the route only after
  the player's squared distance from the map's origin has changed by 300 map units, which can
  skip the arrival spot when the player stops on it or reaches it sideways, so the route never
  ends. The arrival rule itself is the same: within about 5.6 m of the destination parcel's
  centre, then "You have arrived to your destination" and the pin goes.
- **Home belongs to the account, and can be taken back.** As in unity-explorer, the engine keeps
  one home per wallet address in its config, and Set as Home on the place that is home (the place
  panel's and the place detail's buttons, the minimap's switch) takes it back. An account with
  no home has no home pin and no Set as Home on, and starts on parcel 0,0 of the default realm.
  Before sign-in the home is the stored sign-in's account's, else the last account's. A home an
  install kept before homes were per account goes to the first account that signs in. A guest
  with no account (a scene preview's `?guest=1`, `/login_guest`) has a new address each session,
  so it is no account here: it reads the home that applies before sign-in, is not offered Set as
  Home, and neither takes nor writes a home. A guest account signs in and keeps its home like any
  other account.
- **Jump back to Genesis City lands on the home parcel, else on 0,0.** The minimap's button in a
  World travels to the default realm naming a parcel: the account's home when it is in Genesis
  City, Genesis Plaza otherwise; `/goto genesis` always names 0,0. A realm change that names no
  parcel keeps the player's parcel, clamped to the new realm's map, which from a World is a parcel
  of that World's grid. unity-explorer lands the button on its start parcel, read once at launch
  (a launch position, the home parcel, or `alfa-genesis-spawn-parcel`); here the home is read when
  the button is pressed, so a home set during the session counts.
- **Home is set from the map's place panel, the place detail and the minimap's menu.** The place
  detail, opened from the lobby's cards and the Places page, saves the place's base parcel (a
  World, its name) and offers start and exit navigation for a Genesis City place; a Jump in there
  that goes ahead ends a route to that place, as the map's does. unity-explorer also sets home from
  Places cards, which have no such control here. The minimap's menu is unity-explorer's: Set
  as Home, Copy Link and Reload Scene, then this HUD's own Minimap settings. As unity-explorer's,
  the minimap saves the parcel the player stands on, where the place panel saves the place's base
  parcel (a road's, the picked one), and it compares a World's name without case where the place
  panel compares it exactly. A World's copied link names the World and the parcel and carries the
  sharer's address, as unity-explorer's.
- **The map fixes what the upstream panel leaves broken.** Search results carry their LIVE badge
  (upstream keys the lookup by a malformed parcel, so none shows); "remind me" on an event row
  starts from the player's saved interest and keeps working after the list is rebuilt; a like or
  a dislike refreshes the rating shown; a like, a favourite or an interest the service refuses
  goes back to what it was; a place without photos says so; closing the map forgets the whole
  back history; "Link copied!" is a toast of its own instead of replacing the worlds warning's
  text; and the text of a post on X and of a calendar entry is url-encoded.
- **Escape in the map's search field clears it first.** The next press leaves the field and the
  one after closes the map, as on the HUD's other pages.
- **Events page: JUMP IN closes the page and the event detail.** unity-explorer leaves both open
  while the player travels. Here a jump reconnects the realm under the loading screen, and every
  other page closes on a jump, so Events does too.
- **Events page: its links carry the HUD's `utm_source`.** unity-explorer tags them
  `utm_source=explorer`; here they carry `bevy-web-client` or `bevy-desktop-client` like every
  other link out, and keep `utm_campaign=discover`. Event names and descriptions are URL-encoded
  in the share and calendar links, and so are the world, the referrer and the event id in the
  jump and event links; unity-explorer leaves all of them raw.
- **Events page: JUMP IN travels to a world only by its name.** The events service takes any
  text as an event's `server`, and the engine reads anything but a world name as a realm's
  address. unity-explorer builds the worlds server's address from it; here a `server` that is
  not a `.eth` name does not travel, and a toast says the world cannot be reached.
- **Events page: the calendar never steps before today.** unity-explorer steps back by the days
  shown and locks the arrow only on today itself, so after the highlighted events come or go,
  or past midnight, it reaches earlier days. Here a step back stops at today.
- **Events page: a recurrent date's offset keeps its minutes.** unity-explorer writes whole
  hours, `(UTC+5)` in a `+5:30` zone; here it reads `(UTC+5:30)`.
- **Events page: a failed read shows an error with Retry.** unity-explorer shows a toast and
  leaves the loading placeholders up. A read the bridge has not answered in 10 seconds counts as
  failed (the limit `library/explorer-core/lib/shell.ts` gives a request); an answer that arrives later still shows,
  and so does a reminder the service confirms late.
- **Events page: one copy of an event.** unity-explorer changes the reminder on the card's own
  copy, so a card scrolled out and back shows the old state; its day view's card buttons are not
  wired, and its banner is drawn before the friends list arrives. Here the calendar, the day
  view, the banner and the detail read one event, every card's buttons act, and friends show
  when they arrive.
- **Events page: analytics.** unity-explorer reports `event_card_clicked` from calendar cards
  only and nothing for an open from the sidebar; here a day view's cards report it too, and the
  sidebar reports `events_section_opened` with `source: sidebar`.
- **Place detail analytics.** The HUD emits `place_set_as_home` after dispatching a valid pin
  request. This count includes requests the engine subsequently refuses. Use the engine's
  `home_position_set` to count confirmed changes to the signed-in account's saved pin from either
  the place detail or the map. `place_navigation_started` counts navigation to a resolved parcel.
- **Events page: no "error loading friends" or "My Communities" toast.** The friends list and
  the member-of list reach the HUD as snapshots with no failure signal, so there is nothing to
  report; cards show friends and community marks once the lists are there.
- **Events page: shapes are CSS, icons are unity-explorer's.** Its rounded containers, outlines
  and gradients are nine-slice sprites there; drawn as masks at the HUD's fractional scale they
  show seams between the slices, so here they are radii, borders and gradients with the sprites'
  colours. The canvas scales by the smaller of width and height, as every menu page does, where
  unity-explorer's scales by width.
- **The ground, sand and cliff textures** are unity-explorer's own files, and differ in how they
  reach the GPU.
  - They ship as JPEG (colour) and PNG (splat, cliff normal) at 1024 by 1024, the ground texture
    scaled down from Unity's 2048, and the engine builds their mip chains on the CPU as each
    loads (box filter, colour averaged in linear light, normals renormalised). KTX2 with prebuilt
    mips is the intended format; its encoder was not available when they were added. Until then
    they sit uncompressed on the GPU (RGBA8 with mips, about 28 MB for the five), where Unity's
    import compresses them.
  - Until a texture has loaded, and for good if it fails to decode, its one-texel stand-in is
    drawn: the ground flat green, the rock grey. Unity has no such state; its textures ship in
    the build.
- **Grass, flowers and reeds** are placed by unity-explorer's scatter rules (its hash, its 16 by
  16 jittered grid of 256 grass instances a parcel, 16 flowers of each of two kinds where the
  ground is not sandy, 16 reeds shared out over the sandy 4 m cells), its 256-parcel limit and
  its wind and fade values, and differ in these ways.
  - The meshes and the grass mask are built in code, and the wind and colour shader is written
    from the meaning of the material's values: Unity's grass and flower meshes, textures and
    shader come from commercial packages that cannot be redistributed. A grass instance is built
    as Unity's grass card, two crossed quads (0.64 m wide, 0.27 m tall at scale 1) cut out at 0.5
    by a mask of grass blades, with a mask drawn in code where Unity has a texture. A flower is a
    stem under a five-petal daisy or a four-petal bell, a reed a stem, a leaf and a seed head.
  - The scatter runs on the CPU once per parcel, and each parcel draws one mesh of its blades and
    one of its flowers and reeds, where Unity scatters every frame on the GPU and draws
    instanced. The vertex shader stands each instance on the terrain, so a change of
    heights rebuilds nothing. Reeds take the sandy cells in cell order, where Unity's GPU threads
    list them in whatever order they run, so here a parcel's reeds are the same every time.
  - The bevy-only grass density setting stays: High is Unity's density, Mid and Low thin the
    grid to 128 and 64 instances a parcel (flowers and reeds in proportion) by an ordered
    dither, and Off grows nothing.
  - Grass grows on the parcels whose square comes within the reach of the player, the nearest
    256, where Unity takes those in the camera's view out to 180 m. The reach is the 100 m the
    instances fade out by, measured to the nearest point of a parcel's square, and a parcel is
    drawn while its centre is within 100 m plus half its diagonal, so no parcel is built that is
    never drawn.
    Only parcels the realm has confirmed empty and that lie inside the coast carry grass.
  - Instances stand upright, where Unity tilts each to the terrain's normal. They are lit as
    the slope they stand on: with the ground material's surface values and the normal of the
    terrain across 4 m to each side of their root (four more height samples per vertex), so a
    tuft takes the light of its hillside. The ground's own normal, which Unity's scatter reads
    1 m to each side, turns so much from one metre to the next that tufts lit by it stood out
    from their neighbours as light and dark patches; over 4 m the bumps average out and the
    tufts of a patch share their light, at the price of not following each bump's shading.
    That light is worked out as if the camera looked straight down the slope's normal, so a
    tuft looks the same from every angle, as Unity's does with its highlights off: bevy's
    diffuse light and highlight both change with the view, which showed as a sheen coming and
    going as the camera turned. The ground keeps bevy's view-dependent light, so seen low it
    can differ from the grass on it.
  - A grass instance takes the colour Unity's scatter gives it: the ground and sand textures
    under the splat's weights, all three read under its root at the splat's 1024 m tiling, so
    the colour changes over metres and the tufts of a patch share it. A tuft is that colour from
    root to tip, as Unity draws it: the material's darkening, vertex darkening and colour-map
    height are not carried (they act through the package's shader, on its meshes' vertex data),
    and its hue variation is switched off. Unity's grass material has specular highlights and
    environment reflections switched off; here the grass keeps the ground's surface, whatever
    that reflects, so that it never differs from the ground. Flowers and reeds blend toward
    that colour by 0.241 over their lowest 0.178.
  - Flowers and reeds use the grass material's wind; the flower material's own wind values act
    through the package's shader, whose meaning is not known here.
  - Until the splat and both ground textures have loaded, and for good if one fails, no flowers
    or reeds grow: their one-texel stand-ins would read as sand everywhere and grow reeds on
    every parcel. Unity's textures ship in the build.
  - Instances fade out between 50 and 100 m by shrinking toward their roots, so the fade needs
    no blending, and a parcel more than 100 m plus half its diagonal from the camera is not
    drawn. Nothing casts shadows, as in Unity; the grass, like the ground, receives the softened
    sun shadows of the scene materials.
- **Bevy's procedural cliffs stay and take Unity's cliff rock texture.** Unity places cliff
  prefabs along the terrain bounds; the procedural cliff keeps its shape and has no uvs, so the
  rock texture (Unity's cliff material: its colour and normal map, its moss colour on upward
  faces and its smoothness) is projected along the three world axes, at the texel density of
  Unity's cliff mesh (17.08 m per repeat). The rock's per-facet grey tint is gone; the sand
  below keeps bevy's colour and shore effects rather than Unity's beach material.
- **Jump to Location closes the passport once it has somewhere to go.** unity-explorer's passport
  closes when its header button is clicked, whatever the jump finds, and stays open after the same
  entry of its options menu; here both close it once the friend's parcel or World is
  known, as a photo's teleport does. A friend found nowhere leaves it open, and
  nothing is shown, as there. The profile card offers the jump after Gift, where
  unity-explorer's user menu has it.
- **The passport offers no Call to a blocked user.** unity-explorer's passport shows Call
  whatever the block state; here Call follows Chat, hidden for a user you blocked and for one who
  blocked you.
- **The passport's live avatar stays inside its column, is lit flat and stands on a fixed
  background.** As in unity-explorer the passport draws the player's avatar live: it turns under a
  left drag and coasts, waves once when it first shows, is hidden on the Badges tab and fades in
  over half a second after a spinner, at the same size and place, with the glow behind it and the
  shadow under its feet. Three things differ. unity-explorer's avatar picture runs under the
  right-hand sections, so a wide emote reaches past the column; here the engine draws under the
  page through an opening the width of the column, so the avatar is cut at its edge. The avatar is
  lit as the Backpack's is, with no key light or cast shadow. The panel keeps its fixed
  gradient where unity-explorer's drifts in the name colour. When the avatar cannot be drawn (its
  look fails to load, or the page has no engine) the column shows the profile's full-body picture,
  then its face; unity-explorer has no such picture. One avatar is live at a time: the Backpack's,
  the Shop's or the lobby's keeps its last frame under an open passport.
- **ACCEPT FRIEND on the passport shows its result.** As in unity-explorer, the click accepts;
  here "Accepting Friend Request" and then the result show over the passport.
- **The passport menu's profile entry is a row with no copy buttons.** unity-explorer's entry
  centres a large picture over the name and the wallet, each with a copy button; here it is the
  shared menu header, the picture beside the name and wallet, and the passport header copies both.
- **The passport's header tips open below their buttons.** unity-explorer's open above, over the
  panel's top edge; here the panel clips at that edge, so the tips open below.
- **The passport's badge categories come with the badges.** As in unity-explorer the Badges tab
  has a pill for All and for each category the profile has badges in (none for a single
  category), heads each category's cards under All, lists a category's cards in the badges
  service's order with the earned ones first, and names a tiered card with the tier reached. Two
  things differ. unity-explorer asks the service for its category list and drops a badge whose
  category is not on it; here the five categories and their order are held in the HUD, so the tab
  needs one request, and a badge of any other category is listed under its own heading after
  them, and a badge that comes with no category among ones that do under Other, last. A source
  that sends no category at all gets one grid with no pills.
- **The passport's badge hero is drawn in the HUD, lit by a fixed ambient, and a locked badge
  keeps the grid's locked style.** As in unity-explorer the selected badge or tier is drawn from
  its 3D textures on a plane under one point light, floats and turns in the idle loop while
  unlocked, rests while locked (and with reduced motion), and holds a spinner while its textures
  load, a tiered badge's until its tiers arrive. It is a WebGL2 canvas in the HUD, not an engine
  render as the passport's avatar is: one lit plane needs no scene, camera or cut-out of the
  engine's, and the hero stays a plain part of the page on every host. The cost is the desktop
  app, whose HUD browser runs with the GPU off and so always shows the flat picture. Three things
  differ. unity-explorer's preview takes
  its ambient light and reflections from the world it renders in; here they are a fixed soft
  gradient, so a metallic badge can read brighter or darker. A locked badge there is its image at
  20% alpha; here it keeps the passport's locked style (grayscale, dimmed), so the hero matches the
  grid's locked cards. The colour is written straight out, with no tonemapping or other
  post-processing. Where no WebGL2 context can be made (the desktop app's HUD browser runs with
  the GPU off), a texture fails, or the context is lost, the hero shows the flat picture.
- **The passport's header says how many friends the player has.** unity-explorer's passport
  shows only the friends you share with the player. Here the row starts with the player's own
  count ("34 Friends"), on another player's passport and on your own, then the shared friends.
  The count is the total of that player's friends list, read from the social service's
  `GET /v1/users/{address}/friend-count`, a route of this repository's `catalyst` that
  social-service-ea does not have. It is asked when the passport opens and again when your
  friendship with the player changes. A service without the route, or a request that fails,
  leaves the count out and the row as unity-explorer draws it; a count is never guessed.
- **The passport's item cards keep their actions inside the card, and BUY opens the Shop.**
  unity-explorer's equipped item or creation is a 150x214 card that grows by a tenth under the
  pointer, over its neighbours, into a framed panel: while the item is on primary sale it wears an
  ON SALE ribbon and the panel holds its Credits price, BUY and a square link to its page, else
  VIEW. Here the card is the design system's shop card at its medium size (150x254): the rarity
  tag and, for an item on primary sale, its Credits price stand in the card, and under the pointer
  or keyboard focus BUY and the square link, or VIEW, take their place inside it. Nothing grows or
  covers a neighbour, and no ribbon is drawn. The equipped items ask the catalogue once which of
  them are on sale, and stay on VIEW when it does not answer; a card with no listing offers no
  action. These differ too. BUY opens the item in the
  in-world Shop, where the purchase is made, on a host that has it, and VIEW does too;
  unity-explorer opens a purchase dialog from BUY and the web page from VIEW. On a host without
  the in-world Shop both are the web link, and BUY and the square then lead to the same page: the
  pair stays, so a card on sale reads the same on every host. The rarity is drawn by the design
  system's rarity tag. The price is the
  catalogue's own (`priceCredits` of `/v3/catalog/items`), and the catalogue is all the passport
  reads: a sale the creator is running on the listing comes from the listings feed, which the
  in-world Shop reads, so the Shop can show a lower price than the card it was opened from.
  Creations keep the order the catalogue returns: the tab reads the first 100 of each kind, and
  reversing that page, as unity-explorer does, orders a longer list neither way. Equipped Items
  still lists a wearable that another equipped item hides, since the equipped set carries no
  item's hides and replaces lists, and it has no placeholder cards, since a profile arrives with
  its items.
- **A profile field holding one of its list's values opens as that list.** unity-explorer shows
  every stored value as typed text and offers the list only for an empty field. Here the list
  stays a list showing the value, so a choice is changed with one pick, and only a value the list
  does not have (another client's, or what follows picking Other) is typed.
- **A refused profile save keeps its section open.** unity-explorer closes the editor whatever the
  deploy answered. Here the section stays with its message and the edits, since a refused deploy
  is common enough (a catalyst that is down) that losing what was typed would be the usual result.
- **Unsaved profile edits are asked about before they are dropped.** CANCEL, another tab, the close
  button and Escape ask first, the same question the popup layer asks before closing a passport
  with work in progress, where unity-explorer's editor does not ask. With nothing changed none of
  them asks.
- **A birth date that is not a date holds SAVE back.** The field is marked once focus leaves it,
  and SAVE waits for a real date or an empty field, which unity-explorer's editor does not do: the
  profile then never takes text the read view cannot write as a date.
- **SAVE with nothing changed deploys no profile.** It closes the section, as CANCEL would. The
  engine deploys a new profile version per save, and a version that changes nothing costs a deploy
  and a wait for no result.
- **The profile editor's fields are 40px tall, not unity-explorer's 36px.** They are the shared
  Dropdown control and the shared field in its size, so a field and a list in one row match and
  neither is restyled for this form.
- **Add Link is the HUD's dialog.** unity-explorer draws it as a panel of its own colour inside the
  passport. Here it is the modal every other HUD dialog is, so it takes Escape, the backdrop and
  the focus trap from the popup layer rather than from code of its own.
- **The profile editor's controls show where the keyboard is.** unity-explorer's fields show no
  mark of their own. Here each control keeps the one it has everywhere in the HUD, for a keyboard
  user: a typed field's border turns ruby, and a list and a button draw a ring.
- **A guest's Call from the passport is refused by a notice.** unity-explorer asks a guest to
  upgrade the account for Call and for a new direct message; here Call says voice chat is not
  available to guests, and Chat opens the conversation.
- **INVITE FRIENDS is for a signed-in player only.** unity-explorer's copy runs for any
  identity it holds. Here neither kind of guest gets the button: not the throwaway guest, and not a
  guest account. As there, it copies the deployment site's `/invite/<address>`
  and says "Link copied!"; the panel stays open.
- **A new referral tier opens the site's Referral Rewards tab.** unity-explorer opens
  `profile/accounts/<address>/referral`, which this site does not serve; its profile names the
  same page `/profile/<address>/referral-rewards`.
- **The hills follow the Landscape Distance.** The distance is the config's `landscape_distance`
  (default 1000 m), read at startup and held to 500 to 7000 m.
  Unity displaces its whole terrain and its Landscape Distance setting does not drive it. Here the
  ground's rings are displaced out to the Landscape Distance from the player, never less than the
  832 m the parcel-sized rings cover, and the hills flatten over a further tenth of it, so
  the rest of the 13 km ground costs the vertex shader nothing and walking moves no vertex abruptly.
  Each ring coarser than a parcel snaps to its own cell size, so its vertices stay on the same
  terrain points and the far hills do not swim.
- **Cliffs reach 768 m at most.** Unity culls each cliff prefab whose bounds are beyond the
  Landscape Distance from the camera. Bevy's cliffs are procedural chunks built around the
  player's parcel out to the nearer of 768 m and the Landscape Distance: building them out to
  7 km would mean hundreds of chunks with their invisible walls.
- **The sea is always drawn.** Unity culls its water chunks one by one beyond the Landscape
  Distance. Bevy has one sea plane, a single opaque quad that casts no shadows, so hiding it would
  save almost nothing, and the water material draws without fog, so nothing would soften it
  appearing and disappearing.
- **The wave ocean is not ported.** Unity's ocean (a wave grid, foam and an alpha-blended surface)
  was ported and compared in the same views, and it looked worse than Bevy's current sea, so the
  sea stays as it is.
- **The lens flare's rings are procedural, and its random copies use a hash.** Unity draws the
  rings from URP's sample textures, which are not carried; Bevy draws bands of colour measured
  from them (radius, width and brightness per channel, and the partial ring's arc). Unity places
  the copies with its seeded random generator.
- **The lens flare sees transparent surfaces only through depth of field.** Its occlusion test
  reads the depth buffer and, where the view has depth of field's transparent focus texture, the
  transparent coverage in it. A view without that texture (every MSAA view) is hidden only by
  opaque geometry, not by imposters. The flare is off while a scene hides the sun and moon discs.
- **Graphics presets set fewer settings than Unity's, and some differently.** Low, Medium and High
  carry Unity's values for the frame rate, VSync, render scale, avatar outline, jiggle bones, sun
  shadow quality, the Low and High shadow distances and scene lights; Medium is the default and
  the one every saved config migrates to, except jiggle bones, which stay off by default (see the
  spring bones ADR), and the scene loading rings, which generation 7 keeps and may raise: an old
  load distance becomes the widest live ring whose reach along the axes fits inside it, at most
  3, so that config reads as Custom. Anti-aliasing and depth of field differ (next entry). Every preset keeps
  bloom on, as Unity's Medium and High do; Unity turns bloom off on
  Low. Medium's sun shadow distance is 20 m, not 60 m: Medium
  has one cascade (above), which stops at 40 m, and at 20 m its texels are half as large as at
  40 m. Each preset also sets the four scene loading rings and Distant Scene Rendering (the
  scene streaming ADR has the table) in place of Unity's single scene distance. The presets
  leave out the landscape
  distance (read only at startup; its default is Medium's 1000 m), current-scene streams and
  HDR (always on). The preset is not stored: the HUD reads it off the settings, and any
  difference shows as Custom.
- **Depth of field yields to MSAA.** The fork's transparent focus texture takes the sample count
  of the resolved main texture, so a multisampled transparent pass with depth of field fails
  wgpu validation. While MSAA is on, the camera has no depth of field and the stars draw before
  the transparent pass. Unlike Unity, which has none, the presets keep depth of field on, because
  it hides the lack of detail in distant imposters, and they use FXAA so it stays on: the yield
  only applies when a player picks MSAA. SSAO is off in every preset: bevy 0.16's SSAO is not
  good enough to put in one.
- **VSync caps the frame rate; it does not set it.** Unity's `vSyncCount` hands the rate to the
  monitor and ignores the frame limit. Here VSync only removes tearing: the explorer paces to the
  lower of the Target Frame Rate (or a session override) and the monitor's refresh rate. Medium's
  60 fps holds on a 120 or 144 Hz monitor, and the debug panel's 30 FPS limit, `/fps` and
  `--fps` still apply; Max means the monitor's rate. A target that does not divide the refresh rate
  shows frames for an uneven number of refreshes (60 fps on 144 Hz alternates 2 and 3), so motion
  can judder slightly; 60 fps on 60 or 120 Hz is even.
- **No satellite floor.** unity-explorer lays the minimap's satellite images flat at 0.205 m under the
  terrain in Genesis City; here the ground covers that plane everywhere, so the floor would never be
  seen and is not shipped.
- **The baked trees, bushes and stones** keep unity-explorer's layouts (Genesis City's and the
  Worlds'), prototypes, scale ranges, footprints, first level of detail, the trees' and bushes'
  collider shapes, material values and occupancy rule, and differ in these ways.
  - An instance is listed while it stands within the Landscape Distance of the player
    (horizontally, checked again when the player changes parcel) and no further than its kind
    can draw: with the impostors on, a bush out to about 480 m, a stone to about 415 m and a
    tree to between 1.0 and 1.3 km. One that draws its model or its impostor is an entity with
    that as its child; bevy batches the shared meshes. Unity hands the whole layout to a GPU
    instancing package that culls by distance.
  - The trees and bushes far off draw impostors baked with boimp, the explorer's own impostor
    library, from the converted models, instead of Unity's impostors, which come from a bought
    package and are not read. They switch at the screen heights of Unity's own level-of-detail
    groups, measured as Unity measures them (under the player camera's default field of view,
    since Unity scales its bias so that zooming does not move the switches). The quality bias
    is fixed at 1, that of Unity's middle preset (its three set 0.75, 1 and 1.25).
  - No impostor draws under a hundredth of the view's height (about 11 pixels of a view 1080
    high), so a bush leaves 240 to 400 m out. Unity's groups keep a bush's impostor down to
    under three pixels, one to three kilometres out. Here each impostor is an entity, and at
    those heights most of the entities in range on open land would be bushes: about 49,000 at
    parcel 100,100 with the Landscape Distance at 1000 m, against about 3,000 with the impostors
    off. The trees' own heights are above the floor, so they switch where Unity's do.
  - The impostors draw with boimp's own impostor material, the one the scene impostors use,
    extended with the models' sky light, read four texels at a time and blended at their edges, so
    they draw in the sorted transparent pass and write no depth: ambient occlusion sees what stands
    behind them, and depth of field focuses on them at the depth of the surface they were baked
    from, not of the box they are drawn on. They cast no shadows, and receive the sun's softened
    shadows at the baked surface, as the models do. An impostor's size lives in its material, so
    each prototype has 16 materials over its scale range and an instance draws the nearest, at most
    a thirtieth of the range off its own scale.
  - Over the last tenth of its model's range a model dithers out while its impostor dithers in,
    pixel for pixel, with bevy's visibility ranges, both measured from the instance's origin rather
    than the group's reference point, so the two fades agree wherever the camera is. A model's
    range is taken at its impostor's scale step, so the renderer's table of ranges, which keeps
    every range it has seen (bevy patch 0136), holds about two hundred. Each child is spawned a
    little past its range, by the reference point's offset and how late its class may be worked
    out. The model casts its full shadow until its range ends, and the impostor none.
  - A model's sway fades out over the fifth of its range before its impostor starts to dither
    in, so the impostor, baked at rest, takes over a model at rest. The fade is measured from each
    view: the sun's shadow cascades, whose view is not the camera's, keep the full sway, so near
    the switch a tree's shadow may sway while the tree stands still.
  - The stones draw their one model down to the screen height of the last of Unity's three
    meshes, and nothing below it; they have no impostor in Unity either.
  - An instance that draws nothing has no entity and no colliders. Unity keeps the colliders
    near the characters only; the nearest anything stops drawing is a stone about 71 m from the
    camera, and the camera is taken to stay within 50 m of the player, so what the player
    touches keeps its colliders.
  - That 50 m is an assumption, not a limit: what an instance draws is measured from the
    camera, the list from the player, and a scene's cinematic camera can stand anywhere. Past
    50 m the farthest trees are missing on the side away from the player, and from about 70 m a
    small stone beside the player draws nothing and so has no collider.
  - The classes are worked out again only once the camera has moved a metre, and an instance's
    only once the camera has moved as far as its nearest switch or a hundredth of its distance,
    so a far instance may switch up to that late.
  - Bevy's lit material replaces the trees' and bushes' simple Blinn-Phong one. Colour, texture,
    cut-off, culling and normal maps carry over; the trunk takes a roughness of one minus its
    smoothness. The leaves are fully rough: their Unity smoothness of 1 is a pin-point
    highlight there, and a mirror of the sky under bevy's image-based light.
  - The ground colour texture the stones take their foot's colour from is 512x512 (2048x2048 in
    Unity). Otherwise they keep Unity's ground colour at their foot and moss on their upward faces,
    on bevy's lit material as in Unity, with a roughness of one minus their smoothness.
  - The wind moves the leaves in the depth and shadow passes too. Unity's moves the colour pass
    only; here the depth prepass has to match it.
  - The textures are 512x512 (1024x1024 in Unity), uncompressed RGBA8 with their mips built when
    they load.
  - Their colliders are built over the ground collider's 64 m patch around the player, like the
    ground's, rather than parcel by parcel around each character.
  - The stones collide with their own mesh, at their scale rounded to 0.05. Unity's stone collider
    is one upright capsule as wide as the rock's widest side, which left the player standing up to
    a metre above a big stone's top.
- **Spring bones skip avatars the avatar limit hides.** Unity ranks every avatar in front of the
  camera for its ten simulated places. Here an avatar hidden for being beyond the `max_avatars`
  nearest to the player takes no place: its bones stay at rest and the place goes to the next
  visible avatar, since a swing nobody sees would cost a place and its transform walks. Do not
  rank hidden avatars to match.
- **A scene's colliders answer only where the scene is drawn.** The avatar, the pointer and
  other scenes' world raycasts meet a scene's colliders only over the scene's own parcels, up to
  the height limit of each connected group of them, and 0.05 m past both: the hard edge of the
  scene materials. With the out-of-bounds effect on (`graphics.oob`) the materials dissolve what
  lies past that edge over a wider band; colliders keep to the hard edge. Unity keeps every
  scene's colliders in one physics world, so a collider that is on is solid wherever it reaches,
  over a neighbour's parcels too. Each scene here has a collider set of its own, so a query is
  cut to where the scene applies: the avatar asks a scene only while its capsule touches that
  space, and a ray or a swept capsule is cast against a scene only over the stretches inside it.
  A ray is cut exactly. The avatar and a swept capsule (an `RS_AVATAR` cast) are not: while the
  capsule touches the space it meets all of the scene's colliders, so they still act on it
  within the capsule's width (0.6 m) outside the edge the scene is drawn to, and within its
  height (2 m) above the height a region is drawn to. Only a collider that the whole-collider
  test (below) leaves on can be there: one inside the rectangle around the scene's parcels, or
  overhanging it by at most 0.2 m, and under the scene's height limit. Three consequences look
  like mistakes:
  - A ray that comes into a scene inside a solid primitive passes through that primitive, as a
    ray does not hit what its origin is inside. Mesh colliders are surfaces, hit as usual.
  - An avatar that comes into a scene already overlapping one of its colliders, having walked
    through the part that is not solid outside, is stopped at the scene's edge when its centre
    line is inside the collider or the overlap would push it back out. Any other overlap lets it
    in, and the push-out resolves it as usual: that is how it steps onto ground a little higher
    than the ground it came from. The top of the drawn space is such an edge: an avatar that
    falls onto a collider which rises past the height its region is drawn to lands at that
    height and stands there, on the ground.
  - A platform that carries the player over the scene's edge drops them once their capsule is
    clear of the scene.

  A scene's casts at its own colliders (in a world cast too), trigger areas, the proximity
  lookup and the photo camera are not cut. Neither is collider data without bounds: portables,
  the terrain, and scenes in a run that draws out-of-bounds geometry. The whole-collider test
  (below) still turns off a collider that leaves the scene's rectangle.
- **A scene's `AvatarNametag` plate is bounded before it is laid out.** unity-explorer draws
  the label and the colours as the scene wrote them. Here the label is cut to its first 128
  characters, a control character in it reads as a space, and a colour channel is kept between
  0 and 1 (one that is not a number reads 0), so no scene sets the cost of shaping its label or
  draws outside the tag. Do not pass them through to match.
- **One scene entity plates an avatar.** In unity-explorer two entities can ask for a plate on
  the same avatar: the last write shows, and the plate goes when either entity does. Here a
  scene has one entity for each player id and only the scene the local player stands in plates
  anyone, so the case does not arise.
- **A plate stands clear of the mention ring.** The plate floats 2 units over the name's box,
  as in unity-explorer, and the ring of a mention reaches 3 units out of that box. While the
  ring shows, the plate rises by the ring's width, so it never covers the ring's top edge.
- **SDK Animator: a reversed clip, a dropped state, a new model and weights.** A clip with a
  negative `speed` (re)starts on its last frame, as the protocol defines the initial state; a
  clip left out of a later `states` list stops; the Animator is applied to the model a new
  `src` loads without waiting for the scene's next write; `weight` is kept between 0 and 1,
  and clips playing together mix by their normalised weights. Unity's player for legacy clips
  passes `speed` and `weight` through, starts every clip on its first frame, leaves a dropped
  clip as it was and gives each clip a layer of its own. Do not copy those.
- **The local player's animation states (#2576).** The movement scene's animator table
  (`movement-scene/src/character-animator.ts`) carries the base layer of Unity's avatar animator
  with its values. Kept differences:
  - Locomotion plays one clip instead of blending the Movement tree. The glide loop likewise
    plays one of its poses, picked by horizontal speed. The trees still time the transitions.
    Weighted blending needs the engine (#2698).
    - The clip is the tree's dominant child at the movement blend, the same pick that gives the
      jump states their tier, at the rate the tree plays. A gait change or a stop switches
      between the clips (a stop from jog passes through walk to idle) where Unity fades their
      weights.
    - An avatar moving under its keys plays at least the walk: below a blend of 0.5, where Idle
      has the largest weight, a slow walk (a scene's walk speed of 0.6 m/s settles at 0.4) and
      the first 0.1 s of every start play Walk at the tree's rate, where Unity mixes up to half
      walk into Idle.
    - A switch between Walk, Jog and Run starts the new clip at the gait phase the engine
      reports for the clip it replaces, as the tree's children share one normalized time. Walk
      and Jog put each foot down at the same normalized time; Run's feet reach furthest forward
      and land 0.07 to 0.09 of a cycle earlier, so Run's phase is offset by 0.08.
    - A stop records the gait phase of the clip that gives way to Idle. While Idle plays, that
      phase moves on at Idle's rate, as the tree's shared time does with Idle leading. The next
      start from Idle rounds it up to the next point where Walk's feet pass (0.286, the right
      foot planted, or 0.784, the left) and opens half way from there to the widest stance
      (0.5 or 1.0): at 0.393 or 0.891, the stride under way and on the foot the phase reached.
      Before the first stop the phase starts at 0.
    - Every switch between Walk, Jog and Run, and a stop's switch from Walk to Idle once the
      blend falls from Jog, cross-fades over 0.1 s. The clip switches at the blend's midpoint
      between two gaits, where Unity has already moved half the weight, so a 0.2 s fade showed
      each gait about 0.1 s late: full Jog 0.52 s into a start, full Run 0.28 s after Shift,
      full Idle 0.38 s after a stop from jog and 0.50 s from run (Unity 0.38 to 0.40, 0.18 to
      0.20, 0.33 to 0.35 and 0.42 s). With 0.1 s: 0.42, 0.18, 0.32 and 0.40 s.
    - A stop that starts on Walk switches to Idle on its first tick and cross-fades over 0.2 s,
      the time Unity's blend takes to fall from Walk to Idle. Waiting for the blend's midpoint
      held Walk still for 0.1 s after the release. Only a release does this: a move cut to zero
      with input held (a wall, a steep slope ahead) is left to the blend, so a tick of contact
      does not restart the stride.
    - A start from Idle switches to Walk on its first tick and fades in over the 0.25 s start
      blend (below), so Walk is full at 0.25 s, where Unity reaches it at 0.18 to 0.20 s as the
      blend rises to 1.
    - Above a gait's default speed, where the blend stays at the gait's index, the clip plays
      faster by the ground speed over that default: a scene's walk of 7.5 m/s plays Walk 5 times
      as fast. Unity keeps the tree's rate there, so its feet slide.
    - A rate that keeps the feet planted at every speed, the ground speed over the clip's foot
      speed, was tried and looked worse: the default jog would cycle 2.14 times as fast, so the
      rate only grows above the gait's default speed.
  - No jump or double jump starts while the glider is open, opening included: the glider is
    part of the glide clips, and a jump clip would hide it.
  - When the glide's end and its loop are both due on one update, the end plays; in Unity the
    end interrupts the loop's cross-fade on the next update, so the loop only flashes.
  - A landing with the glider open plays the tier's landing clip with the glider closing in it
    (`Gliding_*_Jump_EndRig`). Unity closes its glider prop apart from the animator; here the
    glider exists only in the clips.
  - Up keeps the jump's start clip instead of the rise loops, which never lead in Unity either:
    the next state interrupts the cross-fade into Up on the next update.
  - The double jump clips do not loop: the air jump leaves at 0.778 of its clip.
  - Sliding down a steep face plays one clip instead of weights. In Unity, Down and Long Fall
    are trees that `SlideBlend` weighs between the fall loop and Slide. Here Down's tree holds
    only the fall loops and the scene plays Slide over it; Long Fall's tree keeps Slide as a
    child. Either state plays one clip: it starts on the one the slide blend leads, turns to
    Slide once the blend reaches 0.6 and back to the fall loop below 0.4, so a contact with the
    face that comes and goes keeps one clip, where Unity moves the weights each frame.
  - The slide blend is set to 0 once it falls to 0.01 or less, and only then. Unity sets any
    value of 0.01 or less to 0, on the way up too, so at frames of 1/700 s or shorter its
    blend never leaves 0 and the slide never plays.
  - While a jump rises the avatar is on no steep face for the animation, though the capsule
    may still touch the face it leaves: a jump from a face the avatar was stuck on starts in the
    air. In Unity a jump ends the ground contact that its steep face needs.
  - On a steep face the animation reads the movement model's vertical speed, as Unity reads its
    gravity speed and pushes; off one, the speed the scene sends. Stuck there, the reply presses
    down the face while the model stands still, and that press would read as a fall.
  - A requested emote also waits while a jump state is being blended into; Unity reads only the
    state blended from.

  Jog_Stop is left out, as in Unity, where its transition is muted.
- **A requested emote waits at most 1.5 s for the player to stand.** `animate` holds the
  local player's full-body emote while the movement scene's animation is not idle (moving, in
  the air, landing) and plays it once the animation is idle; a request not taken within 1.5 s
  ends unplayed (`EMOTE_HOLD_LIMIT_SECS`). The limit counts game (virtual) time from the frame
  the hold starts, not from the request's arrival. 1.5 s covers a full jump at the default
  jump height: the animation stays non-idle until the landing has blended into locomotion,
  0.95 s after the take-off for a jump key released on its first frame, 1.07 s for one held
  0.1 s and 1.37 s at full height, so a request at the take-off plays after the landing. Only
  played emotes are broadcast, and remote players' requests wait with no limit. Kept differences:
  - Unity drops a scene's waiting emote at once on movement or jump input. Here it plays when
    the animation turns idle within 1.5 s of the hold starting: a stop from a walk takes about
    0.13 s to turn idle, so a player who stops within about 1.35 s still sees it. A scene's
    request at a jump's take-off plays after the landing too.
  - Unity holds a scene's emote requested in the air with no input until the landing, and the
    player's own emote until they stand, however long. Here a fall, a glide or a walk that
    keeps the animation non-idle for 1.5 s ends either. So does a jump that a scene raises
    (`jump_height`, `run_jump_height`) or a double jump, when it keeps the animation non-idle
    past 1.5 s from the take-off; Unity plays the player's own emote after the landing.
- **The pose leaves standing over 0.25 s, a playing emote included.** For 0.25 s after the
  movement scene's animation turns non-idle (input, the air, a `movePlayerTo`), each looping
  clip the scene starts gets a transition that ends at that mark, or its own when that is
  longer (`movement-scene/src/start-blend.ts`); a one-shot such as a jump's take-off keeps its
  own. The engine ends a playing emote on that turn, so the emote leaves over the same
  transitions, as Unity gives every emote stop a 0.25 s exit. Here an emote ended another way
  (a scene's `stopEmote`, a dropped scene emote request) fades out over the blend of the clip
  that replaces it, and so does one under a scene that publishes no animation (the engine's
  own velocity choice). Remote avatars get this exit only when the animation reaches them
  before the emote's stop. The sender ends a
  looping emote with an explicit stop over Pulse within a frame or two, which the receiver
  applies at once, while the receiver holds a scene animation back so it lands with the
  interpolated body: where the Pulse server carries the animation it plays at its server time, the
  playback delay behind, and otherwise about one packet interval after it arrives. When the stop
  arrives first, the remote
  emote fades out over the transition of the clip the avatar already holds.
- **The local player turns toward its heading at the same pace at every frame rate.** The
  movement scene's facing takes 1/6 of the rotation left to its heading every 1/60 s
  (`movement-scene/src/turn.ts`): a frame runs its whole steps, then the part of a step left
  over as exactly that part of a step's turn. It turns as unity-explorer's does at 60 fps and
  faces the same way after the same time at any frame rate, from 10 to 240 fps and on uneven
  frames. unity-explorer lerps by 10 × the frame time each frame: an about-turn opens 53° in one
  30 fps frame against 44° over two 60 fps frames, and at 10 fps or below it snaps to the
  heading in one frame. Don't copy the per-frame share, and don't give a part of a step a share
  compounded from 1/6: the lerp's share does not add up over a wide gap, and an about-turn at
  144 fps runs 2° behind 60 fps after 0.1 s.
- **The lobby backgrounds are listed Game World first.** Unity lists Halloween 2026 first, and
  the first entry is the default whenever the `alfa-lobby-backgrounds` feature flag names none.
  Here Game World is first (`LOBBY_STAGE_PRESETS` in `library/explorer-core/engine/lobbyStage.ts`),
  so a session without the flag, or whose flag gives no default on offer, opens on Game World
  instead of Halloween. The `config` variant must also be enabled for its payload to count, as
  for every flag payload this client reads (`FeatureFlags::payload`); Unity asks only for the
  variant's name. The flag's rule is otherwise Unity's: the `config` variant's JSON payload,
  `available` kept in the client's own order, `default` moved first, names matched exactly. See the
  [decision record](../../../../docs/adr/2026-12-02-lobby-backgrounds-flag.md).
- **The lobby stage waits for the feature flags.** Unity has its flags before its lobby is
  built. Here the flags are read without holding the start up, so the system scene draws no
  stage until the engine has answered with the flag that names the looks on offer (a 5 second
  read at most), and the HUD's stand-in shows the look remembered from the session before, or
  no backdrop picture on a first start.
- **The Holidays props are placed again on a wide frame.** The stage's backdrop is fitted to the
  frame's width while its props keep their size in the frame's height, so on a frame wider than
  about 1.89:1 the props slide over the backdrop's picture: on a maximised browser window the
  Holidays fireplace stood on the painted curtains. Unity fits the same way and has no limit.
  A look with `seat_props` (`lobby_stage::presets`; Holidays alone) has each prop moved along
  the floor and resized past that shape (`lobby_stage::seat`), so it stands as far from the
  frame's centre line and below its top edge, and looks as large, as in a 1.89:1 frame of the
  same width. A prop is not brought nearer than 0.8 m behind the avatar, past the podium's back
  edge: the presents stop there at the size they would have had nearer, a little higher and
  smaller than in that frame. The camera, the avatar and the podium are untouched, and the other
  looks keep their props where they are.
- **The Holidays props take 30% of the lobby view's ambient light.** The lobby camera's flat
  ambient is set for the avatar. Under all of it the Christmas tree's shaded boughs and the
  fireplace's bricks came out pale next to Unity's, whose stage shows little ambient on them. The
  look's `prop_ambient` (`lobby_stage::presets`) scales the ambient its props take, through the
  stage's own prop material (`lobby_prop.wgsl`); 0.3 brings the bricks and the darker leaves to
  Unity's values. The avatar, the podium and the floor keep the whole ambient, and the other looks
  keep theirs at 1.
- **The lobby vignette's oval is measured from the top of the frame.** Unity's vignette shader
  writes frame positions as they are, and its stage is drawn into a texture, which turns the
  frame upside down for that pass: the protected oval sits near the top of what the player sees,
  so the sky above the avatar stays bright and the bottom darkens across its width.
  `lobby_vignette.wgsl` measures the oval's centre and reaches from the top for the same picture.
- **The Holidays fire is drawn by one shader, not by the engine's particle systems.** Unity runs
  nine particle systems for the hearth's glow, flames and sparks and the six candle flames. The
  engine's own (`crates/particle_system`) belong to scenes: an emitter needs a scene entity
  (`ContainerEntity`) under a scene's `RendererSceneContext`, and only the scenes the player
  stands in are simulated. The stage's entities belong to no scene, so they cannot hold one.
  Here each is a mesh of one quad per particle moved by the frame's time (`lobby_fire.wgsl`),
  with Unity's rate, lifetime, speed, size, lift and its size, colour and opacity over life. The
  turbulence
  is a scrolling value noise sampled where the particle is, not Unity's noise module integrated
  over its path, and the particles do not spin, so the flames' motion differs in detail.
- **The local player's footsteps.** The movement scene (`movement-scene/src/sounds.ts`) steps
  on the foot-down frames of the clip it plays, only on the ground and above a movement blend of
  0.1. The sounds and the least interval between steps (walk 0.37 s, jog 0.31 s, run 0.25 s)
  are those of the gait the keys ask for, as in unity-explorer, or during a timed
  `movePlayerTo` the gait of its speed (see "A timed `movePlayerTo` is the engine's move"
  below), so right after a gait change the clip still playing steps at the new gait's interval.
  The interval counts between the marks, not the frames that hear them, so every foot that lands
  steps at 20 to 60 fps and on uneven 8 and 45 ms frames, the rates its tests cover. Kept
  differences:
  - It reads the marks of the one clip it plays; unity-explorer fires the step events of every
    clip in the blend and its interval collapses them, so both hear one step per foot.
  - The jump and landing sounds have no interval; unity-explorer gives them 0.25 s.
  - An avatar the engine animates itself, with no scene animation, keeps the engine's marks
    (`crates/collectibles/src/emotes.rs`: walk 0.41 and 0.91 s of its 1 s clip, run 0.21 and
    0.54 s of its 0.667 s clip), so such an avatar steps at other times than the local player.
  - No movement sound varies its pitch. unity-explorer plays each step, jump, landing and slide
    sound up to 5 % higher or lower at random; `MovementAnimation.sounds` names only the file.
- **The local player's slide sounds on Slide's four marks.** While a fall state plays Slide, the
  movement scene (`movement-scene/src/sounds.ts`) plays one of the three slide sounds at random
  on the clip's frames 0, 10, 20 and 30 (0, 1/6, 1/3 and 1/2 s of its 0.667 s loop), the times of
  unity-explorer's slide events, with no least interval and off the ground. The marks count from
  where the clip starts, as the steps' do: Slide takes over part way, from the fall loop's
  normalized time, so its first sound is the next mark after that start, and the mark at frame 0
  sounds as the clip loops. A fall state plays Slide (see "Sliding down a steep face plays one
  clip instead of weights" above) from its start when it starts at a slide blend of 0.5 or more,
  as after the avatar stuck on a face slips; otherwise once the blend reaches 0.6 while it falls.
  Slide gives way to the fall loop once the blend drops below 0.4. Kept differences:
  - unity-explorer's Down and Long Fall trees hold Slide at a `SlideBlend` of 1, and its
    animator is expected to fire Slide's events at any weight above 0 (not checked in a running
    client). Its slide sounds would then start as the blend leaves 0 and stop as it returns to
    0. The blend moves 7 a second in both clients, so here the sounds stop about 0.06 s sooner
    (the fall from 0.4). In a fall that meets the face they also start about 0.09 s later (the
    climb to 0.6), about 0.14 s less in all, and a touch of the face too short for the blend to
    reach 0.6 sounds nothing. When the avatar stuck on a face slips at a blend of 0.5 or more,
    both clients start Slide as the fall state starts, so the start matches. After a shorter
    stick the fall state starts on the fall loop here and turns to Slide once the blend reaches
    0.6, up to about 0.09 s later, while unity-explorer weighs Slide in from the start. For
    unity-explorer this is read from its animator controller, not checked in a running client.
  - While Long Fall's tree weighs Slide in part, unity-explorer plays the tree at a pace between
    the long fall loop's 48 frames and Slide's 40, so its marks come further apart. Here Slide
    always plays at its own pace.
  - A Slide that starts at frame 0 (the avatar stuck on a face slips at a blend of 0.5 or more,
    or Down restarts the Slide that Long Fall played) does not sound the mark it starts on: its
    first sound comes 1/6 s later, at frame 10, as a step does not sound on the mark its clip
    starts on. unity-explorer's animator is expected to fire the frame-0 event as the state
    starts (not checked in a running client), so its first sound would come at once.
  - On the tick the scene turns back to the fall loop, the engine's report is still of the last
    engine frame in which Slide played, and a mark Slide crossed in that frame does not sound, as
    a step's mark does not on the tick its clip gives way. The same holds on the tick the fall
    state gives way to Grounded or Hard Landing: only a fall state's Slide sounds.
- **A timed `movePlayerTo` is the engine's move, and the movement scene animates it (#3353).**
  With a `duration` the engine carries the avatar along a straight line at a constant speed
  (`crates/restricted_actions/src/lib.rs`). The avatar faces its horizontal travel for the
  move and turns to `avatarTarget` on arrival, each at once and not at the pace of "The local
  player turns toward its heading at the same pace at every frame rate"; a cancelled move never
  turns to it, and a move straight up or down keeps the facing it had. While the move holds
  `suppress_avatar_physics` the controller scene's velocity and orientation are ignored, and the
  move writes the avatar's horizontal velocity, which is what other clients are sent. It is at
  most 50 m/s, the cap on a scene's own velocity (`MAX_SCENE_SPEED`); a faster move still
  arrives on time. The move sets the velocity to zero when it arrives, is cancelled or is
  replaced. The move is the scene's, not the player's: it does not count toward the "First Move
  In World" event (`crates/analytics/src/in_world.rs`).
  - The animation and the emotes stay the movement scene's, as for a walk, through the table of
    "The local player's animation states (#2576)". On each frame of the move the engine reports
    the velocity it applies, the rise included and capped like the horizontal part, as
    `actual_velocity` of `AvatarMovementInfo` with no `requested_velocity`. Only such a move
    reports that pair: a moving platform's carry and a teleport report neither, so an emote
    plays on a platform as before.
  - The scene keeps that velocity out of its movement models (`movement-scene/src/index.ts`),
    so it publishes none of it. A velocity the controller publishes during the move cancels the
    move, which is how a key press ends it.
  - No key is held during the move, so its horizontal speed picks the gait (`engineMoveGait`,
    `movement-scene/src/animation-parameters.ts`): walk up to 4 m/s, jog above 4 m/s, run above
    9.5 m/s, and idle for a move with no horizontal speed. The gait and the speed then pick the
    clip as they do under the keys, so a jog short of 6 m/s shows Walk, and the gait picks the
    footsteps' sounds and least interval as the keys' gait does.
  - The scene reports its animation as not idle for the whole move, whatever its speed, a move
    straight up or down and one to where the avatar stands included
    (`movement-scene/src/emote.ts`). A full-body emote ends when the move starts, and one
    triggered during the move plays on arrival, as with a walk.
  - The scene holds the grounded state it had while the engine moves the avatar
    (`movement-scene/src/vertical.ts`), so a move that lifts a standing avatar plays its gait
    and not the fall.
  - Compatibility with unity-explorer: it picks walk, jog and run above the same speeds, and on
    either client a scene cannot hold a full-body pose for the ride with `triggerSceneEmote`.
    Kept difference from unity-explorer, which eases the position with a smoothstep and picks
    the gait from each frame's speed: the speed here is constant, so one gait plays for the
    whole move.
- **Scene pushes come in two styles: legacy pushes keep unity-explorer's rules, physics pushes
  are physical.** `PhysicsCombinedImpulse` and `PhysicsCombinedForce` carry both: `vector`, the
  legacy push that scenes built for unity-explorer write and the SDK helpers' default, and
  `physics_vector`, which the helpers write with `{ legacy: false }`. The engine reports them
  apart in `AvatarMovementInfo` (`avatar_movement.rs`); `external_velocity` keeps their total.
  unity-explorer applies only `vector`.
  - Legacy pushes (`movement-scene/src/legacy-push.ts`) follow unity-explorer's rules, so the
    scenes built for it behave as they do there. Impulses, and the horizontal part of forces,
    build a push velocity of their own that fades at 1.5/s (5.5/s on the ground), capped at 50 m/s
    as a whole vector, with its vertical part dropped on the ground. An upward impulse stops the
    fall, leaves the ground and, within 1 m of it, gives the jumps back. A vertical force takes
    the vertical speed over from the physical model until the rise it gave ends: stepped on a
    fixed 50 Hz tick, the speed gains F − g per second while it does not rise and F − 4g while it
    rises, with no fade; gliding, the force is 1.5 times as strong and the speed falls no faster
    than the sink speed. That speed is held within the 50 m/s the reply sends, so a force over 4g
    builds no speed the player never moves at. A jump made while such a force acts rises in the
    physical model, under its own gravity and held-key extension, with the force added, as
    unity-explorer adds the force to the gravity a jump rises against: under a near-zero force it
    peaks as it would alone, and let go under F it peaks at v0² / (2 (4g − F)). The jump sets the
    vertical speed, as unity-explorer's does: it replaces the speed the force had built, up or
    down, and the force adds to it from the jump's own tick. Held, it peaks up to about 3% lower
    than unity-explorer's rule gives, as the force's speed left once the jump's own rise ends
    slows at 4g without the held key's halving. The fixed tick is what makes a force
    between g and 4g hold the player with unity-explorer's slow drift (30 N climbs about 0.2 m/s,
    11 N sinks about 0.29 m/s). The drift depends on the speed and the tick phase the force starts
    from, so it is stepped rather than computed. In the native client, boosters and rings from the
    ground, while gliding and while falling land within 0.5 m of unity-explorer's recorded runs; a
    shove against a pillar goes about 1.9 m further, as unity-explorer keeps the player grounded
    an extra tick on the pillar's edge. A takeover, a timed `movePlayerTo` or the engine applying
    another velocity than the scene's, drops the legacy pushes, that tick's own included: during a
    timed move the takeover comes on every tick, and a legacy force taken in after it would build
    speed through the move and release it when the move ends. A scene that mixes legacy and
    physics pushes gets no guarantees: while a legacy vertical force acts, the vertical part of
    physics and collider pushes moves into the legacy speed and takes its rules. For collider
    pushes this is left as it is: an upward one is the platform's own movement, and a downward one
    mixes with everything else that moves the player.
  - Physics pushes and gravity make one ballistic speed in the physical model
    (`movement-scene/src/vertical.ts`). While it rises it fades with a time constant of 1/1.5 s,
    the rate the horizontal pushes fade at; a fall does not fade. The pushes' part is capped at
    50 m/s over gravity's, and the speed sent at 50 m/s horizontally and 50 m/s vertically,
    apart. While gliding the whole vertical speed, up and down, fades toward the sink speed
    (`gliding_falling_speed`) with time constant sink / g. The model takes a tick's physics
    impulses and forces as one push: the part of it up to g over the tick acts across the frame
    against gravity, as a force would, and only the rest arrives at once. Each step is exact and
    the reply sends the step's travel, so a push gives nearly the same height at any frame rate.
    A jump from the ground is the exception: its launch tick sends the launch speed as it is, so a
    jump, and a pad it takes off from, reach a few centimetres higher or lower with the frame
    rate. Consequences:
    - An impulse peaks within 0.5% of the closed-form height at 30, 60 and 144 fps.
    - An impulse that arrives while the player falls keeps the fall speed. On the tick the player
      lands the ground stops the fall first, so a pad whose trigger fires on contact launches
      alike at any landing speed, and one whose trigger fires above the surface does not.
    - The movement scene caps the speed it sends at 50 m/s horizontally and 50 m/s vertically,
      apart. A fall, the player's own and the pushes' together, stops speeding up at the same
      50 m/s, after 5 s from rest, so the model falls as far as the avatar at any sideways speed.
      Gravity that a push balances is not part of that fall. Horizontal knockbacks up to 50 m/s
      get through, during a fall too, so the player can move at about 71 m/s in all. An angled
      push over 50 m/s keeps each part up to 50 m/s: a 60 m/s push at 45° sends about 42 m/s up,
      where a cap on the whole speed would send about 35, and the model and the avatar agree on
      it. unity-explorer limits neither a fall nor the speed sent.
    - A steady upward force up to g takes that much of gravity, so at g the player holds its
      speed. Over g it lifts the player and settles at (F − g) × 2/3 m/s.
    - An impulse while gliding fades with the glide's time constant: a 25 m/s ring lifts about
      2 m. The time constant follows the sink speed: at a sink of 0 the glider cancels every
      push, and at a sink of 10 m/s it fades pushes over 1 s, so a pad throws a glider higher
      than a player who isn't gliding.

    Physics pushes don't take the fall cancel or the 4× gravity: a net upward acceleration
    mirrors the same net downward one. Legacy pushes keep both, since the scenes that use them
    rely on them.
- **The local player slides down a face too steep to stand on, and walks or falls off the edge
  of a step or a ledge.**
  The movement scene (`movement-scene/src/slope.ts`) finds the face from two ground casts: the
  capsule rests on a face steeper than 46.5°, and the ray down from the centre finds that face,
  another one too steep to stand on, or nothing where a face that steep is out of its reach.
  Down the face the avatar speeds up at g along it, less a scene's steady force up, as in
  unity-explorer. The reply sends the slide along the face, as unity-explorer turns its gravity
  down the face, so past the face's edge the avatar leaves it along the face. The move into the
  face is cut whole, as unity-explorer's character controller does not climb a face steeper
  than its slope limit: a move up the face stops at it, and collide-and-slide does not turn it
  into a climb. The exception is a reply that rises, as a jump off the face does: the move
  into the face is not cut, so a jump with a move into a 47° face goes higher than one in open
  air. Each tick the slide takes the speed the avatar moved at short of what the reply moves it
  at, so a move up, down or along the face gives the slide no speed. When the engine takes the
  move over, the slide goes on from the speed the avatar moved at down the face, and the move
  from that speed less the slide the last reply sent, or from all of it after a reply with no
  slide (one from the air as the avatar reaches the face, or one while an air jump holds the
  height); `resyncMove` in `horizontal.ts` describes the approximation this makes. A fall that
  reaches the face carries its speed onto it, as does a slide that leaves a face and reaches
  one again within 0.14 s (the coyote time), before the ground, a jump or the glider: the
  speed keeps its size and turns down the face. After a longer fall the next face starts
  from the fall speed, since the air move keeps none of the slide's horizontal speed.
  On the face the avatar counts as on the ground, so a scene's push loses its vertical speed
  there, as in unity-explorer; a push up that launches the avatar lifts it off the face as it
  would off the ground, and while an air jump holds the height a push keeps its speed, as in the
  air. A fall of more than 8 m stuns where it reaches the face; the slide adds nothing to the
  drop. Sliding, the avatar is in the air for the jump (the coyote time, then the air jump) and
  the glider stays closed. On the face the ground for the air jump is the walkable floor under
  the centre, and a press on the tick that reaches it is spent as a landing, as over the ground.
  Faces that hold it still, such as a groove, leave it stuck, which counts as ground for the
  jump, the fall and the pose, not for the horizontal move, which keeps the air's acceleration:
  no fall speed builds up, and a press jumps from the ground. Kept differences:
  - unity-explorer counts the corner of a ledge or a step under the capsule's rim as a steep
    face, so its avatar can hang on an edge, stuck. Here an edge with walkable ground under the
    centre (the tread below a step), or with nothing under the centre where a face would be, is
    no steep face, and the avatar walks or falls off it. Don't copy the hang: an edge has no
    face to slide down, and the capsule's hit on its corner takes the normal of the capsule's
    own surface there. A face steeper than about 85.5° passes under the centre beyond the ray's
    reach (3.6 m below the feet), so the corner of a ledge over a deeper drop, touched that
    steeply, reads as such a face while the capsule touches it: meanwhile a fall gathers no
    height toward a hard landing and the glider does not open. A hit on a face with the same
    normal, within 1°, as the face the capsule rested on the tick before stays that face
    whatever the ray finds, so the slide holds down to the foot (within about 3.4 m of it at
    85°), where the ray finds the floor in front of the face; `steepContactAngle` in `ground.ts`
    gives the geometry. It compares normals, not planes, so near the foot of a meshed slope a
    seam of over 1° between its faces still turns the slide into a fall.
  - unity-explorer keeps the slide's horizontal speed in its gravity speed once the avatar leaves
    the face, through a jump and the glider, until the ground: a slide off the end of a ramp flies
    on forward. Here only the tick past the edge moves along the face. The air move keeps none
    of it after that, since it has no speed apart from the move and the pushes to keep it in, and
    only a face reached within 0.14 s takes it on.
  - Each tick the model takes the speed the avatar moved at, short of what its reply asked, so a
    slide the faces hold back gathers no speed. unity-explorer keeps building its slide speed
    meanwhile, and a fall off the face starts at it. Kept because the same rule keeps a move up,
    down or along the face from giving the slide speed, and keeps jumps into a face from
    climbing it (next bullet; `slideResync` in `vertical.ts`).
  - Stuck means that over the last frame the avatar moved at most 0.19 m/s and at most half the
    speed that frame asked of it along the face (at least 0.01 m/s), as the engine reports the
    frame: the velocity it applied and the one the avatar moved at, since the transform the
    scene is sent misses a slow move on most ticks (`updateSlope` in `slope.ts`). A stuck
    avatar presses down the face at 0.3 m/s, so it slides again once the faces let it go.
    unity-explorer counts a move of at most 3.2 mm in a frame, which depends on the frame rate,
    and its gravity always asks for a frame of speed down the face. Here a slide the faces hold
    asks for a frame's gravity each frame, since the model takes what the avatar moved at, while
    the top of a jump against a face, or the start of a slide, asks for as little and the avatar
    makes it: it is no ground to jump from again at any frame rate, so jumps into the face do not
    climb it.
  - A steady physics force down stops on the face with a push's vertical speed: the model takes
    a frame's physics impulses and forces as one push, and tells a force from an impulse only for
    the part up to g that pushes up. unity-explorer adds that force to gravity, so it speeds the
    slide up. A legacy force is outside this rule: while one acts, `legacy-push.ts` carries the
    vertical speed (above).
- **The engine moves the local player at most 50 m/s horizontally and 50 m/s vertically,
  whatever a scene asks.** Any scene the player is in can write `AvatarMovement`, so
  `avatar_movement.rs` caps the horizontal part of the velocity it applies at 50 m/s in the same
  direction, and the vertical part at 50 m/s (`MAX_SCENE_SPEED`), and moves nothing for a
  velocity that isn't finite. The two parts are capped apart so that moving horizontally doesn't
  slow a fall: one cap on the whole velocity would, and a scene that models its fall separately
  would then get ahead of the avatar. Moving 50 m/s horizontally while falling at 50 m/s is about
  71 m/s in all. A scene's impulse or force that isn't finite adds nothing to the external velocity
  the engine reports, and each component of one is bounded at 1e6 (`MAX_PUSH_COMPONENT`), so
  their sums over entities and frames can't overflow: an infinity or NaN there would stay in the
  movement scene's push speed. The movement scene caps the velocity it sends at the same 50 m/s
  (`MAX_SPEED`); the two constants are kept apart on purpose, since the engine
  and the scene can't share one. unity-explorer clamps the speed pushes give at 50 m/s
  (`MaxExternalVelocity`).
- **The glider's opening and closing sounds go out with the avatar's animation.** The movement
  scene (`movement-scene/src/sounds.ts`) lists them in `MovementAnimation.sounds`, the
  route the footsteps, jump and landing sounds take, so they play on the avatar's audio with the
  clips that open and close the glider, and other clients that play the animation hear them too.
  unity-explorer plays them for the local player only. The idle and moving loops are the scene's
  own audio sources, kept on the player around the glider: they fade with distance and pan with
  the camera, as the one-shots at the avatar do, but on the scene sounds' curve `(1 - d / 75)²`,
  where the one-shots take the movement sounds' `1 / d` (below). unity-explorer plays them at the
  glider of every avatar on the avatar mixer; here they play for the local player only, on
  purpose: other players hear the opening and closing sounds, and their gliders need no loops.
  - The loops follow the Scene volume and the one-shots the Avatar volume; unity-explorer puts all
    four on the avatar mixer. The loops' level changes every tick, and `MovementAnimation.sounds`
    starts one-shots with no volume of their own, so the loops stay scene audio sources, which
    play on the Scene bus.
  - The loops' level follows the player's published horizontal velocity, scene pushes included;
    unity-explorer takes the character's own move (`MoveVelocity`), without external velocity. A
    scene's impulse or force (a wind area, say) that carries a hovering glider at 6 m/s along a
    world axis raises the moving loop to full volume here.
  - The loops' level is the larger of that velocity's two horizontal axes divided by 6 m/s, not the
    speed, as unity-explorer computes it, so the mix depends on the heading: at the glide's default
    top speed of 6 m/s along a world axis the moving loop plays alone, and on a diagonal it falls to
    about 0.71 with the idle loop at 0.29. It is kept on purpose, to sound as unity-explorer does.
  - unity-explorer silences the glider while an avatar modifier area hides the avatar, and on a
    player it hides as blocked or banned (`HiddenPlayerComponent`). Here the loops and the
    one-shots keep playing under an area: the movement scene can't tell that an area hides the
    avatar. Blocking and banning don't reach the loops either way: they play for the local player
    only, whom neither hides.
- **The glider's opening and closing sounds and the slide's play 8 dB under Unity's.** Every sound
  a scene lists in `MovementAnimation.sounds` plays at volume 0.4, Unity's level for steps, jumps
  and landings; Unity plays the glider's and the slide's at 1.0. The engine knows a movement sound
  only by its file, so it cannot tell a glider or slide sound from a step. This holds until the
  volume is a protocol field beside `MovementAnimation.sounds`, which the scene sets per sound.
- **Movement sounds fall as exact `1 / d` to 32 m, then fade to silence at 50 m.**
  unity-explorer keys the movement sounds' rolloff at each doubling of distance from 1 m to
  32 m, gain halving from 1 to 1/32, and interpolates between the keys. Those keys sample the
  inverse-distance law (gain `1 / d`, halved by each doubling of distance), so here the gain is
  `1 / d` itself: it matches the keys and needs no key table. From 32 m both fade to 0 at 50 m
  on a cubic Hermite that starts on the slope of `1 / d`, so the fade leaves it without a kink
  (the arithmetic is on `Rolloff::fade`).
- **A loading screen that stops moving for 2 minutes ends in Connection Error.** unity-explorer's
  `LoadingScreenTimeout` counts 2 minutes in all, and shows Connection Error only on the first
  entry; an in-world teleport that runs out ends its loading screen silently or falls back to the
  previous realm. Here the 2 minutes restart whenever the loading moves forward (a scene model
  loaded, or the next stage began), so a slow connection that keeps loading never sees the
  dialog, and any loading screen that stops, in-world teleports included, shows it. The loading
  carries on behind it: a loading that moves again, or finishes, closes the dialog. Continue (the
  web only) drops the place from the address and loads the page again, still signed in, so it
  opens on the lobby, as unity-explorer's Continue runs its sign-in flow again. The desktop dialog
  has only Exit Application: once a world is entered the engine can't return to the lobby without
  a restart.
- **A service that hasn't connected is named, and nothing waits for it.** unity-explorer's
  `EnsureLivekitConnectionStartupOperation` holds the first entry for 30 s waiting for its rooms
  and then fails it with Connection Error. Here the player enters at once, and each service the
  realm uses that is still connecting after 30 s shows in the Multiplayer status as "not
  connected": the avatar connection (Pulse, "Avatars"), and the realm, scene and island rooms.
  Avatars travel over Pulse alone, and chat, voice and scene messages over the rooms, so a player
  can be missing either one, and a hold on either-or would let the other fail silently; with
  everything down it would block entry, where the player can still play alone. Nothing is named
  where there is no multiplayer by design (a preview, a local realm, an offline adapter, disabled
  comms), after Pulse stopped on purpose or for good (a ban, another device), or while the world
  is held. unity-explorer's status check before sign-in (archipelago and gatekeeper, three tries)
  is not ported.
- **Session Ended follows `alfa-stop-on-duplicate-identity`.** With the flag on, another sign-in
  of the account (Pulse's `DuplicateSession`, or LiveKit's `DuplicateIdentity`) shows Session
  Ended with Exit Application only, and nothing closes it. With it off, the multiplayer status
  line says the identity is connected elsewhere, as before. Either way the rooms stop reconnecting
  until the next realm change, where unity-explorer stops them only under the flag. LiveKit's
  `ParticipantRemoved`, which unity-explorer also reads as another device, stays a retryable drop
  here: Pulse's `DuplicateSession` is what tells this client. The dialog is drawn as
  unity-explorer's error popup with its connection-lost icon.
- **An untrusted start-up realm stops on the launch gate, not on a dialog of its own.** The rule
  follows unity-explorer's: loopback on any scheme; over https the named `decentraland.org` hosts,
  any host under `decentraland.zone` and a custom base domain; the catalyst server list. Kept
  differences: the named hosts count over https only, where unity-explorer trusts them on any
  scheme, because on cleartext whoever sits on the network answers as the host; the question is the
  gate other launch parameters stop on (Exit first, Continue behind Advanced), with its copy; the
  engine starts held on the home realm and travels on Continue, where Unity asks before it sets any
  realm; the realm provider, worlds server and catalyst the session resolved are trusted without the
  lookup, which is what lets a dcl-one node serve its own realms; a server list that cannot be read
  asks the player, where Unity's start-up fails; a listed catalyst matches without regard to
  trailing slashes. Exempt here beyond local scene development (`--preview`, `--editor`): runs
  with nobody to answer (`--autopilot`, `--testing`, `--system-scene`). `--content-server` exempts
  nothing, since it repoints the realm's scene and asset fetches and says nothing about the realm:
  its override is left out of the boot on the held home realm and given to the launch's realm by
  the first change there that lands. On web no link parameter exempts a realm, `preview` included,
  because a link can set it; a preview served from loopback passes anyway. The web page reads the
  server list only when the link leaves the session's catalyst where the gate does not ask about
  it: with an untrusted `baseDomain`, `gateway` or `catalyst` the lookup is skipped and the realm
  is asked about, so no server a link chose is contacted before the player answers. The gate can
  also stop asking: behind Advanced the player may have it remember the exact values shown, on that
  device, and take that back in Settings, where unity-explorer asks at every start. A remembered
  value is one exact `name=value` pair, never a parameter as a whole, and never a `systemScene` or
  a cleartext address off the machine: whoever answers there at a later launch is not who the
  player allowed.
- **`/open_deep_link` refuses a realm the launch would ask about.** unity-explorer opens its
  ChangeRealm prompt for a deep link that reaches a running client. No link reaches a running
  client here yet, and the permission prompt belongs to a scene, so the command that stands in
  for one refuses instead of entering unasked.
- **Rich text draws part of TextMeshPro's tags.** `TextShape` and `UiText` read them in
  `update_world/rich_text.rs`, and `TextShape`'s `lineSpacing` is applied in
  `update_world/text_shape.rs`, in hundredths of its font size between lines, as TextMeshPro
  does. `<link=label>` labels a `UiText` span: the label reaches the scene as the pointer
  event's `meshName`. Differences:
  - A tag hides only when the explorer draws it with the value given; any other tag stays in
    the text as written. That includes the tags TextMeshPro knows but the explorer doesn't
    draw yet (`<align>`, `<sup>`, `<font-weight>`, `<sprite>` and the rest), `<link>` with no
    label, `<mark>` with a refused colour, and `<link>` on a `TextShape`, which has no pointer
    label. TextMeshPro hides all of these. Showing them tells a creator what this explorer
    draws, and keeps a tag from changing deployed content later when it starts to be drawn.
  - A `<size>` of zero or less draws at 1/100 of the text's font size, and one that isn't a
    finite number shows as text. On a `UiText`, which rasters each size it draws, a `<size>`
    draws at whole units of the font size. A `TextShape` rasters its glyphs at one size and
    scales them to the span's, as TextMeshPro does.
  - A `lineSpacing` or `fontSize` that isn't a finite number is ignored, as there is no size to
    draw it at.
  - `<cr>` is stripped like every carriage return: drawing a line over itself, as TextMeshPro
    does, isn't supported by the layout.
  - An absolute `<size>` on an auto-sized `TextShape` is taken against its `fontSize`, not the
    size the fit chose, because the spans are built before the fit.
- **Loading screen tips follow `alfa-audience-loading-screen-tips` only.** The flag's `tips`
  variant lists the tips for new players and for players on their third launch or later. The HUD
  asks the engine for the flag and reads the payload as the engine reads one (the enabled `tips`
  variant); keys match in any case, and keys this client has no tip for are left out. When an
  audience's list has none left, the HUD shows its own list for that audience, which mirrors the
  flag's value; unity-explorer falls back to its older tips there, filtered by `alfa-loading-screen-tips` or
  `alfa-temporal-loading-screen-tip`. Neither of those flags is read, and the older tips are not
  ported. The tips are asked once the bridge scene is up and answered once the flags are read, so
  a loading screen that opens before then shows the built-in tips.
- **An NFT frame animates a GIF or WebP.** Unity tells an NFT's `image_url` apart by its
  `Content-Type` and plays a video, but has no GIF decoder of its own. The engine tells the
  media by the file's first bytes, read through the `ipfs` reader, and decodes an animated GIF or
  WebP (OpenSea's image CDN serves a GIF token as an animated WebP), on desktop and on the web,
  showing each frame for its delay (100 ms for 10 ms or less, as browsers do). The frames are
  downscaled under a memory budget; past it the token shows its first frame
  ([NFT frames play their media](../../../../docs/adr/2026-12-03-nft-frames-play-their-media.md)).
- **An NFT's video never takes a scene screen's slot.** Unity plays every NFT video it finds. Here
  NFT videos play under their own cap of two, nearest first, beside the scenes' `max_videos`, and
  never report state to the scene. As in Unity, they loop at full volume and are silent outside
  their scene.
- **A file Unity can't type is drawn as a still.** A file whose first bytes are neither an
  animation nor a video, or whose first bytes can't be read, is drawn through the image loader;
  Unity shows the frame empty when its `HEAD` request fails or names neither an image nor a
  video. Unity's 8 MiB limit on a still NFT image, which applies only with its texture converter
  off, is not applied.

## Deliberate choices that look like mistakes

- **The imposter debug tint wraps boimp's shaders at runtime.** Explorer owns the requested
  tile identity and sets the per-mesh color tag. Session-only forward wrappers delegate
  sampling, lighting and depth to boimp, keeping its render and bake shaders general-purpose.
  Turning the tint off restores the original shaders.
- **Fog does not hide the loading edge.** The fog is the sky preset's: one exponential density
  (0.0005 per metre) and a colour by time of day, as the Unity client renders it. It does not
  thicken with a shorter scene load distance, so the edge of the loaded scenes shows through it,
  and a scene's global light does not tint it. A scene sets fog colour and density with its fog
  component. The Off setting is no fog at all.
- **Scene labels lay out as in the Unity client, not as in CSS (#1976).** A label with an `auto`
  axis (every react-ecs node since `@dcl/sdk` 7.5.0) sizes to its text, and its entity's
  `justifyContent` and `alignItems` place it; `textAlign` acts only inside the text's own box, so
  an unstyled label stretched across a row is not centred. A label sized in px or % on an axis is
  a box its text aligns inside by `textAlign`. A label with no size draws over its entity and
  takes no space. Every label's text box has the margin (top 4, right 4, bottom 2, left 2 px)
  and padding (top 4, right 2, bottom 4, left 1 px) that the Unity client's default runtime UI
  theme gives scene labels; CSS adds none. They are logical pixels like every other scene size,
  so on a display with a scale factor of 2 they are twice the size the Unity client draws, which
  counts them in device pixels. Scenes are authored against the Unity client, so its label
  spacing is kept. A scene input's text is inset 2 px from its sides, CSS's default
  `padding-inline`, not the Unity theme's 12 px; a larger inset belongs in react-ecs, where a
  scene can see and override it. The label spacing is an engine default that a scene cannot
  override; if react-ecs starts sending a default label margin and padding, both clients drop
  theirs at the same time, or new scenes get the spacing twice.
- **Scene text has its own sans-serif family, whose regular weight is SemiBold (#3684).**
  The protocol's `Font` names a kind of font, and each client picks the files. Scene UI and
  `TextShape` draw `F_SANS_SERIF`, the default, in Inter at its 24 pt optical size: SemiBold for
  plain text and Bold inside `<b>`, with their italics inside `<i>` (`FontName::SceneSans`, chosen
  by `builtin_family` in `update_world/fonts.rs`). Inter SemiBold is what the Unity client draws
  plain scene text in, and scenes are authored against that weight: in a regular weight a HUD's
  labels look thin beside it. The engine's own UI keeps Noto Sans (`FontName::Sans`), so the two
  families give `Regular` and `Bold` different weights on purpose. A `fontSrc` that gives no face
  falls back to the same family as its `font`. `F_SERIF` is Noto Serif in both clients.
  Inter is one more face in the font database every text falls back through, and for a
  character a text's own face lacks cosmic-text tries the faces nearest the asked weight first,
  by face id among those. Two effects are accepted. A character Inter lacks and Noto Sans has
  (Cyrillic Supplement, phonetic and Latin Extended-C and D letters, letter-like symbols such as
  ℝ, some combining marks: 914 code points) is drawn in sans-serif scene text from a bold Noto
  face, Noto Sans Mono Bold first, because 700 is the weight nearest 600. And in bold text of
  any family, the engine's UI included, a character no bold Noto face has and Inter Bold has
  (⌘, ①) is drawn from Inter Bold, ahead of the regular faces and the colour emoji face.
- **An emoji in scene text follows its presentation.** `build_text_spans` decides each grapheme
  by Unicode's default presentation (`Drawn` in `update_world/text_shape.rs`). An emoji whose
  default presentation is the emoji (😀), one a variation selector asks for (❤️) and a sequence
  go in a span of their own, untinted, in the colour emoji font, whatever the text's face has.
  A lone character whose default presentation is text (©, ❤, ▶, ♥, ↔) is text: the span's face
  draws it in the text's colour where it has the character, so `▶ Play` is drawn with Inter's
  triangle and a card's ♠ with Noto Serif's. Where the face lacks it (ℹ in Inter, ❤ in Noto
  Serif), the character is left to glyph fallback in an untinted span: another text face draws
  it, or else the colour emoji face does, and a tint would colour that face's image. A glyph a
  fallback text face draws there is white, whatever the text's colour. A scene `Input` and
  `Dropdown` lay their text out in one face with no spans, so glyph fallback decides there. A
  lone character comes out as in a label, but an emoji with a variation selector is drawn by
  the face in the text's colour where the face has its character (❤️ in Inter). The engine's own
  UI does not split emoji out either.
- **Chinese scene text is drawn from a face fetched on first use.** No bundled face has kana
  or ideographs. A run of them the text's face lacks (`is_cjk` in `update_world/fonts.rs`) is
  drawn in Noto Sans SC, in the text's colour.
  - *Fetched, not shipped.* The face is one 2.5 MB file, 7,946 characters, at Fontsource's
    jsDelivr path, pinned to a package version. That is the host a `fontSrc` family name already
    resolves through, and no build grows for a player who never meets such text. A player that
    host does not reach sees the missing-glyph rectangles.
  - *The text waits for the fetch.* A text with such a character is drawn when the fetch ends or
    fails, its other characters included, as a text waits for its `fontSrc`. Drawing it first
    would shape it twice and move it when the face lands. A text already drawn keeps what it
    shows meanwhile. Where the host does not answer, the wait is about two minutes (30 s for the
    headers, four attempts) and then the rectangles are drawn; a transfer that keeps making
    progress is never cut off.
  - *A full atlas drops glyphs.* A `TextShape` draws these glyphs from an atlas of their own
    (`CJK_ATLAS`), so thousands of distinct ideographs fill that one and no family's. It is
    shared by every scene and kept for the rest of the session: one scene can churn or drop
    another scene's Chinese glyphs, and a glyph that does not fit draws nothing. Rastering at a
    lower resolution to make room would change the spread the outline and shadow are measured
    in.
  - *Not covered.* Japanese beyond kana: the file is the Simplified Chinese one, so kanji take
    those forms, and it lacks 378 of the 2,965 JIS level-1 kanji (労, 仏, 厳), the wave dash 〜
    and the half-width katakana. Rare Chinese characters (1,042 of GB2312's 3,008 level-2 ones;
    4 of its 3,755 level-1 ones). Hangul. Bold and italic: the face is the regular weight for
    every style. A character `is_cjk` names that the file lacks waits for the fetch and then
    draws the rectangle. A scene `Input`, a `Dropdown`, name tags and the engine's own UI do not
    split these runs out or start the fetch; once another text has, glyph fallback reaches the
    face for them.
- **glTF occlusion textures are ignored.** Scene materials drop a glTF's occlusion texture, so
  baked ambient occlusion does not darken the ambient light. The Unity client's scene shader
  does not sample it either, and content is authored against that look.
- **A player walks out through a collider it was placed inside.** A collider the player
  overlaps when `movePlayerTo` completes or is cancelled part way (a chair's seat), and one that
  is put in place, or switched back on by the size and bounds checks, around the player (a level
  built after the player was moved to its spawn), is left out of the player's collision while the
  overlap needs correcting: it crosses the capsule's centre line or would push the player more
  than 1 mm. The
  player is not pushed out of it sideways, walks through it, and cannot move further into it
  where it only partly overlaps the capsule. Once the scene moves the player, the player is
  lifted out of one whose way out is up (a floor it was placed slightly inside), and the collider
  is solid again. Getting out is never reported as a collision push in `AvatarMovementInfo`,
  because the movement scene adds a push to its velocity and a 0.3 m push-out in one frame would
  launch the player. Every other collider stays solid meanwhile. A collider that moves onto the
  player does not join: it pushes, and the push is reported. That includes one whose scene puts
  its `MeshCollider` again as it moves: a collider that replaces one of the same entity that was
  in place, on and in the player's collision has moved, not appeared. One that was pointer-only
  and becomes physical (a seat as the player sits) has appeared, and so has one of another
  entity under the same id (a replacement glTF's). The colliders the player overlaps at
  `movePlayerTo` are taken after the tick's collider moves, so a piece the scene brings to the
  destination in the same tick joins. Two consequences: a collider a scene spawns on the player
  to hold it (a cage, a door closing on it) does not hold it, and a collider switched back on by
  removing `DisableCollisions` does not count as appeared, so it pushes and the push is reported.
- **Colliders are bounded by the scene's rectangle, meshes by its parcels.** A scene collider is
  off as a whole while its box reaches outside the rectangle around the scene's parcels or above
  the scene's height limit; the shaders clip meshes to the parcels themselves. One large collider
  often covers an irregular scene's whole footprint: Genesis Plaza's ground and building colliders
  span the notches its road scenes sit in, and a test against the parcels would turn them off as
  a whole. Unity (`333aa8826979186f1380058cc75f74b9630e4879`) tests the same rectangle, with the
  same allowance at the edge. The height limit splits the same way: colliders take one limit from
  the scene's whole parcel count, as Unity does, while the shaders clip each connected group of
  parcels at its own, so over a scene in several pieces a collider can be on above the height
  its mesh is drawn to (two parcels apart: meshes to 20 m, colliders to 31.7 m), where only the
  scene's own raycasts and trigger areas meet it. The box tested
  for a mesh collider is the mesh's own box turned with the collider, which can be larger than the
  mesh: a wall that runs diagonally in its own model can turn off while it is still inside the
  rectangle. Triggers are not tested in either client. Preview, loopback and editor runs draw
  out-of-bounds geometry and leave its colliders on too, so a creator can stand on, bump into
  and select what reaches outside; every other run turns them off.
- **The map carries over upstream's marker rules as they are**, so the two clients' maps match.
  A place of several parcels is marked on the parcel a walk over them stops at, which depends on
  their order and is not always the middle one; a cluster stands half a parcel south-west of the
  average of its markers; the clustering grid is coarser at zoom level 2 (27 parcels) than at
  level 1 (25); the other players are read when the People layer comes on and after a teleport,
  not on a timer; a route keeps its destination across a teleport; and an empty search says "No results
  founds".
- **`UnapprovedPathMode::Allow`** in the asset server: bevy's check only admits paths under
  the executable's assets directory and the IPFS cache lives elsewhere. Containment is done
  in `ipfs_path.rs` instead. See the security page.
- **Only a url's cached file is dropped when its asset fails to load.** A load its loader rejects
  drops the entry it read, once per entry per session, when that entry is filed under a url, and
  every asset that failed on it is then reloaded once. So a url whose bytes never decode is
  downloaded again in every session. An entry under a content hash is never dropped this way: it
  was checked against the hash before it was written, so a bad one is the asset processor's
  output or disk damage, which belong to the processor and the disk, not to a retry.
- **The service worker does not answer content requests from the content cache.** The engine
  reads `ipfs-path-cache-v2` itself before it queues a download (`crates/ipfs/src/lib.rs`, the
  variants client), so a lookup in the worker could only repeat that miss; the worker only trims
  the cache. A hit missed in between (the same hash finishing under another url, another tab), or
  one that appears before a retry (the engine reads the cache only before the first attempt),
  costs one more download of the same bytes (#726).
- **Web-only engine switches are page params**, not `LaunchOptions` fields.
- **`CommsApi.consumeMessages` resolves to a bare array** of `{ sender, data }`, not the
  protocol's `{ messages }`, because unity-explorer, the client scenes are tested on, returns
  the array. Changing it to the protocol's shape would break those scenes here.
- **A scene's messages use the scene room that carries the scene.** The message bus and topic
  messages, sent and received, and the `isConnectedSceneRoom` flag in `RealmInfo` all ask
  `comms::scene_rooms::SceneRooms`. A message sent while that room is connecting or reconnecting
  waits in the room's channel and goes out once it is connected; with no room that carries the
  scene it is dropped. The flag is true only while that room is connected. A client's room carries
  the scene the player is in. In a local preview or a world with one scene it carries every scene
  of the realm.
- **A Cast presentation bot's topic messages reach the scene.** A scene message from a sender
  that is not a wallet is dropped, except from `authoritative-server` and, on the `presentation`
  topic only, from a non-empty `presentation-bot:` identity arriving on a LiveKit transport of
  the receiving context that carries the destination scene, which the scene reads as the
  message's `sender`. A transport whose `ConnectionHealth` is not connected delivers none; only
  socket rooms carry that component, so the connection state of a LiveKit room does not gate the
  message. The gatekeeper mints that identity for a holder of the place's streaming key and
  LiveKit stamps each packet with the identity of its sender's token, so a player, whose identity
  is a wallet address, cannot send as the bot.
- **Native HUD preferences are persisted by the engine** (`hud-prefs.json`), because CEF's
  `localStorage` does not survive.
- **Web is Chrome only.**
- **The ground has no normal maps.** Unity's ground material binds ground and sand normal maps,
  but its shader variant is built without its normal-map keyword, so they never reach the
  lighting. Bringing them would make the ground bumpier than Unity's; they stay out until Unity
  applies them.
- **HLS plays natively on the web.** A media source is assigned to the element's `src` whatever
  its format; there is no hls.js. Desktop Chrome plays TS and fMP4 HLS, live streams included,
  through a plain `src` with `crossOrigin = "anonymous"`, and its frames copy into a
  `VideoFrame`. HEVC in HLS and Chromium builds without proprietary codecs do not play; neither
  is a target.
- **The end-to-end tests use no Playwright.** They drive the client through its console on both
  shells, so one spec runs on the web and the standalone, and what they need from a browser (real
  input, pages outside the client such as sign-in, screenshots) the in-repo web driver does
  natively over the DevTools pipe; no Puppeteer, WebDriver or Synpress either. react-web's own
  Playwright tiers and the scene-kill harness are outside this decision and are not supplied
  in this public checkout. See the
  [ADR](../../../../docs/adr/2026-10-29-explorer-tests-through-the-console.md).
- **The automation surface ships in every build.** The console commands, the HUD and input
  commands natively, and the loopback `dcl/console` server behind `--automation-token` are the
  client's agent surface, so people's own agents drive the deployed clients instead of rebuilding
  the plumbing. The preview-only commands stay preview-only. Same ADR.
- **Collectible cache retention must be generic** across wearables and emotes, and an emote's
  ownership is its membership of the avatar's animation graph. A pruning PR that special-cases
  emotes (#1323) is parked for that reason.
- **Definitive failures on hash-keyed content reads are remembered for the session.** Outside
  preview, a definitive failure (404 and similar) is remembered for that URL when read by hash.
  A catalyst only activates an entity once it holds all of its files, so the answer is final.
  Other reads and failures keep the 10 s retry. Preview asks again on every read (#727).
- **A download checked against its content hash fails on a mismatch.** The failure follows
  the 10 s retry window for dropped transfers. The read that starts the download determines
  whether to check its bytes. Other reads joining the same URL share its result, which can be
  unchecked if the first read used a URL key or a name the check cannot verify. A read under an
  unverifiable content name stays uncached. The content-hash cache serves every origin, so it
  accepts only verified bytes. All 4574 sampled files from live scenes, worlds,
  wearables and emotes matched.
- **Camera layers are identified by entity**, not by an explicit layer number; the cleanup in
  #1320 waits on the protocol change.
- **`-logFile` with one dash is accepted** (rewritten to `--log-file` before clap, `main.rs`):
  the benchmark harness spells it that way. See the benchmark page.
- **The benchmark log carries markup a Rust log wouldn't**: `<color=#…>` tags and a
  `DebugLogReportHandler:LogExceptionInternal` line in every exception block, the shapes the
  harness's parser counts exceptions by. Every error-level event counts as an exception.
- **The benchmark warm-up arrives in world.** A launch without a CSV destination signs in,
  loads and only then ends, so the stored guest and the caches exist before the measured runs.
- **The benchmark guest is local.** Under `--autopilot` the guest key is made on the machine
  (or by the shell on web) and kept, instead of a thirdweb guest wallet: thirdweb refuses
  `localhost` origins, and a kept root key lets an expired identity be signed again with the same
  address. Only that guest signs in under `--autopilot`: an account stored on the machine is
  never used by a benchmark run, where scenes may fetch and sign requests without a prompt. The
  engine ends a run signed in as anything else with exit code 1, and a kept key that cannot be
  read fails the run instead of becoming a new account.
- **The benchmark's GPU time leaves out queued uploads and standalone submits.** Two empty
  compute passes bracket the frame as the first and last nodes of the render graph, so both
  timestamps reach the GPU in the frame's own submission. A bracket submitted on its own ahead of
  the frame also counts the render world's CPU time up to the submission, which on a CPU-bound
  frame is most of the sample (measurements (evidence supplied for the task)).
  See [GPU time](benchmark.md#gpu-time).
- **The profiler is opt-in.** The
  `performance-profiler` cargo feature (Bevy's `trace` spans, the scope profiler's layer, its
  console commands and the Render and Profiler debug panel sections, the counting allocator,
  Bevy's render and system-information diagnostics) is out of `default` and of the web build's features: those
  inputs cost every frame even while nothing records (process CPU per frame +2.1% with recording
  off, +9.8% with it on, native release on an Apple M4 Max), and a macOS build with the feature
  renders incorrectly, recording or not ([profiling](profiling.md)). Tracy covers native
  profiling. A build with the feature, native or web, profiles Bevy's systems. On the web,
  Bevy's `tracing-wasm` layer marks and measures every span on the page's performance timeline,
  entries nothing clears, so a web build with the feature grows the page's memory and main-thread
  time over the session; Bevy keeps that layer, since only profiling builds pay for
  it. Recording stays a runtime switch within a `performance-profiler` build. See
  [profiling](profiling.md#profiler-profile_top-count---sort-metric-profile_enable-onoffreset).
- **The analytics performance event reads the sampler's snapshot.** `PerformanceMetrics` counts
  hiccups against the sampler's threshold (the larger of 50 ms and two target frames, so 66.7 ms
  at a 30 FPS cap), takes real frame times with no 250 ms cap, and is sent once per 15 s sample,
  in world and focused only, instead of once per 1000 frames of virtual time through loading
  screens and unfocused windows. The old event's own sampling was removed rather than kept beside
  the sampler. Dashboards comparing across this change see a step from the definitions.
  The event records the applied threshold, raw hiccup counts and measured sample counts for CPU
  and, when readings are available, GPU. These counts let dashboards compute session rates.
- **Bevy stays on the 0.16 fork for now.** Security-relevant dependencies (V8 and deno,
  libwebrtc, ffmpeg, wgpu) get bumped inside it. Whether to ever move the bevy version is an
  open discussion, not a decision.
- **The HUD scales with the window, with no legibility floor.** `--ui-scale` is
  `min(width / 1920, height / 1080)` (`library/explorer-core/lib/hudScale.ts`), the same rule
  the Unity client's canvas follows, so one layout holds at every size: nothing wraps, hides or
  collides in a small window, and a 4K window gets a proportionally larger HUD. The 0.25 and 4
  bounds only keep the value finite for the layout boxes that divide by it. Known limitation:
  text shrinks with everything else. A 16 px label is about 10.7 px in a 1280x720 window and
  about 5 px at 640x480, which is not legible. A floor on the scale would trade that for a
  layout that no longer fits the window at those sizes.
- **The open chat does not fade out when idle.** Its message column stays tinted and the
  conversation rail is on screen for as long as the chat is open, with Nearby's tab on it even
  when there is no other conversation, so the chat's controls stay reachable without first
  waking the panel. Only the title bar and its navigation wait for hover or focus.
- **The sidebar keeps two controls unity-explorer lacks, and differs from it in three details.**
  The rail's Scene permissions button and the "..." menu's Debug row stay: they reach what
  unity-explorer has no rail entry for. System's Mouse / Key Controls row draws no key, since the
  engine binds no action to it, and opens Settings on its Controls tab, where the key bindings
  are, in place of a controls panel. The AUDIO panel's In-World Music & SFX slider sets the
  engine's Scene and Streaming volumes together, UI SFX its System volume and Avatar & Emotes
  SFX its Avatar volume, which are the engine's names for unity-explorer's mixer groups. The
  minimap's online count is the engine's list of players nearby, without the player, where
  unity-explorer counts the remote participants of its island and scene rooms.
- **Places is one grid.** The page has no separate Live Now or Featured sections: every
  destination appears once, in the order of the chosen sort, and a featured place carries a
  ribbon on its card. The layout is the Unity client's, so a place is found the same way in
  either client; search, the category chips and the sort all act on the one grid.
- **Settings tabs are Graphics, Sounds, Controls, Chat; key bindings sit under Controls.** The
  row is the Unity client's, so a setting is found in the same place in either client; any other
  category the engine sends follows in the engine's order. Key bindings are (action, keys) rows
  from the bindings relay, not engine settings, so they get a card of their own below the
  Controls rows instead of a tab, and the Controls tab is there even when the engine sends no
  Controls category.
- **The rail's order is fixed.** From the top: Sidebar settings, Me, Backpack, Map, Discover,
  Shop, System, Notifications; Scene permissions, Volume, Emotes, Friends, Camera, Nearby Voice,
  Chat, as unity-explorer's after its Backpack button (unity-explorer #10750). Me, Discover and
  System open a panel of rows beside the rail: Me has Profile and Badges, then Sign Out (a
  sign-in on the web, a guest's included) and Exit (where the page can close); Discover has
  Events, Places and Communities, Events and Communities with their counts; System has Settings,
  Mouse / Key Controls, Create, Report Bug and the help links. Shop opens its panel where the
  Shop runs in world, and the web Shop in a new tab elsewhere. Volume opens the AUDIO panel's
  four sliders; Camera opens the rows Take A Shot and Gallery. The Night/Day controls are in the
  minimap's footer, as unity-explorer's.
  The end-to-end suite reads these buttons by name
  (`apps/bevy-explorer/e2e/specs/navbar.test.ts`).
- **A guest signs out as unity-explorer's does.** Sign Out ends a guest's session and keeps the
  guest, and so does an account signing in. The next start does not sign the guest in on its own,
  and Play as guest brings the same guest back: on the web its kept sign-in, or its kept wallet
  session once that sign-in has run out; on the desktop client its kept wallet session, since
  Sign Out drops the sign-in the engine keeps (`/logout --forget`). The desktop client signs out
  from the start lobby only: the engine refuses a sign-out once the world is entered.
- **The Shop tab is kept.** The menu's top bar has Shop and the rail has a Shop button. Shop is
  a destination of this HUD, and matching another client's tab row is not grounds for dropping
  it.
- **A control without a function is hidden, not shown disabled.** The HUD renders a button, tab
  or menu row only when it does something. A dead or greyed control promises a function the
  HUD does not have and reads as a fault; the control appears when its function exists. The
  Portable experiences button follows the same rule and shows only while an experience is
  active.
- **The embedded assets stay in plain git, not Git LFS.** `crates/assets/build.rs` embeds whatever
  is on disk, so an LFS pointer would compile and be wrong at runtime, and an LFS checkout would
  have to be pulled by every Explorer build and matched by every check that hashes the build's
  inputs. The build fails on a file that is an LFS pointer. Revisit if the landscape folder
  (`crates/assets/src/assets/landscape`) reaches tens of MB.
- **Avatar processing has no frame budget.** `process_avatar` processes every avatar whose parts
  are written, whole, in the frame it becomes ready, outside the instantiation slice. It was
  measured before deciding (web build in Chrome, 60 fps target, 64 and 200 demo avatars in base
  wearables spawned at once and then re-dressed three times). The scene spawner writes avatar
  parts under the slice, so avatars become ready one or two a frame, at most five: the longest
  frame of avatar processing took 1.7 ms against a slice of 4.17 ms, and an avatar takes 0.35 ms
  at the median. That is well under a slice of its own, so a gate would only move a millisecond
  or two of work to a later frame. The `instantiation/avatar_processing` diagnostic and the
  Instantiation section of the debug panel show the smoothed cost; with `spawn_timing=debug` in
  the log filter, each frame that took a millisecond or more is logged. Reopen with a
  measurement of a frame of avatar processing over the slice, taken on an idle machine: with a
  compile running alongside, single avatars took up to 43 ms in frames of 100 to 500 ms. Not
  measured: what the scene spawner, glTF processing and avatar processing take together in a
  frame (avatars become ready in frames where the spawner has used the slice, so at worst about
  a slice plus the avatar work); the commands `process_avatar` queues, which are applied after
  it; wearables much heavier than the base set; a target above 60 fps (the slice is 1.7 ms at
  144 fps); and the native client.
- **`shouldReset` restarts a playing clip on every Animator write.** The protocol's comment says
  the state is restored when it goes from stopped to playing. Scenes restart a clip that is
  already playing by writing it again with `playing` and `shouldReset`
  (`Animator.playSingleAnimation`), so a write restarts it. On a stopped state the flag rewinds
  the clip, which shows only in where its next play starts: `Animator.stopAllAnimations` stops
  its clips "at 0 or at the current cursor position" by setting the flag or not, and
  `playSingleAnimation` sets it on every other state. A state with `playing` unset does not
  play.
- **A clip played once tells its scene when it ends.** The engine writes the scene's Animator
  back with that state's `playing` false, once, so a scene need not time the clip. The clip
  then stops contributing and the model holds the pose it ended on. The Unity client writes
  the same report.
  Without the report the scene's own state would still say `playing`, and its next write about
  any other clip would play the finished one again. A clip can end while its scene's tick is
  running, and that tick's write still says `playing`: the engine keeps the clip ended, applies
  the rest of the write and sends the scene the result before its next tick, so the scene
  always reads the end. To play the clip again, the scene writes `playing` after it has read
  the end. A model is watched for an end only while its Animator plays a clip once.
