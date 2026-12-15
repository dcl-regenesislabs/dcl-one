import { globSync } from 'fs'
import path from 'path'
import i18next from 'i18next'
import type { Entity, LastWriteWinElementSetComponentDefinition } from '@dcl/ecs/dist-cjs'
import { Composite, Engine, EntityMappingMode } from '@dcl/ecs/dist-cjs'
import { ReadWriteByteBuffer } from '@dcl/ecs/dist-cjs/serialization/ByteBuffer'
import { readMessage } from '@dcl/ecs/dist-cjs/serialization/crdt/message'
import type { EditorComponentsTypes } from '@dcl/inspector'
import { EditorComponentNames, dumpEngineToCrdtCommands } from '@dcl/inspector'

import type { CliComponents } from '../components'
import { printError } from './beautiful-logs'
import { CliError } from './error'

type CompositeComponents = Pick<CliComponents, 'logger' | 'fs'>
type ScriptComponent = LastWriteWinElementSetComponentDefinition<EditorComponentsTypes['Script']>
type ScriptItem = EditorComponentsTypes['Script']['value'][number]
export type Script = ScriptItem & {
  entity: number
}

const COMPOSITE_FILE_MAX_BYTES = 16 * 1024 * 1024 // 16 MB — sanity cap on hand-authored composites; rejects DoS-shaped inputs without bothering legitimate ones.
/** How long `readComposite` waits before reading a composite once more after a read that fails to parse. */
const PARTIAL_READ_RETRY_MS = 100
const MAIN_COMPOSITES = new Set(['main.composite', 'assets/scene/main.composite'])

function isMainComposite(file: string) {
  return MAIN_COMPOSITES.has(file.split(path.sep).join('/'))
}

function entityNumber(entity: number) {
  return (entity & 0xffff) >>> 0
}

async function maxEntityInCrdt(components: CompositeComponents, crdtFilePath: string): Promise<number> {
  if (!(await components.fs.fileExists(crdtFilePath))) return 0
  const buffer = new ReadWriteByteBuffer(await components.fs.readFile(crdtFilePath))
  let max = 0
  for (let message = readMessage(buffer); message; message = readMessage(buffer)) {
    max = Math.max(max, entityNumber(message.entityId))
  }
  return max
}

async function readComposite(
  components: CompositeComponents,
  filePath: string,
  file: string
): Promise<Composite.Definition> {
  const read = async () => {
    const fileBuffer = await components.fs.readFile(filePath)
    if (fileBuffer.length > COMPOSITE_FILE_MAX_BYTES) {
      throw new Error(
        `Composite file '${file}' is ${fileBuffer.length} bytes (cap ${COMPOSITE_FILE_MAX_BYTES}); refusing to parse.`
      )
    }
    return Composite.fromJson(JSON.parse(new TextDecoder().decode(fileBuffer)))
  }
  try {
    return await read()
  } catch (err) {
    if (!(err instanceof SyntaxError)) throw err
    await new Promise((resolve) => setTimeout(resolve, PARTIAL_READ_RETRY_MS))
    return read()
  }
}

/**
 * Reads every composite of the scene and writes main.crdt from them.
 *
 * A secondary composite that fails to read or instance is left out, and `withErrors` is set.
 * When the scene's main composite (`main.composite` or `assets/scene/main.composite`) fails, a
 * one-shot build (`watch: false`) throws `BUNDLE_COMPOSITE_FAILED`, and a watching build keeps
 * main.crdt as it is, sets `mainCrdtKept`, and counts the kept main.crdt's entities in
 * `maxCompositeEntity`.
 */
export async function getAllComposites(
  components: CompositeComponents,
  workingDirectory: string,
  { watch }: { watch: boolean }
): Promise<{
  watchFiles: string[]
  compositeLines: string[]
  scripts: Map<string, Script[]>
  withErrors: boolean
  mainCrdtKept: boolean
  maxCompositeEntity: number
}> {
  const failed = new Set<string>()
  const composites: Record<string, Composite.Definition> = {}
  // Discover every composite so build-time recursion (`instanceComposite` →
  // `getCompositeOrNull(childCompositePath)`) can resolve nested references
  // embedded in `main.composite`. Only `main.composite` is later inlined into
  // the JS bundle (`compositeLines` below); secondary composites lazy-load at
  // runtime via `~system/Runtime.readFile`.
  const watchFiles = globSync('**/*.composite', { cwd: workingDirectory })
  if (watchFiles.length > 0) components.logger.debug(`[composite]   .composite: ${watchFiles.join(', ')}`)
  const scripts = new Map<string, Script[]>()

  for (const file of watchFiles) {
    try {
      composites[file] = await readComposite(components, path.join(workingDirectory, file), file)
    } catch (err: any) {
      printError(
        components.logger,
        `Composite '${file}' can't be read. Please check if is a valid JSON and composite formated.`,
        err
      )
      failed.add(file)
    }
  }

  const compositeProvider: Composite.Provider = {
    getCompositeOrNull(src: string): Composite.Resource | null {
      if (src in composites) {
        return { src, composite: composites[src] }
      }
      return null
    }
  }

  const compositeLines: string[] = []

  const engine = Engine()
  for (const compositeSource in composites) {
    try {
      const composite = compositeProvider.getCompositeOrNull(compositeSource)!
      Composite.instance(engine, composite, compositeProvider, {
        entityMapping: {
          type: EntityMappingMode.EMM_DIRECT_MAPPING,
          getCompositeEntity: (compositeEntity: Entity | number) => compositeEntity as Entity
        }
      })

      const ScriptComponent = engine.getComponentOrNull(EditorComponentNames.Script) as ScriptComponent | null
      if (ScriptComponent) {
        for (const [entity, { value }] of engine.getEntitiesWith(ScriptComponent)) {
          for (const script of value) {
            const scriptInstances = scripts.get(script.path) || []
            scriptInstances.push({ ...script, entity })
            scripts.set(script.path, scriptInstances)
          }
        }
      }

      // Only inline `main.composite` into `~sdk/all-composites`. Secondary
      // composites stay on disk and are fetched at runtime via the provider's
      // `loadComposite` (see packages/@dcl/sdk/src/composite-provider.ts).
      if (compositeSource === 'main.composite') {
        compositeLines.push(`'${composite.src}':${JSON.stringify(Composite.toJson(composite.composite))}`)
      }
    } catch (err: any) {
      printError(components.logger, `Composite '${compositeSource}' can't be instanced.`, err)
      failed.add(compositeSource)
    }
  }

  // Compute composite's highest entity number
  let maxCompositeEntity = 0
  for (const composite of Object.values(composites)) {
    for (const component of composite.components) {
      for (const entityId of component.data.keys()) {
        maxCompositeEntity = Math.max(maxCompositeEntity, entityNumber(entityId))
      }
    }
  }

  const crdtFilePath = path.join(workingDirectory, 'main.crdt')
  const failedMain = [...failed].filter(isMainComposite)
  if (failedMain.length > 0 && !watch) {
    throw new CliError(
      'BUNDLE_COMPOSITE_FAILED',
      i18next.t('errors.bundle.composite_failed', { composites: failedMain.join(', ') })
    )
  }
  const mainCrdtKept = failedMain.length > 0
  if (mainCrdtKept) {
    maxCompositeEntity = Math.max(maxCompositeEntity, await maxEntityInCrdt(components, crdtFilePath))
  } else {
    await components.fs.writeFile(crdtFilePath, dumpEngineToCrdtCommands(engine as any))
  }

  return {
    compositeLines,
    watchFiles,
    scripts,
    withErrors: failed.size > 0,
    mainCrdtKept,
    maxCompositeEntity
  }
}
