import type { Entity } from '@dcl/ecs'
import type { Following } from '../../../packages/@dcl/sdk/src/cast/machine'
import { EVERY, SRC } from '../../../packages/@dcl/sdk/src/cast/machine'

type CastIndex = typeof import('../../../packages/@dcl/sdk/src/cast/index')

const BOT_ID = 'presentation-bot:room:1:u'
const BOT_TRACK = { identity: BOT_ID, trackSid: 'livekit-video://bot/TR1', sourceType: 2 }
const SLIDE_1 = { type: 'presentation:state', id: 'p1', fileName: 'deck.pdf', currentSlide: 1, slideCount: 5 }
const SLIDE_2 = { type: 'presentation:state', id: 'p1', fileName: 'deck.pdf', currentSlide: 2, slideCount: 5 }

const flush = () => new Promise((done) => setTimeout(done, 0))

function setup() {
  const systems: Array<() => void> = []
  const players = new Map<number, { src: string }>()
  const scales = new Map<number, { x: number; y: number; z: number }>()
  const videoStates = new Map<number, { timestamp: number; state: number }>()

  const env = {
    now: 0,
    realmInfo: { baseUrl: 'https://node.example', isPreview: false },
    userData: { userId: '0xABC' } as { userId?: string } | undefined,
    streams: [] as Array<{ identity: string; trackSid: string; sourceType: number; width?: number; height?: number }>,
    messagesQueue: [] as unknown[],
    consumeCalls: 0,
    subscribeCalls: 0,
    unsubscribeCalls: 0,
    subscribeFails: false,
    publishFails: false,
    signedFetchResponse: { status: 200, body: '{"presenters":["0xabc"]}' },
    signedFetchCalls: [] as Array<{
      url: string
      init: { method: string; body?: string; headers: Record<string, string> }
    }>,
    published: [] as Array<{ topic: string; data: string }>,
    videoPlayerCreates: 0
  }

  const mocks = {
    ecs: {
      engine: {
        addSystem: jest.fn((fn: () => void) => void systems.push(fn)),
        removeSystem: jest.fn((fn: () => void) => {
          const i = systems.indexOf(fn)
          if (i >= 0) systems.splice(i, 1)
          return i >= 0
        })
      },
      VideoPlayer: {
        getMutableOrNull: jest.fn((entity: Entity) => players.get(entity as number) ?? null),
        create: jest.fn((entity: Entity, init: { src: string }) => {
          env.videoPlayerCreates++
          const player = { src: init.src }
          players.set(entity as number, player)
          return player
        })
      },
      Transform: {
        getOrCreateMutable: jest.fn((entity: Entity) => {
          let scale = scales.get(entity as number)
          if (!scale) {
            scale = { x: 8, y: 4.5, z: 1 }
            scales.set(entity as number, scale)
          }
          return { scale }
        })
      },
      videoEventsSystem: {
        getVideoState: jest.fn((entity: Entity) => videoStates.get(entity as number))
      }
    },
    comms: {
      getActiveVideoStreams: jest.fn(async () => ({ streams: env.streams })),
      consumeMessages: jest.fn(async () => {
        env.consumeCalls++
        return env.messagesQueue.length ? env.messagesQueue.shift() : { messages: [] }
      }),
      subscribeToTopic: jest.fn(async () => {
        env.subscribeCalls++
        if (env.subscribeFails) throw new Error('subscribe failed')
        return {}
      }),
      unsubscribeFromTopic: jest.fn(async () => {
        env.unsubscribeCalls++
        return {}
      }),
      publishData: jest.fn(async (req: { topic: string; data: string }) => {
        env.published.push(req)
        if (env.publishFails) throw new Error('publish failed')
        return {}
      })
    },
    runtime: {
      getRealm: jest.fn(async () => ({ realmInfo: env.realmInfo }))
    },
    identity: {
      getUserData: jest.fn(async () => ({ data: env.userData }))
    },
    fetch: {
      signedFetch: jest.fn(
        async (req: { url: string; init: { method: string; body?: string; headers: Record<string, string> } }) => {
          env.signedFetchCalls.push(req)
          return env.signedFetchResponse
        }
      )
    }
  }

  let mod!: CastIndex
  jest.isolateModules(() => {
    jest.doMock('@dcl/ecs', () => mocks.ecs, { virtual: true })
    jest.doMock('~system/CommsApi', () => mocks.comms, { virtual: true })
    jest.doMock('~system/Runtime', () => mocks.runtime, { virtual: true })
    jest.doMock('~system/UserIdentity', () => mocks.identity, { virtual: true })
    jest.doMock('~system/SignedFetch', () => mocks.fetch, { virtual: true })
    mod = jest.requireActual('../../../packages/@dcl/sdk/src/cast/index')
  })

  const dateNowSpy = jest.spyOn(Date, 'now').mockImplementation(() => env.now)
  const tick = async (now: number) => {
    env.now = now
    for (const fn of [...systems]) fn()
    await flush()
  }

  return {
    mod,
    env,
    mocks,
    systems,
    players,
    scales,
    videoStates,
    tick,
    restore: () => dateNowSpy.mockRestore()
  }
}

describe('cast index (explorer adapter)', () => {
  afterEach(() => {
    jest.restoreAllMocks()
    jest.resetModules()
  })

  it('exposes a minimal named public surface', () => {
    const s = setup()
    try {
      expect(Object.keys(s.mod).sort()).toEqual(['contain', 'openCast', 'ratio'])
    } finally {
      s.restore()
    }
  })

  it('handles Unity array, Bevy { messages } and malformed consumeMessages responses', async () => {
    const s = setup()
    try {
      s.env.streams = [BOT_TRACK]
      const cast = s.mod.openCast('viewer')
      await flush()
      // Tick 0 reads tracks -> subscribes to topic.
      await s.tick(0)
      expect(s.env.subscribeCalls).toBe(1)

      // Unity bare array shape.
      s.env.messagesQueue.push([{ sender: BOT_ID, data: JSON.stringify(SLIDE_1) }])
      await s.tick(1)
      expect((cast.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 1, count: 5 } })

      // Bevy { messages } shape.
      s.env.messagesQueue.push({ messages: [{ sender: BOT_ID, data: JSON.stringify(SLIDE_2) }] })
      await s.tick(1 + EVERY.packets)
      expect((cast.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 2, count: 5 } })

      // Malformed null / empty object responses do not throw or corrupt state.
      s.env.messagesQueue.push(null, {})
      await s.tick(1 + 2 * EVERY.packets)
      await s.tick(1 + 3 * EVERY.packets)
      expect((cast.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 2, count: 5 } })

      cast.close()
    } finally {
      s.restore()
    }
  })

  it('maps signedFetch requests with JSON Content-Type only when a body is sent', async () => {
    const s = setup()
    try {
      s.env.signedFetchResponse = { status: 200, body: '{"streaming_key":"k1","ends_at":9999999999999}' }
      const cast = s.mod.openCast('owner')
      await flush()
      await s.tick(0)
      expect(s.env.signedFetchCalls[0]).toEqual({
        url: 'https://node.example/comms-gatekeeper/scene-stream-access',
        init: { method: 'GET', body: undefined, headers: {} }
      })

      s.env.signedFetchResponse = { status: 200, body: '{"url":"wss://lk","token":"t"}' }
      cast.send({ do: 'present', file: 'https://f/a.pdf' })
      await flush()
      expect(s.env.signedFetchCalls[1]).toEqual({
        url: 'https://node.example/comms-gatekeeper/cast/presentation-bot-token',
        init: {
          method: 'POST',
          body: '{"streamingKey":"k1"}',
          headers: { 'Content-Type': 'application/json' }
        }
      })

      cast.close()
    } finally {
      s.restore()
    }
  })

  it('creates or updates VideoPlayer, removes the engine system and clears src on close', async () => {
    const s = setup()
    try {
      // Entity 1 has no VideoPlayer yet; Entity 2 already has one.
      s.players.set(2, { src: 'old-src' })
      const cast = s.mod.openCast('viewer')
      expect(s.systems).toHaveLength(1)
      cast.show(1)
      cast.show(2)
      await flush()

      expect(s.env.videoPlayerCreates).toBe(1)
      expect(s.players.get(1)).toEqual({ src: SRC })
      expect(s.players.get(2)).toEqual({ src: SRC })

      cast.close()
      expect(s.systems).toHaveLength(0)
      expect(s.mocks.ecs.engine.removeSystem).toHaveBeenCalledTimes(1)
      expect(s.players.get(1)).toEqual({ src: '' })
      expect(s.players.get(2)).toEqual({ src: '' })
    } finally {
      s.restore()
    }
  })

  it('fans out presentation packets across two openCast handles and ref-counts unsubscribe', async () => {
    const s = setup()
    try {
      s.env.streams = [BOT_TRACK]
      const a = s.mod.openCast('viewer')
      const b = s.mod.openCast('viewer')
      await flush()
      await s.tick(0)
      expect(s.env.subscribeCalls).toBe(1)

      // One runtime message delivered once by consumeMessages must reach both handles.
      s.env.messagesQueue.push({ messages: [{ sender: BOT_ID, data: JSON.stringify(SLIDE_1) }] })
      await s.tick(1)
      expect((a.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 1 } })
      expect((b.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 1 } })

      // Closing handle A must not unsubscribe while B is still active.
      a.close()
      expect(s.env.unsubscribeCalls).toBe(0)

      s.env.messagesQueue.push({ messages: [{ sender: BOT_ID, data: JSON.stringify(SLIDE_2) }] })
      await s.tick(1 + EVERY.packets)
      expect((b.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 2 } })

      // Closing handle B drops the last subscriber and unsubscribes.
      b.close()
      expect(s.env.unsubscribeCalls).toBe(1)
    } finally {
      s.restore()
    }
  })

  it('retries a failed subscribeToTopic on the next packets poll and handles publishData rejections', async () => {
    const s = setup()
    try {
      s.env.streams = [BOT_TRACK]
      s.env.subscribeFails = true
      s.env.publishFails = true
      const cast = s.mod.openCast('admin')
      await flush()
      // Initial subscribe fails cleanly (no unhandled rejection).
      await s.tick(0)
      expect(s.env.subscribeCalls).toBe(1)

      // Next packets poll retries subscribeToTopic and receives packets once it succeeds.
      s.env.subscribeFails = false
      s.env.messagesQueue.push({ messages: [{ sender: BOT_ID, data: JSON.stringify(SLIDE_1) }] })
      await s.tick(1)
      expect(s.env.subscribeCalls).toBe(2)
      expect((cast.state as Following).show).toMatchObject({ tag: 'showing', slides: { slide: 1 } })

      cast.send({ do: 'slide', to: 'next' })
      await flush()
      expect(s.env.published.some((p) => p.data.includes('presentation:navigate'))).toBe(true)

      cast.close()
    } finally {
      s.restore()
    }
  })

  it('handles an empty user address without sending unsolicited writes', async () => {
    const s = setup()
    try {
      s.env.userData = undefined
      s.env.streams = [BOT_TRACK]
      s.env.signedFetchResponse = { status: 200, body: '{"presenters":[]}' }
      const cast = s.mod.openCast('admin')
      await flush()
      await s.tick(0)
      await s.tick(1)
      expect((cast.state as Following).me).toBe('')
      expect(s.env.signedFetchCalls.filter((c) => c.init.method !== 'GET')).toEqual([])
      cast.close()
    } finally {
      s.restore()
    }
  })
})
