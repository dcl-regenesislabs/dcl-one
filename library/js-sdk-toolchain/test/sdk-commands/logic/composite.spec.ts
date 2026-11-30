import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'fs'
import { promises as fsPromises } from 'fs'
import os from 'os'
import path from 'path'
import { getAllComposites } from '../../../packages/@dcl/sdk-commands/src/logic/composite'

const fixtures = path.resolve(__dirname, '../../ecs/composites')

describe('getAllComposites', () => {
  let directory: string
  const logger = { error: jest.fn(), info: jest.fn(), log: jest.fn(), warn: jest.fn(), debug: jest.fn() }
  const fs = { readFile: jest.fn(fsPromises.readFile), writeFile: jest.fn(fsPromises.writeFile) }
  const components = { logger, fs } as any

  function useComposite(fixture: string) {
    copyFileSync(path.join(fixtures, fixture), path.join(directory, 'assets', 'scene', 'main.composite'))
  }

  beforeEach(() => {
    directory = mkdtempSync(path.join(os.tmpdir(), 'composite-'))
    mkdirSync(path.join(directory, 'assets', 'scene'), { recursive: true })
    fs.writeFile.mockClear()
  })

  afterEach(() => {
    rmSync(directory, { recursive: true, force: true })
  })

  it('writes main.crdt only when its bytes change', async () => {
    // The preview reloads on this write, so a rebuild that changes nothing must not write it.
    const crdt = path.join(directory, 'main.crdt')
    useComposite('one-transform.composite')
    await getAllComposites(components, directory)
    expect(fs.writeFile).toHaveBeenCalledTimes(1)
    const first = readFileSync(crdt)

    await getAllComposites(components, directory)
    expect(fs.writeFile).toHaveBeenCalledTimes(1)

    useComposite('parented-transform.composite')
    await getAllComposites(components, directory)
    expect(fs.writeFile).toHaveBeenCalledTimes(2)
    expect(readFileSync(crdt).equals(first)).toBe(false)
  })
})
