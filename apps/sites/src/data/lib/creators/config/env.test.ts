import { describe, expect, it } from 'vitest'
import { Env, createEnvConfig, isNodeEnvUnknown, resolveEnv } from './env'

describe('resolveEnv', () => {
  it('ignores ?env= on a production hostname', () => {
    expect(resolveEnv({ host: 'decentraland.org', search: '?env=dev' }, Env.STAGING)).toBe(Env.PRODUCTION)
    expect(resolveEnv({ host: 'play.decentraland.org:443', search: '?env=dev' }, Env.STAGING)).toBe(Env.PRODUCTION)
    expect(resolveEnv({ host: 'decentraland.org.', search: '?env=dev' }, Env.STAGING)).toBe(Env.PRODUCTION)
  })

  it('honours ?env= where development runs, on a local host', () => {
    expect(resolveEnv({ host: 'localhost:5212', search: '?env=dev' }, Env.STAGING)).toBe(Env.DEVELOPMENT)
    expect(resolveEnv({ host: '127.0.0.1:5212', search: '?env=dev' }, Env.STAGING)).toBe(Env.DEVELOPMENT)
    expect(resolveEnv({ host: 'app.localhost', search: '?env=dev' }, Env.STAGING)).toBe(Env.DEVELOPMENT)
  })

  it('honours ?env= with no host at all, which is how a build names its own environment', () => {
    expect(resolveEnv({ host: '', search: '?env=dev' }, Env.STAGING)).toBe(Env.DEVELOPMENT)
  })

  it('follows the Decentraland host, which ?env= may switch outside production', () => {
    expect(resolveEnv({ host: 'decentraland.zone', search: '' }, Env.PRODUCTION)).toBe(Env.DEVELOPMENT)
    expect(resolveEnv({ host: 'decentraland.today', search: '' }, Env.PRODUCTION)).toBe(Env.STAGING)
    expect(resolveEnv({ host: 'decentraland.zone', search: '?env=prod' }, Env.STAGING)).toBe(Env.PRODUCTION)
  })

  it('falls back to the default environment anywhere else', () => {
    expect(resolveEnv({ host: 'localhost:5212', search: '' }, Env.STAGING)).toBe(Env.STAGING)
    expect(resolveEnv({ host: 'localhost:5212', search: '?env=nonsense' }, Env.STAGING)).toBe(Env.STAGING)
    expect(resolveEnv(undefined, Env.STAGING)).toBe(Env.STAGING)
  })
})

describe('when the page is on a host served by a node', () => {
  const MAINNET = 1
  const SEPOLIA = 11155111

  describe.each(['dcl.dev', 'dcl.live', 'create.dcl.dev', 'dcl.live:443', 'dcl.dev.', 'creators.example.org'])(
    'and the host is %s',
    host => {
      it("should be production when the node's network is mainnet", () => {
        expect(resolveEnv({ host, search: '' }, Env.DEVELOPMENT, MAINNET)).toBe(Env.PRODUCTION)
      })

      it("should be development when the node's network is sepolia", () => {
        expect(resolveEnv({ host, search: '' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.DEVELOPMENT)
      })

      it("should keep the node's environment when ?env= names another", () => {
        expect(resolveEnv({ host, search: '?env=dev' }, Env.PRODUCTION, MAINNET)).toBe(Env.PRODUCTION)
        expect(resolveEnv({ host, search: '?env=prod' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.DEVELOPMENT)
        expect(resolveEnv({ host, search: '?env=stg' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.DEVELOPMENT)
      })

      it.each([undefined, 0, 5])(
        "should ignore ?env= and report the environment as unknown while the node's network is %s",
        networkId => {
          expect(resolveEnv({ host, search: '?env=dev' }, Env.STAGING, networkId)).toBe(Env.STAGING)
          expect(isNodeEnvUnknown({ host }, networkId)).toBe(true)
        }
      )

      it("should report the environment as known once the node's network is", () => {
        expect(isNodeEnvUnknown({ host }, MAINNET)).toBe(false)
      })
    }
  )
})

describe('when the page is on a host that serves no node', () => {
  const SEPOLIA = 11155111

  it.each([
    'localhost:5212',
    '127.0.0.1:5212',
    'app.localhost',
    '192.168.1.24:5212',
    'node-host.local:5212',
    'dev-box:5212',
    'decentraland.org',
    'decentraland.zone',
    undefined
  ])(
    'should never report the environment as unknown on %s',
    host => {
      expect(isNodeEnvUnknown(host === undefined ? undefined : { host }, undefined)).toBe(false)
    }
  )

  it.each([
    'localhost:5212',
    '127.0.0.1:5212',
    'app.localhost',
    '192.168.1.24:5212',
    '10.0.0.7:5212',
    '172.16.3.9:5212',
    '172.31.255.1',
    '169.254.10.3:5212',
    '[fe80::1]:5212',
    'node-host.local:5212',
    'dev-box:5212'
  ])('should not follow the node on %s', host => {
    expect(resolveEnv({ host, search: '' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.PRODUCTION)
    expect(resolveEnv({ host, search: '?env=stg' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.STAGING)
  })

  it.each(['172.15.0.1:5212', '172.32.0.1:5212', '11.0.0.1:5212'])(
    'should still follow the node on the public address %s',
    host => {
      expect(resolveEnv({ host, search: '?env=stg' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.DEVELOPMENT)
    }
  )

  it("should not follow the node on Decentraland's own hosts", () => {
    expect(resolveEnv({ host: 'decentraland.org', search: '' }, Env.STAGING, SEPOLIA)).toBe(Env.PRODUCTION)
    expect(resolveEnv({ host: 'decentraland.today', search: '' }, Env.PRODUCTION, SEPOLIA)).toBe(Env.STAGING)
    expect(resolveEnv({ host: 'decentraland.zone', search: '?env=prod' }, Env.STAGING, SEPOLIA)).toBe(Env.PRODUCTION)
  })
})

describe('createEnvConfig', () => {
  it('reads the resolved environment only', () => {
    const config = createEnvConfig(
      { [Env.DEVELOPMENT]: { URL: 'dev' }, [Env.PRODUCTION]: { URL: 'prod' } },
      Env.PRODUCTION
    )
    expect(config.get('URL')).toBe('prod')
    expect(config.get('MISSING', 'fallback')).toBe('fallback')
    expect(config.is(Env.PRODUCTION)).toBe(true)
    expect(config.getEnv()).toBe(Env.PRODUCTION)
    expect(() => createEnvConfig({}, Env.STAGING).get('URL')).toThrow()
  })
})
