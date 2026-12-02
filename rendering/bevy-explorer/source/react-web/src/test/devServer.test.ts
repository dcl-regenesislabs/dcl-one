// DOMAIN: the exported scenes the dev server (vite.config.ts) serves same-origin: the bridge scene,
// which the engine loads under `?bundled` (lib/systemScene.ts), and the movement scene, which it
// always loads (lib/engineLaunch.ts).

import { describe, expect, it } from 'vitest'
import { bundledScenes } from '../../vite.config'

describe('the dev server', () => {
  it("serves the movement scene's web export beside the bridge scene", () => {
    expect(bundledScenes().map((plugin) => plugin.name)).toEqual([
      'serve-static:/bridge-scene/static/',
      'serve-static:/movement-scene/static/'
    ])
  })
})
