// Build what a table of the rewrite is learnt from (`scene_rewrite learn`): one SDK, whole,
// bundled as its own sdk-commands bundles a scene, with its names kept.
//
//   node tools/build_sdk_reference.js <scene folder> <out folder>
//
// <scene folder> is a scene whose node_modules has the SDK to learn and the @dcl/sdk-commands
// that bundles it: tools/build_rewrite_inputs.sh leaves one for each build it makes, in
// built/rewrite/work/scenes. Written to <out folder>:
//
//   reference.dev.js    bundled as `sdk-commands build` bundles: what `<table>.dev` is learnt from
//   reference.twin.js   bundled as `sdk-commands build --production` bundles, but with names
//                       and whitespace kept: what `<table>` is learnt from
//
// What is bundled is a scene that imports every module of @dcl/sdk, with tree shaking off, so
// that every function of the SDK is there. Whitespace is kept for the comments the bundler
// writes above each module (`// node_modules/@dcl/ecs/dist/engine/index.js`), which are how
// `learn` tells which function is which.
//
// The bundling is sdk-commands' own (dist/logic/bundle.js), so that what a scene of that SDK is
// bundled with (what is defined, the target, the entry point around the scene) is what the
// reference is bundled with; the options above are laid over its own where it calls esbuild.
// The type check it starts once a bundle is written is not run: it cannot change the bundle.
//
// DCL_REFERENCE_SKIP names modules of @dcl/sdk to leave out, commas between: 7.20.0 to 7.20.4
// have an `@dcl/sdk/ethereum-provider` that imports a file their @dcl/ecs has not got.
'use strict'
const fs = require('fs')
const path = require('path')
const Module = require('module')

const [, , sceneArgument, outArgument] = process.argv
if (!sceneArgument || !outArgument) {
  console.error('usage: node build_sdk_reference.js <scene folder> <out folder>')
  process.exit(1)
}
const scene = path.resolve(sceneArgument)
const out = path.resolve(outArgument)
const work = path.join(out, 'scene')

// the scene that is bundled: the given one's settings and node_modules, and a source that
// imports the SDK whole
fs.rmSync(work, { recursive: true, force: true })
fs.mkdirSync(path.join(work, 'src'), { recursive: true })
for (const file of ['scene.json', 'package.json', 'tsconfig.json']) {
  fs.copyFileSync(path.join(scene, file), path.join(work, file))
}
fs.symlinkSync(fs.realpathSync(path.join(scene, 'node_modules')), path.join(work, 'node_modules'))
const sdk = fs.realpathSync(path.join(scene, 'node_modules/@dcl/sdk'))
const skipped = (process.env.DCL_REFERENCE_SKIP || '').split(',').filter(Boolean)
const modules = []
for (const entry of fs.readdirSync(sdk, { withFileTypes: true })) {
  let name = null
  if (entry.isFile() && entry.name.endsWith('.js') && entry.name !== 'index.js') {
    name = entry.name.replace(/\.js$/, '')
  } else if (
    entry.isDirectory() &&
    !['node_modules', 'types', 'src', 'internal'].includes(entry.name) &&
    fs.existsSync(path.join(sdk, entry.name, 'index.js'))
  ) {
    name = entry.name
  }
  if (name && !skipped.includes(`@dcl/sdk/${name}`)) modules.push(`@dcl/sdk/${name}`)
}
const lines = ["export * as m_sdk from '@dcl/sdk'"]
modules.forEach((name, index) => lines.push(`export * as m${index} from '${name}'`))
lines.push('export function main() {}')
fs.writeFileSync(path.join(work, 'src/index.ts'), lines.join('\n') + '\n')

// the scene's sdk-commands, with the esbuild it calls given other options
const bundler = fs.realpathSync(path.join(scene, 'node_modules/@dcl/sdk-commands/dist/logic/bundle.js'))
const from = Module.createRequire(bundler)
const esbuildPath = from.resolve('esbuild')
const esbuild = from('esbuild')
let options = (given) => given
require.cache[esbuildPath].exports = {
  ...esbuild,
  context: (given) => esbuild.context(options(given)),
  build: (given) => esbuild.build(options(given))
}
// the type check is a child process, forked once the bundle is written
require('child_process').fork = () => {
  const { EventEmitter } = require('events')
  const child = new EventEmitter()
  child.killed = true
  setImmediate(() => child.emit('close', 0))
  return child
}
const logger = {
  log() {},
  info() {},
  debug() {},
  warn: (...said) => console.log('[warn]', ...said),
  error: (...said) => console.log('[error]', ...said)
}
const components = { fs: from('../components/fs').createFsComponent(), logger }
const { bundleProject } = from('./bundle')
const sceneJson = JSON.parse(fs.readFileSync(path.join(work, 'scene.json'), 'utf8'))

async function bundled(name, production, over) {
  const outfile = path.join(out, `reference.${name}.js`)
  fs.rmSync(outfile, { force: true })
  options = (given) => ({ ...given, treeShaking: false, ...over, outfile, allowOverwrite: true, sourcemap: false })
  await bundleProject(
    components,
    {
      workingDirectory: work,
      watch: false,
      production,
      ignoreComposite: false,
      customEntryPoint: false,
      emitDeclaration: false
    },
    sceneJson
  )
  console.log(`${outfile}: ${fs.statSync(outfile).size} bytes`)
}

;(async () => {
  await bundled('dev', false, {})
  await bundled('twin', true, {
    minify: false,
    minifySyntax: true,
    minifyIdentifiers: false,
    minifyWhitespace: false
  })
})().catch((error) => {
  console.error('the reference was not built:', error)
  process.exit(1)
})
