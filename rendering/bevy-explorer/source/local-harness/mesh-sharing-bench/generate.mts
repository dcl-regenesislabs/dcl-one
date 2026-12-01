// The benchmark's scenes, one folder per cell of the matrix: S scenes at adjacent parcels, each
// placing 10 generated meshes, K of them byte-identical in every scene (`assets/shared.glb`) and
// 10 − K of their own (`assets/unique.glb`), and one marker scene far away with no models, the
// parcel the client waits at before the scenes load and after they unload. Every mesh is a
// sphere of the same size whose data follows from a seed, so the geometry of a cell does not
// depend on K: only the sharing does. No network; Node 24 runs this file as it is.
//
//   node generate.mts --bundle <built scene project> --out <dir> [--only S,K] [--validate <dir>]
//
// `--bundle` is the scene project of this folder (`scene/`) after `dcl-scene-cli build`: its
// `bin/` is copied into every scene. `<dir>/manifest.json` lists the cells, their parcels and
// the bytes of one mesh as the engine holds it (`mesh_bytes_b`). `--validate <dir>` reads back
// every `.glb` under a folder and checks its structure.
import { cp, mkdir, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'

export const SCENE_COUNTS = [1, 5, 10] as const
export const SHARED_COUNTS = [0, 1, 2, 5, 10] as const
export const MESHES_PER_SCENE = 10

/** A UV sphere of (RINGS + 1) × (SEGMENTS + 1) vertices: 2,499. */
const RINGS = 48
const SEGMENTS = 50
export const VERTEX_COUNT = (RINGS + 1) * (SEGMENTS + 1)
export const INDEX_COUNT = RINGS * SEGMENTS * 6
/** POSITION and NORMAL (3 × f32 each) and TEXCOORD_0 (2 × f32). */
const VERTEX_STRIDE = 12 + 12 + 8
/** The bytes of one mesh in the engine: vertex count × vertex stride + 16-bit indices. */
export const MESH_BYTES = VERTEX_COUNT * VERTEX_STRIDE + INDEX_COUNT * 2

/** The scene parcels in the order the cells take them: the spawn parcel, then outwards. */
export const PARCELS: readonly [number, number][] = [
  [0, 0], [1, 0], [0, 1], [-1, 0], [0, -1], [1, 1], [-1, 1], [-1, -1], [1, -1], [2, 0]
]
/** The marker scene's parcel: 768 m from the block, past every live and LOD ring. */
export const FAR_PARCEL: [number, number] = [0, 48]

const SHARED_SEED = 0x5a00_0000
const UNIQUE_SEED = 0x1000_0000

export function sharedSeed(slot: number): number {
  return SHARED_SEED + slot
}

export function uniqueSeed(scene: number, slot: number): number {
  return UNIQUE_SEED + scene * 1000 + slot
}

/** mulberry32: a small deterministic generator, the same on every platform. */
function random(seed: number): () => number {
  let state = seed >>> 0
  return () => {
    state = (state + 0x6d2b79f5) >>> 0
    let t = state
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

export interface MeshData {
  positions: Float32Array
  normals: Float32Array
  uvs: Float32Array
  indices: Uint16Array
  min: [number, number, number]
  max: [number, number, number]
}

/** A sphere of radius about 1 whose radius varies per vertex with the seed. */
export function sphere(seed: number): MeshData {
  const next = random(seed)
  const positions = new Float32Array(VERTEX_COUNT * 3)
  const normals = new Float32Array(VERTEX_COUNT * 3)
  const uvs = new Float32Array(VERTEX_COUNT * 2)
  const min: [number, number, number] = [Infinity, Infinity, Infinity]
  const max: [number, number, number] = [-Infinity, -Infinity, -Infinity]
  let v = 0
  for (let ring = 0; ring <= RINGS; ring++) {
    const theta = (ring / RINGS) * Math.PI
    for (let segment = 0; segment <= SEGMENTS; segment++) {
      const phi = (segment / SEGMENTS) * 2 * Math.PI
      const direction = [Math.sin(theta) * Math.cos(phi), Math.cos(theta), Math.sin(theta) * Math.sin(phi)]
      const radius = 1 + 0.05 * (next() - 0.5)
      for (let axis = 0; axis < 3; axis++) {
        const value = Math.fround(direction[axis]! * radius)
        positions[v * 3 + axis] = value
        normals[v * 3 + axis] = direction[axis]!
        min[axis] = Math.min(min[axis]!, value)
        max[axis] = Math.max(max[axis]!, value)
      }
      uvs[v * 2] = segment / SEGMENTS
      uvs[v * 2 + 1] = ring / RINGS
      v++
    }
  }
  const indices = new Uint16Array(INDEX_COUNT)
  let i = 0
  for (let ring = 0; ring < RINGS; ring++) {
    for (let segment = 0; segment < SEGMENTS; segment++) {
      const a = ring * (SEGMENTS + 1) + segment
      const b = a + SEGMENTS + 1
      indices.set([a, b, a + 1, a + 1, b, b + 1], i)
      i += 6
    }
  }
  return { positions, normals, uvs, indices, min, max }
}

/** Where a slot's mesh stands in its parcel: a 5 × 2 grid, 1 m up. */
export function slotPosition(slot: number): [number, number, number] {
  return [2 + (slot % 5) * 3, 1, 5 + Math.floor(slot / 5) * 6]
}

const pad4 = (n: number): number => (n + 3) & ~3

/** A binary glTF of one node per mesh, each at its slot. No material: the engine's default. */
export function glb(meshes: { slot: number; seed: number }[]): Buffer {
  const chunks: Buffer[] = []
  const bufferViews: Record<string, unknown>[] = []
  const accessors: Record<string, unknown>[] = []
  const gltfMeshes: Record<string, unknown>[] = []
  const nodes: Record<string, unknown>[] = []
  let offset = 0
  const view = (bytes: Uint8Array, target: number): number => {
    const data = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    const padded = Buffer.alloc(pad4(data.length))
    data.copy(padded)
    chunks.push(padded)
    bufferViews.push({ buffer: 0, byteOffset: offset, byteLength: data.length, target })
    offset += padded.length
    return bufferViews.length - 1
  }
  for (const { slot, seed } of meshes) {
    const mesh = sphere(seed)
    const position = accessors.push({ bufferView: view(new Uint8Array(mesh.positions.buffer), 34962), componentType: 5126, count: VERTEX_COUNT, type: 'VEC3', min: mesh.min, max: mesh.max }) - 1
    const normal = accessors.push({ bufferView: view(new Uint8Array(mesh.normals.buffer), 34962), componentType: 5126, count: VERTEX_COUNT, type: 'VEC3' }) - 1
    const uv = accessors.push({ bufferView: view(new Uint8Array(mesh.uvs.buffer), 34962), componentType: 5126, count: VERTEX_COUNT, type: 'VEC2' }) - 1
    const index = accessors.push({ bufferView: view(new Uint8Array(mesh.indices.buffer), 34963), componentType: 5123, count: INDEX_COUNT, type: 'SCALAR' }) - 1
    gltfMeshes.push({ name: `mesh-${seed.toString(16)}`, primitives: [{ attributes: { POSITION: position, NORMAL: normal, TEXCOORD_0: uv }, indices: index, mode: 4 }] })
    nodes.push({ name: `slot-${slot}`, mesh: gltfMeshes.length - 1, translation: slotPosition(slot) })
  }
  const json: Record<string, unknown> = { asset: { version: '2.0', generator: 'mesh-sharing-bench' }, scene: 0, scenes: [nodes.length > 0 ? { nodes: nodes.map((_, i) => i) } : {}] }
  if (nodes.length > 0) Object.assign(json, { nodes, meshes: gltfMeshes, accessors, bufferViews, buffers: [{ byteLength: offset }] })
  const jsonBytes = Buffer.from(JSON.stringify(json), 'utf8')
  const jsonChunk = Buffer.alloc(pad4(jsonBytes.length), 0x20)
  jsonBytes.copy(jsonChunk)
  const bin = Buffer.concat(chunks)
  const parts: Buffer[] = []
  const header = (length: number, type: number): Buffer => {
    const b = Buffer.alloc(8)
    b.writeUInt32LE(length, 0)
    b.writeUInt32LE(type, 4)
    return b
  }
  parts.push(header(jsonChunk.length, 0x4e4f534a), jsonChunk)
  if (bin.length > 0) parts.push(header(bin.length, 0x004e4942), bin)
  const body = Buffer.concat(parts)
  const fileHeader = Buffer.alloc(12)
  fileHeader.writeUInt32LE(0x46546c67, 0)
  fileHeader.writeUInt32LE(2, 4)
  fileHeader.writeUInt32LE(12 + body.length, 8)
  return Buffer.concat([fileHeader, body])
}

/** Structural checks of a `.glb`: header, chunk lengths, JSON, every accessor inside its view,
 *  every index below its primitive's vertex count. Returns the meshes it holds. */
export function validateGlb(bytes: Buffer): number {
  const fail = (why: string): never => {
    throw new Error(why)
  }
  if (bytes.readUInt32LE(0) !== 0x46546c67) fail('not a glb (magic)')
  if (bytes.readUInt32LE(4) !== 2) fail('not glTF 2')
  if (bytes.readUInt32LE(8) !== bytes.length) fail('header length differs from the file length')
  const jsonLength = bytes.readUInt32LE(12)
  if (bytes.readUInt32LE(16) !== 0x4e4f534a || jsonLength % 4 !== 0) fail('bad JSON chunk')
  const json = JSON.parse(bytes.subarray(20, 20 + jsonLength).toString('utf8')) as {
    asset?: { version?: string }
    meshes?: { primitives: { attributes: Record<string, number>; indices: number }[] }[]
    accessors?: { bufferView: number; componentType: number; count: number; type: string; min?: number[]; max?: number[] }[]
    bufferViews?: { buffer: number; byteOffset: number; byteLength: number }[]
    buffers?: { byteLength: number }[]
    nodes?: { mesh?: number }[]
  }
  if (json.asset?.version !== '2.0') fail('asset.version is not 2.0')
  const meshes = json.meshes ?? []
  if (meshes.length === 0) {
    if (bytes.length !== 20 + jsonLength) fail('a glb with no mesh carries a BIN chunk')
    return 0
  }
  const binStart = 20 + jsonLength
  const binLength = bytes.readUInt32LE(binStart)
  if (bytes.readUInt32LE(binStart + 4) !== 0x004e4942) fail('missing BIN chunk')
  if (binStart + 8 + binLength !== bytes.length) fail('BIN chunk length')
  if ((json.buffers?.[0]?.byteLength ?? -1) > binLength) fail('buffer longer than the BIN chunk')
  const bin = bytes.subarray(binStart + 8, binStart + 8 + binLength)
  const size = { SCALAR: 1, VEC2: 2, VEC3: 3 } as Record<string, number>
  const width = { 5123: 2, 5126: 4 } as Record<number, number>
  const accessor = (index: number) => {
    const a = json.accessors?.[index] ?? fail(`accessor ${index} missing`)
    const v = json.bufferViews?.[a.bufferView] ?? fail(`bufferView ${a.bufferView} missing`)
    const length = a.count * (size[a.type] ?? fail(`type ${a.type}`)) * (width[a.componentType] ?? fail(`componentType ${a.componentType}`))
    if (length > v.byteLength || v.byteOffset + v.byteLength > binLength || v.byteOffset % 4 !== 0) fail(`accessor ${index} outside its view`)
    return { a, v }
  }
  for (const [m, mesh] of meshes.entries()) {
    for (const primitive of mesh.primitives) {
      const { a: position } = accessor(primitive.attributes.POSITION ?? fail(`mesh ${m}: no POSITION`))
      if (!position.min || !position.max) fail(`mesh ${m}: POSITION without min/max`)
      for (const name of ['NORMAL', 'TEXCOORD_0']) {
        const { a } = accessor(primitive.attributes[name] ?? fail(`mesh ${m}: no ${name}`))
        if (a.count !== position.count) fail(`mesh ${m}: ${name} count`)
      }
      const { a: indexAccessor, v } = accessor(primitive.indices)
      if (indexAccessor.componentType !== 5123) fail(`mesh ${m}: indices are not 16-bit`)
      const indices = new Uint16Array(bin.buffer.slice(bin.byteOffset + v.byteOffset, bin.byteOffset + v.byteOffset + indexAccessor.count * 2))
      for (const index of indices) if (index >= position.count) fail(`mesh ${m}: index ${index} past ${position.count} vertices`)
      if (position.count !== VERTEX_COUNT || indexAccessor.count !== INDEX_COUNT) fail(`mesh ${m}: not the benchmark's sphere`)
    }
  }
  const used = new Set((json.nodes ?? []).map((node) => node.mesh))
  if (used.size !== meshes.length) fail('a mesh no node places')
  return meshes.length
}

export interface CellManifest {
  id: string
  scenes: number
  shared: number
  /** One folder per scene, relative to the output folder, in parcel order. */
  sceneDirs: string[]
  parcels: string[]
  farDir: string
  farParcel: string
}

export const cellId = (scenes: number, shared: number): string => `s${scenes}-k${shared}`

async function sceneFolder(dir: string, bundle: string, title: string, parcel: [number, number], glbs: Record<string, Buffer>): Promise<void> {
  await rm(dir, { recursive: true, force: true })
  await mkdir(path.join(dir, 'assets'), { recursive: true })
  await cp(path.join(bundle, 'bin'), path.join(dir, 'bin'), { recursive: true })
  const template = JSON.parse(await readFile(path.join(bundle, 'scene.json'), 'utf8')) as Record<string, unknown>
  const at = `${parcel[0]},${parcel[1]}`
  const metadata = { ...template, display: { ...(template.display as object), title }, scene: { parcels: [at], base: at } }
  await writeFile(path.join(dir, 'scene.json'), `${JSON.stringify(metadata, null, 2)}\n`)
  for (const [name, bytes] of Object.entries(glbs)) await writeFile(path.join(dir, 'assets', name), bytes)
}

export async function generateCell(out: string, bundle: string, scenes: number, shared: number): Promise<CellManifest> {
  const id = cellId(scenes, shared)
  const sharedGlb = glb(Array.from({ length: shared }, (_, slot) => ({ slot, seed: sharedSeed(slot) })))
  const sceneDirs: string[] = []
  const parcels: string[] = []
  for (let scene = 0; scene < scenes; scene++) {
    const parcel = PARCELS[scene]!
    const unique = glb(Array.from({ length: MESHES_PER_SCENE - shared }, (_, i) => ({ slot: shared + i, seed: uniqueSeed(scene, shared + i) })))
    const relative = path.posix.join('cells', id, `scene-${scene}`)
    await sceneFolder(path.join(out, relative), bundle, `mesh-bench ${id} scene ${scene}`, parcel, { 'shared.glb': sharedGlb, 'unique.glb': unique })
    sceneDirs.push(relative)
    parcels.push(`${parcel[0]},${parcel[1]}`)
  }
  const farDir = path.posix.join('cells', id, 'far')
  await sceneFolder(path.join(out, farDir), bundle, `mesh-bench ${id} far`, FAR_PARCEL, {})
  return { id, scenes, shared, sceneDirs, parcels, farDir, farParcel: `${FAR_PARCEL[0]},${FAR_PARCEL[1]}` }
}

async function* glbFiles(dir: string): AsyncGenerator<string> {
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) yield* glbFiles(full)
    else if (entry.name.endsWith('.glb')) yield full
  }
}

async function main(): Promise<void> {
  const { values } = parseArgs({ options: { bundle: { type: 'string' }, out: { type: 'string' }, only: { type: 'string' }, validate: { type: 'string' } } })
  if (values.validate) {
    let files = 0
    let meshes = 0
    for await (const file of glbFiles(values.validate)) {
      try {
        meshes += validateGlb(await readFile(file))
      } catch (error) {
        throw new Error(`${file}: ${error instanceof Error ? error.message : String(error)}`, { cause: error })
      }
      files++
    }
    console.log(JSON.stringify({ files, meshes }))
    return
  }
  if (!values.bundle || !values.out) throw new Error('usage: node generate.mts --bundle <built scene project> --out <dir> [--only S,K] | --validate <dir>')
  const only = values.only?.split(',').map(Number)
  const cells: CellManifest[] = []
  for (const scenes of SCENE_COUNTS) {
    for (const shared of SHARED_COUNTS) {
      if (only && (only[0] !== scenes || only[1] !== shared)) continue
      cells.push(await generateCell(values.out, values.bundle, scenes, shared))
    }
  }
  if (cells.length === 0) throw new Error(`--only ${values.only} names no cell of the matrix`)
  const manifest = { mesh_bytes_b: MESH_BYTES, vertex_count: VERTEX_COUNT, index_count: INDEX_COUNT, vertex_stride: VERTEX_STRIDE, meshes_per_scene: MESHES_PER_SCENE, cells }
  await writeFile(path.join(values.out, 'manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`)
  console.log(JSON.stringify({ cells: cells.length, mesh_bytes_b: MESH_BYTES }))
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main()
}
