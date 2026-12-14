// Builds lib/library.ts (the cooperative Engine of this repository's @dcl/ecs, and nothing
// else of the SDK) into the text a rewritten bundle is given ahead of its own:
//   out/library.js       minified as a production bundle is
//   out/library.dev.js   the same, names and layout kept, for reading a stack
//   out/library.inputs.json   the source files that went into it
// esbuild is the SDK's own (sdk-commands' dependency, there once the SDK's packages are
// installed, in its folder or hoisted above it); nothing is fetched.
//   node build.js
'use strict'
const fs = require('fs')
const path = require('path')
// the SDK this is built from: the one in this repository, with its own esbuild
const TOOLCHAIN = path.resolve(__dirname, '../../../../library/js-sdk-toolchain')
const esbuild = require(require.resolve('esbuild', { paths: [TOOLCHAIN + '/packages/@dcl/sdk-commands'] }))
const OUT = path.join(__dirname, 'out')
// the name the library has in a rewritten bundle (the rewrite refers to it: scene_rewrite/src/core.rs)
const GLOBAL_NAME = '__dclCoreRetrofit'

// The generated protobuf modules are TypeScript namespaces, which compile to a function called
// at load, so the bundler keeps every one of them (a hundred components' encoders: 228 kB
// minified) though the engine's own code uses two. Loading one does nothing but define it, so
// they are marked as having no side effects, and those nothing uses are left out (81 kB).
const generatedHaveNoSideEffects = {
  name: 'generated-have-no-side-effects',
  setup(build) {
    build.onResolve({ filter: /\.gen$|\/generated\// }, async (args) => {
      if (args.pluginData === 'resolving') return undefined
      const resolved = await build.resolve(args.path, {
        kind: args.kind,
        importer: args.importer,
        resolveDir: args.resolveDir,
        pluginData: 'resolving'
      })
      if (resolved.errors.length > 0) return { errors: resolved.errors }
      if (!resolved.path.includes('/components/generated/')) return undefined
      return { path: resolved.path, sideEffects: false }
    })
  }
}

// The renderer for a core's user interface is @dcl/react-ecs's, which takes @dcl/ecs as a
// package. The package's index makes a second engine as it loads (see lib/library.ts), and its
// `dist` is a build of the source the rest of the library is built from. So the package is
// lib/ecs.ts here, and a file of its `dist` is the file of its source.
const ECS_SOURCE = TOOLCHAIN + '/packages/@dcl/ecs/src'
const ecsFromItsSource = {
  name: 'ecs-from-its-source',
  setup(build) {
    build.onResolve({ filter: /^@dcl\/ecs$/ }, () => ({ path: path.join(__dirname, 'lib/ecs.ts') }))
    build.onResolve({ filter: /^@dcl\/ecs\/dist\// }, (args) =>
      build.resolve('./' + args.path.slice('@dcl/ecs/dist/'.length), { kind: args.kind, resolveDir: ECS_SOURCE })
    )
  }
}

async function build(outfile, minify) {
  const result = await esbuild.build({
    plugins: [ecsFromItsSource, generatedHaveNoSideEffects],
    entryPoints: [path.join(__dirname, 'lib/library.ts')],
    // DCL_MAX_COMPOSITE_ENTITY, wherever the SDK reads it, is the variable of this file
    inject: [path.join(__dirname, 'lib/composite-entities.ts')],
    // (the paths in the dev build's comments and in the inputs list are relative to this)
    absWorkingDir: __dirname,
    bundle: true,
    format: 'iife',
    globalName: GLOBAL_NAME,
    target: 'es2022',
    platform: 'neutral',
    treeShaking: true,
    minify,
    legalComments: 'none',
    sourcemap: false,
    metafile: true,
    write: false,
    tsconfig: TOOLCHAIN + '/packages/@dcl/ecs/tsconfig.json',
    define: { DEBUG: 'false', 'globalThis.DEBUG': 'false', 'process.env.NODE_ENV': '"production"' }
  })
  const text = result.outputFiles[0].text
  fs.writeFileSync(outfile, text)
  console.log(`${path.relative(__dirname, outfile)}  ${text.length} bytes`)
  return result.metafile
}

;(async () => {
  fs.mkdirSync(OUT, { recursive: true })
  const meta = await build(path.join(OUT, 'library.js'), true)
  await build(path.join(OUT, 'library.dev.js'), false)
  const used = Object.values(meta.outputs)[0].inputs
  const inputs = Object.keys(used)
    .filter((file) => used[file].bytesInOutput > 0)
    .map((file) => path.resolve(__dirname, file))
    .sort()
  fs.writeFileSync(path.join(OUT, 'library.inputs.json'), JSON.stringify(inputs, null, 1) + '\n')
  console.log(`${inputs.length} source files have code in it`)
})().catch((error) => {
  console.error('BUILD FAILED', error)
  process.exit(1)
})
