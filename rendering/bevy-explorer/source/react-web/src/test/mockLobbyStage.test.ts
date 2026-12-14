// DOMAIN: the mock bridge's lobby looks (?mock=1, library/explorer-core/engine/mockBridge.ts). The HUD shows only
// the looks the engine says it offers, in Settings and behind the lobby's stand-in avatar, so the mock offers every
// look: to a page that says hello, and to each report of the lobby's region.

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { startMockBridge } from '@explorer-core/engine/mockBridge'
import { LOBBY_STAGE_PRESETS } from '@explorer-core/engine/lobbyStage'
import { bridgeChannelName, type PageToScene } from '@explorer-core/engine/protocol'

const ALL = LOBBY_STAGE_PRESETS.map((p) => p.id)
const RECT = { x: 0, y: 0, width: 800, height: 600 }

const heard: { kind: string; ids?: string[] }[] = []
const offers = (): (string[] | undefined)[] => heard.filter((m) => m.kind === 'lobbyStagePresets').map((m) => m.ids)
let stop: () => void
let channel: BroadcastChannel

beforeAll(() => {
  stop = startMockBridge({ latency: 0 })
  channel = new BroadcastChannel(bridgeChannelName())
  channel.onmessage = (event: MessageEvent<{ to: string; msg: { kind: string; ids?: string[] } }>) => {
    if (event.data.to === 'page') heard.push(event.data.msg)
  }
})

afterAll(() => {
  channel.close()
  stop()
})

beforeEach(() => {
  heard.length = 0
})

const send = (msg: PageToScene): void => channel.postMessage({ to: 'scene', msg })

describe('the mock bridge lobby looks', () => {
  it('should offer every look to a page that says hello', async () => {
    send({ kind: 'hello' })

    await vi.waitFor(() => expect(offers()).toEqual([ALL]))
  })

  it('should offer them again when the lobby reports its region', async () => {
    send({ kind: 'engineViewport', region: 'lobby', rect: RECT, dpr: 1 })

    await vi.waitFor(() => expect(offers()).toEqual([ALL]))
  })

  it('should stay quiet when the lobby closes or another region reports', async () => {
    send({ kind: 'engineViewport', region: 'lobby', rect: null })
    send({ kind: 'engineViewport', region: 'avatarPreview', rect: RECT, dpr: 1 })

    await vi.waitFor(() => expect(heard.map((m) => m.kind)).toContain('avatarPreviewReady'))
    expect(offers()).toEqual([])
  })
})
