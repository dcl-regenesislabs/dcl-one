import type { FileSystemInterface } from '@dcl/inspector'
import { dumpEngineToComposite, dumpEngineToCrdtCommands, generateEntityNamesType } from '@dcl/inspector'
import type { CliComponents } from '../../components'
import { createFileSystemInterfaceFromFsComponent, writeFileAtomically } from '../start/data-layer/fs'
import type { IEngine } from '@dcl/ecs/dist-cjs'
import { Composite } from '@dcl/ecs/dist-cjs'
import * as path from 'path'

type IEngineInspector = Parameters<typeof dumpEngineToComposite>[0]

async function ensureDirectoryExists({ fs }: Pick<CliComponents, 'fs'>, filePath: string): Promise<void> {
  const dir = path.dirname(filePath)
  await fs.mkdir(dir, { recursive: true })
}

/**
 * Generates composite and CRDT files from an ECS engine state.
 */
export async function generateCompositeFiles(
  components: Pick<CliComponents, 'fs' | 'logger'>,
  engine: IEngine,
  compositeFilePath: string,
  crdtFilePath: string,
  entityNamesFilePath: string
): Promise<void> {
  // ensure all directories exist
  await ensureDirectoryExists(components, compositeFilePath)
  await ensureDirectoryExists(components, crdtFilePath)
  await ensureDirectoryExists(components, entityNamesFilePath)

  const _engine = engine as any as IEngineInspector

  // generate composite JSON
  const composite = dumpEngineToComposite(_engine, 'json')
  await writeFileAtomically(
    components,
    compositeFilePath,
    Buffer.from(JSON.stringify(Composite.toJson(composite), null, 2))
  )

  // generate CRDT binary
  const crdtData = dumpEngineToCrdtCommands(_engine)
  await writeFileAtomically(components, crdtFilePath, crdtData)

  const workingDirectory = path.dirname(compositeFilePath)
  const fsAdapter: FileSystemInterface = createFileSystemInterfaceFromFsComponent(components, workingDirectory)
  await generateEntityNamesType(_engine, entityNamesFilePath, 'EntityNames', fsAdapter)
}
