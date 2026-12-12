import { afterEach, describe, expect, it, vi } from 'vitest'
import { installHudLogRing, readHudLogs, resetHudLogRing, scrubCredentials } from '../lib/hudLogRing'

afterEach(() => {
  resetHudLogRing()
  vi.restoreAllMocks()
})

describe('hudLogRing', () => {
  it('captures console methods without swallowing them and renders oldest first', () => {
    const origLog = vi.spyOn(console, 'log').mockImplementation(() => {})
    const origWarn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const origError = vi.spyOn(console, 'error').mockImplementation(() => {})

    installHudLogRing()
    installHudLogRing() // idempotent

    console.log('booted', { count: 2 })
    console.warn('retrying', new Error('offline'))
    const shared = { id: 7 }
    const circular: Record<string, unknown> = { ok: true, a: shared, b: shared }
    circular.self = circular
    console.error('loop', circular)

    expect(origLog).toHaveBeenCalledWith('booted', { count: 2 })
    expect(origWarn).toHaveBeenCalledOnce()
    expect(origError).toHaveBeenCalledOnce()

    const out = readHudLogs()
    expect(out).toMatch(/^lines=3 dropped=0\n/)
    expect(out).toContain('[hud] log booted {"count":2}')
    expect(out).toContain('[hud] warn retrying')
    expect(out).toContain('offline')
    // Shared references stay intact; only true ancestor cycles render as [Circular].
    expect(out).toContain('[hud] error loop {"ok":true,"a":{"id":7},"b":{"id":7},"self":"[Circular]"}')
  })

  it('skips web engine tracing-wasm console.log lines without recording them, while keeping console.warn', () => {
    const origLog = vi.spyOn(console, 'log').mockImplementation(() => {})
    const origWarn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    installHudLogRing()

    console.log('%cINFO%c crates/comms/src/lib.rs:12 connected', 'color: green', '')
    console.log('%cWARN%c crates/av/src/lib.rs:88 stall', 'color: orange', '')
    console.log('%cERROR%c src/lib.rs:505 fault', 'color: red', '')
    console.warn('%cINFO%c hud styled warn', 'color: orange', '')
    console.log('actual hud message')

    expect(origLog).toHaveBeenCalledTimes(4)
    expect(origWarn).toHaveBeenCalledTimes(1)
    const out = readHudLogs()
    expect(out).toMatch(/^lines=2 dropped=0\n/)
    expect(out).toContain('[hud] warn %cINFO%c hud styled warn')
    expect(out).toContain('actual hud message')
    expect(out).not.toContain('crates/comms')
  })

  it('summarizes typed arrays and ArrayBuffers without iterating elements and formats Date, URL, Map, Set', () => {
    vi.spyOn(console, 'debug').mockImplementation(() => {})
    installHudLogRing()

    console.debug(
      new Uint8Array(2_000_000),
      new ArrayBuffer(1024),
      new Date('2026-12-08T00:00:00.000Z'),
      new URL('https://decentraland.org/play'),
      new Map([['k', 1]]),
      new Set(['a', 'b'])
    )

    const out = readHudLogs()
    expect(out).toContain('Uint8Array(2000000)')
    expect(out).toContain('ArrayBuffer(1024)')
    expect(out).toContain('2026-12-08T00:00:00.000Z')
    expect(out).toContain('https://decentraland.org/play')
    expect(out).toContain('Map(1){"k"=>1}')
    expect(out).toContain('Set(2)["a","b"]')
  })

  it('bounds huge objects incrementally and guards against re-entrant getters', () => {
    vi.spyOn(console, 'log').mockImplementation(() => {})
    installHudLogRing()

    let getterReads = 0
    const huge: Record<string, unknown> = {}
    for (let i = 0; i < 2000; i += 1) {
      Object.defineProperty(huge, `k${i}`, {
        enumerable: true,
        get() {
          getterReads += 1
          if (i === 0) console.log('nested log from getter')
          return 'x'.repeat(200)
        }
      })
    }

    console.log(huge)
    // Stopped early around the 4096-char budget instead of walking all 2000 keys, and ignored nested re-entry.
    expect(getterReads).toBeLessThan(40)
    const out = readHudLogs()
    expect(out).toMatch(/^lines=1 dropped=0\n/)
    expect(out).toContain('…')
    expect(out).not.toContain('nested log from getter')
  })

  it('captures window error and unhandledrejection events and sanitizes control chars', () => {
    installHudLogRing()
    window.dispatchEvent(new ErrorEvent('error', { message: 'boom\r[client:fake] error\u2028\u200enext' }))
    const rejection = new Event('unhandledrejection') as Event & { reason?: unknown }
    rejection.reason = 'rejected promise'
    window.dispatchEvent(rejection)

    // Throwing Error.stack getter and revoked Proxy never crash the listener and still record.
    const badErr = new Error('boom')
    Object.defineProperty(badErr, 'stack', { get() { throw new Error('stack getter exploded') } })
    window.dispatchEvent(new ErrorEvent('error', { error: badErr }))
    const { proxy, revoke } = Proxy.revocable({}, {})
    revoke()
    const badRejection = new Event('unhandledrejection') as Event & { reason?: unknown }
    badRejection.reason = proxy
    window.dispatchEvent(badRejection)

    const out = readHudLogs()
    expect(out).toMatch(/^lines=4 dropped=0\n/)
    expect(out).toContain('[window.error] boom\\r[client:fake] error\\u{2028}\\u{200e}next')
    expect(out).toContain('[unhandledrejection] rejected promise')
    expect(out).toContain('[window.error] [Unreadable]')
    expect(out).toContain('[unhandledrejection] [Unreadable]')
  })

  it('caps huge nested strings before JSON.stringify and handles backslash runs in linear time', () => {
    vi.spyOn(console, 'log').mockImplementation(() => {})
    installHudLogRing()

    const hugeNested = 'a'.repeat(1_000_000)
    const t0 = performance.now()
    console.log({ body: hugeNested })
    expect(performance.now() - t0).toBeLessThan(100)
    const out = readHudLogs()
    expect(out).toMatch(/^lines=1 dropped=0\n/)
    expect(out.length).toBeLessThan(4300)
    expect(out).toContain('…')

    const t1 = performance.now()
    const clean = scrubCredentials(`${'\\'.repeat(40_960)} {"privateKey":"SECRET"}`)
    expect(performance.now() - t1).toBeLessThan(100)
    expect(clean).toContain('"privateKey":"REDACTED"')
    expect(clean).not.toContain('SECRET')
  })

  it('caps the buffer at 500 entries and counts dropped lines', () => {
    vi.spyOn(console, 'info').mockImplementation(() => {})
    installHudLogRing()
    for (let i = 0; i < 505; i += 1) console.info(`line-${i}`)

    const out = readHudLogs()
    expect(out).toMatch(/^lines=500 dropped=5\n/)
    expect(out).not.toContain('line-0\n')
    expect(out).toContain('line-5')
    expect(out).toContain('line-504')
  })

  it('scrubs credentials without crossing line boundaries', () => {
    const identity = btoa(JSON.stringify({ ephemeralIdentity: { privateKey: '0xdeadbeef' } }))
    const samples = [
      'wss://host/room?access_token=SECRET123&room=main',
      '{"privateKey":"SECRET123","signature":"SECRET456","empty":""}',
      '{"private_key":"TRUNCATED_SECRET',
      'Authorization: Bearer SECRET789',
      `args=["${identity}"]`
    ]
    for (const sample of samples) {
      const clean = scrubCredentials(sample)
      expect(clean).not.toContain('SECRET')
      expect(clean).not.toContain(identity)
      expect(clean).toContain('REDACTED')
    }
    expect(scrubCredentials('{"signature":""}')).toBe('{"signature":""}')

    // Multi-line regression: an unclosed signature:" on line 1 must never eat following lines.
    const multi = '1 [0.10] [scene] info signature:"\n2 [0.20] [client:comms] error real failure\n3 [0.30] [scene] info "done"'
    const scrubbed = scrubCredentials(multi)
    expect(scrubbed).toContain('2 [0.20] [client:comms] error real failure')
    expect(scrubbed).toContain('3 [0.30] [scene] info "done"')
  })
})
