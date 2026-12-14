// World: current parcel + teleport, the live player pose for the minimap, the realm kind,
// and the mic state.
//   from: @dcl/sdk getPlayer().position (parcel), Transform of the player/camera entities
//         (pose), RestrictedActions.teleportTo, Runtime.getRealm,
//         BevyApi.getMicState() / setMicEnabled().
import { Transform, engine } from '@dcl/sdk/ecs'
import { Quaternion } from '@dcl/sdk/math'
import { getPlayer } from '@dcl/sdk/players'
import { teleportTo } from '~system/RestrictedActions'
import { getRealm } from '~system/Runtime'
import { BevyApi } from '../bevy-api'
import type { Ctx } from '../bridge'
import { createSceneLookup } from '../sceneLookup'
import { throttleByDt, singleFlight } from '../system-helpers'
import { setNearbyVoiceBlocked } from './voice'

// Pose stream: ~20/s is smooth enough for the minimap once React interpolates between
// samples, and keeps the bridge far quieter than a per-frame push.
const POSE_INTERVAL = 0.05
// Don't re-send while the player stands still: 5 cm and half a degree are both below
// what a minimap can show.
const POSE_EPSILON_M = 0.05
const POSE_EPSILON_DEG = 0.5

// Scene lookup for the minimap header; `sceneLookup.ts` decides which polls call the RPC.
const SCENE_POLL_INTERVAL = 0.3

// Echo a "DCL System" line into the React chat (empty sender → system member). Used to relay
// slash-command feedback (/commands output, /reload status) that isn't broadcast to other players.
function pushSystem(ctx: Ctx, message: string): void {
  ctx.send({ kind: 'chat', chat: { sender: '', message, channel: 'Nearby', messageId: '' } })
}

// The engine's teleportTo also reads `spawnPoint`, the name (compared in lowercase) of the spawn
// point of the scene landed in to use; the SDK's request type does not carry it yet.
type TeleportRequest = Parameters<typeof teleportTo>[0] & { spawnPoint?: string }
const teleport = (request: TeleportRequest): Promise<unknown> => teleportTo(request)

export function registerWorld(ctx: Ctx): void {
  ctx.on('getHomeScene', async () => {
    const home = await BevyApi.getHomeScene()
    ctx.send({ kind: 'homeScene', ...home })
  })

  ctx.on('setHomeScene', async (msg) => {
    await BevyApi.setHomeScene({ realm: msg.realm, parcel: msg.parcel })
    ctx.send({ kind: 'homeScene', ...(await BevyApi.getHomeScene()) })
  })

  ctx.on('clearHomeScene', async () => {
    await BevyApi.clearHomeScene()
    ctx.send({ kind: 'homeScene', ...(await BevyApi.getHomeScene()) })
  })

  ctx.on('getMap', () => {
    const pos = getPlayer()?.position
    ctx.send({ kind: 'mapState', x: Math.floor((pos?.x ?? 0) / 16), y: Math.floor((pos?.z ?? 0) / 16) })
  })

  // A realm change settles once the engine has switched realm or failed to (keeping the player
  // where they are); the page is told either way so it can drop its loader and explain a failure.
  const travel = (realm: string, travelId: number | undefined, request: Promise<unknown>): void => {
    request.then(
      () => {
        if (travelId != null) ctx.send({ kind: 'travelResult', travelId, realm, ok: true })
      },
      (e: unknown) => {
        console.error('[world] travel failed', e)
        const message = e instanceof Error ? e.message : String(e)
        if (travelId != null) ctx.send({ kind: 'travelResult', travelId, realm, ok: false, message })
      }
    )
  }

  // A teleport inside the realm answers too when the page gave it an id (chat's /goto does).
  ctx.on('teleport', (msg) => {
    const request = teleport({ worldCoordinates: { x: msg.x, y: msg.y }, realm: msg.realm, spawnPoint: msg.spawnPoint })
    travel(msg.realm ?? '', msg.travelId, request)
  })

  // Travel to a world/realm (e.g. boedo.dcl.eth), landing on its default spawn: a teleport with a
  // realm and no parcel (changeRealm is deprecated). The engine auto-grants ChangeRealm for our
  // super-user scene, so the React HUD owns the confirmation prompt.
  ctx.on('changeRealm', (msg) => {
    travel(msg.realm, msg.travelId, teleport({ realm: msg.realm, spawnPoint: msg.spawnPoint }))
  })

  // `/reload` — reload the scene the player is standing in, resolved by parcel from liveSceneInfo;
  // with `scene` (a preview's scene id: the texture optimization toast's Reload) that scene,
  // wherever the player is. Either way the engine's `reload <hash>`, which drops the live scene
  // as a preview file save does. Never the super-user bridge (isSuper filtered out) and never
  // reload-all, so the HUD survives.
  // The scene under the player also gets the player back on its spawn point: a teleport to the
  // parcel they stand on, which the engine lands once the new instance of the scene has loaded.
  // A preview keeps the player where they are, as a file save's reload does.
  const backToSpawn = async (x: number, y: number): Promise<void> => {
    try {
      if ((await getRealm({})).realmInfo?.isPreview ?? false) return
      await teleport({ worldCoordinates: { x, y } })
    } catch (e) {
      console.error('[world] return to spawn after reload failed', e)
    }
  }
  ctx.on('reloadScene', (msg) => {
    const op = BevyApi.consoleCommand
    if (op == null) {
      pushSystem(ctx, 'Reload is not available.')
      return
    }
    const pos = getPlayer()?.position
    const px = Math.floor((pos?.x ?? 0) / 16)
    const py = Math.floor((pos?.z ?? 0) / 16)
    BevyApi.liveSceneInfo()
      .then(async (scenes) => {
        const here = (s: (typeof scenes)[number]): boolean => (s.parcels ?? []).some((p) => p.x === px && p.y === py)
        const current = scenes.find((s) => !s.isSuper && !s.isPortable && (msg.scene != null ? s.hash === msg.scene : here(s)))
        if (current == null) {
          pushSystem(ctx, msg.scene != null ? 'Could not find the scene to reload.' : 'Could not find the current scene to reload.')
          return
        }
        await op('reload', [current.hash]).then(() => { pushSystem(ctx, `Reloading ${current.title || current.hash}…`); });
        if (msg.scene == null) await backToSpawn(px, py)
      })
      .catch((e: unknown) => {
        console.error('[world] reload failed', e)
        pushSystem(ctx, 'Reload failed.')
      })
  })

  // Engine console passthrough (`/commands` → `help`, and any chat `/command` the page forwards).
  // The output — or the rejection text (unknown command, usage error) — goes back as a
  // `consoleReply`; the page decides how to render it (it filters its own hidden commands).
  ctx.on('consoleCommand', (msg) => {
    const op = BevyApi.consoleCommand
    if (op == null) {
      pushSystem(ctx, 'Engine console is not available.')
      return
    }
    const args = msg.args ?? []
    op(msg.command, args)
      .then((output) => {
        ctx.send({ kind: 'consoleReply', command: msg.command, args, ok: true, output })
      })
      .catch((e: unknown) => {
        ctx.send({ kind: 'consoleReply', command: msg.command, args, ok: false, output: e instanceof Error ? e.message : String(e) })
      })
  })

  ctx.on('setMic', (msg) => {
    BevyApi.setMicEnabled(msg.enabled)
  })

  // Player pose → the minimap (position in metres, avatar and camera yaw in degrees).
  let poseAcc = 0
  let lastX = NaN
  let lastZ = NaN
  let lastYaw = NaN
  let lastCamYaw = NaN
  ctx.push((dt) => {
    poseAcc += dt
    if (poseAcc < POSE_INTERVAL) return
    poseAcc = 0
    const pos = getPlayer()?.position
    if (pos == null) return
    const playerT = Transform.getOrNull(engine.PlayerEntity)
    const camT = Transform.getOrNull(engine.CameraEntity)
    const yaw = playerT == null ? 0 : Quaternion.toEulerAngles(playerT.rotation).y
    const camYaw = camT == null ? 0 : Quaternion.toEulerAngles(camT.rotation).y
    const still =
      Math.abs(pos.x - lastX) < POSE_EPSILON_M &&
      Math.abs(pos.z - lastZ) < POSE_EPSILON_M &&
      Math.abs(yaw - lastYaw) < POSE_EPSILON_DEG &&
      Math.abs(camYaw - lastCamYaw) < POSE_EPSILON_DEG
    if (still) return
    lastX = pos.x
    lastZ = pos.z
    lastYaw = yaw
    lastCamYaw = camYaw
    ctx.send({ kind: 'playerPose', x: pos.x, z: pos.z, yaw, camYaw })
  })

  // Scene-title lookup state, shared with the realm poll below: crossing into another realm
  // replaces every scene without necessarily moving the player off the parcel (a World spawns
  // at 0,0), so the realm poll invalidates this to force a re-resolve.
  const sceneLookup = createSceneLookup()

  // Realm → the minimap, with the satellite map it advertises: only Genesis City has one, so
  // anywhere else (a World, a local scene) the minimap falls back to the engine-rendered Camera
  // style and drops its Genesis City markers. Poll ~2s, push on change.
  let realmAcc = 2
  let lastRealm = ''
  let realmPrefix = ''
  // A page that reloads or starts late missed the last push, and the realm won't change to resend it.
  ctx.on('hello', () => {
    lastRealm = ''
  })
  ctx.push((dt) => {
    realmAcc += dt
    if (realmAcc < 2) return
    realmAcc = 0
    Promise.all([getRealm({}), BevyApi.getSatelliteView()])
      .then(([{ realmInfo }, satelliteViewOrNone]) => {
        // "None" is null from the native runtime but undefined from the wasm one.
        const satelliteView = satelliteViewOrNone ?? null
        const baseUrl = realmInfo?.baseUrl ?? ''
        const realmName = realmInfo?.realmName ?? ''
        const preview = realmInfo?.isPreview ?? false
        // Key on all four, so a change in any of them re-publishes.
        const key = `${baseUrl}|${realmName}|${String(preview)}|${JSON.stringify(satelliteView)}`
        if (key === lastRealm) return
        // Every scene is replaced, but the player can land on the parcel they were already on
        // (a World spawns at 0,0), so the parcel guard alone would keep the old title forever.
        sceneLookup.reset()
        ctx.send({ kind: 'realmInfo', realm: realmName || baseUrl, satelliteView, preview })
        // after the send, so a failed one is made again on the next poll
        lastRealm = key
        realmPrefix = `${baseUrl}|${realmName}`
        // Only on change, so this is a handful of lines per session. Worth it: when the
        // minimap misreads a World the symptom (Genesis City markers on a world map) gives no
        // hint what the realm advertised.
        console.log(`[world] realm baseUrl=${baseUrl} name=${realmName} preview=${String(preview)} satelliteView=${JSON.stringify(satelliteView)}`)
      })
      .catch(() => undefined)
  })

  // Deep-zoom satellite detail tiles for the full-screen map: the engine decodes the KTX2 file to
  // a JPEG. Every outcome answers the request, so the page never waits on a failure.
  ctx.on('getSatelliteTile', async (msg) => {
    if (BevyApi.getSatelliteTile == null) {
      ctx.send({ kind: 'satelliteTile', requestId: msg.requestId, ok: false, error: 'unsupported' })
      return
    }
    try {
      const data = await BevyApi.getSatelliteTile(msg.path)
      ctx.send({ kind: 'satelliteTile', requestId: msg.requestId, ok: true, data })
    } catch (e) {
      ctx.send({ kind: 'satelliteTile', requestId: msg.requestId, ok: false, error: String(e) })
    }
  })

  // Current scene title → the minimap header. Resolved by parcel from liveSceneInfo (the same
  // lookup `/reload` uses, isSuper filtered so it never reports the bridge). The sceneLoading
  // stream can't answer this: it describes the entry overlay, so it is empty once the overlay
  // clears and never changes as the player walks from one scene into the next.
  ctx.push(
    throttleByDt(
      SCENE_POLL_INTERVAL,
      singleFlight(async () => {
        const pos = getPlayer()?.position
        if (pos == null) return
        const px = Math.floor(pos.x / 16)
        const py = Math.floor(pos.z / 16)
        // Keyed by the realm last sent too: an answer in flight across a realm change is asked again.
        const key = `${realmPrefix}|${px},${py}`
        if (!sceneLookup.poll(key)) return
        // read with the scene, so a visit is never paired with the realm the player just left
        const read = await Promise.all([BevyApi.liveSceneInfo(), getRealm({}), BevyApi.getSatelliteView()]).catch(() => null)
        if (read == null) return // transient RPC failure — the next tick retries
        const [scenes, { realmInfo }, satelliteView] = read
        if (realmInfo == null) return
        const current = scenes.find((s) => !s.isSuper && !s.isPortable && s.parcels.some((p) => p.x === px && p.y === py))
        // A miss the lookup does not publish yet leaves the header's title as it is. Nothing is
        // awaited from here to the send: a settled parcel is never asked again.
        if (!sceneLookup.settle(key, current != null)) return
        ctx.send({
          kind: 'sceneInfo',
          title: current?.title ?? '',
          parcel: { x: px, y: py },
          scene: current?.hash,
          realm: realmInfo.realmName,
          genesis: satelliteView != null,
          preview: realmInfo.isPreview
        })
      })
    )
  )

  // Mic state → React mic toggle. Poll ~1s, push on change.
  let acc = 1
  let lastKey = ''
  ctx.push((dt) => {
    acc += dt
    if (acc < 1) return
    acc = 0
    BevyApi.getMicState()
      .then((s) => {
        // a refusal leaves the rest unchanged but must still reset the HUD's optimistic toggle
        const keyHeld = s.key_held === true
        const key = `${String(s.enabled)}|${String(s.available)}|${String(s.scene_blocked)}|${String(s.refusals)}|${String(keyHeld)}`
        if (key === lastKey) return
        lastKey = key
        setNearbyVoiceBlocked(s.scene_blocked)
        ctx.send({ kind: 'mic', enabled: s.enabled, available: s.available, sceneBlocked: s.scene_blocked, refusals: s.refusals, keyHeld })
      })
      .catch(() => undefined)
  })
}
