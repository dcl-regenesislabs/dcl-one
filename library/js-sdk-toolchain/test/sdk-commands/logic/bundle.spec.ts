import esbuild from 'esbuild'
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from 'fs'
import os from 'os'
import path from 'path'
import { compilerWatchIgnored, rebuildToDisk } from '../../../packages/@dcl/sdk-commands/src/logic/bundle'

describe('rebuildToDisk', () => {
  let directory: string
  let source: string
  let bundle: string
  let context: esbuild.BuildContext<{ write: false }>

  beforeEach(async () => {
    directory = mkdtempSync(path.join(os.tmpdir(), 'rebuild-to-disk-'))
    source = path.join(directory, 'index.ts')
    bundle = path.join(directory, 'bin', 'index.js')
    writeFileSync(source, 'export const scene = "first"\n')
    context = await esbuild.context({
      entryPoints: [source],
      bundle: true,
      format: 'cjs',
      outfile: bundle,
      write: false,
      logLevel: 'silent'
    })
  })

  afterEach(async () => {
    await context.dispose()
    rmSync(directory, { recursive: true, force: true })
  })

  it('writes the bundle of a build that passes, and makes its folder', async () => {
    expect(existsSync(bundle)).toBe(false)
    await rebuildToDisk(context)
    expect(readFileSync(bundle, 'utf8')).toContain('"first"')
  })

  it('leaves a bundle that did not change, with its date', async () => {
    await rebuildToDisk(context)
    const past = new Date(2000, 0, 1)
    utimesSync(bundle, past, past)
    await rebuildToDisk(context)
    expect(statSync(bundle).mtime).toEqual(past)
  })

  it('keeps the bundle of the last build that passed when a rebuild fails', async () => {
    await rebuildToDisk(context)
    const lastGoodBundle = readFileSync(bundle, 'utf8')

    writeFileSync(source, 'export const scene = \n')
    await expect(rebuildToDisk(context)).rejects.toThrow('Build failed')
    expect(readFileSync(bundle, 'utf8')).toBe(lastGoodBundle)

    writeFileSync(source, 'export const scene = "second"\n')
    await rebuildToDisk(context)
    expect(readFileSync(bundle, 'utf8')).toContain('"second"')
  })
})

describe('compilerWatchIgnored', () => {
  const root = path.resolve('/project')
  const ignored = compilerWatchIgnored(root, path.join(root, 'bin', 'index.js'))

  it('watches the scene sources', () => {
    expect(ignored(path.join(root, 'src', 'index.ts'))).toBe(false)
    expect(ignored(path.join(root, 'assets', 'scene', 'main.composite'))).toBe(false)
    expect(ignored(root)).toBe(false)
  })

  it('skips dot-folders, such as the agent skills an AI assistant host links into the scene', () => {
    expect(ignored(path.join(root, '.claude'))).toBe(true)
    expect(ignored(path.join(root, '.claude', 'skills', 'sdk-scenes', 'example.ts'))).toBe(true)
    expect(ignored(path.join(root, '.agents', 'skills'))).toBe(true)
    expect(ignored(path.join(root, 'src', '.cache', 'x.ts'))).toBe(true)
  })

  it('skips dependencies, build output and generated files', () => {
    expect(ignored(path.join(root, 'node_modules', 'x', 'index.js'))).toBe(true)
    expect(ignored(path.join(root, 'dist', 'x.js'))).toBe(true)
    expect(ignored(path.join(root, 'main.crdt'))).toBe(true)
    expect(ignored(path.join(root, 'src', 'types.d.ts'))).toBe(true)
    expect(ignored(path.join(root, 'bin', 'index.js'))).toBe(true)
  })
})
