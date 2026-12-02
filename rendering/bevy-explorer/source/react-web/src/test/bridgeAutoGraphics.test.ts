import { it, expect, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { SceneToPage } from '@explorer-core/engine/protocol'
import type { AutoGraphicsNotice } from '@explorer-core/engine/generated'

vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ({
  engine: { addSystem: () => undefined, removeSystem: () => undefined }
}))

const notices: AutoGraphicsNotice[] = [
  { shadowsOff: true, renderScalePercent: 70, bloomOff: false },
  { shadowsOff: true, renderScalePercent: null, bloomOff: true }
]
const { api } = vi.hoisted(() => ({ api: {} as Record<string, unknown> }))
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: api }))

const { registerAutoGraphics } = await import('../../bridge-scene/src/domains/autoGraphics')

function fakeCtx(): { ctx: Ctx; sent: SceneToPage[]; on: ReturnType<typeof vi.fn> } {
  const sent: SceneToPage[] = []
  const on = vi.fn()
  return { sent, on, ctx: { send: (m) => sent.push(m), on, push: () => undefined } as Ctx }
}

const flush = async (): Promise<void> => {
  for (let i = 0; i < 20; i++) await Promise.resolve()
}

it('relays each notice to the page as an autoGraphics message', async () => {
  api.getAutoGraphicsStream = vi.fn(async () => {
    async function* items(): AsyncIterable<AutoGraphicsNotice> {
      yield* notices
      await new Promise(() => {})
    }
    return items()
  })
  const { ctx, sent } = fakeCtx()
  registerAutoGraphics(ctx)
  await flush()
  expect(sent).toEqual(notices.map((notice) => ({ kind: 'autoGraphics', notice })))
})

it('stays quiet on a runtime without the stream', async () => {
  delete api.getAutoGraphicsStream
  const { ctx, sent } = fakeCtx()
  registerAutoGraphics(ctx)
  await flush()
  expect(sent).toEqual([])
})

it('is not repeated on hello: it registers no hello handler', async () => {
  api.getAutoGraphicsStream = vi.fn(async () => {
    async function* items(): AsyncIterable<AutoGraphicsNotice> {
      yield notices[0]
      await new Promise(() => {})
    }
    return items()
  })
  const { ctx, sent, on } = fakeCtx()
  registerAutoGraphics(ctx)
  await flush()
  expect(on).not.toHaveBeenCalledWith('hello', expect.anything())
  expect(sent).toHaveLength(1)
})
