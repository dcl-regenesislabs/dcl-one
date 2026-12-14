// The scene, with the cases that only one of the Explorer's own SDK builds can bundle
// (`./explorer`). Any other case is the scene's own.
import { engine } from '@dcl/sdk/ecs'
import { readFile } from '~system/Runtime'
import { BEFORE_UI, clock } from './clock'
import { explorer } from './explorer'
import { main as others } from './main'

export async function main() {
  const file = await readFile({ fileName: 'scene.json' })
  const start = explorer[JSON.parse(String.fromCharCode(...file.content)).case]
  if (!start) return others()
  // ahead of the user interface's system: the greater number runs sooner
  engine.addSystem(() => {
    clock.t += 1
  }, BEFORE_UI)
  start()
}
