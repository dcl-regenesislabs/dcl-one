import {
  Billboard,
  engine,
  executeTask,
  InputAction,
  Material,
  MeshCollider,
  MeshRenderer,
  pointerEventsSystem,
  Schemas,
  TextShape,
  Transform
} from '@dcl/sdk/ecs'
import { Color4, Quaternion, Vector3 } from '@dcl/sdk/math'
import { getWorldTime, readFile } from '~system/Runtime'

const Mover = engine.defineComponent('poc::Mover', { phase: Schemas.Float })

let ticks = 0
let sink = 0

// A load to time: small boxes, each moved and turned every tick. `sizes` are how many there
// are in turn, each held for `seconds`; a size is announced with the tick it starts on.
function runLoad(sizes: number[], seconds: number, readOnly: boolean, profile: boolean) {
  let loopMs = 0
  let loops = 0
  let count = 0
  let stage = -1
  let stageEnds = 0
  let time = 0
  engine.addSystem((dt: number) => {
    if (stage + 1 < sizes.length && Date.now() >= stageEnds) {
      stage += 1
      stageEnds = Date.now() + seconds * 1000
      for (; count < sizes[stage]; count++) {
        const entity = engine.addEntity()
        Transform.create(entity, {
          position: Vector3.create(1 + (count % 14), 0.25, 1 + (Math.floor(count / 14) % 14)),
          scale: Vector3.create(0.2, 0.2, 0.2)
        })
        MeshRenderer.setBox(entity)
        Mover.create(entity, { phase: count })
      }
      console.log(`load: ${count} moving entities from tick ${ticks}`)
    }
    time += dt
    const started = Date.now()
    for (const [entity, mover] of engine.getEntitiesWith(Mover)) {
      const y = 0.25 + Math.abs(Math.sin(time + mover.phase))
      const rotation = Quaternion.fromEulerDegrees(0, (time * 90 + mover.phase * 10) % 360, 0)
      if (readOnly) {
        // the same work without changing anything, so nothing is sent
        sink += Transform.get(entity).position.y + y + rotation.w
      } else {
        const transform = Transform.getMutable(entity)
        transform.position.y = y
        transform.rotation = rotation
      }
    }
    loopMs += Date.now() - started
    loops += 1
    if (profile && loops === 100) {
      console.log(`scene profile: mover loop ${(loopMs / loops).toFixed(2)} ms`)
      loopMs = 0
      loops = 0
    }
  })
}

// The same scene as rust-scene, written against the SDK: a spinning cube, a label, one call
// answered at once and one answered later.
export function main() {
  const cube = engine.addEntity()
  Transform.create(cube, { position: Vector3.create(8, 1.5, 8) })
  MeshRenderer.setBox(cube)
  MeshCollider.setBox(cube)
  Material.setPbrMaterial(cube, { albedoColor: Color4.create(0.2, 0.5, 1, 1) })

  const label = engine.addEntity()
  Transform.create(label, { position: Vector3.create(8, 3, 8) })
  TextShape.create(label, { text: 'js scene in quickjs (wasm)', fontSize: 3 })
  Billboard.create(label)

  let clicks = 0
  pointerEventsSystem.onPointerDown(
    { entity: cube, opts: { button: InputAction.IA_POINTER, hoverText: 'recolour' } },
    () => {
      clicks += 1
      console.log(`cube clicked ${clicks} times`)
      Material.setPbrMaterial(cube, {
        albedoColor: clicks % 2 === 1 ? Color4.create(1, 0.3, 0.6, 1) : Color4.create(0.2, 0.5, 1, 1)
      })
    }
  )

  let angle = 0
  let sinceLog = 0
  engine.addSystem((dt: number) => {
    angle += dt * 90
    Transform.getMutable(cube).rotation = Quaternion.fromEulerDegrees(0, angle, 0)

    ticks += 1
    sinceLog += dt
    if (sinceLog >= 5) {
      sinceLog = 0
      console.log(`tick ${ticks}, player at`, Transform.getOrNull(engine.PlayerEntity)?.position)
    }
  })

  executeTask(async () => {
    const started = Date.now()
    const { seconds } = await getWorldTime({})
    console.log(`world time: ${seconds} s`)
    const file = await readFile({ fileName: 'scene.json' })
    console.log(`read scene.json: ${file.content.length} bytes after ${Date.now() - started} ms`)

    // how deep a call chain goes before the engine stops it
    let depth = 0
    const recurse = (): number => {
      depth += 1
      return recurse() + 1
    }
    try {
      recurse()
    } catch (error) {
      console.log(`recursion stopped at depth ${depth}`)
    }

    // scene.json may ask for a load: "bench": { "entities": 500 }, or a list of sizes to step
    // through with "seconds" for each
    const bench = JSON.parse(String.fromCharCode(...file.content)).bench
    if (bench?.entities) {
      ;(globalThis as any).__guestProfile = !!bench.profile
      runLoad(([] as number[]).concat(bench.entities), bench.seconds ?? 20, bench.mode === 'read', !!bench.profile)
    }
  })

  console.log('js scene started')
}
