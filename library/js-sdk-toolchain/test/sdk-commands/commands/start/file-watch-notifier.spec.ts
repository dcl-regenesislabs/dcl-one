import { mkdtempSync, rmSync } from 'fs'
import os from 'os'
import path from 'path'
import ignore from 'ignore'
import {
  dclIgnored,
  wireFileWatcherToWebSockets
} from '../../../../packages/@dcl/sdk-commands/src/commands/start/server/file-watch-notifier'
import { getDCLIgnorePatterns } from '../../../../packages/@dcl/sdk-commands/src/logic/dcl-ignore'

describe('dclIgnored', () => {
  const root = path.resolve('/project')
  const ignored = dclIgnored(root, ignore().add(['node_modules/', '*.crdt', '..foo']))
  const folder = { isDirectory: () => true } as any

  it('tests the paths in the project against .dclignore', () => {
    expect(ignored(path.join(root, 'main.crdt'))).toBe(true)
    expect(ignored(path.join(root, 'node_modules'), folder)).toBe(true)
    expect(ignored(path.join(root, 'src/index.ts'))).toBe(false)
  })

  it('tests a project file whose name starts with two dots', () => {
    expect(ignored(path.join(root, '..foo'))).toBe(true)
  })

  it('does not ignore the project root or a path outside it', () => {
    expect(ignored(root, folder)).toBe(false)
    expect(ignored(path.resolve(root, '..'), folder)).toBe(false)
    expect(ignored(path.resolve(root, '../other/main.crdt'))).toBe(false)
  })

  it('skips the agent folders an AI assistant host links into the scene', async () => {
    const noDclIgnore = { fs: { readFile: jest.fn().mockRejectedValue(new Error('ENOENT')) } }
    const withDclIgnore = { fs: { readFile: jest.fn().mockResolvedValue('custom-folder\n') } }
    for (const components of [noDclIgnore, withDclIgnore]) {
      const defaults = dclIgnored(root, ignore().add(await getDCLIgnorePatterns(components as any, root)))
      for (const agentDir of ['.claude', '.agents']) {
        expect(defaults(path.join(root, agentDir), folder)).toBe(true)
        expect(defaults(path.join(root, agentDir, 'skills'), folder)).toBe(true)
        expect(defaults(path.join(root, agentDir, 'skills', 'sdk-scenes', 'SKILL.md'))).toBe(true)
      }
    }
  })
})

describe('wireFileWatcherToWebSockets', () => {
  let directory: string

  beforeEach(() => {
    directory = mkdtempSync(path.join(os.tmpdir(), 'file-watch-notifier-'))
  })

  afterEach(() => {
    rmSync(directory, { recursive: true, force: true })
  })

  it('logs a watcher error instead of ending the preview server', async () => {
    const logger = { error: jest.fn(), info: jest.fn(), log: jest.fn(), warn: jest.fn(), debug: jest.fn() }
    const components = {
      fs: { readFile: jest.fn().mockRejectedValue(new Error('ENOENT')) },
      ws: {},
      logger
    }
    const watcher = await wireFileWatcherToWebSockets(components as any, directory, 'scene')
    try {
      const busy = Object.assign(new Error(`EBUSY: resource busy or locked, lstat '${directory}'`), {
        code: 'EBUSY'
      })
      // EventEmitter throws an 'error' event that has no listener.
      expect(() => watcher.emit('error', busy)).not.toThrow()
      expect(logger.error).toHaveBeenCalledWith(expect.stringContaining('EBUSY'))
    } finally {
      await watcher.close()
    }
  })
})
