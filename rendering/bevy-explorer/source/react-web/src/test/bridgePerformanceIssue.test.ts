import { it, expect, vi } from 'vitest'
import type { Ctx } from '../../bridge-scene/src/bridge'
import type { SceneToPage } from '../engine/protocol'
import type { PerformanceIssue } from '../engine/generated'

vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ({
  engine: { addSystem: () => undefined, removeSystem: () => undefined }
}))

const issues: PerformanceIssue[] = [
  { type: 'freeze', seconds: 2.5 },
  { type: 'lowFrameRate', fps: 9 }
]
const { api } = vi.hoisted(() => ({ api: {} as Record<string, unknown> }))
vi.mock('../../bridge-scene/src/bevy-api', () => ({ BevyApi: api }))

const { registerPerformanceIssue } = await import('../../bridge-scene/src/domains/performanceIssue')

function fakeCtx(): { ctx: Ctx; sent: SceneToPage[] } {
  const sent: SceneToPage[] = []
  return { sent, ctx: { send: (m) => sent.push(m), on: () => undefined, push: () => undefined } }
}

const flush = async (): Promise<void> => {
  for (let i = 0; i < 20; i++) await Promise.resolve()
}

it('relays every engine issue to the page as it came', async () => {
  api.getPerformanceIssueStream = vi.fn(async () => {
    async function* items(): AsyncIterable<PerformanceIssue> {
      yield* issues
      await new Promise(() => {})
    }
    return items()
  })
  const { ctx, sent } = fakeCtx()
  registerPerformanceIssue(ctx)
  await flush()
  expect(sent).toEqual(issues.map((issue) => ({ kind: 'performanceIssue', issue })))
})

it('stays quiet on a runtime without the stream', async () => {
  delete api.getPerformanceIssueStream
  const { ctx, sent } = fakeCtx()
  registerPerformanceIssue(ctx)
  await flush()
  expect(sent).toEqual([])
})
