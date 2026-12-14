import path from 'node:path'
import process from 'node:process'
import { build } from 'vite'
import { HOST_PACKAGES, hudAliases, noHostPackages } from '../gallery/hudBuild'

/**
 * Builds the consumer fixture `entry` (a path under library/ui) for production into `outDir` as `fixture.js` and
 * `fixture.css`, as the browser harnesses serve it. `@dcl/one-ui` resolves to the source, unless `throughPackage` keeps
 * the package's own exports, for a suite that also checks how consumers resolve it.
 */
export async function buildFixture(
  entry: string,
  outDir: string,
  { throughPackage = false }: { throughPackage?: boolean } = {}
): Promise<void> {
  const root = path.resolve(import.meta.dirname, '..')
  const environment = process.env.NODE_ENV
  process.env.NODE_ENV = 'production'
  try {
    await build({
      configFile: false,
      define: { 'process.env.NODE_ENV': JSON.stringify('production') },
      root,
      logLevel: 'silent',
      resolve: {
        dedupe: ['react', 'react-dom'],
        alias: [
          ...(throughPackage
            ? []
            : [
                { find: /^@dcl\/one-ui$/, replacement: path.join(root, 'index.ts') },
                {
                  find: /^@dcl\/one-ui\/foundations$/,
                  replacement: path.join(root, 'foundations/index.ts')
                }
              ]),
          // A fixture of the Explorer HUD (apps/hud) compiles under the names its hosts give it.
          ...Object.entries(hudAliases).map(([find, replacement]) => ({ find, replacement }))
        ]
      },
      // The packages the HUD's signer needs stay out, as in the gallery: a fixture that would load one fails to build.
      plugins: [noHostPackages()],
      build: {
        outDir,
        emptyOutDir: true,
        rolldownOptions: { external: [HOST_PACKAGES] },
        lib: {
          entry: path.join(root, entry),
          formats: ['es'],
          fileName: 'fixture',
          cssFileName: 'fixture'
        }
      }
    })
  } finally {
    if (environment === undefined) delete process.env.NODE_ENV
    else process.env.NODE_ENV = environment
  }
}
