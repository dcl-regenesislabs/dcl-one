// The in-tree scenes' static exports, the one way both are made: a production build of the scene,
// then a static realm (`sdk-commands export-static`) that a build ships and the engine loads. The
// bridge scene's `export-static`, `export-web` and `export-native` package scripts and the movement
// scene's `export-web` and `export-native` run it. In node so they run under any host shell: pnpm runs
// package scripts with cmd.exe on Windows, which has no `rm -rf` or `${SCENE_BASE_URL:-../}`. Lives
// outside the scenes so their exports never pack it.
//
//   node scene-export.mjs <scene> <realm name> <destination> [--baseUrl <url>] [--commsAdapter <adapter>]
//
// <scene> and <destination> are paths from the working directory. The realm is
// `<destination>/<realm name>/about` and names the one scene by its content url, `--baseUrl`
// (unset: SCENE_BASE_URL, unset or empty: `../`, which resolves beside the realm wherever it is
// served or read from). The previous export goes first, and an export refused here leaves none,
// rather than an older scene a build would ship as its own: with any of the scene's Git LFS files
// still a pointer it fails and exports nothing, and a failed build or export, or a realm that does
// not name the scene by that url, removes what it wrote.
import { spawnSync } from 'node:child_process'
import { closeSync, openSync, readFileSync, readSync, readdirSync, rmSync } from 'node:fs'
import { join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'

const LFS_POINTER = 'version https://git-lfs.github.com/spec/v1'

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { baseUrl: { type: 'string' }, commsAdapter: { type: 'string' } }
})
if (positionals.length !== 3) {
  console.error('usage: scene-export.mjs <scene> <realm name> <destination> [--baseUrl <url>] [--commsAdapter <adapter>]')
  process.exit(2)
}
const [scene, realm, destination] = [resolve(positionals[0]), positionals[1], resolve(positionals[2])]
const baseUrl = values.baseUrl ?? (process.env.SCENE_BASE_URL || '../')

/** The files under `dir` that are Git LFS pointers, not the bytes they stand for, outside its
 *  dependencies and build output. */
function lfsPointers(dir) {
  const found = []
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const file = join(dir, entry.name)
    if (entry.isDirectory()) {
      if (!['node_modules', 'bin'].includes(entry.name)) found.push(...lfsPointers(file))
      continue
    }
    if (!entry.isFile()) continue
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

/** The scene urn of an exported realm document, which must name one scene by the content url it
 *  was exported with (sdk-commands ends that url with a slash). */
function sceneUrn(about) {
  const urns = JSON.parse(about).configurations?.scenesUrn
  const content = baseUrl.endsWith('/') ? baseUrl : `${baseUrl}/`
  const named = Array.isArray(urns) && urns.length === 1 ? /^urn:decentraland:entity:baf[a-z2-7]+\?=&baseUrl=(.*)$/.exec(urns[0]) : null
  if (named?.[1] !== content) {
    throw new Error(`the exported realm must name one scene with the content url ${content}: ${JSON.stringify(urns)}`)
  }
  return urns[0]
}

class CommandFailed extends Error {
  constructor(status) {
    super(`sdk-commands exited with ${status}`)
    this.status = status
  }
}

/** Runs the scene's installed sdk-commands bin with this node: npx is npx.cmd on Windows. */
function sdk(...args) {
  const commands = join(scene, 'node_modules/@dcl/sdk-commands')
  const { bin } = JSON.parse(readFileSync(join(commands, 'package.json'), 'utf8'))
  const script = join(commands, typeof bin === 'string' ? bin : bin['sdk-commands'])
  const run = spawnSync(process.execPath, [script, ...args], { cwd: scene, stdio: 'inherit' })
  if (run.error) throw run.error
  if (run.status !== 0) throw new CommandFailed(run.status ?? 1)
}

rmSync(destination, { recursive: true, force: true })
// An export of pointers loads as a scene without its animations, sounds or thumbnail.
const pointers = lfsPointers(scene)
if (pointers.length > 0) {
  const include = relative(fileURLToPath(new URL('../../../../', import.meta.url)), scene).replaceAll('\\', '/')
  console.error(`Git LFS pointers instead of assets (git lfs pull --include "${include}/**"):`)
  for (const file of pointers) console.error(`  ${relative(scene, file)}`)
  process.exit(1)
}
try {
  sdk('build', '--production', '--skip-install')
  const comms = values.commsAdapter == null ? [] : ['--commsAdapter', values.commsAdapter]
  sdk('export-static', '--destination', destination, '--realmName', realm, '--baseUrl', baseUrl, ...comms)
  console.log(sceneUrn(readFileSync(join(destination, realm, 'about'), 'utf8')))
} catch (error) {
  // a refused export goes too: the native file-realm loader ignores its baseUrl and would load it
  rmSync(destination, { recursive: true, force: true })
  if (error instanceof CommandFailed) process.exit(error.status)
  throw error
}
