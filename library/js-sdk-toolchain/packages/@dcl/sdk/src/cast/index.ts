import type { Entity } from '@dcl/ecs'
import { engine, Transform, VideoPlayer, videoEventsSystem } from '@dcl/ecs'
import {
  consumeMessages,
  getActiveVideoStreams,
  publishData,
  subscribeToTopic,
  unsubscribeFromTopic
} from '~system/CommsApi'
import { getRealm } from '~system/Runtime'
import { signedFetch } from '~system/SignedFetch'
import { getUserData } from '~system/UserIdentity'
import type { Packet, Role } from './machine'
import type { Cast, Io } from './runtime'
import { open } from './runtime'

export { contain, ratio } from './machine'
export type {
  CastError,
  Code,
  Command,
  Following,
  Key,
  Kind,
  Playback,
  Retry,
  Role,
  Show,
  Size,
  Slides,
  State,
  Stream,
  StreamKey,
  Video
} from './machine'
export type { Cast } from './runtime'

const TOPIC = 'presentation'
const MAX_QUEUED_PACKETS = 256

const queues = new Map<symbol, Packet[]>()
let subscribed = false
let subscribing: Promise<void> | undefined
let draining: Promise<void> | undefined

function ensureSubscribed(): Promise<void> {
  if (subscribed) return Promise.resolve()
  if (subscribing) return subscribing
  const attempt = Promise.resolve(subscribeToTopic({ topic: TOPIC })).then(
    () => {
      if (subscribing === attempt) subscribing = undefined
      if (queues.size > 0) subscribed = true
      else void Promise.resolve(unsubscribeFromTopic({ topic: TOPIC })).catch(() => undefined)
    },
    (err) => {
      if (subscribing === attempt) subscribing = undefined
      throw err
    }
  )
  subscribing = attempt
  return attempt
}

async function drainTopic(): Promise<void> {
  if (!draining) {
    draining = (async () => {
      await ensureSubscribed()
      // Unity answers a bare array, Bevy the declared { messages }; each has its sender and its data.
      const answer: unknown = await consumeMessages({ topic: TOPIC })
      const raw = Array.isArray(answer) ? answer : (answer as { messages?: unknown } | undefined)?.messages
      if (!Array.isArray(raw) || raw.length === 0) return
      for (const q of queues.values()) {
        for (const p of raw) {
          if (p && typeof p.sender === 'string' && typeof p.data === 'string') q.push(p)
        }
        if (q.length > MAX_QUEUED_PACKETS) q.splice(0, q.length - MAX_QUEUED_PACKETS)
      }
    })().finally(() => {
      draining = undefined
    })
  }
  return draining
}

function createIo(): Io {
  const id = Symbol('cast')
  return {
    now: Date.now,
    frame(fn) {
      engine.addSystem(fn)
      return () => void engine.removeSystem(fn)
    },
    async realm() {
      const [{ realmInfo }, { data }] = await Promise.all([getRealm({}), getUserData({})])
      return { baseUrl: realmInfo?.baseUrl ?? '', preview: !!realmInfo?.isPreview, address: data?.userId ?? '' }
    },
    async tracks() {
      const answer = await getActiveVideoStreams({})
      return Array.isArray(answer?.streams) ? answer.streams : []
    },
    async packets() {
      if (!queues.has(id)) return []
      await drainTopic()
      const q = queues.get(id)
      return q ? q.splice(0) : []
    },
    async fetch(method, url, body) {
      const headers: Record<string, string> = body ? { 'Content-Type': 'application/json' } : {}
      const { status, body: text } = await signedFetch({ url, init: { method, body, headers } })
      return { status, body: text }
    },
    topic(on) {
      if (on) {
        if (queues.has(id)) return
        queues.set(id, [])
        return ensureSubscribed()
      }
      if (!queues.delete(id)) return
      if (queues.size === 0 && subscribed) {
        subscribed = false
        return unsubscribeFromTopic({ topic: TOPIC })
      }
    },
    publish: (data) => publishData({ topic: TOPIC, data }),
    // Only the source is written: a paused player leaves Bevy's list of active tracks.
    screen(entity, src) {
      const player = VideoPlayer.getMutableOrNull(entity as Entity)
      if (player) player.src = src
      else if (src) VideoPlayer.create(entity as Entity, { src })
    },
    video(entity) {
      const event = videoEventsSystem.getVideoState(entity as Entity)
      return event && { stamp: event.timestamp, state: event.state }
    },
    box(entity, to) {
      const { scale } = Transform.getOrCreateMutable(entity as Entity)
      if (to) [scale.x, scale.y] = to
      return [scale.x, scale.y]
    }
  }
}

/** Follows the scene's stream and Cast as `role`; the server still decides what the wallet may do. */
export const openCast = <R extends Role>(role: R): Cast<R> => open(role, createIo())
