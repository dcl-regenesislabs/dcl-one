import type { Entity } from '@dcl/sdk/ecs'
import { Billboard, ColliderLayer, Material, MeshCollider, MeshRenderer, TextShape, Transform, engine } from '@dcl/sdk/ecs'
import { Color4, Vector3 } from '@dcl/sdk/math'
import { movePlayerTo } from '~system/RestrictedActions'

/**
 * placed-colliders: the cases of a player that is inside a collider without having walked into
 * it. None of them may launch the player.
 *
 * The player spawns at (8, 0, 2) on a floor whose top is y = 0. Seven tiles lie in a row at
 * z = 5; standing on one starts its case on the stage at (8, 0, 11), and a case clears the stage
 * of the one before. A tile starts its case again once the player has been 1.5 m away from it.
 *
 * A mound is a cone cut off 0.4 m up, its base 0.4 m under the floor: the 3 m one is 1.2 m
 * across the top and 2.1 m where it meets the floor. Its side slopes, so the way out of it is
 * partly up.
 *
 *   x = 1.5   `level`     moves the player to the stage and, 0.5 s after the move resolves, builds
 *                         a 3 m mound around its feet. Walk off the stage.
 *   x = 3.7   `step`      moves the player to the stage and, 0.5 s after the move resolves, builds
 *                         a box 3 by 0.56 by 3 m around its feet (top y = 0.28, under the capsule's
 *                         centre line, so the way out is up). Walk off the stage.
 *   x = 5.9   `seat`      builds a seat 0.8 by 0.9 by 0.8 m and moves the player into it a tick
 *                         later. Walk out of it.
 *   x = 8.1   `pooled`    keeps a 3 m mound 10 m up; in one tick it moves the player to the stage
 *                         and the mound around its feet. Walk off the stage.
 *   x = 10.3  `floor`     builds a slab whose top is y = 0.2 and moves the player to y = 0.15, 5 cm
 *                         inside it. Walk: the player is lifted onto the slab and stays on it.
 *   x = 12.5  `platform`  moves the player onto a platform (top y = 0.2) that, 1.5 s later, rises
 *                         3 m in 6 s and puts its `MeshCollider` again every tick with another
 *                         mask, so the collider is replaced as it moves. The player rides it up.
 *   x = 14.7  `cancel`    moves the player to the stage over 6 s and, 0.5 s in, builds a 5 m mound
 *                         around the stage. Press a movement key once the avatar is inside the
 *                         mound: the move is cancelled there. Walk out of it.
 *
 * For 10 s after a case starts, or until the next one does, the scene follows the player's
 * height. It logs `placed-colliders case=<name> start` and, at the end,
 * `placed-colliders case=<name> peakY=<m> finalY=<m>`, and shows the same on the board behind the
 * stage. `placed-colliders ready` is logged once the tiles exist.
 *
 * Expected, with a jump of the scene's own controller left out: `level`, `pooled` and `cancel`
 * peak at 0.4 or less (the top of the mound), `step` at 0.28, `seat` at 0.9 or less, `floor`
 * peaks and ends at 0.2, `platform` peaks and ends at 3.2.
 */

const STAGE = Vector3.create(8, 0, 11)
const TILE_Z = 5
const WATCH_SECONDS = 10
const BLUE = Color4.create(0.2, 0.4, 0.9, 1)

type Case = { name: string; x: number; start: () => void }

const stage: Entity[] = []
const timers: { at: number; run: () => void }[] = []
let now = 0
let generation = 0
let board: Entity
let watching: { name: string; until: number; peak: number } | undefined

function box(position: Vector3, scale: Vector3, color: Color4): Entity {
  const entity = engine.addEntity()
  Transform.create(entity, { position, scale })
  MeshRenderer.setBox(entity)
  MeshCollider.setBox(entity, ColliderLayer.CL_PHYSICS)
  Material.setPbrMaterial(entity, { albedoColor: color })
  stage.push(entity)
  return entity
}

/** A cone cut off at the height of `scale.y`, 0.2 of `scale.x` in radius at the top and 0.5 at the base. */
function mound(position: Vector3, scale: Vector3): Entity {
  const entity = engine.addEntity()
  Transform.create(entity, { position, scale })
  MeshRenderer.setCylinder(entity, 0.5, 0.2)
  MeshCollider.setCylinder(entity, 0.5, 0.2, ColliderLayer.CL_PHYSICS)
  Material.setPbrMaterial(entity, { albedoColor: BLUE })
  stage.push(entity)
  return entity
}

/** Runs `run` after `seconds`, unless another case has started by then. */
function after(seconds: number, run: () => void) {
  const started = generation
  timers.push({ at: now + seconds, run: () => started === generation && run() })
}

function playerPosition(): Vector3 {
  return Transform.getOrNull(engine.PlayerEntity)?.position ?? Vector3.Zero()
}

function show(text: string) {
  TextShape.getMutable(board).text = text
}

function finish() {
  if (!watching) return
  const line = `case=${watching.name} peakY=${watching.peak.toFixed(2)} finalY=${playerPosition().y.toFixed(2)}`
  console.log(`placed-colliders ${line}`)
  show(line)
  watching = undefined
}

function begin(name: string) {
  finish()
  generation += 1
  for (const entity of stage.splice(0)) engine.removeEntity(entity)
  watching = { name, until: now + WATCH_SECONDS, peak: playerPosition().y }
  console.log(`placed-colliders case=${name} start`)
}

const AROUND_THE_FEET = Vector3.create(3, 0.8, 3)

const CASES: Case[] = [
  {
    name: 'level',
    x: 1.5,
    start: () => {
      const started = generation
      void movePlayerTo({ newRelativePosition: STAGE }).then(() => {
        if (started === generation) after(0.5, () => mound(STAGE, AROUND_THE_FEET))
      })
    },
  },
  {
    name: 'step',
    x: 3.7,
    start: () => {
      const started = generation
      void movePlayerTo({ newRelativePosition: STAGE }).then(() => {
        if (started === generation) after(0.5, () => box(STAGE, Vector3.create(3, 0.56, 3), BLUE))
      })
    },
  },
  {
    name: 'seat',
    x: 5.9,
    start: () => {
      box(Vector3.create(STAGE.x, 0.45, STAGE.z), Vector3.create(0.8, 0.9, 0.8), BLUE)
      after(0.1, () => void movePlayerTo({ newRelativePosition: STAGE }))
    },
  },
  {
    name: 'pooled',
    x: 8.1,
    start: () => {
      // 10 m up: under the 20 m a one-parcel scene's colliders are on to, so it is moved, not switched on
      const pooled = mound(Vector3.create(STAGE.x, 10, STAGE.z), AROUND_THE_FEET)
      after(0.5, () => {
        void movePlayerTo({ newRelativePosition: STAGE })
        Transform.getMutable(pooled).position = STAGE
      })
    },
  },
  {
    name: 'floor',
    x: 10.3,
    start: () => {
      box(Vector3.create(STAGE.x, 0.1, STAGE.z), Vector3.create(4, 0.2, 4), BLUE)
      after(0.1, () => void movePlayerTo({ newRelativePosition: Vector3.create(STAGE.x, 0.15, STAGE.z) }))
    },
  },
  {
    name: 'platform',
    x: 12.5,
    start: () => {
      const platform = box(Vector3.create(STAGE.x, 0.1, STAGE.z), Vector3.create(3, 0.2, 3), BLUE)
      after(0.1, () => void movePlayerTo({ newRelativePosition: Vector3.create(STAGE.x, 0.2, STAGE.z) }))
      after(1.5, () => {
        rising = { platform, from: now, generation }
      })
    },
  },
  {
    name: 'cancel',
    x: 14.7,
    start: () => {
      void movePlayerTo({ newRelativePosition: STAGE, duration: 6 })
      after(0.5, () => mound(STAGE, Vector3.create(5, 0.8, 5)))
    },
  },
]

let rising: { platform: Entity; from: number; generation: number } | undefined
let tick = 0

export function main() {
  const floor = engine.addEntity()
  Transform.create(floor, { position: Vector3.create(8, -0.05, 8), scale: Vector3.create(16, 0.1, 16) })
  MeshRenderer.setBox(floor)
  MeshCollider.setBox(floor, ColliderLayer.CL_PHYSICS)
  Material.setPbrMaterial(floor, { albedoColor: Color4.create(0.6, 0.6, 0.6, 1) })

  board = engine.addEntity()
  Transform.create(board, { position: Vector3.create(8, 4.5, 15) })
  TextShape.create(board, { text: 'stand on a tile', fontSize: 4, textColor: Color4.Black() })
  Billboard.create(board)

  const armed = new Map<string, boolean>()
  for (const { name, x } of CASES) {
    const tile = engine.addEntity()
    Transform.create(tile, { position: Vector3.create(x, 0.01, TILE_Z), scale: Vector3.create(1.2, 0.02, 1.2) })
    MeshRenderer.setBox(tile)
    Material.setPbrMaterial(tile, { albedoColor: Color4.create(0.9, 0.6, 0.1, 1) })
    const label = engine.addEntity()
    Transform.create(label, { position: Vector3.create(x, 1.2, TILE_Z + 1) })
    TextShape.create(label, { text: name, fontSize: 3, textColor: Color4.Black() })
    Billboard.create(label)
    armed.set(name, true)
  }

  engine.addSystem((dt) => {
    now += dt
    tick += 1
    for (const timer of timers.splice(0)) {
      if (timer.at <= now) timer.run()
      else timers.push(timer)
    }

    const player = playerPosition()
    for (const { name, x, start } of CASES) {
      const distance = Math.hypot(player.x - x, player.z - TILE_Z)
      if (distance > 1.5) armed.set(name, true)
      if (distance < 0.6 && player.y < 0.3 && armed.get(name)) {
        armed.set(name, false)
        begin(name)
        start()
      }
    }

    if (rising && rising.generation === generation) {
      const height = Math.min((now - rising.from) / 6, 1) * 3
      Transform.getMutable(rising.platform).position.y = 0.1 + height
      // another mask every tick: the component differs, so the collider is put again
      MeshCollider.setBox(rising.platform, tick % 2 === 0 ? ColliderLayer.CL_PHYSICS : ColliderLayer.CL_PHYSICS | ColliderLayer.CL_POINTER)
    }

    if (watching) {
      watching.peak = Math.max(watching.peak, player.y)
      show(`case=${watching.name} y=${player.y.toFixed(2)} peakY=${watching.peak.toFixed(2)}`)
      if (now >= watching.until) finish()
    }
  })

  console.log('placed-colliders ready')
}
