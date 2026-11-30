// The movement scene's `export-web` and `export-native` package scripts: a production build of the
// scene, exported as a static realm the engine loads as its default portable. In node so they run
// under any host shell (pnpm runs package scripts with cmd.exe on Windows). Lives outside
// movement-scene so the scene export never packs it.
//
//   node ../scripts/movement-scene-export.mjs --web     deploy/web/movement-scene/static (the web package)
//   node ../scripts/movement-scene-export.mjs --native  assets/movement-scene (the desktop bundle)
//
// Either way the realm is `<destination>/MovementScene/about`, and its scene's content url is
// relative (`../`), so it resolves against wherever the realm is served or read from.
import { spawnSync } from 'node:child_process'
import { closeSync, openSync, readFileSync, readSync, readdirSync, rmSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

// the engine recognizes the scene by this name (MOVEMENT_SCENE_REALM in system_api_types)
const REALM = 'MovementScene'
const LFS_POINTER = 'version https://git-lfs.github.com/spec/v1'

const source = fileURLToPath(new URL('../', import.meta.url))
const scene = join(source, 'movement-scene')

/** The files under `dir` that are Git LFS pointers, not the bytes they stand for. */
function lfsPointers(dir) {
  const found = []
  for (const entry of readdirSync(dir, { withFileTypes: true, recursive: true })) {
    if (!entry.isFile()) continue
    const file = join(entry.parentPath, entry.name)
    const head = Buffer.alloc(LFS_POINTER.length)
    const fd = openSync(file, 'r')
    try {
      readSync(fd, head, 0, head.length, 0)
    } finally {
      closeSync(fd)
    }
    if (head.toString('latin1') === LFS_POINTER) found.push(file)
  }
  return found
}

/** The scene urn of an exported realm document, which must name one scene by a relative url. */
function relativeSceneUrn(about) {
  const urns = JSON.parse(about).configurations?.scenesUrn
  if (!Array.isArray(urns) || urns.length !== 1 || !/^urn:decentraland:entity:baf[a-z2-7]+\?=&baseUrl=\.\.\/$/.test(urns[0])) {
    throw new Error(`the exported realm must name one scene with the content url ../: ${JSON.stringify(urns)}`)
  }
  return urns[0]
}

function sdk(...args) {
  // the locally installed sdk-commands bin, with this node: npx is npx.cmd on Windows
  const commands = join(scene, 'node_modules/@dcl/sdk-commands')
  const { bin } = JSON.parse(readFileSync(join(commands, 'package.json'), 'utf8'))
  const script = join(commands, typeof bin === 'string' ? bin : bin['sdk-commands'])
  const run = spawnSync(process.execPath, [script, ...args], { cwd: scene, stdio: 'inherit' })
  if (run.error) throw run.error
  if (run.status !== 0) process.exit(run.status ?? 1)
}

const target = process.argv.includes('--web')
  ? 'deploy/web/movement-scene/static'
  : process.argv.includes('--native')
    ? 'assets/movement-scene'
    : null
if (!target) {
  console.error('usage: movement-scene-export.mjs --web | --native')
  process.exit(2)
}
// An export of pointers loads as a scene without its animations or sounds.
const pointers = lfsPointers(join(scene, 'assets'))
if (pointers.length > 0) {
  console.error(`Git LFS pointers instead of assets (git lfs pull --include "rendering/bevy-explorer/source/movement-scene/**"):`)
  for (const file of pointers) console.error(`  ${relative(scene, file)}`)
  process.exit(1)
}
sdk('build', '--production', '--skip-install')
const destination = join(source, target)
rmSync(destination, { recursive: true, force: true })
sdk('export-static', '--destination', destination, '--realmName', REALM, '--baseUrl', '../')
console.log(relativeSceneUrn(readFileSync(join(destination, REALM, 'about'), 'utf8')))
