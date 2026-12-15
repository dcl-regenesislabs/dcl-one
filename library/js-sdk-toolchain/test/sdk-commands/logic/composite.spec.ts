import { mkdtempSync, rmSync } from 'fs'
import os from 'os'
import path from 'path'
import { Composite, PutComponentOperation } from '../../../packages/@dcl/ecs/dist-cjs'
import { ReadWriteByteBuffer } from '../../../packages/@dcl/ecs/dist-cjs/serialization/ByteBuffer'
import { createFsComponent } from '../../../packages/@dcl/sdk-commands/src/components/fs'
import { getAllComposites } from '../../../packages/@dcl/sdk-commands/src/logic/composite'
import { CliError } from '../../../packages/@dcl/sdk-commands/src/logic/error'
import { initLanguage, Language } from '../../../packages/@dcl/sdk-commands/src/logic/lang'

const COMPOSITE = JSON.stringify({ version: 1, components: [] })
const LAST_GOOD_CRDT_MAX_ENTITY = 700

function crdtWithEntities(entityNumbers: number[]) {
  const buffer = new ReadWriteByteBuffer()
  for (const entityNumber of entityNumbers) {
    PutComponentOperation.write(((1 << 16) | entityNumber) as any, 1, 1, new Uint8Array([1]), buffer)
  }
  return Buffer.from(buffer.toBinary())
}

const LAST_GOOD_CRDT = crdtWithEntities([512, LAST_GOOD_CRDT_MAX_ENTITY, 600])

describe('getAllComposites', () => {
  let directory: string
  let fs: ReturnType<typeof createFsComponent>
  let logger: { log: jest.Mock; info: jest.Mock; warn: jest.Mock; error: jest.Mock; debug: jest.Mock }

  const components = () => ({ fs, logger }) as any

  beforeAll(async () => {
    await initLanguage(Language.EN)
  })

  beforeEach(async () => {
    directory = mkdtempSync(path.join(os.tmpdir(), 'composites-'))
    fs = createFsComponent()
    logger = { log: jest.fn(), info: jest.fn(), warn: jest.fn(), error: jest.fn(), debug: jest.fn() }
    await fs.mkdir(path.join(directory, 'assets', 'scene'), { recursive: true })
  })

  afterEach(() => {
    jest.restoreAllMocks()
    rmSync(directory, { recursive: true, force: true })
  })

  describe('when a composite is read while it is still being written', () => {
    let readFile: jest.SpyInstance
    let result: Awaited<ReturnType<typeof getAllComposites>>

    beforeEach(async () => {
      const file = path.join(directory, 'assets', 'scene', 'main.composite')
      await fs.writeFile(file, COMPOSITE)
      const realRead = fs.readFile.bind(fs)
      let reads = 0
      readFile = jest
        .spyOn(fs, 'readFile')
        .mockImplementation(async (filePath: string) =>
          filePath === file && reads++ === 0 ? Buffer.from(COMPOSITE.slice(0, 10)) : realRead(filePath)
        )
      result = await getAllComposites(components(), directory, { watch: true })
    })

    it('should read it again and keep it', () => {
      expect(readFile.mock.calls.filter(([filePath]) => filePath.endsWith('main.composite'))).toHaveLength(2)
      expect(result.withErrors).toBe(false)
    })
  })

  describe('when a composite stays unreadable', () => {
    let readFile: jest.SpyInstance
    let result: Awaited<ReturnType<typeof getAllComposites>>

    beforeEach(async () => {
      await fs.writeFile(path.join(directory, 'assets', 'scene', 'main.composite'), '{ not json')
      readFile = jest.spyOn(fs, 'readFile')
      result = await getAllComposites(components(), directory, { watch: true })
    })

    it('should read it once more and then report it', () => {
      expect(readFile.mock.calls.filter(([filePath]) => filePath.endsWith('main.composite'))).toHaveLength(2)
      expect(result.withErrors).toBe(true)
    })
  })

  describe('when every composite builds', () => {
    beforeEach(async () => {
      await fs.writeFile(path.join(directory, 'assets', 'scene', 'main.composite'), COMPOSITE)
      await getAllComposites(components(), directory, { watch: false })
    })

    it('should write main.crdt', async () => {
      expect(await fs.fileExists(path.join(directory, 'main.crdt'))).toBe(true)
    })
  })

  describe('when watching and the main composite fails to read while main.crdt holds the last good build', () => {
    let result: Awaited<ReturnType<typeof getAllComposites>>

    beforeEach(async () => {
      await fs.writeFile(path.join(directory, 'main.crdt'), LAST_GOOD_CRDT)
      await fs.writeFile(path.join(directory, 'assets', 'scene', 'main.composite'), '{ not json')
      result = await getAllComposites(components(), directory, { watch: true })
    })

    it('should keep main.crdt as it was', async () => {
      expect(await fs.readFile(path.join(directory, 'main.crdt'))).toEqual(LAST_GOOD_CRDT)
    })

    it('should report the error and that main.crdt was kept', () => {
      expect(result.withErrors).toBe(true)
      expect(result.mainCrdtKept).toBe(true)
    })

    it("should count the kept main.crdt's entities in the highest composite entity", () => {
      expect(result.maxCompositeEntity).toBe(LAST_GOOD_CRDT_MAX_ENTITY)
    })
  })

  describe('when watching and the main composite fails to instance while main.crdt holds the last good build', () => {
    let result: Awaited<ReturnType<typeof getAllComposites>>

    beforeEach(async () => {
      await fs.writeFile(path.join(directory, 'main.crdt'), LAST_GOOD_CRDT)
      await fs.writeFile(path.join(directory, 'assets', 'scene', 'main.composite'), COMPOSITE)
      jest.spyOn(Composite, 'instance').mockImplementation(() => {
        throw new Error('cannot instance')
      })
      result = await getAllComposites(components(), directory, { watch: true })
    })

    it('should keep main.crdt as it was and report the error', async () => {
      expect(await fs.readFile(path.join(directory, 'main.crdt'))).toEqual(LAST_GOOD_CRDT)
      expect(result.withErrors).toBe(true)
      expect(result.mainCrdtKept).toBe(true)
    })
  })

  describe.each(['main.composite', path.join('assets', 'scene', 'main.composite')])(
    'when building once and the main composite %s is broken',
    (mainComposite) => {
      let result: Promise<unknown>

      beforeEach(async () => {
        await fs.writeFile(path.join(directory, 'main.crdt'), LAST_GOOD_CRDT)
        await fs.writeFile(path.join(directory, mainComposite), '{ not json')
        result = getAllComposites(components(), directory, { watch: false })
        await result.catch(() => {})
      })

      it('should fail and name the broken composite', async () => {
        await expect(result).rejects.toBeInstanceOf(CliError)
        await expect(result).rejects.toThrow(mainComposite)
      })

      it('should not write main.crdt', async () => {
        expect(await fs.readFile(path.join(directory, 'main.crdt'))).toEqual(LAST_GOOD_CRDT)
      })
    }
  )

  describe('when a secondary composite is broken next to a good main.composite', () => {
    beforeEach(async () => {
      await fs.writeFile(path.join(directory, 'main.crdt'), LAST_GOOD_CRDT)
      await fs.writeFile(path.join(directory, 'assets', 'scene', 'main.composite'), COMPOSITE)
      await fs.writeFile(path.join(directory, 'assets', 'scene', 'room.composite'), '{ not json')
    })

    describe.each([
      ['building once', false],
      ['watching', true]
    ])('and %s', (_, watch) => {
      let result: Awaited<ReturnType<typeof getAllComposites>>

      beforeEach(async () => {
        result = await getAllComposites(components(), directory, { watch })
      })

      it('should leave it out and report the error', () => {
        expect(result.withErrors).toBe(true)
        expect(result.mainCrdtKept).toBe(false)
      })

      it('should write main.crdt from the composites that built', async () => {
        expect(await fs.readFile(path.join(directory, 'main.crdt'))).not.toEqual(LAST_GOOD_CRDT)
      })
    })
  })
})
