// @vitest-environment jsdom
import './test/setup'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { pickRenderer } from './pickRenderer'

type Nav = {
  connection?: { downlink?: number; saveData?: boolean }
  deviceMemory?: number
  hardwareConcurrency?: number
}

function stubNavigator(nav: Nav) {
  for (const [key, value] of Object.entries(nav)) {
    Object.defineProperty(navigator, key, { value, configurable: true })
  }
}

afterEach(() => {
  for (const key of ['connection', 'deviceMemory', 'hardwareConcurrency']) {
    Object.defineProperty(navigator, key, { value: undefined, configurable: true })
  }
  Object.defineProperty(window, 'devicePixelRatio', { value: 1, configurable: true })
  vi.restoreAllMocks()
})

const afterBevy = { bevyFailed: true, unityEnabled: true, measuredMbps: null } as const

describe('pickRenderer', () => {
  it('draws with Bevy until Bevy has failed, whatever the flag, the link or the device', () => {
    stubNavigator({ connection: { saveData: true }, deviceMemory: 1 })
    expect(pickRenderer({ bevyFailed: false, unityEnabled: false, measuredMbps: 1 })).toEqual({
      renderer: 'bevy',
      reason: 'bevy-default'
    })
    expect(pickRenderer({ bevyFailed: false, unityEnabled: true, measuredMbps: null }).renderer).toBe('bevy')
  })

  it('falls back to Unity after Bevy failed, with the flag on and a capable device', () => {
    expect(pickRenderer(afterBevy)).toEqual({ renderer: 'unity', reason: 'optimistic-default' })
    // The browser's own downlink guess is not a reading: it misfires on warm caches.
    stubNavigator({ connection: { downlink: 2 } })
    expect(pickRenderer(afterBevy).reason).toBe('optimistic-default')
    stubNavigator({ deviceMemory: 8, hardwareConcurrency: 12 })
    Object.defineProperty(window, 'devicePixelRatio', { value: 2, configurable: true })
    expect(pickRenderer({ ...afterBevy, measuredMbps: 50 })).toEqual({ renderer: 'unity', reason: 'connection-ok' })
  })

  it('does not count a phone-sized viewport against Unity', () => {
    Object.defineProperty(window, 'matchMedia', { value: () => ({ matches: true }), configurable: true })
    expect(pickRenderer(afterBevy).renderer).toBe('unity')
  })

  it('has no renderer left after Bevy failed with the flag off, data saver, a slow link, low memory or a hi-DPI screen with few cores', () => {
    expect(pickRenderer({ ...afterBevy, unityEnabled: false })).toEqual({ renderer: 'none', reason: 'flag-off' })
    stubNavigator({ connection: { saveData: true } })
    expect(pickRenderer(afterBevy)).toEqual({ renderer: 'none', reason: 'save-data' })
    stubNavigator({ connection: {} })
    expect(pickRenderer({ ...afterBevy, measuredMbps: 2 })).toEqual({ renderer: 'none', reason: 'slow-connection' })
    expect(pickRenderer({ ...afterBevy, measuredMbps: 0 }).reason).toBe('slow-connection')
    stubNavigator({ deviceMemory: 2 })
    expect(pickRenderer({ ...afterBevy, measuredMbps: 50 })).toEqual({ renderer: 'none', reason: 'low-device-memory' })
    stubNavigator({ deviceMemory: 8, hardwareConcurrency: 4 })
    Object.defineProperty(window, 'devicePixelRatio', { value: 2, configurable: true })
    expect(pickRenderer({ ...afterBevy, measuredMbps: 50 })).toEqual({ renderer: 'none', reason: 'gpu-capability' })
  })
})
