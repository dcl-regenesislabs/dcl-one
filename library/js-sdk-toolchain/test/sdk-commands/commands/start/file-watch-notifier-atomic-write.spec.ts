import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'fs'
import os from 'os'
import path from 'path'
import { WebSocket } from 'ws'
import type { FSWatcher } from 'chokidar'
import { writeFileAtomically } from '../../../../packages/@dcl/sdk-commands/src/commands/start/data-layer/fs'
import { wireFileWatcherToWebSockets } from '../../../../packages/@dcl/sdk-commands/src/commands/start/server/file-watch-notifier'
import { sceneUpdateClients } from '../../../../packages/@dcl/sdk-commands/src/commands/start/server/routes'
import { createFsComponent } from '../../../../packages/@dcl/sdk-commands/src/components/fs'
import {
  UpdateModelType,
  WsSceneMessage
} from '../../../../packages/@dcl/sdk-commands/src/generated/decentraland/sdk/development/local_development.gen'

const MODEL = 'assets/model.glb'

jest.setTimeout(15_000)

describe('wireFileWatcherToWebSockets on the file system', () => {
  const client = { readyState: WebSocket.OPEN, send: jest.fn() }
  const fs = createFsComponent()
  const logger = { log: jest.fn(), info: jest.fn(), warn: jest.fn(), error: jest.fn(), debug: jest.fn() }
  let projectRoot: string
  let watcher: FSWatcher

  function modelUpdates() {
    return client.send.mock.calls
      .filter(([, options]) => options.binary)
      .map(([data]) => WsSceneMessage.decode(data).message)
      .flatMap((message) => (message?.$case === 'updateModel' ? [message.updateModel] : []))
      .filter((update) => update.src === MODEL)
  }

  async function waitFor(condition: () => boolean) {
    while (!condition()) await new Promise((resolve) => setTimeout(resolve, 20))
  }

  beforeEach(async () => {
    projectRoot = mkdtempSync(path.join(os.tmpdir(), 'file-watch-notifier-'))
    mkdirSync(path.join(projectRoot, 'assets'))
    writeFileSync(path.join(projectRoot, MODEL), Buffer.alloc(64 * 1024, 1))
    watcher = await wireFileWatcherToWebSockets({ fs, logger } as any, projectRoot, 'scene')
    await new Promise((resolve) => watcher.once('ready', resolve))
    sceneUpdateClients.add(client as any as WebSocket)
    await waitFor(() => modelUpdates().length > 0)
    client.send.mockClear()
  })

  afterEach(async () => {
    sceneUpdateClients.delete(client as any as WebSocket)
    await watcher.close()
    rmSync(projectRoot, { recursive: true, force: true })
  })

  describe('when the data layer replaces a model', () => {
    beforeEach(async () => {
      for (let save = 2; save <= 4; save++) {
        await writeFileAtomically({ fs, logger } as any, path.join(projectRoot, MODEL), Buffer.alloc(64 * 1024, save))
      }
      await waitFor(() => modelUpdates().length > 0)
    })

    it('should report the model as changed and never as removed', () => {
      expect(modelUpdates().map((update) => update.type)).toEqual([UpdateModelType.UMT_CHANGE])
    })
  })

  describe('when a model is deleted', () => {
    beforeEach(async () => {
      rmSync(path.join(projectRoot, MODEL))
      await waitFor(() => modelUpdates().length > 0)
    })

    it('should report the model as removed', () => {
      expect(modelUpdates().map((update) => update.type)).toEqual([UpdateModelType.UMT_REMOVE])
    })
  })
})
