// DOMAIN: the in-tree scenes' live previews the dev server starts (vite.config.ts), which the engine
// loads in dev: the bridge scene as its systemScene (lib/systemScene.ts) and the movement scene as
// its default portable (lib/engineLaunch.ts). A build ships their exports instead.

import childProcess from 'node:child_process'
import { EventEmitter } from 'node:events'
import fs from 'node:fs'
import net from 'node:net'
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest'
import type * as ViteConfig from '../../vite.config'

let config: typeof ViteConfig
let spawn: MockInstance
let createConnection: MockInstance
let serving: number[]

/** Runs the plugin's dev-server hook, with the ports in `serving` already serving. */
function startDevServer(): void {
  ;(config.scenePreviews().configureServer as () => void)()
}

/** The previews started: each scene's folder and the port its `sdk-commands start` serves. */
function started(): Array<{ scene: string; port: string }> {
  return (spawn.mock.calls as Array<[string, string[], { cwd: string }]>).map(([node, args, options]) => {
    expect(node).toBe(process.execPath)
    expect(args[0].replaceAll('\\', '/')).toMatch(/node_modules\/@dcl\/sdk-commands\/dist\/index\.js$/)
    expect(args.slice(1, 3)).toEqual(['start', '--no-client'])
    return { scene: options.cwd.replaceAll('\\', '/').replace(/\/$/, '').split('/').pop()!, port: args[args.indexOf('--port') + 1] }
  })
}

const settle = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0))

describe('the dev server', () => {
  beforeEach(async () => {
    // The node modules vite.config.ts takes its functions from, spied on before it is loaded: no
    // probe reaches a port, no preview starts, and the scenes' sdk-commands need not be installed.
    serving = []
    createConnection = vi.spyOn(net, 'createConnection').mockImplementation((({ port }: { port: number }) => {
      const probe = Object.assign(new EventEmitter(), { destroy: vi.fn() })
      queueMicrotask(() => probe.emit(serving.includes(port) ? 'connect' : 'error', new Error('ECONNREFUSED')))
      return probe
    }) as never)
    spawn = vi.spyOn(childProcess, 'spawn').mockReturnValue({ pid: undefined, exitCode: null, signalCode: null } as never)
    const readFileSync = fs.readFileSync
    vi.spyOn(fs, 'readFileSync').mockImplementation(((path: string, ...rest: unknown[]) =>
      String(path).replaceAll('\\', '/').endsWith('node_modules/@dcl/sdk-commands/package.json')
        ? JSON.stringify({ bin: { 'sdk-commands': 'dist/index.js' } })
        : (readFileSync as (...args: unknown[]) => unknown)(path, ...rest)) as never)
    // the previews' exit and signal hooks belong to a dev server, not to the test run
    vi.spyOn(process, 'once').mockReturnValue(process)
    vi.resetModules()
    config = await import('../../vite.config')
  })

  afterEach(() => {
    vi.unstubAllEnvs()
    vi.restoreAllMocks()
  })

  it("starts the bridge scene's and the movement scene's live previews, each on its own port", async () => {
    const log = vi.spyOn(console, 'log').mockImplementation(() => {})
    startDevServer()
    await settle()
    expect(started()).toEqual([
      { scene: 'bridge-scene', port: '8100' },
      { scene: 'movement-scene', port: '8101' }
    ])
    expect(log.mock.calls).toEqual([['[bridge-scene] starting live preview on :8100'], ['[movement-scene] starting live preview on :8101']])
  })

  it('reuses a preview already serving its port and starts the other', async () => {
    serving = [8100]
    const log = vi.spyOn(console, 'log').mockImplementation(() => {})
    startDevServer()
    await settle()
    expect(started()).toEqual([{ scene: 'movement-scene', port: '8101' }])
    spawn.mockClear()
    serving = [8100, 8101]
    startDevServer()
    await settle()
    expect(started()).toEqual([])
    expect(log.mock.calls).toEqual([['[movement-scene] starting live preview on :8101']])
  })

  it("warns that the player will not move when the movement scene's preview cannot start", async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const log = vi.spyOn(console, 'log').mockImplementation(() => {})
    vi.mocked(fs.readFileSync).mockImplementation(() => {
      throw new Error('ENOENT')
    })
    startDevServer()
    await settle()
    expect(spawn).not.toHaveBeenCalled()
    expect(log.mock.calls).toEqual([['[bridge-scene] starting live preview on :8100'], ['[movement-scene] starting live preview on :8101']])
    const [bridge, movement] = warn.mock.calls.map(([message]) => String(message))
    expect(bridge).toMatch(/^\[bridge-scene\] cannot start @dcl\/sdk-commands \(run pnpm install in .*\): Error: ENOENT\.$/)
    expect(movement).toMatch(/^\[movement-scene\] cannot start @dcl\/sdk-commands/)
    expect(movement).toContain('The player will not move in dev until this preview runs')
    expect(movement).toContain('git lfs pull')
  })

  it('starts neither with BRIDGE_SCENE_PREVIEW=0, for a harness that runs them itself', async () => {
    vi.stubEnv('BRIDGE_SCENE_PREVIEW', '0')
    startDevServer()
    await settle()
    expect(createConnection).not.toHaveBeenCalled()
    expect(spawn).not.toHaveBeenCalled()
  })

  it('names the ports the page loads the scenes from in dev', async () => {
    vi.resetModules()
    const { SYSTEM_SCENE } = await import('../lib/systemScene')
    const { MOVEMENT_SCENE } = await import('../lib/engineLaunch')
    expect(config.SCENE_PREVIEWS.map(({ scene, port }) => [scene, `http://localhost:${port}`])).toEqual([
      ['bridge-scene', SYSTEM_SCENE],
      ['movement-scene', MOVEMENT_SCENE]
    ])
  })
})
