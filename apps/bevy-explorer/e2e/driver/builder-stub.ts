// A builder service on loopback for self-preview sessions: a collection's item listing, its read
// grant and the files under that grant, as scripted. Every other path is 404.
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'
import { readFileSync } from 'node:fs'
import { listen, type StaticServer } from './serve.ts'

/** One draft item, in the builder's listing shape; `files` maps a file name to its bytes. */
export interface StubItem {
  id: string
  name: string
  type: 'wearable' | 'emote'
  category: string
  files: Record<string, Buffer>
  mainFile: string
  thumbnail?: string
}

export interface StubRequest {
  method: string
  path: string
  /** The request carried the signed-fetch auth chain. */
  signed: boolean
}

export interface BuilderStub extends StaticServer {
  /** The items `GET /v1/collections/<id>/items` lists, or a status to answer instead. */
  collection(id: string, items: StubItem[] | number): void
  /** Answer the next `n` file reads with 401, as an expired grant is. */
  denyNextFileReads(n: number): void
  /** How many grants each collection was given. */
  readonly mints: Map<string, number>
  /** The hashes of every file served, for checking the engine's cache afterwards. */
  readonly servedHashes: Set<string>
  readonly requests: StubRequest[]
}

const BODY_SHAPES = ['urn:decentraland:off-chain:base-avatars:BaseMale', 'urn:decentraland:off-chain:base-avatars:BaseFemale']
const GRANT_SECONDS = 600

function hashOf(itemId: string, file: string): string {
  return `bafystub${Buffer.from(`${itemId}/${file}`).toString('hex').slice(0, 48)}`
}

function listed(item: StubItem): unknown {
  const contents = Object.fromEntries(Object.keys(item.files).map((file) => [file, hashOf(item.id, file)]))
  const representations = BODY_SHAPES.map((shape) => ({ bodyShapes: [shape], mainFile: item.mainFile, contents: [item.mainFile] }))
  return {
    id: item.id,
    name: item.name,
    type: item.type,
    rarity: 'rare',
    thumbnail: item.thumbnail,
    contents,
    data: item.type === 'wearable' ? { category: item.category, representations } : { category: item.category, loop: false, representations }
  }
}

function json(response: ServerResponse, status: number, body: unknown): void {
  const text = JSON.stringify(body)
  response.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': Buffer.byteLength(text) })
  response.end(text)
}

/** A draft wearable whose model is `glb`, a file of this suite. */
export function stubWearable(id: string, name: string, glb: string): StubItem {
  return { id, name, type: 'wearable', category: 'hat', files: { 'model.glb': readFileSync(glb) }, mainFile: 'model.glb' }
}

/** A draft emote whose animation is `glb`, a file of this suite. */
export function stubEmote(id: string, name: string, glb: string): StubItem {
  return { id, name, type: 'emote', category: 'dance', files: { 'anim.glb': readFileSync(glb) }, mainFile: 'anim.glb' }
}

/** Serve the stub on `port` (0 picks a free one). A collection not scripted answers 404. */
export async function serveBuilderStub(port: number): Promise<BuilderStub> {
  const collections = new Map<string, StubItem[] | number>()
  const files = new Map<string, Buffer>()
  const mints = new Map<string, number>()
  const servedHashes = new Set<string>()
  const requests: StubRequest[] = []
  let denied = 0
  const server = createServer((request: IncomingMessage, response: ServerResponse) => {
    const path = new URL(request.url ?? '/', 'http://127.0.0.1').pathname
    const signed = request.headers['x-identity-auth-chain-0'] !== undefined
    requests.push({ method: request.method ?? '', path, signed })
    request.resume()
    request.on('end', () => {
      const route = /^\/v1\/collections\/([0-9a-f-]{36})\/(items|preview-grant)$/.exec(path)
      if (request.method === 'GET' && route) {
        const [, id = '', what] = route
        const scripted = collections.get(id) ?? 404
        if (typeof scripted === 'number') return json(response, scripted, { ok: false, error: 'scripted' })
        if (what === 'items') return json(response, 200, { ok: true, data: scripted.map(listed) })
        const count = (mints.get(id) ?? 0) + 1
        mints.set(id, count)
        const expiresAt = new Date(Date.now() + GRANT_SECONDS * 1000).toISOString()
        return json(response, 200, { ok: true, data: { grant: `e2e.${id}.${count}`, collectionId: id, expiresAt } })
      }
      const file = /^\/v1\/storage\/preview\/[A-Za-z0-9._-]+\/contents\/([A-Za-z0-9]+)$/.exec(path)
      if (request.method === 'GET' && file) {
        if (denied > 0) {
          denied -= 1
          return json(response, 401, { ok: false, error: 'grant expired' })
        }
        const hash = file[1] ?? ''
        const bytes = files.get(hash)
        if (bytes === undefined) return json(response, 404, { ok: false, error: 'not found' })
        servedHashes.add(hash)
        response.writeHead(200, { 'content-type': 'application/octet-stream', 'content-length': bytes.length })
        return response.end(bytes)
      }
      json(response, 404, { ok: false, error: 'not found' })
    })
  })
  const bound = await listen(server, port)
  return {
    ...bound,
    url: bound.url.replace(/\/$/, ''),
    mints,
    servedHashes,
    requests,
    collection: (id, items) => {
      collections.set(id, items)
      if (typeof items === 'number') return
      for (const item of items) for (const [name, bytes] of Object.entries(item.files)) files.set(hashOf(item.id, name), bytes)
    },
    denyNextFileReads: (n) => (denied = n)
  }
}
