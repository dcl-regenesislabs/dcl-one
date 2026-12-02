// One run of one cell: a loopback realm of the cell's scenes and a fresh client of one build, driven
// through the Explorer's console with the end-to-end driver (`apps/bevy-explorer/e2e/driver`). The
// client signs in as a guest at the far marker parcel and reads `/mesh_bench_stats` there
// (`baseline`); it teleports to the block and waits until every scene runs and every glTF
// container has loaded (`loaded`); it teleports back to the marker and waits until the scenes are
// gone (`unloaded`); it returns once more (`returned`). With `--phases memory` it stops after
// `loaded`: a further process-memory round of a cell whose counters a full run already read. It
// prints one JSON line on stdout: `{ status, reason?, baseline, loaded, unloaded?, returned? }`.
// The client's own output goes to stderr.
//
// Native signs in with the client's own `--guest` (the HUD's auto guest-login, `?guest=1`), and
// the driver sends no sign-in of its own; the web signs in a guest through the HUD (`/hud_login`).
//
//   node cell.mts --platform native|web --cell <generated content>/cells/<id> --manifest <manifest.json>
//                [--phases full|memory] [--native-bin <decentra-bevy>]
//                [--asset-root <folder holding assets/>] [--web-app <web app folder>]
//
// `DCL_ONE_ROOT` names the checkout whose end-to-end driver runs the client, with
// `apps/bevy-explorer/e2e` installed (`pnpm install --frozen-lockfile`).
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'

/** The load distance and its unload margin, in metres: every scene of the block (at most 2 parcels
 *  from the spawn) is inside it, and the marker (768 m away) is far outside it. */
const SCENE_DISTANCE = '/scene_distance 100 20'
const STATS = '/mesh_bench_stats'
const BOOT_TIMEOUT_MS = 780_000
const LOAD_TIMEOUT_MS = 300_000
const UNLOAD_TIMEOUT_MS = 120_000
const ARRIVAL_TIMEOUT_MS = 120_000
/** A reading is taken once two in a row, this far apart, agree on every counter. */
const SETTLE_MS = 2_000
const POLL_MS = 1_000

export interface Stats {
  uploaded_meshes: number
  mesh_gpu_bytes: number
  main_world_meshes: number
  main_world_mesh_bytes: number
  other_meshes: number
  other_mesh_bytes: number
  collision_shapes_built: number
  collision_shapes_live: number
  scenes_live: number
  live_scenes: string[]
  gltf_containers: number
  gltf_containers_loaded: number
  process_rss_bytes: number | null
  gpu_bytes: number | null
}

interface CellManifest {
  id: string
  scenes: number
  shared: number
  sceneDirs: string[]
  parcels: string[]
  farDir: string
  farParcel: string
}

/** The parts of the end-to-end driver this run uses. */
interface Explorer {
  run(line: string): Promise<string>
  json<T>(line: string): Promise<T>
  teleport(x: number, y: number, options?: { timeoutMs?: number }): Promise<unknown>
}
interface BuiltScene {
  entity: { id: string }
}
interface Driver {
  buildScene(dir: string): Promise<BuiltScene>
  serveRealm(options: { scenes: BuiltScene[]; port: number; realmName?: string }): Promise<{ realm: string; close(): Promise<void> }>
  openSession(options: { realm?: string; position?: string; signIn?: 'guest' | 'none'; nativeArgs?: string[] }): Promise<{ explorer: Explorer }>
  closeSessions(): Promise<void>
  until<T>(read: () => Promise<T>, done: (value: T) => boolean, options: { timeoutMs: number; intervalMs?: number; what: string }): Promise<T>
  sleep(ms: number): Promise<void>
}

/** The counters a settled reading holds still. */
const SETTLED_FIELDS = ['uploaded_meshes', 'mesh_gpu_bytes', 'main_world_meshes', 'main_world_mesh_bytes', 'collision_shapes_built', 'collision_shapes_live', 'gltf_containers', 'gltf_containers_loaded'] as const

const same = (a: Stats, b: Stats): boolean => SETTLED_FIELDS.every((field) => a[field] === b[field]) && a.live_scenes.join() === b.live_scenes.join()

const parcel = (at: string): [number, number] => {
  const [x, y] = at.split(',').map(Number)
  return [x!, y!]
}

/** Read the stats until `ready` holds and two readings `SETTLE_MS` apart agree. */
async function settled(driver: Driver, explorer: Explorer, command: string, ready: (stats: Stats) => boolean, timeoutMs: number, what: string): Promise<Stats> {
  const deadline = Date.now() + timeoutMs
  let last: Stats | undefined
  for (;;) {
    const left = deadline - Date.now()
    if (left <= 0) throw new Error(`timed out waiting for ${what}; last reading ${JSON.stringify(last)}`)
    const stats = await driver.until(() => explorer.json<Stats>(command), ready, { timeoutMs: left, intervalMs: POLL_MS, what })
    if (last && same(last, stats)) return stats
    last = stats
    await driver.sleep(SETTLE_MS)
  }
}

async function main(): Promise<void> {
  const { values } = parseArgs({
    options: {
      platform: { type: 'string' },
      cell: { type: 'string' },
      manifest: { type: 'string' },
      phases: { type: 'string', default: 'full' },
      'native-bin': { type: 'string' },
      'asset-root': { type: 'string' },
      'web-app': { type: 'string' }
    }
  })
  const root = process.env.DCL_ONE_ROOT
  if (!root) throw new Error('DCL_ONE_ROOT is not set')
  if (values.platform !== 'native' && values.platform !== 'web') throw new Error('--platform must be native or web')
  if (!values.cell || !values.manifest) throw new Error('--cell and --manifest are required')
  if (values.phases !== 'full' && values.phases !== 'memory') throw new Error('--phases must be full or memory')
  const manifest = JSON.parse(await readFile(values.manifest, 'utf8')) as { cells: CellManifest[]; mesh_bytes_b: number }
  const contentRoot = path.dirname(values.manifest)
  const cell = manifest.cells.find((entry) => path.resolve(contentRoot, 'cells', entry.id) === path.resolve(values.cell!))
  if (!cell) throw new Error(`${values.cell} is no cell of ${values.manifest}`)

  // the driver reads its target from the environment when a session opens
  process.env.DCL_E2E_TRANSPORT = values.platform
  if (values.platform === 'native') {
    if (!values['native-bin'] || !values['asset-root']) throw new Error('native needs --native-bin and --asset-root')
    process.env.DCL_E2E_NATIVE_BIN = values['native-bin']
    process.env.BEVY_ASSET_ROOT = values['asset-root']
  } else {
    if (!values['web-app']) throw new Error('web needs --web-app')
    process.env.DCL_E2E_WEB_APP = values['web-app']
  }

  const driver = (await import(pathToFileURL(path.join(root, 'apps', 'bevy-explorer', 'e2e', 'driver', 'index.ts')).href)) as Driver
  const scenes = await Promise.all(cell.sceneDirs.map((dir) => driver.buildScene(path.join(contentRoot, dir))))
  const far = await driver.buildScene(path.join(contentRoot, cell.farDir))
  const wanted = scenes.map((scene) => scene.entity.id)
  const realm = await driver.serveRealm({ scenes: [...scenes, far], port: 0, realmName: `mesh-bench-${cell.id}` })

  const result: Record<string, unknown> = { status: 'ok' }
  // cleared in `finally`: a pending timer keeps node running after the result is printed
  let bootTimer: ReturnType<typeof setTimeout> | undefined
  try {
    const session = await Promise.race([
      driver.openSession(
        values.platform === 'native'
          ? { realm: realm.realm, position: cell.farParcel, signIn: 'none', nativeArgs: ['--guest'] }
          : { realm: realm.realm, position: cell.farParcel, signIn: 'guest' }
      ),
      new Promise<never>((_, reject) => {
        bootTimer = setTimeout(() => reject(new Error('the client did not boot in time')), BOOT_TIMEOUT_MS)
      })
    ])
    const explorer = session.explorer
    // the mesh readings count only the scenes' meshes, all b bytes; the guest's avatar, its
    // nametag or a scene's LOD can come or stay between readings
    const statsCommand = `${STATS} --scene-mesh-bytes ${manifest.mesh_bytes_b}`
    await explorer.run(SCENE_DISTANCE)
    const allLive = (stats: Stats): boolean => wanted.every((id) => stats.live_scenes.includes(id))
    const noneLive = (stats: Stats): boolean => wanted.every((id) => !stats.live_scenes.includes(id))
    const loaded = (stats: Stats): boolean => allLive(stats) && stats.gltf_containers_loaded >= 2 * cell.scenes

    result.baseline = await settled(driver, explorer, statsCommand, noneLive, UNLOAD_TIMEOUT_MS, 'the baseline at the marker')
    const [x, y] = parcel(cell.parcels[0]!)
    const [farX, farY] = parcel(cell.farParcel)
    await explorer.teleport(x, y, { timeoutMs: ARRIVAL_TIMEOUT_MS })
    result.loaded = await settled(driver, explorer, statsCommand, loaded, LOAD_TIMEOUT_MS, `${cell.scenes} live scenes with ${2 * cell.scenes} loaded glTF containers`)
    if (values.phases === 'full') {
      await explorer.teleport(farX, farY, { timeoutMs: ARRIVAL_TIMEOUT_MS })
      result.unloaded = await settled(driver, explorer, statsCommand, noneLive, UNLOAD_TIMEOUT_MS, 'the scenes to unload')
      await explorer.teleport(x, y, { timeoutMs: ARRIVAL_TIMEOUT_MS })
      result.returned = await settled(driver, explorer, statsCommand, loaded, LOAD_TIMEOUT_MS, 'the scenes to load again')
    }
  } catch (error) {
    result.status = 'failed'
    result.reason = error instanceof Error ? error.message : String(error)
  } finally {
    clearTimeout(bootTimer)
    await driver.closeSessions().catch(() => undefined)
    await realm.close().catch(() => undefined)
  }
  process.stdout.write(`${JSON.stringify(result)}\n`)
}

await main()
