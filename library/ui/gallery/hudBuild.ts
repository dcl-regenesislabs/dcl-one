import path from 'node:path'
import type { Plugin } from 'vite'

// What a build of Explorer HUD code needs, apart from the gallery's Vite config: the browser test fixtures
// (test/production-browser.helpers.ts) import it from here, without loading Vite itself.
const here = import.meta.dirname
// The Explorer page's core, which the HUD imports.
const explorerCore = path.resolve(here, '../../explorer-core')
/**
 * The names the Explorer HUD (apps/hud) compiles under, as its hosts give them (react-web's vite.shared.ts, Sites'
 * vite.config.ts), with the library's own HUD test host as `@hud-host`: a web host on decentraland.org that shows
 * pictures as given and has no Shop of its own. The HUD canvas and the `hud` Vitest project both use them, and
 * tsconfig.hud.json maps the same paths.
 */
export const hudAliases = {
  '@hud-host': path.resolve(here, '../apps/hud/test/host.ts'),
  '@hud': path.resolve(here, '../apps/hud'),
  '@explorer-core': explorerCore
}
/**
 * The packages the Explorer page's core signs with. The HUD hosts install them and library/ui does not, as for the
 * hosted HUD tests (vitest.config.ts). The HUD code the gallery draws reaches the signer only on demand, in code the
 * gallery never runs, so the build leaves these packages out and `noHostPackages` fails it if a page would load one.
 */
export const HOST_PACKAGES = /^@noble\/(curves|hashes)\//

/** Fails the build when a chunk loads a host package, by import or on demand: the gallery signs nothing. */
export function noHostPackages(): Plugin {
  return {
    name: 'gallery:no-host-packages',
    generateBundle(_options, bundle) {
      const loaded = Object.values(bundle).flatMap((file) =>
        file.type === 'chunk'
          ? [...file.imports, ...file.dynamicImports]
              .filter((id) => HOST_PACKAGES.test(id))
              .map((id) => `${file.fileName} loads ${id}`)
          : []
      )
      if (loaded.length)
        throw new Error(
          `${loaded.join('; ')}: only the HUD hosts install it, and the gallery signs nothing`
        )
    }
  }
}
