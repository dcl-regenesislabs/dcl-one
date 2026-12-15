import { mkdtempSync, readdirSync, rmSync } from 'fs'
import os from 'os'
import path from 'path'
import {
  createFileSystemInterfaceFromFsComponent,
  pathToPosix,
  writeFileAtomically
} from '../../../packages/@dcl/sdk-commands/src/commands/start/data-layer/fs'
import { createFsComponent } from '../../../packages/@dcl/sdk-commands/src/components/fs'

describe('pathToPosix', () => {
  test('should convert Windows-style paths to POSIX-style paths', () => {
    const input = 'scene\\assets\\main.composite'
    const expectedOutput = 'scene/assets/main.composite'
    expect(pathToPosix(input)).toEqual(expectedOutput)
  })

  test('should keep POSIX-style paths unchanged', () => {
    const input = 'scene/assets/main.composite'
    const expectedOutput = 'scene/assets/main.composite'
    expect(pathToPosix(input)).toEqual(expectedOutput)
  })
})

const fakeLogger = () => ({ log: jest.fn(), info: jest.fn(), warn: jest.fn(), error: jest.fn(), debug: jest.fn() })

describe('FsInterface', () => {
  const fs = createFsComponent()
  const fsInterface = createFileSystemInterfaceFromFsComponent({ fs, logger: fakeLogger() })

  describe('dirname', () => {
    test('should return the directory name of the given path', () => {
      const input = 'scene/assets/main.composite'
      const expectedOutput = 'scene/assets'
      expect(fsInterface.dirname(input)).toEqual(expectedOutput)
    })

    test('[Win] should return the directory name of the given path', () => {
      const input = 'scene\\assets\\main.composite'
      const expectedOutput = 'scene/assets'
      const dirname = path.dirname
      path.dirname = path.win32.dirname
      expect(fsInterface.dirname(input)).toEqual(expectedOutput)
      path.dirname = dirname
    })

    test('should return a . if the path is a file name', () => {
      const input = 'main.composite'
      const expectedOutput = '.'
      expect(fsInterface.dirname(input)).toEqual(expectedOutput)
    })
  })

  describe('basename', () => {
    test('[Win] should return the base name of the given path', () => {
      const input = 'scene\\assets\\main.composite'
      const expectedOutput = 'main.composite'
      const basename = path.basename
      path.basename = path.win32.basename
      expect(fsInterface.basename(input)).toEqual(expectedOutput)
      path.basename = basename
    })

    test('should return the base name of the given path', () => {
      const input = 'scene/assets/main.composite'
      const expectedOutput = 'main.composite'
      expect(fsInterface.basename(input)).toEqual(expectedOutput)
    })
  })

  describe('join', () => {
    test('should join multiple path segments into a single path', () => {
      const input = ['scene', 'assets', 'main.composite']
      const expectedOutput = 'scene/assets/main.composite'
      expect(fsInterface.join(...input)).toEqual(expectedOutput)
    })
  })
  describe('readdir', () => {
    test('should return an array of file names and their types (directory or file)', async () => {
      const input = 'scene/assets'
      const expectedOutput = [
        { name: 'boedo.casla', isDirectory: false },
        { name: 'casla.boedo', isDirectory: false },
        { name: 'sanlorenzo', isDirectory: true }
      ]

      fs.readdir = jest.fn().mockResolvedValue(['boedo.casla', 'casla.boedo', 'sanlorenzo'])

      // Mock the fs.directoryExists function to return the expected values
      fs.directoryExists = jest
        .fn()
        .mockResolvedValueOnce(false)
        .mockResolvedValueOnce(false)
        .mockResolvedValueOnce(true)

      const result = await fsInterface.readdir(input)
      expect(result).toEqual(expectedOutput)
    })

    test('should throw an error when the path contains "/../"', async () => {
      const input = 'scene/assets/../'
      await expect(fsInterface.readdir(input)).rejects.toThrow('The usage of /../ is not allowed')
    })
  })
})

describe('FsInterface.writeFile', () => {
  let directory: string
  let fs: ReturnType<typeof createFsComponent>

  beforeEach(() => {
    directory = mkdtempSync(path.join(os.tmpdir(), 'data-layer-fs-'))
    fs = createFsComponent()
  })

  afterEach(() => {
    jest.restoreAllMocks()
    rmSync(directory, { recursive: true, force: true })
  })

  describe('when the file goes in a folder that does not exist yet', () => {
    let rename: jest.SpyInstance

    beforeEach(async () => {
      rename = jest.spyOn(fs, 'rename')
      const fsInterface = createFileSystemInterfaceFromFsComponent({ fs, logger: fakeLogger() }, directory)
      await fsInterface.writeFile('assets/scene/main.composite', Buffer.from('new'))
    })

    it('should create the folder and rename the new file into place', async () => {
      const folder = path.join(directory, 'assets', 'scene')
      expect(rename).toHaveBeenCalledWith(expect.stringMatching(/\.tmp$/), path.join(folder, 'main.composite'))
      expect(readdirSync(folder)).toEqual(['main.composite'])
      expect((await fs.readFile(path.join(folder, 'main.composite'))).toString()).toBe('new')
    })
  })
})

describe('writeFileAtomically', () => {
  let directory: string
  let target: string
  let fs: ReturnType<typeof createFsComponent>
  let logger: ReturnType<typeof fakeLogger>

  const busy = () => Object.assign(new Error('busy'), { code: 'EPERM' })
  const filesInDirectory = () => readdirSync(directory).sort()

  beforeEach(async () => {
    directory = mkdtempSync(path.join(os.tmpdir(), 'data-layer-fs-'))
    target = path.join(directory, 'main.composite')
    fs = createFsComponent()
    logger = fakeLogger()
    await fs.writeFile(target, 'old')
  })

  afterEach(() => {
    jest.restoreAllMocks()
    rmSync(directory, { recursive: true, force: true })
  })

  describe('when the file is replaced', () => {
    let writeFile: jest.SpyInstance

    beforeEach(async () => {
      writeFile = jest.spyOn(fs, 'writeFile')
      await writeFileAtomically({ fs, logger }, target, Buffer.from('new'))
    })

    it('should write the new content to a hidden temporary file, never to the file itself', () => {
      expect(writeFile).toHaveBeenCalledTimes(1)
      expect(path.basename(writeFile.mock.calls[0][0])).toMatch(/^\.main\.composite\..*\.tmp$/)
    })

    it('should leave only the file, with the new content', async () => {
      expect(filesInDirectory()).toEqual(['main.composite'])
      expect((await fs.readFile(target)).toString()).toBe('new')
    })
  })

  describe('when another program briefly holds the file', () => {
    let rename: jest.SpyInstance

    beforeEach(async () => {
      const realRename = fs.rename.bind(fs)
      rename = jest
        .spyOn(fs, 'rename')
        .mockRejectedValueOnce(busy())
        .mockImplementation((from: any, to: any) => realRename(from, to))
      await writeFileAtomically({ fs, logger }, target, Buffer.from('new'))
    })

    it('should rename again once it is free, without a warning', async () => {
      expect(rename).toHaveBeenCalledTimes(2)
      expect(filesInDirectory()).toEqual(['main.composite'])
      expect((await fs.readFile(target)).toString()).toBe('new')
      expect(logger.log).not.toHaveBeenCalled()
    })
  })

  describe('when the file stays held', () => {
    beforeEach(async () => {
      jest.spyOn(fs, 'rename').mockRejectedValue(busy())
      await writeFileAtomically({ fs, logger }, target, Buffer.from('new'))
    })

    it('should write it in place and remove the temporary file', async () => {
      expect(filesInDirectory()).toEqual(['main.composite'])
      expect((await fs.readFile(target)).toString()).toBe('new')
    })

    it('should warn that the write was not atomic', () => {
      expect(logger.log).toHaveBeenCalledWith(expect.stringContaining('not atomically'))
    })
  })

  describe('when the rename fails for another reason', () => {
    let result: Promise<void>

    beforeEach(() => {
      jest.spyOn(fs, 'rename').mockRejectedValue(Object.assign(new Error('gone'), { code: 'ENOENT' }))
      result = writeFileAtomically({ fs, logger }, target, Buffer.from('new'))
    })

    it('should reject, keep the old content and remove the temporary file', async () => {
      await expect(result).rejects.toThrow('gone')
      expect(filesInDirectory()).toEqual(['main.composite'])
      expect((await fs.readFile(target)).toString()).toBe('old')
    })
  })

  describe('when writing the temporary file fails partway', () => {
    let result: Promise<void>

    beforeEach(async () => {
      const realWrite = fs.writeFile.bind(fs)
      jest.spyOn(fs, 'writeFile').mockImplementation(async (filePath: any, content: any) => {
        await realWrite(filePath, Buffer.from(content).subarray(0, 1))
        throw Object.assign(new Error('no space left'), { code: 'ENOSPC' })
      })
      result = writeFileAtomically({ fs, logger }, target, Buffer.from('new'))
      await result.catch(() => {})
    })

    it('should reject, keep the old content and remove the temporary file', async () => {
      await expect(result).rejects.toThrow('no space left')
      expect(filesInDirectory()).toEqual(['main.composite'])
      expect((await fs.readFile(target)).toString()).toBe('old')
    })
  })

  describe('when the temporary file cannot be removed', () => {
    beforeEach(async () => {
      jest.spyOn(fs, 'rename').mockRejectedValue(Object.assign(new Error('gone'), { code: 'ENOENT' }))
      jest.spyOn(fs, 'rm').mockRejectedValue(Object.assign(new Error('locked'), { code: 'EBUSY' }))
      await writeFileAtomically({ fs, logger }, target, Buffer.from('new')).catch(() => {})
    })

    it('should say so rather than discard the failure', () => {
      expect(logger.log).toHaveBeenCalledWith(expect.stringContaining('Could not remove the temporary file'))
      expect(logger.log).toHaveBeenCalledWith(expect.stringContaining('locked'))
    })
  })
})
