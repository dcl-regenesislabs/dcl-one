// The passport's avatar: any player's look, drawn live in the passport's left column.
//
// The page leaves the column see-through and sends its screen rect with the look (passportPreview). The
// avatar stands on a camera layer of its own, with a perspective TextureCamera, and is drawn into a UI node at that rect, behind the React DOM, over the part of
// the passport panel's background that lies under the column (images/passport-*.png, drawn by
// ../../scripts/passport-backgrounds.mjs from the panel's own CSS, with the glow and ground shadow).
//
// It is a stage of its own, apart from ./avatarPreview's: it draws over whichever of those is up (the
// Backpack's, the Shop's, the lobby's), which stops drawing meanwhile. The page hears when the avatar is
// loaded and drawn, or cannot be (passportPreviewState), and shows its picture of the avatar until then.
//
// The web shell's purchase dialog borrows the stage for the buyer's own avatar (the HUD's ShellPurchasePreview): its
// window is drawn on the dialog's flat colour ('purchase'), and the emote being bought plays, stops and plays again. Its
// wheel zooms the camera toward the pointer (passportPreviewZoom), as the Shop's TRY ON does.
import ReactEcs, { UiEntity } from '@dcl/react-ecs'
import { AssetLoadLoadingState, AvatarShape, CameraLayer, CameraLayers, PostProcessing, TextureCamera, Tonemapping, Transform, engine } from '@dcl/sdk/ecs'
import { Color4, Quaternion, Vector3 } from '@dcl/sdk/math'
import type { Entity } from '@dcl/ecs'
import type { Ctx } from '../bridge'
import { PREVIEW_MAX_ZOOM, PREVIEW_MIN_ZOOM, type PassportBackground, type PassportPreviewRequest } from '@explorer-core/engine/protocol'
import { holdPreview, releasePreview } from './avatarPreview'
import { FLAT_PREVIEW_AMBIENT } from './previewView'
import { dragTurn, restingTurn, stepTurn } from '@explorer-core/engine/avatarTurn'

type Open = NonNullable<PassportPreviewRequest['open']>

// A camera layer no other stage of this scene uses (./avatarPreview has 10 to 13; a scene has 15).
const LAYER = 14
// Away from the other stages' avatars, which stand at (8, 0, 8) on their own layers.
const FEET = Vector3.create(8, 0, 24)
const YAW_FRONT = 180

// The column and the avatar's picture in it, in pixels of the 1920x1080 canvas: the column is 514x928, and
// the picture, 960 tall, is centred 498 below its top.
// Only the column's width of it is ever seen, so only that much is drawn.
const COLUMN_HEIGHT = 928
const PICTURE_HEIGHT = 960
const PICTURE_TOP = 498 - PICTURE_HEIGHT / 2

// The camera sees 24 degrees up and down, and looks at a point above the avatar's feet from further up and
// back, with that point this far down the picture.
const FOV = (24 * Math.PI) / 180
const TARGET_Y = 0.8
const CAMERA_RISE = 1
const CAMERA_DISTANCE = 6
const TARGET_SCREEN_Y = 0.55
const CAMERA_PITCH = Math.atan2(CAMERA_RISE, CAMERA_DISTANCE) - Math.atan((2 * TARGET_SCREEN_Y - 1) * Math.tan(FOV / 2))
const FAR = 20
// Zoomed, the camera stays where it is: its field of view narrows (its half tangent divided by the zoom) and it tilts.
const HALF_TAN = Math.tan(FOV / 2)
// The angle down from the camera to the avatar's feet: zoomed out, the view widens about them.
const FEET_ANGLE = Math.atan2(TARGET_Y + CAMERA_RISE, CAMERA_DISTANCE)

/** The camera's view: zoomed `zoom` times the whole body, and tilted `pitch` radians down. */
type PassportView = { zoom: number; pitch: number }
const WHOLE_BODY: PassportView = { zoom: 1, pitch: CAMERA_PITCH }

/** Radians below the view's middle of the picture's height `p` (0 its top, 1 its bottom), at this zoom. */
const belowMiddle = (p: number, zoom: number): number => Math.atan(((2 * p - 1) * HALF_TAN) / zoom)

/**
 * The view zoomed to `zoom` (kept between PREVIEW_MIN_ZOOM and PREVIEW_MAX_ZOOM). Zoomed in, the height at `anchor` of
 * the rect (0 its top, 1 its bottom) stays where it is, and the view stays inside the whole body's; zoomed out, the feet
 * stay where the whole body's view shows them. Back at 1 it is the whole body's view, whatever came before.
 */
function zoomedView(view: PassportView, zoom: number, anchor: number): PassportView {
  const z = Math.min(PREVIEW_MAX_ZOOM, Math.max(PREVIEW_MIN_ZOOM, Number.isFinite(zoom) ? zoom : 1))
  if (z <= 1) return { zoom: z, pitch: FEET_ANGLE - Math.atan(Math.tan(FEET_ANGLE - CAMERA_PITCH) / z) }
  // the rect's height in the picture, which starts PICTURE_TOP down the column
  const s = Number.isFinite(anchor) ? Math.min(1, Math.max(0, anchor)) : 0.5
  const p = (s * COLUMN_HEIGHT - PICTURE_TOP) / PICTURE_HEIGHT
  const pitch = view.pitch + belowMiddle(p, view.zoom) - belowMiddle(p, z)
  const room = Math.atan(HALF_TAN) - Math.atan(HALF_TAN / z)
  return { zoom: z, pitch: Math.min(CAMERA_PITCH + room, Math.max(CAMERA_PITCH - room, pitch)) }
}

const MAX_RES = 2048
const BACKGROUNDS: Record<Exclude<PassportBackground, 'purchase'>, string> = {
  overview: 'images/passport-overview.png',
  photos: 'images/passport-photos.png',
  creations: 'images/passport-creations.png'
}
// The in-world purchase dialog's preview panel: Brand/Purple Dark (#4c147c) under 20% black, flat.
const PURCHASE_BACKGROUND = Color4.create(61 / 255, 16 / 255, 99 / 255, 1)
const INTRO_EMOTE = 'wave'

// decentraland.sdk.components.common.LoadingState (a const enum the SDK does not export at runtime)
const LOADING_NOT_FOUND = 2
const LOADING_FINISHED_WITH_ERROR = 3
const LOADING_FINISHED = 4
// Seconds to wait for an avatar's load at all, and frames for a loaded avatar's parts to be drawn in (see
// ./avatarPreview's LOOK_DRAWN_FRAMES).
const LOAD_SECONDS = 10
const DRAWN_FRAMES = 45

let open: Open | null = null
let avatarEntity: Entity | null = null
let cameraEntity: Entity | null = null
let lookKey = ''
let yaw = YAW_FRONT
let turn = restingTurn()
let view = WHOLE_BODY
let emoteTrigger = 0
// The avatar's load: the newest report before the look was given, the seconds waited since, and, once the
// engine says it loaded, the frames left for its parts to be drawn.
let load: { since: number; seconds: number; drawnIn: number | null } | null = null

function latestLoad(entity: Entity): { timestamp: number; state: number } | null {
  if (!AssetLoadLoadingState.has(entity)) return null
  let latest: { timestamp: number; state: number } | null = null
  for (const report of AssetLoadLoadingState.get(entity)) {
    if (latest == null || report.timestamp > latest.timestamp) latest = { timestamp: report.timestamp, state: report.currentState }
  }
  return latest
}

function resolution(o: Open): { width: number; height: number } {
  const scale = (o.rect.height / COLUMN_HEIGHT) * o.dpr
  const height = Math.min(MAX_RES, Math.max(64, Math.round(PICTURE_HEIGHT * scale)))
  const width = Math.max(64, Math.round((height * o.rect.width) / ((PICTURE_HEIGHT * o.rect.height) / COLUMN_HEIGHT)))
  return { width: Math.min(MAX_RES, width), height }
}

function shapeOf(o: Open) {
  return {
    bodyShape: o.look.bodyShape || undefined,
    eyeColor: o.look.eyes ?? undefined,
    hairColor: o.look.hair ?? undefined,
    skinColor: o.look.skin ?? undefined,
    wearables: o.look.wearables,
    emotes: [],
    forceRender: o.look.forceRender
  }
}

function build(o: Open): void {
  const avatar = engine.addEntity()
  const camera = engine.addEntity()
  CameraLayers.create(avatar, { layers: [LAYER] })
  Transform.create(avatar, { position: FEET, rotation: Quaternion.fromEulerDegrees(0, YAW_FRONT, 0) })
  CameraLayer.create(camera, {
    layer: LAYER,
    // lit flat, as the Backpack's avatar is
    directionalLight: false,
    showAvatars: false,
    showSkybox: false,
    showFog: false,
    ambientBrightnessOverride: FLAT_PREVIEW_AMBIENT
  })
  // no image effects, as the Backpack's preview
  PostProcessing.create(camera, { tonemapping: Tonemapping.TONEMAP_NONE })
  TextureCamera.create(camera, {
    ...resolution(o),
    layer: LAYER,
    clearColor: Color4.create(0, 0, 0, 0),
    farPlane: FAR,
    mode: { $case: 'perspective', perspective: { fieldOfView: FOV } },
    volume: 0
  })
  Transform.create(camera, {
    position: Vector3.create(FEET.x, FEET.y + TARGET_Y + CAMERA_RISE, FEET.z - CAMERA_DISTANCE),
    rotation: Quaternion.fromEulerDegrees((CAMERA_PITCH * 180) / Math.PI, 0, 0)
  })
  avatarEntity = avatar
  cameraEntity = camera
  yaw = YAW_FRONT
  turn = restingTurn()
  view = WHOLE_BODY
  lookKey = ''
}

function frame(): void {
  if (cameraEntity == null) return
  const camera = TextureCamera.getMutableOrNull(cameraEntity)
  if (camera?.mode?.$case === 'perspective') camera.mode.perspective.fieldOfView = 2 * Math.atan(HALF_TAN / view.zoom)
  Transform.getMutable(cameraEntity).rotation = Quaternion.fromEulerDegrees((view.pitch * 180) / Math.PI, 0, 0)
}

function dispose(): void {
  if (avatarEntity != null) engine.removeEntity(avatarEntity)
  if (cameraEntity != null) engine.removeEntity(cameraEntity)
  avatarEntity = null
  cameraEntity = null
  load = null
  lookKey = ''
}

function wear(o: Open): void {
  if (avatarEntity == null) return
  const shape = shapeOf(o)
  const key = JSON.stringify(shape)
  if (key === lookKey) return
  const first = lookKey === ''
  lookKey = key
  const mut = AvatarShape.getMutableOrNull(avatarEntity)
  if (mut != null) Object.assign(mut, shape)
  else AvatarShape.create(avatarEntity, { ...shape, id: '', name: undefined, talking: false })
  // the page was told about the first look only: a later one changes in place
  if (first) load = { since: latestLoad(avatarEntity)?.timestamp ?? 0, seconds: 0, drawnIn: null }
}

function fit(o: Open): void {
  const camera = cameraEntity != null ? TextureCamera.getMutableOrNull(cameraEntity) : null
  if (camera == null) return
  const res = resolution(o)
  if (camera.width !== res.width || camera.height !== res.height) {
    camera.width = res.width
    camera.height = res.height
  }
}

// A new timestamp replays the same emote; '' stops the one playing.
function playEmote(urn: string): void {
  const shape = avatarEntity != null ? AvatarShape.getMutableOrNull(avatarEntity) : null
  if (shape == null) return
  shape.expressionTriggerId = urn
  shape.expressionTriggerTimestamp = ++emoteTrigger
}

function turnBy(degrees: number): void {
  if (avatarEntity == null || !Number.isFinite(degrees) || degrees === 0) return
  yaw = (((yaw + degrees) % 360) + 360) % 360
  Transform.getMutable(avatarEntity).rotation = Quaternion.fromEulerDegrees(0, yaw, 0)
}

function pollLoad(ctx: Ctx, dt: number): void {
  if (load == null || open == null || avatarEntity == null) return
  const { id, wave } = open
  if (load.drawnIn != null) {
    if (--load.drawnIn > 0) return
    load = null
    ctx.send({ kind: 'passportPreviewState', id, state: 'ready' })
    if (wave) playEmote(INTRO_EMOTE)
    return
  }
  const latest = latestLoad(avatarEntity)
  const state = latest != null && latest.timestamp > load.since ? latest.state : null
  if (state === LOADING_FINISHED) {
    load.drawnIn = DRAWN_FRAMES
    return
  }
  load.seconds += dt
  if (state === LOADING_FINISHED_WITH_ERROR || state === LOADING_NOT_FOUND || load.seconds >= LOAD_SECONDS) {
    load = null
    ctx.send({ kind: 'passportPreviewState', id, state: 'failed' })
  }
}

export function registerPassportPreview(ctx: Ctx): void {
  ctx.on('passportPreview', (msg) => {
    const next = msg.open
    if (next == null) {
      if (open == null) return
      open = null
      dispose()
      releasePreview()
      return
    }
    if (!(next.rect.width > 0 && next.rect.height > 0)) return
    // another passport's avatar starts over: facing front, loaded and waited for anew
    if (open != null && open.id !== next.id) dispose()
    open = { ...next, dpr: next.dpr > 0 ? next.dpr : 1 }
    holdPreview()
    if (avatarEntity == null) build(open)
    else fit(open)
    wear(open)
  })
  ctx.on('passportPreviewDrag', (msg) => {
    if (open?.id === msg.id) turn = dragTurn(turn, msg.dx, msg.seconds)
  })
  ctx.on('passportPreviewZoom', (msg) => {
    if (open?.id !== msg.id) return
    view = zoomedView(view, msg.zoom, msg.anchor)
    frame()
  })
  ctx.on('passportPreviewEmote', (msg) => {
    if (open?.id === msg.id) playEmote(msg.urn ?? '')
  })
  ctx.push((dt) => {
    if (open == null) return
    // a stage that came up under the passport since
    holdPreview()
    pollLoad(ctx, dt)
    const stepped = stepTurn(turn, dt)
    turn = stepped.turn
    turnBy(stepped.degrees)
  })
}

export function renderPassportPreview(): ReactEcs.JSX.Element | null {
  if (open == null || cameraEntity == null) return null
  const { rect, background } = open
  const scale = rect.height / COLUMN_HEIGHT
  return (
    // It takes the pointer, so nothing behind the passport's column does.
    <UiEntity
      uiTransform={{ positionType: 'absolute', position: { left: rect.x, top: rect.y }, width: rect.width, height: rect.height, overflow: 'hidden' }}
      onMouseDown={() => {}}
    >
      {/* Every tab's background is drawn from the first frame, the tab's own on top: a tab's background
          loading for the first time would otherwise leave the column see-through, showing the world. */}
      {(Object.keys(BACKGROUNDS) as (keyof typeof BACKGROUNDS)[]).map((key) => (
        <UiEntity
          key={key}
          uiTransform={{ positionType: 'absolute', position: { left: 0, top: 0 }, width: rect.width, height: rect.height, zIndex: key === background ? 1 : 0 }}
          uiBackground={{ texture: { src: BACKGROUNDS[key] }, textureMode: 'stretch' }}
        />
      ))}
      {background === 'purchase' && (
        <UiEntity
          uiTransform={{ positionType: 'absolute', position: { left: 0, top: 0 }, width: rect.width, height: rect.height, zIndex: 1 }}
          uiBackground={{ color: PURCHASE_BACKGROUND }}
        />
      )}
      <UiEntity
        uiTransform={{ positionType: 'absolute', position: { left: 0, top: PICTURE_TOP * scale }, width: rect.width, height: PICTURE_HEIGHT * scale, zIndex: 2 }}
        uiBackground={{ videoTexture: { videoPlayerEntity: cameraEntity }, textureMode: 'stretch' }}
      />
    </UiEntity>
  )
}
