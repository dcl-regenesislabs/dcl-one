// Avatar preview: the live 3D avatar shown in the React Backpack's left column.
//
// React carves a transparent hole (EngineViewport region='avatarPreview') and sends its
// screen rect over the bridge. We render the player's avatar with a dedicated TextureCamera
// (its own CameraLayer, so no world/skybox/other avatars) into a UI videoTexture positioned
// at that rect — the engine composites it behind the React DOM, showing through the hole.
//
// The preview wears the Backpack's look (./avatarDraft), which equipping edits, so equipping in the
// Backpack reflects here before anything is deployed. Mounted via ReactEcsRenderer in index.ts.
//
// The sign-in screens open the same stage (region 'signin') for a new account's starting look, but
// draw the sign-in background over the whole screen behind it, so the avatar and its podium stand
// on that background; the page fades its own copy out once told (signinStageReady).
//
// The Backpack's page keeps its hole shut until told the avatar is drawn (avatarPreviewReady).
import ReactEcs, { UiEntity } from '@dcl/react-ecs'
import { AssetLoadLoadingState, AvatarShape, CameraLayer, CameraLayers, Material, MeshRenderer, PostProcessing, PrimaryPointerInfo, TextureCamera, Tonemapping, Transform, engine } from '@dcl/sdk/ecs'
import { Color4, Quaternion, Vector3 } from '@dcl/sdk/math'
import { getPlayer } from '@dcl/sdk/players'
import type { Entity } from '@dcl/ecs'
import type { Ctx } from '../bridge'
import { PREVIEW_MAX_ZOOM, PREVIEW_MIN_ZOOM, type EngineViewportRequest, type FeatureFlag, type PreviewFocus, type PreviewNametag, type PreviewStageTheme } from '@explorer-core/engine/protocol'
import { currentLook } from './avatarDraft'
import type { AvatarLook } from '@explorer-core/engine/avatarEquip'
import { LOBBY_BACKGROUNDS_FLAG, LOBBY_STAGE_PRESETS, chosenStagePreset, offeredStagePresets } from '@explorer-core/engine/lobbyStage'
import { BevyApi } from '../bevy-api'
import { FLAT_PREVIEW_AMBIENT, SCROLL_FOLLOW, SHOP_FRAMING, SHOP_NAMES_FRAMING, SHOP_NAMETAG_SCALE, fovForRange, panned, rangeForFov, recentreShare, recentred, scrolledFov, shiftWithin } from './previewView'

type Rect = { x: number; y: number; width: number; height: number }

// The lobby's camera layer, and the Backpack's: the Backpack opens over the lobby, whose avatar
// and stage stay as they are on their own layer, out of its camera's sight.
const LAYER = 10
const BACKPACK_LAYER = 12
// The Backpack's avatar is on this layer too, without its podium, for an outfit's picture.
const CAPTURE_LAYER = 13
// An off-screen avatar for a saved outfit's picture; only that picture's camera draws this layer.
const OUTFIT_PICTURE_LAYER = 14
// The Backpack background behind the avatar: the page's left-column purple, top to bottom.
const BACKDROP_TOP = Color4.create(0.31, 0, 0.565, 1)
const BACKDROP_BOTTOM = Color4.create(0.345, 0.078, 0.514, 1)
const BACKDROP_BANDS = Array.from({ length: 24 }, (_, i) => Color4.lerp(BACKDROP_TOP, BACKDROP_BOTTOM, i / 23))
// Podium layers (gold top, orange ring, dark base). They are matte (roughness 1), which the
// preview's flat ambient (FLAT_PREVIEW_AMBIENT) lights evenly from every side at their own colour
// plus a faint grey (0.03 in linear light), so these are a little under the colours they render as.
const PODIUM_LAYERS = [
  { color: Color4.create(0.96, 0.8, 0, 1), scale: 0.96, y: -0.06, height: 0.12 },
  { color: Color4.create(0.99, 0.58, 0, 1), scale: 1.01, y: -0.1, height: 0.1 },
  { color: Color4.create(0.3, 0.16, 0.41, 1), scale: 1.05, y: -0.16, height: 0.12 }
]
// Camera framing per focus for the 960×960 preview frame (avatar at 2× scale): the visible height
// (orthographic) and the height it's centred on, measured against the reference: whole body with the
// eyes 200px above the screen's middle and the feet 385px below it on a 1080-high canvas, head zoomed
// 2.5× with the eyes at 38%.
const FRAMING: Record<PreviewFocus, { range: number; centerY: number }> = {
  body: { range: 5.6, centerY: 1.87 },
  head: { range: 2.5, centerY: 3.1 },
  top: { range: 3.96, centerY: 2.8 },
  bottom: { range: 3.96, centerY: 1.15 },
  shoes: { range: 3.03, centerY: 0.35 }
}
// An outfit's picture: the whole body, centred.
const THUMBNAIL_FRAMING = { range: 6.25, centerY: 1.85 }
// The Shop frames the whole body only, as its page draws it: ./previewView's SHOP_FRAMING and SHOP_NAMES_FRAMING.
// The sign-in screens' whole body: the head about 23% down the screen, the feet about 77%, on a podium
// about a quarter of the screen wide.
const SIGNIN_FRAMING = { range: 7.3, centerY: 1.95 }
const SIGNIN_PODIUM_SCALE = 1.38
const BACKPACK_PODIUM_SCALE = 1.3
const FOCUS_SECONDS = 0.6
// How far a drag moves the Backpack's view: up to the head's framing, and down to a little under the shoes'.
const PAN_BOUNDS = { min: FRAMING.shoes.centerY - 0.18, max: FRAMING.head.centerY }
// The wheel's view is close enough to where it was sent once it is this near (metres, of its height and its centre).
const SCROLL_SETTLED = 0.001
const CAMERA_PITCH = 12
const CAMERA_DISTANCE = 8
// The camera is pitched down, so its view centre sits this far below it at the avatar.
const PITCH_DROP = CAMERA_DISTANCE * Math.tan((CAMERA_PITCH * Math.PI) / 180)
// Drag-to-rotate sensitivity (from the SDK7 AvatarPreviewElement).
const ROTATION_FACTOR = -0.5
const FACING = Quaternion.fromEulerDegrees(0, 180, 0)
const THUMBNAIL_SIZE = 480
// Frames for the picture's camera to be built and to have drawn the avatar.
const CAPTURE_FRAMES = 5

// The sign-in background, as the page draws it: the purple vignette, the logo pattern drifting over it
// at 7% (650px tiles, one tile right every 5.65 s and up every 8.02 s), faded out towards the edges by
// the vignette drawn again over it with the pattern's mask as its transparency.
const SIGNIN_VIGNETTE = 'images/signin-vignette.png'
const SIGNIN_VIGNETTE_EDGE = 'images/signin-vignette-edge.png'
const SIGNIN_PATTERN = 'images/signin-pattern.jpg'
const SIGNIN_PATTERN_TINT = Color4.create(1, 1, 1, 0.07)
const SIGNIN_TILE = 650
const SIGNIN_DRIFT_X_SECONDS = 5.65
const SIGNIN_DRIFT_Y_SECONDS = 8.02
// enough tiles, one tile of drift either side, for a 4K screen in CSS pixels
const SIGNIN_TILES_X = 8
const SIGNIN_TILES_Y = 5
// frames for the background's images to arrive before the page drops its own
const SIGNIN_SETTLE_FRAMES = 30
const LOBBY_TARGET_Y = 0.8
const LOBBY_CAMERA_RISE = 1
const LOBBY_CAMERA_DISTANCE = 6
const LOBBY_FOV = (26.2 * Math.PI) / 180
// How far down the frame the camera's target stands: the pitch puts it there.
const LOBBY_TARGET_SCREEN_Y = 0.55
const LOBBY_CAMERA_PITCH = Math.atan2(LOBBY_CAMERA_RISE, LOBBY_CAMERA_DISTANCE) - Math.atan((2 * LOBBY_TARGET_SCREEN_Y - 1) * Math.tan(LOBBY_FOV / 2))
// The avatar's feet in this scene's coordinates, where the engine builds the stage around it.
const LOBBY_FEET = { x: 8, y: 0, z: 8 }
// The Shop's stage (library/ui/apps/shop/assets/stage.jpg, the same file): drawn behind the avatar where the page
// says it draws it, so the avatar's window in the page shows no seam.
const SHOP_STAGE = 'images/shop-stage.jpg'
// The holiday theme's night stage (library/ui/apps/shop/assets/stage-holidays.jpg, the same file), in its place.
const SHOP_STAGE_HOLIDAYS = 'images/shop-stage-holidays.jpg'
/** The stage image for the page's theme (previewStage's `theme`): the night stage for `holidays`, else the Shop's own. */
export const shopStageImageFor = (theme: PreviewStageTheme | undefined): string => (theme === 'holidays' ? SHOP_STAGE_HOLIDAYS : SHOP_STAGE)
// Frames to let the stage and the avatar's first look settle before the page drops its stand-in,
// and how long to wait for an avatar to load at all.
const LOBBY_SETTLE_FRAMES = 45
const LOBBY_LOOK_FRAMES = 600
// Frames for a loaded avatar's parts to be drawn in: on the web build some were still missing 0.2 s
// after the engine's report, and all were there by 0.7 s.
const LOOK_DRAWN_FRAMES = 45
// The lobby's standby avatar lives on a layer no camera draws: a look loads there out of sight.
const STANDBY_LAYER = 11
// A new look's entrance: the avatar on show turns its back, and the new one, loaded, turns to the
// front from its back, each over this long. Yaws, one way round: 180 faces the camera.
const TURN_SECONDS = 0.5
const YAW_FRONT = 180
const YAW_AWAY = 360
const YAW_BACK = 0
// decentraland.sdk.components.common.LoadingState, as the engine reports an avatar's load on its
// entity's AssetLoadLoadingState (a const enum the SDK does not export at runtime)
const LOADING_NOT_FOUND = 2
const LOADING_FINISHED_WITH_ERROR = 3
const LOADING_FINISHED = 4
const INTRO_EMOTE = 'wave'
const FLAVOUR_EMOTES = ['wave', 'fistpump', 'dab']
const FLAVOUR_SECONDS: [number, number] = [8, 20]
const LOOK_CHANGED_EMOTE = 'fistpump'

type Stage = 'backpack' | 'lobby'
let stage: Stage = 'backpack'
// The look on show: the page's choice while the session offers it, else the session's default.
let stagePreset: string = LOBBY_STAGE_PRESETS[0].id
// The page's stored choice, whether or not it is on offer.
let wantedPreset: string | undefined
// The looks this session offers, the default one first; null until the engine has read its
// feature flags, and no stage is drawn before then.
let offeredPresets: string[] | null = null
let stageUp = false
// The lobby avatar's idle emotes are the lobby page's alone (not its stand-ins' pages).
let idleEmotes = false
let flavourIn = 0
let greeted = false
// The page's region on show: the sign-in screens' is the Backpack's stage on their own background.
type Region = 'avatarPreview' | 'lobby' | 'signin'
let region: Region = 'avatarPreview'

let rect: Rect | null = null
// Frames until a closed region's stage is dropped: a page handing the stage to the next one (the
// lobby to the Backpack, say) closes its region and the next opens its own straight after,
// and the stage, with its loaded avatar, must survive that.
let disposeIn = 0
const DISPOSE_FRAMES = 2
let avatarEntity: Entity | null = null
let cameraEntity: Entity | null = null
let podiumEntities: Entity[] = []
// The Shop's stage image on screen (previewStage), in place of the backdrop bands and the podium.
let shopStage: Rect | null = null
// The stage image the page draws there: its own, or a campaign theme's (previewStage's `theme`).
let shopStageImage = SHOP_STAGE
// The nametag the Shop's page wants over its avatar (previewNametag) and its key (the tag as JSON, '' for none),
// and what the engine was last told for which avatar.
let shopNametag: PreviewNametag | null = null
let shopNametagKey = ''
let toldNametag: ToldNametag | null = null
// The box the page shows the Backpack's preview in (its modal over the lobby): nothing of it is drawn outside.
let previewClip: Rect | null = null
// Bumped for every emote the Shop plays: the engine plays a trigger whose timestamp is new.
let emoteTrigger = 0
let lastShapeKey = ''
let cheerPending = false
// The lobby stage swaps between two avatars, one on show and one standing by, so that a new look
// loads out of sight and the one on show never goes missing: a look wanted on the stage goes on
// the standby first, and the stage swaps once the engine reports it loaded.
let standbyEntity: Entity | null = null
let shownKey = ''
let standbyKey = ''
// the turn under way, and where the avatar on show is facing (YAW_FRONT when still)
let turn: { entity: Entity; from: number; to: number; t: number } | null = null
let shownYaw = YAW_FRONT
// the standby has the wanted look loaded: it takes the stage once the shown one has turned away
let swapReady = false
// whether the standby's look was asked for, as opposed to the look that was on show before
let standbyWanted = false
let wanted: { key: string; shape: ShapeData } | null = null
let showLoad: LoadWatch | null = null
let standbyLoad: LoadWatch | null = null
let shownLoaded = false
let lookLoad: { watch: LoadWatch; done: () => void } | null = null

/** An avatar's load on its entity, from the engine's reports since it was given its look. */
type LoadWatch = {
  entity: Entity
  since: number
  frames: number
  done: boolean
}

function latestLoad(entity: Entity): { timestamp: number; state: number } | null {
  if (!AssetLoadLoadingState.has(entity)) return null
  let latest: { timestamp: number; state: number } | null = null
  for (const report of AssetLoadLoadingState.get(entity)) {
    if (latest == null || report.timestamp > latest.timestamp) latest = { timestamp: report.timestamp, state: report.currentState }
  }
  return latest
}

function watchLoad(entity: Entity): LoadWatch {
  return { entity, since: latestLoad(entity)?.timestamp ?? 0, frames: 0, done: false }
}

// Done once the engine reports the load finished (well or not), or after long enough that it
// never will.
function pollLoad(watch: LoadWatch): void {
  if (watch.done) return
  const latest = latestLoad(watch.entity)
  const ended = latest != null && latest.timestamp > watch.since && [LOADING_FINISHED, LOADING_FINISHED_WITH_ERROR, LOADING_NOT_FOUND].includes(latest.state)
  if (ended || ++watch.frames >= LOBBY_LOOK_FRAMES) watch.done = true
}
// The part of its rect the Backpack's camera frames the avatar in (the page's `focus`): how many times
// the rect is taller than it, and how far down the rect its middle is.
const WHOLE_RECT = { scale: 1, centre: 0.5 }
let fit = WHOLE_RECT
let framing = FRAMING.body
let framingFrom = FRAMING.body
let framingTo = FRAMING.body
let framingT = 1
// The page's zoom over the framing in use (previewZoom), and how far the view's centre has moved up (metres) to
// keep the height the page zoomed toward in place: 1 and 0 are the framing as it is.
let zoom = 1
let zoomShift = 0
// The Backpack's own camera (previewScroll / previewPan): the view the wheel last asked for, which the view
// follows in height and centre alike, and whether the wheel or a drag has moved the view off the category's framing.
let scrollTarget: { range: number; centerY: number; carry: number } | null = null
let userView = false

function resetView(to: { range: number; centerY: number }): void {
  framing = framingFrom = framingTo = to
  framingT = 1
  scrollTarget = null
  userView = false
}

// Non-persisting preview override (selecting an item in the Backpack): when set, the preview
// avatar wears these urns instead of the player's actual equipped set. null = no override.
let previewUrns: string[] | null = null
let frameWaiters: Array<{ frames: number; done: () => void }> = []

// Render-target bounds, physical px. Fit inside the engine's 2048 cap here — a one-axis
// engine-side clamp would break the aspect.
const MIN_RES = 256
const MAX_RES = 2048

// The page reports it with each rect; 1 is the safe read (CSS px == physical px).
let dpr = 1

// TextureCamera resolution: the cutout's physical pixels (CSS px x dpr) at its exact aspect,
// so a 1:1 stretch never distorts and the render target follows the window.
function camRes(r: Rect): { width: number; height: number } {
  const aspect = r.height > 0 ? r.width / r.height : 0.55
  let h = Math.min(MAX_RES, Math.max(MIN_RES, Math.round(r.height * dpr)))
  let w = Math.max(64, Math.round(h * aspect))
  if (w > MAX_RES) {
    // ultra-wide cutout: fit the other way, keep the aspect
    w = MAX_RES
    h = Math.max(MIN_RES, Math.round(w / aspect))
  }
  return { width: w, height: h }
}

type ShapeData = {
  bodyShape?: string
  eyeColor?: { r: number; g: number; b: number }
  hairColor?: { r: number; g: number; b: number }
  skinColor?: { r: number; g: number; b: number }
  wearables: string[]
  emotes: string[]
  forceRender: string[]
}

// `override`: the Backpack's preview (item selected, not equipped) takes precedence over the
// look's set, so selecting shows the item without adding it to the look.
export type WornLook = Pick<AvatarLook, 'bodyShape' | 'eyes' | 'hair' | 'skin' | 'wearables' | 'forceRender'>

function shapeOf(look: WornLook, override: string[] | null = null): ShapeData {
  return {
    bodyShape: look.bodyShape || undefined,
    eyeColor: look.eyes ?? undefined,
    hairColor: look.hair ?? undefined,
    skinColor: look.skin ?? undefined,
    wearables: override ?? look.wearables,
    emotes: [],
    forceRender: look.forceRender
  }
}

const shapeKey = (shape: ShapeData): string => JSON.stringify(shape)

function setShape(entity: Entity, shape: ShapeData): void {
  const mut = AvatarShape.getMutableOrNull(entity)
  if (mut != null) Object.assign(mut, shape)
  else AvatarShape.create(entity, { ...shape, id: getPlayer()?.userId ?? '', name: undefined, talking: false })
}

function createPreview(): void {
  if (avatarEntity != null || rect == null) return
  const res = camRes(rect)
  const a = engine.addEntity()
  const c = engine.addEntity()

  const lobby = stage === 'lobby'
  const layer = lobby ? LAYER : BACKPACK_LAYER
  // the shape is added by syncShape once the player's look is known: an empty one would render
  // the default body, which the engine keeps on show until the real look has loaded
  CameraLayers.create(a, { layers: lobby ? [layer] : [layer, CAPTURE_LAYER] })
  Transform.create(a, {
    position: Vector3.create(8, 0, 8),
    rotation: FACING,
    scale: lobby ? Vector3.One() : Vector3.create(2, 2, 2)
  })
  if (lobby) {
    const standby = engine.addEntity()
    CameraLayers.create(standby, { layers: [STANDBY_LAYER] })
    Transform.create(standby, { position: Vector3.create(8, 0, 8), rotation: FACING, scale: Vector3.One() })
    standbyEntity = standby
  }
  // the lobby's podium is the engine stage's
  const podium = lobby ? [] : PODIUM_LAYERS.map((layer) => {
    const e = engine.addEntity()
    MeshRenderer.setCylinder(e, 1, 1)
    Material.setPbrMaterial(e, { albedoColor: layer.color, metallic: 0, roughness: 1 })
    CameraLayers.create(e, { layers: [BACKPACK_LAYER] })
    Transform.create(e, { position: Vector3.create(8, layer.y, 8), scale: podiumLayerScale(layer) })
    return e
  })

  CameraLayer.create(c, {
    layer,
    // the Backpack is lit flat; the lobby's engine stage brings its own key light
    directionalLight: false,
    showAvatars: false,
    showSkybox: false,
    showFog: false,
    ambientBrightnessOverride: lobby ? 2 : FLAT_PREVIEW_AMBIENT
  })
  // a cut-out over the HUD's page is drawn as it is lit: with no tonemapping curve, a texture
  // camera gets none of the engine's grading or bloom either. Set with the camera, since the
  // engine rebuilds a camera whose curve changes.
  PostProcessing.create(c, { tonemapping: Tonemapping.TONEMAP_NONE })
  TextureCamera.create(c, {
    width: res.width,
    height: res.height,
    layer,
    clearColor: Color4.create(0, 0, 0, 0),
    mode: lobby
      ? { $case: 'perspective', perspective: { fieldOfView: LOBBY_FOV } }
      : { $case: 'orthographic', orthographic: { verticalRange: framing.range } },
    volume: 1
  })
  Transform.create(
    c,
    lobby
      ? {
          position: Vector3.create(8, LOBBY_TARGET_Y + LOBBY_CAMERA_RISE, 8 - LOBBY_CAMERA_DISTANCE),
          rotation: Quaternion.fromEulerDegrees((LOBBY_CAMERA_PITCH * 180) / Math.PI, 0, 0)
        }
      : {
          position: Vector3.create(8, framing.centerY + PITCH_DROP, 8 - CAMERA_DISTANCE),
          rotation: Quaternion.fromEulerDegrees(CAMERA_PITCH, 0, 0)
        }
  )

  avatarEntity = a
  cameraEntity = c
  podiumEntities = podium
  if (lobby) showStage()
  if (shopStage != null) showPodium(false)
  lastShapeKey = ''
  shownKey = ''
  standbyKey = ''
  turn = null
  shownYaw = YAW_FRONT
  swapReady = false
  wanted = null
  standbyWanted = false
  showLoad = null
  standbyLoad = null
  shownLoaded = false
  syncShape()
}

// Bumped whenever a stage is built, so an announcement for a stage since rebuilt never fires.
let stageGeneration = 0

async function announceLobbyStage(ctx: Ctx): Promise<void> {
  const generation = ++stageGeneration
  const current = (): boolean => generation === stageGeneration && stage === 'lobby' && avatarEntity != null
  // the avatar renders nothing until its look has arrived and loaded; a reroll meanwhile keeps
  // the stand-in until the new look is on show and facing front
  const landed = (): boolean => offeredPresets != null && shownLoaded && wanted == null && turn == null
  // a stage already on show (a page taking it over) has nothing left to settle
  const settled = landed()
  for (let waited = 0; current() && !landed() && waited < 2 * LOBBY_LOOK_FRAMES; waited += 5) await waitFrames(5)
  if (!settled) await waitFrames(LOBBY_SETTLE_FRAMES)
  if (current()) ctx.send({ kind: 'lobbyStageReady' })
}

function showStage(): void {
  stageUp = true
  greeted = false
  flavourIn = nextFlavour()
  if (offeredPresets == null) return
  BevyApi.setLobbyStage?.({ preset: stagePreset, layer: LAYER, feet: LOBBY_FEET }).catch((e) => {
    console.error('[avatarPreview] lobby stage', e)
  })
}

function settleStagePreset(): boolean {
  if (offeredPresets == null) return false
  const next = chosenStagePreset(wantedPreset, offeredPresets)
  if (next == null || next === stagePreset) return false
  stagePreset = next
  return true
}

function tellOfferedPresets(ctx: Ctx): void {
  if (offeredPresets != null) ctx.send({ kind: 'lobbyStagePresets', ids: offeredPresets })
}

// Asked once: the engine answers when its feature flags have settled, and a session's offer does
// not change. An engine without the call, or one that fails it, offers every look.
function loadOfferedPresets(ctx: Ctx): void {
  const settle = (flag?: FeatureFlag): void => {
    offeredPresets = offeredStagePresets(flag)
    settleStagePreset()
    tellOfferedPresets(ctx)
    if (stageUp) showStage()
  }
  const asked = BevyApi.getFeatureFlags?.([LOBBY_BACKGROUNDS_FLAG])
  if (asked == null) {
    settle()
    return
  }
  asked.then(
    (flags) => settle(flags[0]),
    (e) => {
      console.error('[avatarPreview] lobby stage presets', e)
      settle()
    }
  )
}

function hideStage(): void {
  if (!stageUp) return
  stageUp = false
  BevyApi.setLobbyStage?.(null).catch((e) => {
    console.error('[avatarPreview] lobby stage', e)
  })
}

function nextFlavour(): number {
  return FLAVOUR_SECONDS[0] + Math.random() * (FLAVOUR_SECONDS[1] - FLAVOUR_SECONDS[0])
}

// A new timestamp replays the same emote.
function playEmote(urn: string): void {
  if (avatarEntity == null) return
  const shape = AvatarShape.getMutableOrNull(avatarEntity)
  if (shape == null) return
  shape.expressionTriggerId = urn
  shape.expressionTriggerTimestamp = ++emoteTrigger
}

function pollEmotes(dt: number): void {
  if (!idleEmotes || !shownLoaded || turn != null) return
  if (!greeted) {
    greeted = true
    playEmote(INTRO_EMOTE)
    flavourIn = nextFlavour()
    return
  }
  flavourIn -= dt
  if (flavourIn > 0) return
  flavourIn = nextFlavour()
  playEmote(FLAVOUR_EMOTES[Math.floor(Math.random() * FLAVOUR_EMOTES.length)])
}

// The Backpack's avatar, its look loaded and drawn by the camera, is ready for the page to show.
async function announceAvatarPreview(ctx: Ctx): Promise<void> {
  const generation = ++stageGeneration
  const avatar = avatarEntity
  const current = (): boolean => generation === stageGeneration && stage === 'backpack' && region === 'avatarPreview' && avatar != null && avatarEntity === avatar
  for (let waited = 0; current() && !shownLoaded && waited < 2 * LOBBY_LOOK_FRAMES; waited += 5) await waitFrames(5)
  await waitFrames(CAPTURE_FRAMES)
  if (current()) ctx.send({ kind: 'avatarPreviewReady' })
}

async function announceSigninStage(ctx: Ctx): Promise<void> {
  const generation = ++stageGeneration
  await waitFrames(SIGNIN_SETTLE_FRAMES)
  if (generation === stageGeneration && region === 'signin' && rect != null) ctx.send({ kind: 'signinStageReady' })
}

function disposePreview(): void {
  hideStage()
  if (avatarEntity != null) engine.removeEntity(avatarEntity)
  if (standbyEntity != null) engine.removeEntity(standbyEntity)
  if (cameraEntity != null) engine.removeEntity(cameraEntity)
  podiumEntities.forEach((e) => engine.removeEntity(e))
  clearPreview()
}

// A preview's own state: the lobby's is kept aside, its avatar and stage as they are, while the
// Backpack opens over the lobby, and the lobby takes it back when the Backpack closes.
type PreviewState = ReturnType<typeof takeState>
let parkedLobby: PreviewState | null = null
// Taken off while the Backpack covers the lobby, so the engine stops drawing its stage: the camera's
// last frame stays on show around the Backpack.
type TextureCameraValue = NonNullable<Parameters<typeof TextureCamera.create>[1]>
let parkedCamera: TextureCameraValue | null = null

// The passport's avatar is drawn over whatever stage is up (./passportPreview): that stage's camera comes
// off while it is, so the engine draws one preview at a time and the stage keeps its last frame.
let heldCamera: { entity: Entity; value: TextureCameraValue } | null = null

export function holdPreview(): void {
  // its stage was dropped, replaced or set aside meanwhile: that camera is never put back from here
  if (heldCamera != null && heldCamera.entity !== cameraEntity) heldCamera = null
  if (heldCamera != null || cameraEntity == null) return
  const camera = TextureCamera.getOrNull(cameraEntity)
  if (camera == null) return
  heldCamera = { entity: cameraEntity, value: JSON.parse(JSON.stringify(camera)) as TextureCameraValue }
  TextureCamera.deleteFrom(cameraEntity)
}

export function releasePreview(): void {
  const held = heldCamera
  heldCamera = null
  // a stage dropped or replaced meanwhile took its camera with it
  if (held == null || held.entity !== cameraEntity || TextureCamera.has(held.entity)) return
  TextureCamera.createOrReplace(held.entity, held.value)
  fitCamera()
}

function takeState() {
  return { rect, dpr, avatarEntity, standbyEntity, cameraEntity, podiumEntities, lastShapeKey, cheerPending, stageUp, idleEmotes, greeted, flavourIn, shownKey, standbyKey, turn, shownYaw, swapReady, wanted, standbyWanted, showLoad, standbyLoad, shownLoaded, zoom, zoomShift }
}

function putState(s: PreviewState): void {
  ;({ rect, dpr, avatarEntity, standbyEntity, cameraEntity, podiumEntities, lastShapeKey, cheerPending, stageUp, idleEmotes, greeted, flavourIn, shownKey, standbyKey, turn, shownYaw, swapReady, wanted, standbyWanted, showLoad, standbyLoad, shownLoaded, zoom, zoomShift } = s)
}

function parkLobby(): void {
  parkedLobby = takeState()
  const camera = cameraEntity != null ? TextureCamera.getOrNull(cameraEntity) : null
  if (cameraEntity != null && camera != null) {
    parkedCamera = JSON.parse(JSON.stringify(camera)) as TextureCameraValue
    TextureCamera.deleteFrom(cameraEntity)
  } else if (heldCamera != null && heldCamera.entity === cameraEntity) {
    // an open passport took the camera off already: the lobby keeps it for its return
    parkedCamera = heldCamera.value
    heldCamera = null
  }
  clearPreview()
  rect = null
  stageUp = false
  cheerPending = false
  greeted = false
}

function unparkLobby(): void {
  if (parkedLobby == null) return
  putState(parkedLobby)
  parkedLobby = null
  if (cameraEntity != null && parkedCamera != null) TextureCamera.createOrReplace(cameraEntity, parkedCamera)
  parkedCamera = null
  // the Backpack's item preview is its own: the lobby wears the look
  previewUrns = null
}

// The lobby never came back (it closed while the Backpack was open): its avatar and stage go too.
function disposeParkedLobby(): void {
  if (parkedLobby == null) return
  const current = takeState()
  putState(parkedLobby)
  parkedLobby = null
  parkedCamera = null
  disposePreview()
  putState(current)
}

// Window resized → re-size the render target to the hole, not just re-aspect it.
function fitCamera(): void {
  if (rect == null || cameraEntity == null) return
  const res = camRes(rect)
  const cam = TextureCamera.getMutableOrNull(cameraEntity)
  if (cam != null && (cam.width !== res.width || cam.height !== res.height)) {
    cam.width = res.width
    cam.height = res.height
  }
}

function clearPreview(): void {
  avatarEntity = null
  standbyEntity = null
  cameraEntity = null
  podiumEntities = []
  shownKey = ''
  standbyKey = ''
  turn = null
  shownYaw = YAW_FRONT
  swapReady = false
  wanted = null
  standbyWanted = false
  showLoad = null
  standbyLoad = null
  shownLoaded = false
  zoom = 1
  zoomShift = 0
  previewClip = null
}

/** Re-read the look into the shape when it changes (a pick from the page, an equip via React →
 *  setAvatar). The Backpack's preview changes in place; the lobby stage loads the new look on its
 *  standby and swaps to it once loaded. */
export function syncShape(): void {
  if (avatarEntity == null) return
  const current = currentLook()
  if (!current?.bodyShape) return
  const shape = shapeOf(current, previewUrns)
  const key = shapeKey(shape)
  if (key === lastShapeKey) return
  lastShapeKey = key
  if (key === shownKey && stage === 'lobby' && AvatarShape.has(avatarEntity)) {
    // the look on show again (a change taken back before its swap): it turns back to the front
    wanted = null
    swapReady = false
    standbyWanted = false
    if (shownYaw !== YAW_FRONT) startTurn(avatarEntity, shownYaw, YAW_FRONT)
    return
  }
  if (stage !== 'lobby' || standbyEntity == null || !AvatarShape.has(avatarEntity)) {
    const first = !AvatarShape.has(avatarEntity)
    setShape(avatarEntity, shape)
    if (stage === 'lobby') {
      shownKey = key
      shownLoaded = false
      showLoad = watchLoad(avatarEntity)
    } else if (first) {
      // the page shows the Backpack's preview once its first look has loaded
      shownLoaded = false
      showLoad = watchLoad(avatarEntity)
    }
    return
  }
  wanted = { key, shape }
  // the avatar on show turns away meanwhile; the new one takes the stage once it has, and is loaded
  if (shownYaw !== YAW_AWAY) startTurn(avatarEntity, shownYaw, YAW_AWAY)
  // already loaded on the standby (the one before): on show now if the shown avatar has already
  // turned away, else once it has
  if (key === standbyKey && standbyLoad == null) {
    if (shownYaw === YAW_AWAY && turn == null) swapToStandby()
    else swapReady = true
    return
  }
  loadOnStandby()
}

function startTurn(entity: Entity, from: number, to: number): void {
  turn = { entity, from, to, t: 0 }
}

// Advance the turn under way; done, a look that was waiting for the shown avatar to face away
// can take the stage.
function pollTurn(dt: number): void {
  if (turn == null) return
  turn.t = Math.min(1, turn.t + dt / TURN_SECONDS)
  const e = turn.t * turn.t * (3 - 2 * turn.t)
  const yaw = turn.from + (turn.to - turn.from) * e
  if (Transform.has(turn.entity)) Transform.getMutable(turn.entity).rotation = Quaternion.fromEulerDegrees(0, yaw, 0)
  if (turn.entity === avatarEntity) shownYaw = yaw
  if (turn.t < 1) return
  const done = turn
  turn = null
  if (done.entity !== avatarEntity) return
  if (done.to === YAW_FRONT && cheerPending) {
    cheerPending = false
    if (idleEmotes && greeted) {
      playEmote(LOOK_CHANGED_EMOTE)
      flavourIn = nextFlavour()
    }
  }
  if (done.to === YAW_AWAY && swapReady) swapToStandby()
  // a look loaded meanwhile (one asked for after the one just shown): turn away for it
  else if (done.to === YAW_FRONT && swapReady) startTurn(done.entity, YAW_FRONT, YAW_AWAY)
}

// The look wanted on show goes on the standby, unless already there.
function loadOnStandby(): void {
  if (standbyEntity == null || standbyLoad != null) return
  const next = wanted != null && wanted.key !== standbyKey ? wanted : null
  if (next == null) return
  setShape(standbyEntity, next.shape)
  standbyKey = next.key
  standbyWanted = next === wanted
  standbyLoad = watchLoad(standbyEntity)
}

// The standby, loaded with the look wanted on show, takes the stage; the avatar that was on show
// becomes the standby, still wearing its look (a look dropped and replaced in one frame never
// reports loaded; and a change back to it then costs nothing).
function swapToStandby(): void {
  if (avatarEntity == null || standbyEntity == null) return
  const shown = avatarEntity
  const standby = standbyEntity
  CameraLayers.getMutable(standby).layers = [LAYER]
  CameraLayers.getMutable(shown).layers = [STANDBY_LAYER]
  Transform.getMutable(standby).rotation = Quaternion.fromEulerDegrees(0, YAW_BACK, 0)
  avatarEntity = standby
  standbyEntity = shown
  const wasShown = shownKey
  shownKey = standbyKey
  standbyKey = wasShown
  standbyWanted = false
  swapReady = false
  if (wanted?.key === shownKey) wanted = null
  shownLoaded = true
  shownYaw = YAW_BACK
  startTurn(standby, YAW_BACK, YAW_FRONT)
  cheerPending = true
}

function pollStage(dt: number): void {
  pollTurn(dt)
  if (showLoad != null) {
    pollLoad(showLoad)
    if (showLoad.done) {
      showLoad = null
      shownLoaded = true
    }
  }
  if (standbyLoad != null) {
    pollLoad(standbyLoad)
    if (standbyLoad.done) {
      standbyLoad = null
      // a loaded look that was asked for shows, even if another was asked for since: that one
      // then loads on what was on show. It waits for the shown avatar to have turned away.
      if (wanted?.key === standbyKey || standbyWanted) {
        if (shownYaw === YAW_AWAY && turn == null) swapToStandby()
        else {
          swapReady = true
          // facing front and still (the look before took the stage while this one was wanted)
          if (turn == null && avatarEntity != null) startTurn(avatarEntity, shownYaw, YAW_AWAY)
        }
      }
    }
  }
  loadOnStandby()
}

/** What the engine was last told of the Shop's nametag: on which avatar, and the tag (as JSON, '' for none). */
export type ToldNametag = { avatar: Entity; tag: string }

/** Tells the engine through `send` that `avatar` wears `wanted` (keyed `tag`, '' for none), given what it was last
 *  `told`, and returns what it has been told now. The avatar before gives its tag back first: one swapped out keeps its
 *  entity, and would show the tag again when swapped back in (the engine drops the call for an entity that is gone).
 *  A new avatar has no tag to take away. */
export function deliverNametag(
  told: ToldNametag | null,
  avatar: Entity,
  wanted: PreviewNametag | null,
  tag: string,
  send: NonNullable<typeof BevyApi.setAvatarShapeNametag>
): ToldNametag {
  if (told?.avatar === avatar && told.tag === tag) return told
  if (told != null && told.avatar !== avatar && told.tag !== '') send(told.avatar, null)
  if (wanted != null) {
    const { name, claimed, color } = wanted
    send(avatar, color != null ? { name, claimed, color, scale: SHOP_NAMETAG_SCALE } : { name, claimed, scale: SHOP_NAMETAG_SCALE })
  } else if (told?.avatar === avatar) {
    send(avatar, null)
  }
  return { avatar, tag }
}

export function registerAvatarPreview(ctx: Ctx): void {
  loadOfferedPresets(ctx)
  // a page that starts listening late missed the answer, and may never report a lobby region
  ctx.on('hello', () => tellOfferedPresets(ctx))
  // The lobby page under the Backpack keeps reporting its region: its latest report, for when the
  // Backpack closes and the lobby had no stage to set aside (it opened under the Backpack).
  let lobbyUnder: EngineViewportRequest | null = null
  const onViewport = (msg: EngineViewportRequest): void => {
    if (msg.region !== 'avatarPreview' && msg.region !== 'lobby' && msg.region !== 'signin') return
    const nextStage: Stage = msg.region === 'lobby' ? 'lobby' : 'backpack'
    if (stage === 'backpack' && avatarEntity != null && disposeIn === 0) {
      // the lobby under the open Backpack: its stage, set aside, follows its region or goes with it
      if (nextStage === 'lobby') {
        lobbyUnder = msg.rect == null ? null : msg
        if (msg.rect == null) disposeParkedLobby()
        else if (parkedLobby != null) {
          parkedLobby.rect = msg.rect
          parkedLobby.dpr = msg.dpr ?? 1
        }
        return
      }
      if (msg.rect == null && (parkedLobby != null || lobbyUnder != null)) {
        const under = lobbyUnder
        lobbyUnder = null
        disposePreview()
        if (parkedLobby == null) {
          if (under != null) onViewport(under)
          return
        }
        stage = 'lobby'
        region = 'lobby'
        unparkLobby()
        fitCamera()
        announceLobbyStage(ctx).catch((e) => {
          console.error('[avatarPreview] lobby stage', e)
        })
        return
      }
    }
    // a region closing after another took over (lobby → Backpack) must not dispose the new one
    if (msg.rect == null && msg.region !== region) return
    // reopened before its closing stage was dropped: the page waits to be told again
    const reopened = msg.rect != null && msg.region === region && disposeIn > 0
    if (nextStage !== stage) {
      if (nextStage === 'backpack' && stage === 'lobby' && avatarEntity != null) parkLobby()
      else disposePreview()
      stage = nextStage
      resetView(FRAMING.body)
    }
    const opened = msg.rect != null && (msg.region !== region || rect == null)
    if (msg.region !== region && stage === 'backpack' && avatarEntity != null) {
      // the same stage under another page (not met in practice): rebuilt with that page's framing and podium
      disposePreview()
    }
    if (msg.region !== region && stage === 'backpack') {
      resetView(msg.region === 'signin' ? SIGNIN_FRAMING : FRAMING.body)
    }
    region = msg.region
    if (msg.rect == null) {
      if (avatarEntity != null) disposeIn = DISPOSE_FRAMES
      else rect = null
      return
    }
    disposeIn = 0
    if (nextStage === 'lobby') {
      idleEmotes = msg.idleEmotes === true
      if (msg.stagePreset != null) wantedPreset = msg.stagePreset
      if (settleStagePreset() && stageUp) showStage()
      // again with every report: the page may have started listening after the engine answered
      tellOfferedPresets(ctx)
    }
    // the same region again (a page re-reporting its viewport) leaves the stage as it is
    const same = rect != null && rect.x === msg.rect.x && rect.y === msg.rect.y && rect.width === msg.rect.width && rect.height === msg.rect.height && dpr === (msg.dpr ?? 1)
    rect = msg.rect
    dpr = msg.dpr ?? 1
    if (stage === 'backpack') previewClip = msg.region === 'avatarPreview' ? (msg.clip ?? null) : null
    if (avatarEntity == null) createPreview()
    else if (!same) fitCamera()
    if (stage === 'backpack') {
      const focus = msg.region === 'avatarPreview' ? msg.focus : undefined
      const next = focus != null && focus.height > 0 && msg.rect.height > 0 ? { scale: msg.rect.height / focus.height, centre: (focus.y + focus.height / 2 - msg.rect.y) / msg.rect.height } : WHOLE_RECT
      if (next.scale !== fit.scale || next.centre !== fit.centre || !same) {
        fit = next
        applyFraming(framing)
      }
    }
    // told again for a stage carried over (the Backpack's back to the lobby): the page taking it
    // over may have put its stand-in back up
    if (stage === 'lobby') {
      announceLobbyStage(ctx).catch((e) => {
        console.error('[avatarPreview] lobby stage', e)
      })
    }
    if (region === 'avatarPreview' && (opened || reopened)) {
      announceAvatarPreview(ctx).catch((e) => {
        console.error('[avatarPreview] preview', e)
      })
    }
    if (region === 'signin' && opened) {
      announceSigninStage(ctx).catch((e) => {
        console.error('[avatarPreview] sign-in stage', e)
      })
    }
  }
  ctx.on('engineViewport', onViewport)

  // The Backpack's selected category: ease the camera to frame that part of the avatar. It takes the place of
  // whatever view the wheel and the drag had left.
  ctx.on('previewFocus', (msg) => {
    if (stage !== 'backpack' || region === 'signin' || shopStage != null) return
    const to = FRAMING[msg.focus] ?? FRAMING.body
    if (to === framingTo && !userView) return
    scrollTarget = null
    userView = false
    framingFrom = framing
    framingTo = to
    framingT = 0
  })
  ctx.push(() => {
    if (disposeIn > 0 && --disposeIn === 0) {
      disposePreview()
      // the next open is the same stage and page, which resets nothing
      resetView(framingTo)
      disposeParkedLobby()
      rect = null
    }
    const due = frameWaiters.filter((w) => --w.frames <= 0)
    frameWaiters = frameWaiters.filter((w) => w.frames > 0)
    due.forEach((w) => {
      w.done()
    })
  })
  ctx.push((dt) => {
    if (stage === 'lobby' && avatarEntity != null) {
      pollStage(dt)
      pollEmotes(dt)
    } else if (stage === 'backpack' && showLoad != null) {
      pollLoad(showLoad)
      if (showLoad.done) {
        showLoad = null
        shownLoaded = true
      }
    }
    if (lookLoad != null) {
      // a Backpack closed meanwhile loads nothing more
      if (stage === 'backpack' && avatarEntity === lookLoad.watch.entity) pollLoad(lookLoad.watch)
      else lookLoad.watch.done = true
      if (lookLoad.watch.done) {
        const { done } = lookLoad
        lookLoad = null
        done()
      }
    }
  })
  ctx.push((dt) => {
    if (framingT >= 1 || cameraEntity == null || stage !== 'backpack') return
    framingT = Math.min(1, framingT + dt / FOCUS_SECONDS)
    const e = framingT * framingT * (3 - 2 * framingT)
    framing = {
      range: framingFrom.range + (framingTo.range - framingFrom.range) * e,
      centerY: framingFrom.centerY + (framingTo.centerY - framingFrom.centerY) * e
    }
    applyFraming(framing)
  })
  ctx.push((dt) => {
    if (scrollTarget == null || framingT < 1 || cameraEntity == null || !backpackOwnCamera()) return
    const left = { range: scrollTarget.range - framing.range, centerY: scrollTarget.centerY - framing.centerY }
    if (Math.abs(left.range) <= SCROLL_SETTLED && Math.abs(left.centerY) <= SCROLL_SETTLED) {
      framing = { range: scrollTarget.range, centerY: scrollTarget.centerY }
      scrollTarget = null
    } else {
      const share = 1 - Math.exp(-SCROLL_FOLLOW * dt)
      framing = { range: framing.range + left.range * share, centerY: framing.centerY + left.centerY * share }
    }
    applyFraming(framing)
  })

  // The Shop draws its stage around the avatar's window: the same image goes behind the avatar, standing on
  // the floor the image has, so the Backpack's podium steps aside. The avatar is framed as the page draws it.
  ctx.on('previewStage', (msg) => {
    const page = msg.framing === 'names' ? SHOP_NAMES_FRAMING : SHOP_FRAMING
    shopStageImage = shopStageImageFor(msg.theme)
    // The stage staying up (resized, or another page): its place moves, and the camera eases to the page's framing,
    // from wherever it is, only when that framing changes. A resize midway leaves the ease running.
    if (shopStage != null && msg.rect != null) {
      shopStage = msg.rect
      if (page !== framingTo) {
        framingFrom = framing
        framingTo = page
        framingT = 0
      }
      return
    }
    // The stage coming up or going: the page's framing at once.
    shopStage = msg.rect
    showPodium(shopStage == null)
    resetView(shopStage != null ? page : FRAMING.body)
    applyFraming(framing)
  })

  // The page's drag over the preview turns the avatar, and its wheel zooms the camera: the page drives both,
  // as the drag-lock (onMouseDragLocked below) doesn't reach the preview in every host. Each is for the stage
  // its page names (the Backpack's and the Shop's preview unless it says the lobby): a late one never turns or
  // zooms another stage's avatar. The lobby's avatar turns only; its camera stays.
  ctx.on('previewRotate', (msg) => {
    if ((msg.stage ?? 'backpack') !== stage) return
    if (stage === 'lobby') turnLobbyAvatar(msg.degrees)
    else turnAvatar(msg.degrees)
  })
  ctx.on('previewZoom', (msg) => {
    if (stage !== 'backpack') return
    const next = Math.min(PREVIEW_MAX_ZOOM, Math.max(PREVIEW_MIN_ZOOM, Number.isFinite(msg.zoom) ? msg.zoom : 1))
    const anchor = Number.isFinite(msg.anchor) ? Math.min(1, Math.max(0, msg.anchor)) : 0.5
    // The height under the anchor stays where it is: the same share of the view above the framing's centre, before and after.
    const above = (fit.centre - anchor) * fit.scale
    const height = framing.centerY + shiftWithin(framing, zoom, zoomShift) + (framing.range / zoom) * above
    zoomShift = shiftWithin(framing, next, height - (framing.range / next) * above - framing.centerY)
    zoom = next
    applyFraming(framing)
  })

  ctx.on('previewScroll', (msg) => {
    if (!backpackOwnCamera()) return
    // from where the view is heading, so a notch before it gets there adds to the last
    const base = scrollTarget ?? (framingT < 1 ? framingTo : framing)
    const from = fovForRange(base.range, FRAMING.body.range)
    const to = scrolledFov(from, msg.delta)
    if (to === from) return
    userView = true
    // a category's framing still easing in stops there: the view follows the wheel from where it is
    framingT = 1
    scrollTarget = {
      range: rangeForFov(to, FRAMING.body.range),
      centerY: recentred(base.centerY, FRAMING.body.centerY, from, to),
      // the share of a later drag that zooming out leaves
      carry: (scrollTarget?.carry ?? 1) * (1 - recentreShare(from, to))
    }
  })
  ctx.on('previewPan', (msg) => {
    if (!backpackOwnCamera() || framingT < 1) return
    const centerY = panned(framing.centerY, msg.dy, fovForRange(framing.range, FRAMING.body.range), PAN_BOUNDS)
    if (centerY === framing.centerY) return
    userView = true
    // a view still following the wheel ends where the wheel would have sent it had the drag come first
    if (scrollTarget != null) {
      const headed = scrollTarget.centerY + (centerY - framing.centerY) * scrollTarget.carry
      scrollTarget = { ...scrollTarget, centerY: Math.min(PAN_BOUNDS.max, Math.max(PAN_BOUNDS.min, headed)) }
    }
    framing = { range: framing.range, centerY }
    applyFraming(framing)
  })

  // The Shop's emote try-on and the Backpack's selected emote: played on the preview avatar, again for every
  // ask; null stops it (an empty trigger on a scene's avatar is the engine's stop).
  ctx.on('previewEmote', (msg) => {
    playEmote(msg.urn ?? '')
  })

  // The Shop's nametag: the engine's own tag on the preview avatar, at the design's size, while the Shop's stage is
  // up. Told again for a new avatar (the last one took its tag with it) and whenever it reads otherwise.
  ctx.on('previewNametag', (msg) => {
    shopNametag = msg.nametag
    shopNametagKey = msg.nametag == null ? '' : JSON.stringify(msg.nametag)
  })
  ctx.push(() => {
    const avatar = avatarEntity
    if (avatar == null || BevyApi.setAvatarShapeNametag == null) {
      toldNametag = null
      return
    }
    const shown = shopStage != null && stage === 'backpack'
    toldNametag = deliverNametag(toldNametag, avatar, shown ? shopNametag : null, shown ? shopNametagKey : '', (entity, nametag) => {
      BevyApi.setAvatarShapeNametag?.(entity, nametag)
    })
  })

  // Selecting an item in the Backpack previews it on the avatar without persisting (null reverts).
  ctx.on('previewAvatar', (msg) => {
    previewUrns = msg.urns
    lastShapeKey = '' // force the next syncShape to apply the new (or reverted) set
    syncShape()
  })

  // Keep the preview in sync with the player. Poll fast until the avatar has a shape (the
  // player's look may not be known the instant the stage opens), then throttle to ~2/s to
  // pick up equips.
  let acc = 0
  ctx.push((dt) => {
    if (rect == null || avatarEntity == null) return
    acc += dt
    const ready = lastShapeKey !== ''
    if (acc < (ready ? 0.5 : 0.1)) return
    acc = 0
    syncShape()
  })
}

/** Puts the look on the Backpack's avatar now and resolves once it is drawn: the engine reports it
 *  loaded (well or not, or after long enough that it never will), then draws its parts in over the
 *  next frames. At once when the avatar already wears it, when the Backpack's preview isn't open, and
 *  for an earlier call when a later one changes the look again. */
export async function lookShown(): Promise<void> {
  if (stage !== 'backpack' || avatarEntity == null) return
  const before = lastShapeKey
  const watch = watchLoad(avatarEntity)
  syncShape()
  if (lastShapeKey === before) return
  lookLoad?.done()
  await new Promise<void>((resolve) => {
    lookLoad = { watch, done: resolve }
  })
  await waitFrames(LOOK_DRAWN_FRAMES)
}

export async function waitFrames(frames: number): Promise<void> {
  await new Promise<void>((resolve) => {
    frameWaiters.push({ frames, done: resolve })
  })
}

function podiumLayerScale(layer: (typeof PODIUM_LAYERS)[number]): Vector3 {
  const wide = region === 'signin' ? SIGNIN_PODIUM_SCALE : BACKPACK_PODIUM_SCALE
  return Vector3.create(layer.scale * wide, layer.height, layer.scale * wide)
}

function showPodium(visible: boolean): void {
  if (stage !== 'backpack') return
  podiumEntities.forEach((e, i) => {
    const layer = PODIUM_LAYERS[i]
    Transform.getMutable(e).scale = visible ? podiumLayerScale(layer) : Vector3.Zero()
  })
}

function backpackOwnCamera(): boolean {
  return stage === 'backpack' && region !== 'signin' && shopStage == null
}

// The framing on the camera, zoomed `z` times with its centre moved `shift` up (the page's zoom unless told
// otherwise), the view kept inside the framing.
function applyFraming(f: { range: number; centerY: number }, z: number = zoom, shift: number = zoomShift, within: { scale: number; centre: number } = fit): void {
  if (cameraEntity == null || stage !== 'backpack') return
  const cam = TextureCamera.getMutableOrNull(cameraEntity)
  const range = (f.range / z) * within.scale
  if (cam?.mode?.$case === 'orthographic') cam.mode.orthographic.verticalRange = range
  const centre = f.centerY + shiftWithin(f, z, shift) - range * (0.5 - within.centre)
  Transform.getMutable(cameraEntity).position = Vector3.create(8, centre + PITCH_DROP, 8 - CAMERA_DISTANCE)
}

// One picture at a time on each layer: the engine captures the first camera it finds on the layer it
// is asked for. An off-screen picture waits for its avatar to load, so the Backpack's have their own queue.
let capturing: Promise<unknown> = Promise.resolve()
let picturingOutfits: Promise<unknown> = Promise.resolve()

/** The Backpack's preview avatar, whole body, from its front, without the podium, as a PNG data URL — or
 *  null when the Backpack's preview isn't open or the engine can't capture. The preview on show stays as
 *  it is. The lobby's stage is never captured. */
export async function captureAvatarThumbnail(): Promise<string | null> {
  const capture = capturing.then(takeThumbnail)
  capturing = capture.catch(() => null)
  return await capture
}

async function takeThumbnail(): Promise<string | null> {
  if (stage !== 'backpack' || avatarEntity == null || BevyApi.consoleCommand == null) return null
  const avatar = avatarEntity
  // The avatar only ever turns about its vertical axis.
  const turned = Transform.get(avatar).rotation
  const yaw = (2 * Math.atan2(turned.y, turned.w) * 180) / Math.PI - 180
  // the Backpack closed meanwhile
  return await pictureOf(CAPTURE_LAYER, yaw, () => stage === 'backpack' && avatarEntity === avatar)
}

/** `look`'s picture, framed as the Backpack's, taken off screen as a PNG data URL. Null when the
 *  avatar's load ends in an error. A finished load is pictured as built, without a wearable whose
 *  fetch failed or a model part whose texture failed. */
export async function renderOutfitPicture(look: WornLook): Promise<string | null> {
  const picture = picturingOutfits.then(async () => await takeOutfitPicture(look))
  picturingOutfits = picture.catch(() => null)
  return await picture
}

async function takeOutfitPicture(look: WornLook): Promise<string | null> {
  if (BevyApi.consoleCommand == null || !look.bodyShape) return null
  const avatar = engine.addEntity()
  try {
    CameraLayers.create(avatar, { layers: [OUTFIT_PICTURE_LAYER] })
    Transform.create(avatar, { position: Vector3.create(8, 0, 8), rotation: FACING, scale: Vector3.create(2, 2, 2) })
    const watch = watchLoad(avatar)
    setShape(avatar, shapeOf(look))
    while (!watch.done) {
      await waitFrames(1)
      pollLoad(watch)
    }
    if (latestLoad(avatar)?.state !== LOADING_FINISHED) return null
    await waitFrames(LOOK_DRAWN_FRAMES)
    return await pictureOf(OUTFIT_PICTURE_LAYER, 0, () => true)
  } finally {
    engine.removeEntity(avatar)
  }
}

// Null if `current` turns false before the capture, or the capture fails.
async function pictureOf(layer: number, yaw: number, current: () => boolean): Promise<string | null> {
  if (BevyApi.consoleCommand == null) return null
  const stand = Vector3.rotate(Vector3.create(0, THUMBNAIL_FRAMING.centerY + PITCH_DROP, -CAMERA_DISTANCE), Quaternion.fromEulerDegrees(0, yaw, 0))
  const camera = engine.addEntity()
  CameraLayer.create(camera, {
    layer,
    directionalLight: false,
    showAvatars: false,
    showSkybox: false,
    showFog: false,
    ambientBrightnessOverride: FLAT_PREVIEW_AMBIENT
  })
  // no image effects, as the Backpack's preview
  PostProcessing.create(camera, { tonemapping: Tonemapping.TONEMAP_NONE })
  TextureCamera.create(camera, {
    width: THUMBNAIL_SIZE * 2,
    height: THUMBNAIL_SIZE * 2,
    layer,
    clearColor: Color4.create(0, 0, 0, 0),
    mode: { $case: 'orthographic', orthographic: { verticalRange: THUMBNAIL_FRAMING.range } },
    volume: 0
  })
  Transform.create(camera, {
    position: Vector3.create(8 + stand.x, stand.y, 8 + stand.z),
    rotation: Quaternion.fromEulerDegrees(CAMERA_PITCH, yaw, 0)
  })
  try {
    await waitFrames(CAPTURE_FRAMES)
    if (!current()) return null
    const png = await BevyApi.consoleCommand('texture_camera_screenshot', [String(layer), String(THUMBNAIL_SIZE)])
    return `data:image/png;base64,${png}`
  } catch (e) {
    console.error('[avatarPreview] thumbnail capture failed', e)
    return null
  } finally {
    engine.removeEntity(camera)
  }
}

function rotateAvatar(): void {
  const pointer = PrimaryPointerInfo.getOrNull(engine.RootEntity)
  const deltaX = pointer?.screenDelta?.x ?? 0
  if (deltaX !== 0) turnAvatar(deltaX * ROTATION_FACTOR)
}

// The lobby avatar turns by the page's drag, unless a look is changing; its yaw is the one the
// look changes turn from, so a drag is never undone.
function turnLobbyAvatar(degrees: number): void {
  if (avatarEntity == null || turn != null || !Number.isFinite(degrees) || degrees === 0) return
  shownYaw = YAW_FRONT + ((((shownYaw - YAW_FRONT + degrees) % 360) + 540) % 360) - 180
  Transform.getMutable(avatarEntity).rotation = Quaternion.fromEulerDegrees(0, shownYaw, 0)
}

// Turns the preview avatar `degrees` about its vertical axis.
function turnAvatar(degrees: number): void {
  if (avatarEntity == null || !Number.isFinite(degrees) || degrees === 0) return
  const qY = Quaternion.fromAngleAxis(degrees, Vector3.create(0, 1, 0))
  const cur = Transform.get(avatarEntity).rotation
  Transform.getMutable(avatarEntity).rotation = Quaternion.multiply(
    Quaternion.create(cur.x, cur.y, cur.z, cur.w),
    qY
  )
}

function renderLobbyStage(r: Rect, camera: Entity, children?: ReactEcs.JSX.Element): ReactEcs.JSX.Element {
  // the engine's stage is opaque over the whole frame, so the camera's image is the lobby's
  return (
    <UiEntity
      uiTransform={{ positionType: 'absolute', position: { left: r.x, top: r.y }, width: r.width, height: r.height, overflow: 'hidden' }}
      uiBackground={{ videoTexture: { videoPlayerEntity: camera }, textureMode: 'stretch' }}
    >
      {children}
    </UiEntity>
  )
}

// The sign-in background over the whole screen, and the avatar at the page's column.
function renderSigninStage(r: Rect, camera: Entity): ReactEcs.JSX.Element {
  const seconds = Date.now() / 1000
  const driftX = ((seconds / SIGNIN_DRIFT_X_SECONDS) % 1) * SIGNIN_TILE
  const driftY = -((seconds / SIGNIN_DRIFT_Y_SECONDS) % 1) * SIGNIN_TILE
  const tiles: Array<{ key: string; left: number; top: number }> = []
  for (let i = 0; i < SIGNIN_TILES_X; i++) {
    for (let j = 0; j < SIGNIN_TILES_Y; j++) {
      tiles.push({ key: `${i}:${j}`, left: (i - 1) * SIGNIN_TILE + driftX, top: j * SIGNIN_TILE + driftY })
    }
  }
  return (
    <UiEntity
      uiTransform={{ positionType: 'absolute', position: { left: 0, top: 0 }, width: '100%', height: '100%', overflow: 'hidden' }}
      uiBackground={{ texture: { src: SIGNIN_VIGNETTE }, textureMode: 'stretch' }}
    >
      {tiles.map((tile) => (
        <UiEntity
          key={tile.key}
          uiTransform={{ positionType: 'absolute', position: { left: tile.left, top: tile.top }, width: SIGNIN_TILE, height: SIGNIN_TILE }}
          uiBackground={{ texture: { src: SIGNIN_PATTERN }, textureMode: 'stretch', color: SIGNIN_PATTERN_TINT }}
        />
      ))}
      <UiEntity
        uiTransform={{ positionType: 'absolute', width: '100%', height: '100%' }}
        uiBackground={{ texture: { src: SIGNIN_VIGNETTE_EDGE }, textureMode: 'stretch' }}
      />
      <UiEntity
        uiTransform={{ positionType: 'absolute', position: { left: r.x, top: r.y }, width: r.width, height: r.height }}
        uiBackground={{ videoTexture: { videoPlayerEntity: camera }, textureMode: 'stretch' }}
        onMouseDragLocked={rotateAvatar}
      />
    </UiEntity>
  )
}

export function renderAvatarPreview(): ReactEcs.JSX.Element | null {
  if (rect == null || cameraEntity == null) return null
  const r = rect
  if (stage === 'lobby') return renderLobbyStage(r, cameraEntity)
  if (region === 'signin') return renderSigninStage(r, cameraEntity)
  // The Backpack over the lobby: the lobby's node, unchanged, keeps its stage's last frame around the preview.
  const lobby = parkedLobby
  if (lobby?.rect != null && lobby.cameraEntity != null) {
    return renderLobbyStage(lobby.rect, lobby.cameraEntity, renderClippedPreview(r, cameraEntity, lobby.rect))
  }
  return (
    // Full-screen opaque base: the live world can never show through React's transparent
    // avatar cutout, even if the reported rect and the cutout don't line up to the pixel.
    // React paints everything except the avatar column, so this purple only ever shows
    // inside that column — it's a guaranteed backdrop, not a visible full-screen fill.
    <UiEntity
      uiTransform={{ positionType: 'absolute', position: { left: 0, top: 0 }, width: '100%', height: '100%' }}
      uiBackground={{ color: BACKDROP_BOTTOM }}
    >
      {renderClippedPreview(r, cameraEntity, { x: 0, y: 0 })}
    </UiEntity>
  )
}

// The preview window at `r` (screen px) inside a parent at `origin`, cut to the page's clip when it has one.
// The clip is filled purple: the page's anti-aliased backdrop edges show what is under them.
function renderClippedPreview(r: Rect, camera: Entity, origin: { x: number; y: number }): ReactEcs.JSX.Element {
  const c = previewClip
  if (c == null) return renderPreviewWindow(r, origin, camera)
  return (
    <UiEntity
      uiTransform={{ positionType: 'absolute', position: { left: c.x - origin.x, top: c.y - origin.y }, width: c.width, height: c.height, overflow: 'hidden' }}
      uiBackground={{ color: BACKDROP_BOTTOM }}
    >
      {renderPreviewWindow(r, c, camera)}
    </UiEntity>
  )
}

// The Backpack's framed two-tone backdrop + avatar at `r` (screen px), inside a parent at `origin`.
function renderPreviewWindow(r: Rect, origin: { x: number; y: number }, camera: Entity): ReactEcs.JSX.Element {
  return (
    <UiEntity
      uiTransform={{ positionType: 'absolute', position: { left: r.x - origin.x, top: r.y - origin.y }, width: r.width, height: r.height, overflow: 'hidden' }}
      uiBackground={{ color: BACKDROP_BOTTOM }}
    >
      {shopStage != null ? (
        // The Shop's stage, placed as the page places it: its window into it shows the same pixels.
        <UiEntity
          uiTransform={{ positionType: 'absolute', position: { left: shopStage.x - r.x, top: shopStage.y - r.y }, width: shopStage.width, height: shopStage.height }}
          uiBackground={{ texture: { src: shopStageImage }, textureMode: 'stretch' }}
        />
      ) : (
        // The page's left-column purple, as thin bands so it reads as a smooth gradient.
        BACKDROP_BANDS.map((color, i) => (
          <UiEntity
            key={i}
            uiTransform={{ positionType: 'absolute', position: { top: `${(i * 100) / BACKDROP_BANDS.length}%` }, width: '100%', height: `${100 / BACKDROP_BANDS.length + 0.5}%` }}
            uiBackground={{ color }}
          />
        ))
      )}
      {/* Avatar — camera resolution matches the rect aspect, so a 1:1 fill never distorts.
          Drag over it to rotate (the engine drag-lock passes through React's transparent cutout). */}
      <UiEntity
        uiTransform={{ positionType: 'absolute', width: '100%', height: '100%' }}
        uiBackground={{ videoTexture: { videoPlayerEntity: camera }, textureMode: 'stretch' }}
        onMouseDragLocked={rotateAvatar}
      />
    </UiEntity>
  )
}
