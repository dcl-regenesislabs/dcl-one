import { spawn, spawnSync } from 'node:child_process'
import { createReadStream, existsSync, readFileSync, realpathSync, statSync } from 'node:fs'
import { createConnection } from 'node:net'
import { extname, isAbsolute, join, normalize, relative, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig, searchForWorkspaceRoot, type Plugin } from 'vite'
import react from '@vitejs/plugin-react'
import { INTER_FILES, SHARED_ALIASES, SHARED_DEDUPE, SHARED_SOURCES, SHARED_TREES } from './vite.shared.ts'

// Dev-only: run the in-tree scenes' live previews (`sdk-commands start`, each hot-reloading) alongside
// vite, so `pnpm run dev` is the ONE command: the bridge scene on :8100, the engine's systemScene in
// dev (lib/systemScene.ts), and the movement scene on :8101, its default portable in dev
// (lib/engineLaunch.ts). A build ships their exports instead. A port already serving (your own
// terminal, or Playwright's webServer) is left alone: that preview is reused. Each child outlives
// vite's restarts and is stopped when the dev server's process ends, with sdk-commands' own
// children (a detached group on POSIX, taskkill's tree on Windows), so none survive as orphans.
// BRIDGE_SCENE_PREVIEW=0 disables both auto-starts — Playwright sets it because it runs the
// previews as its own webServers, and a child spawned from here would outlive its SIGKILL of the
// vite process group (own group, inherited stdio) and hang the test run's exit.
export const SCENE_PREVIEWS = [
  { scene: 'bridge-scene', dir: './bridge-scene', port: 8100, unserved: '' },
  {
    scene: 'movement-scene',
    dir: '../movement-scene',
    port: 8101,
    // the engine has no other movement scene in dev: a preview that does not run leaves it none
    unserved:
      ' The player will not move in dev until this preview runs: the engine loads its movement scene from' +
      ' :8101 only. Run pnpm install there, and git lfs pull for its animations.'
  }
] as const

export function scenePreviews(): Plugin {
  return {
    name: 'scene-previews',
    apply: 'serve',
    configureServer() {
      if (process.env.BRIDGE_SCENE_PREVIEW === '0') return
      for (const preview of SCENE_PREVIEWS) startScenePreview(preview)
    }
  }
}

function startScenePreview({ scene, dir, port, unserved }: (typeof SCENE_PREVIEWS)[number]): void {
  const probe = createConnection({ port, host: '127.0.0.1' })
  probe.once('connect', () => probe.destroy()) // already running — reuse it
  probe.once('error', () => {
    console.log(`[${scene}] starting live preview on :${port}`)
    // Run the locally-installed @dcl/sdk-commands bin with this node, not through npx: npx would
    // fetch the UNRELATED registry package "sdk-commands" when the scene's node_modules is stale,
    // and on Windows npx is npx.cmd, which Node starts only through a shell.
    const cwd = fileURLToPath(new URL(dir, import.meta.url))
    // A throw here would stop vite: this runs in the probe's error handler.
    const pkgDir = join(cwd, 'node_modules/@dcl/sdk-commands')
    let script: string
    try {
      const { bin } = JSON.parse(readFileSync(join(pkgDir, 'package.json'), 'utf8')) as {
        bin?: string | Record<string, string>
      }
      const path = typeof bin === 'string' ? bin : bin?.['sdk-commands']
      if (!path) throw new Error('package.json names no sdk-commands bin')
      script = join(pkgDir, path)
    } catch (error) {
      console.warn(
        `[${scene}] cannot start @dcl/sdk-commands (run pnpm install in ${relative(process.cwd(), cwd) || '.'}): ${error}.${unserved}`
      )
      return
    }
    // Windows has no process group to signal, so the tree is stopped with taskkill.
    const windows = process.platform === 'win32'
    const child = spawn(process.execPath, [script, 'start', '--no-client', '--port', String(port)], {
      cwd,
      stdio: ['ignore', 'inherit', 'inherit'],
      detached: !windows
    })
    // Runs at process exit, not at the server's close: a restart (an edit to this file, `r`)
    // builds the new server before it closes this one, so the new server's probe finds this
    // preview on its port and reuses it, and stopping it at close would leave the dev loop without
    // one. On Windows, once the child is gone its pid may belong to another process, which
    // taskkill /T /F would kill with its tree. A POSIX process group is not reused while a
    // member lives, so its survivors are still stopped.
    let stopped = false
    const stop = (): void => {
      if (stopped || child.pid == null) return
      if (windows && (child.exitCode !== null || child.signalCode !== null)) return
      stopped = true
      try {
        if (windows) spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore' })
        else process.kill(-child.pid, 'SIGTERM')
      } catch {
        /* already gone */
      }
    }
    process.once('exit', stop)
    // Node runs no exit listener when SIGINT or SIGHUP ends it, and vite handles only SIGTERM.
    // Ctrl+C would then leave the POSIX child running: its own group is out of the terminal's reach.
    process.once('SIGINT', () => process.exit(130))
    process.once('SIGHUP', () => process.exit(129))
  })
}

// Cross-origin isolation is REQUIRED by the engine (SharedArrayBuffer + WebGPU).
const crossOriginIsolation = {
  'Cross-Origin-Opener-Policy': 'same-origin',
  // credentialless (not require-corp): the engine pulls scene assets from
  // cross-origin catalyst servers that don't send CORP. credentialless still
  // yields a cross-origin-isolated context (SharedArrayBuffer works) but loads
  // those no-CORP resources without credentials instead of blocking them. This
  // matches what the engine's own service worker sets.
  'Cross-Origin-Embedder-Policy': 'credentialless',
  'Cross-Origin-Resource-Policy': 'cross-origin'
}

const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.wasm': 'application/wasm',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.svg': 'image/svg+xml',
  '.css': 'text/css; charset=utf-8',
  '.bin': 'application/octet-stream',
  '.data': 'application/octet-stream'
}

// Serve a locally-built static directory same-origin under a URL prefix, with
// the COOP/COEP headers WebGPU + wasm threads require. Used to host the engine
// bundle (../deploy/web) and the built bridge scene in a same-origin iframe —
// no npm download needed.
export function serveStatic(prefix: string, dirFromConfig: string): Plugin {
  // an absolute directory as is: `new URL` reads a Windows drive letter as a URL scheme
  const root = isAbsolute(dirFromConfig) ? dirFromConfig : fileURLToPath(new URL(dirFromConfig, import.meta.url))
  return {
    name: `serve-static:${prefix}`,
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        if (!req.url || !req.url.startsWith(prefix)) return next()
        const rel = decodeURIComponent(req.url.slice(prefix.length).split('?')[0])
        let file = normalize(join(root, rel))
        // relative(), not a '/' prefix check: on Windows the joined path uses '\'
        const inside = relative(root, file)
        if (inside === '..' || inside.startsWith(`..${sep}`) || isAbsolute(inside)) {
          res.statusCode = 403
          return res.end('forbidden')
        }
        try {
          if (statSync(file).isDirectory()) file = join(file, 'index.html')
        } catch {
          /* fall through */
        }
        let stat
        try {
          stat = statSync(file)
        } catch {
          res.statusCode = 404
          return res.end('not found')
        }
        for (const [k, v] of Object.entries(crossOriginIsolation)) res.setHeader(k, v)
        res.setHeader('Content-Type', MIME[extname(file).toLowerCase()] ?? 'application/octet-stream')
        res.setHeader('Content-Length', stat.size)
        createReadStream(file).pipe(res)
      })
    }
  }
}

// Dev-only: the scene editor package (a dcl-editor checkout's packages/web/dist, named by
// WEB_EDITOR_DIR) served same-origin under /editor/, where `?editor` loads it from on localhost
// (library/ui/apps/hud/features/editorHost). Without the variable nothing is mounted.
function editorPackage(): Plugin[] {
  const checkout = process.env.WEB_EDITOR_DIR
  if (!checkout) return []
  const dist = join(checkout, 'packages/web/dist')
  if (!existsSync(join(dist, 'editor.js'))) console.warn(`[editor] ${dist}/editor.js is missing: build the editor's web package`)
  return [serveStatic('/editor/', dist)]
}

// Apply the cross-origin-isolation headers the engine needs to every response EXCEPT the
// proxied auth dapp (/auth). The auth site is a normal web page that signs in with popups /
// OAuth redirects, which `Cross-Origin-Opener-Policy: same-origin` would break — and it does
// not need SharedArrayBuffer. Excluding it lets local sign-in work while the engine stays
// isolated. (In production the app and /auth are genuinely same-origin and the deploy host
// sets headers per-path; this only governs the dev server.)
//
// The two pages are the exception the other way: the app (app.html) isolates itself with
// Document-Isolation-Policy, which puts it in a process of its own, and the shell (index.html) that
// embeds it must NOT be isolated, or the app would share its process. The service worker does the
// same for prod (deploy/web/service_worker.js).
function coiHeadersExceptAuth(): Plugin {
  return {
    name: 'coi-headers-except-auth',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const path = req.url?.split('?')[0]
        // the scene server's frame (engine/headless.html) takes the app's policy, as in the worker
        if (path === '/app.html' || path === '/engine/headless.html') {
          res.setHeader('Document-Isolation-Policy', 'isolate-and-credentialless')
        } else if (path !== '/' && path !== '/index.html' && !req.url?.startsWith('/auth')) {
          for (const [k, v] of Object.entries(crossOriginIsolation)) res.setHeader(k, v)
        }
        next()
      })
    }
  }
}

/** `HUD_REACT_PROFILING=1` at build time: the HUD is built on React's profiling build, the
 *  production build in which <Profiler> reports commits, slower on every commit. Off by
 *  default, and never in the native bundle. */
const HUD_REACT_PROFILING = process.env.HUD_REACT_PROFILING === '1'

/** Resolves react-dom/client to React's profiling build, the production build in which
 *  <Profiler> reports commits. */
function reactProfilingBuild(): Plugin {
  return {
    name: 'react-profiling-build',
    config: () => ({ resolve: { alias: [{ find: /^react-dom\/client$/, replacement: 'react-dom/profiling' }] } })
  }
}

// The design folders the HUD is built from: the shared HUD's (library/ui/apps/hud/design). Absolute and resolved, so
// a dependency's own design/ folder (node_modules/<pkg>/src/design) is never one of them, and a folder that does not
// exist fails the config instead of matching nothing.
function sharedSource(alias: string): string {
  const root = SHARED_SOURCES[alias]
  if (root == null) throw new Error(`vite.shared.ts has no ${alias} source`)
  return root
}
export const DESIGN_ROOTS = [join(sharedSource('@hud'), 'design')].map(
  (folder) => `${realpathSync(folder).replaceAll('\\', '/')}/`
)
const designPath = (id: string): string | null => {
  const root = DESIGN_ROOTS.find((folder) => id.startsWith(folder))
  return root == null ? null : id.slice(root.length)
}
const isDesign = (id: string): boolean => designPath(id) != null
const isDesignEntry = (id: string): boolean => designPath(id) === 'index.ts'
// The heavy full-screen menu pages, in the shared HUD and the Explorer page core: one chunk, out of the core HUD
// chunk. Resolved like the design folder, so a dependency's own features/ folder is never one of them.
const MENU_ROOTS = [sharedSource('@hud'), sharedSource('@explorer-core')].map(
  (root) => `${realpathSync(join(root, 'features')).replaceAll('\\', '/')}/`
)
const MENUS = /^(map|backpack|communities|gallery|places)\//
export const isMenu = (id: string): boolean =>
  MENU_ROOTS.some((root) => id.startsWith(root) && MENUS.test(id.slice(root.length)))
/** The dev-only Showcase (?showcase=1) and the index of its sections: design modules whose name starts Showcase. */
export const isShowcase = (id: string): boolean => designPath(id)?.startsWith('Showcase') ?? false

/** The part of the module graph a chunk group's `name` reads. */
interface ModuleGraph {
  getModuleInfo(id: string): { importers: string[]; exports: string[]; code: string | null } | null
}

/** Design modules only the Showcase uses: imported by nothing but a design entry, the Showcase or other such
 *  modules, with none of their exports named by another module that imports that entry. A module whose use
 *  cannot be read (an importer without code, an import cycle) counts as used elsewhere. */
export function showcaseOnly(graph: ModuleGraph): (id: string) => boolean {
  const decided = new Map<string, boolean>()
  // The words in the code of every module that imports a design entry, the Showcase aside; null if one has no code.
  const words = new Map<string, Set<string> | null>()
  const namedBeside = (entry: string): Set<string> | null => {
    if (!words.has(entry)) {
      let found: Set<string> | null = new Set()
      for (const importer of graph.getModuleInfo(entry)?.importers ?? []) {
        if (isShowcase(importer)) continue
        const code = graph.getModuleInfo(importer)?.code
        if (code == null) {
          found = null
          break
        }
        for (const word of code.match(/[\w$]+/g) ?? []) found.add(word)
      }
      words.set(entry, found)
    }
    return words.get(entry) ?? null
  }
  const only = (id: string): boolean => {
    const known = decided.get(id)
    if (known !== undefined) return known
    decided.set(id, false)
    const info = graph.getModuleInfo(id)
    const result =
      info != null &&
      info.importers.length > 0 &&
      info.importers.every((importer) => {
        if (isShowcase(importer)) return true
        if (isDesignEntry(importer)) {
          const named = namedBeside(importer)
          return named != null && !info.exports.some((name) => named.has(name))
        }
        return isDesign(importer) && only(importer)
      })
    decided.set(id, result)
    return result
  }
  return (id) => isDesign(id) && !isDesignEntry(id) && !isShowcase(id) && only(id)
}
const showcaseOnlyByGraph = new WeakMap<ModuleGraph, (id: string) => boolean>()

/** `false` for the design modules (no effect when imported), the Showcase aside; the default for the rest. */
export const designSideEffects = (id: string): false | undefined =>
  isDesign(id) && /\.tsx?$/.test(id) && !isShowcase(id) ? false : undefined

/** The part of a written bundle the Showcase check reads. */
type BundleFile =
  | { type: 'chunk'; fileName: string; name: string; isEntry: boolean; facadeModuleId: string | null; imports: string[]; moduleIds: string[] }
  | { type: 'asset'; fileName: string; source: string | Uint8Array }

/** Why `page` would load the Showcase eagerly: a chunk its entry reaches by static imports, or one its HTML
 *  references (script, modulepreload), that holds the Showcase. Empty when the Showcase stays behind its lazy
 *  import. A bundle with no entry for `page` is a problem too, so the check cannot pass by reading nothing. */
export function showcaseInEagerGraph(bundle: Record<string, BundleFile>, page: string): string[] {
  const chunks = Object.values(bundle).flatMap((file) => (file.type === 'chunk' ? [file] : []))
  const entry = chunks.find((chunk) => chunk.isEntry && chunk.facadeModuleId?.replaceAll('\\', '/').endsWith(`/${page}`))
  if (entry == null) return [`the bundle has no entry chunk for ${page}, so its imports cannot be checked`]
  const holdsShowcase = (chunk: BundleFile & { type: 'chunk' }) =>
    chunk.name === 'Showcase' || chunk.moduleIds.some((id) => isShowcase(id))
  const problems: string[] = []
  const reached = new Set<string>()
  const walk = (fileName: string): void => {
    if (reached.has(fileName)) return
    reached.add(fileName)
    const chunk = bundle[fileName]
    if (chunk?.type !== 'chunk') return
    if (holdsShowcase(chunk)) problems.push(`${page} statically imports ${fileName}, which holds the Showcase`)
    chunk.imports.forEach(walk)
  }
  walk(entry.fileName)
  const html = bundle[page]
  const source =
    html?.type !== 'asset' ? '' : typeof html.source === 'string' ? html.source : new TextDecoder().decode(html.source)
  for (const chunk of chunks)
    if (holdsShowcase(chunk) && source.includes(chunk.fileName)) problems.push(`${page} references ${chunk.fileName}, which holds the Showcase`)
  return problems
}

/** Fails the build when app.html would load the dev-only Showcase (?showcase=1) eagerly: its split depends on the
 *  rules above and on the bundler dropping unused side-effect-free modules, so a change to either shows here. */
function showcaseStaysLazy(): Plugin {
  return {
    name: 'showcase-stays-lazy',
    apply: 'build',
    writeBundle(_, bundle) {
      const problems = showcaseInEagerGraph(bundle as Record<string, BundleFile>, 'app.html')
      if (problems.length) this.error(problems.join('\n'))
    }
  }
}

/**
 * Vite emits an asset when it loads the module that imports it, before tree-shaking, and keeps the file after
 * the module is dropped. The shared entry (@dcl/one-ui) reaches the images and videos of views the HUD never
 * renders, so this removes the shared library's emitted images, videos and fonts that no chunk, stylesheet or page names. The HUD's
 * own assets and the in-world Shop's are left alone.
 */
export function dropUnusedSharedAssets(): Plugin {
  const shared = join(sharedSource('@dcl/one-ui'), '..') + sep
  let root = process.cwd()
  const kept = [join(shared, 'apps', 'hud') + sep, join(shared, 'apps', 'shop') + sep]
  return {
    name: 'hud:drop-unused-shared-assets',
    apply: 'build',
    enforce: 'post',
    configResolved(config) {
      root = config.root
    },
    generateBundle(_, bundle) {
      const outputs = Object.values(bundle)
      const text = (output: (typeof outputs)[number]): string =>
        output.type === 'chunk'
          ? output.code
          : typeof output.source === 'string'
            ? output.source
            : /\.(?:css|html|js|json|svg|webmanifest)$/.test(output.fileName)
              ? Buffer.from(output.source).toString()
              : ''
      const texts = outputs.map((output) => ({ name: output.fileName, text: text(output) }))
      for (const output of outputs) {
        // Stylesheets and scripts are the build's own output, not media a module imported.
        if (output.type !== 'asset' || /\.(?:css|js|html|json|map)$/.test(output.fileName)) continue
        const fromShared = output.originalFileNames.some((original) => {
          const file = isAbsolute(original) ? original : join(root, original)
          return file.startsWith(shared) && !kept.some((directory) => file.startsWith(directory))
        })
        if (!fromShared) continue
        const base = output.fileName.slice(output.fileName.lastIndexOf('/') + 1)
        if (!texts.some((other) => other.name !== output.fileName && other.text.includes(base))) delete bundle[output.fileName]
      }
    }
  }
}

// The short commit this HUD is built from, '' without a git checkout (the sign-in screens' corner).
function hudBuild(): string {
  const out = spawnSync('git', ['rev-parse', '--short', 'HEAD'], { encoding: 'utf8' })
  return out.status === 0 ? out.stdout.trim() : ''
}

export default defineConfig(({ command, mode }) => ({
  // ?native=1 (CEF HUD mode) is honoured only where it's legitimate: the bundle:native build
  // (--mode native) that CEF loads from disk, and the dev server (react_hud_cef.rs supports
  // REACT_HUD_URL at a vite dev server). Deployed web builds compile it FALSE so a crafted
  // link can't switch them into native mode and skip the launch gates (see src/App.tsx MODE).
  define: {
    __NATIVE_HUD__: JSON.stringify(command === 'serve' || mode === 'native'),
    __HUD_REACT_PROFILING__: JSON.stringify(HUD_REACT_PROFILING && mode !== 'native'),
    __HUD_BUILD__: JSON.stringify(hudBuild())
  },
  // Production is served from a VERSIONED CDN subpath (cdn.decentraland.org/<pkg>/<version>/ —
  // see deploy/web/scripts/prebuild.js), so built asset URLs can't be origin-absolute. CI passes
  // PUBLIC_URL for an absolute CDN base; otherwise './' (relative → works from any path, e.g. a
  // local `serve deploy/web`). Dev keeps '/'.
  base: command === 'build' ? (process.env.PUBLIC_URL ? `${process.env.PUBLIC_URL}/` : './') : '/',
  // The editor host's signing script's own deps: it is outside the page's import graph, so they
  // would be found when it first loads, and a late find reloads the page.
  optimizeDeps: { include: ['@noble/curves/secp256k1.js', '@noble/hashes/sha3.js'] },
  resolve: { alias: SHARED_ALIASES, dedupe: SHARED_DEDUPE },
  plugins: [
    react(),
    ...(HUD_REACT_PROFILING && mode !== 'native' ? [reactProfilingBuild()] : []),
    scenePreviews(),
    showcaseStaysLazy(),
    dropUnusedSharedAssets(),
    coiHeadersExceptAuth(),
    serveStatic('/engine/', '../deploy/web/engine'),
    // The service worker, at the ROOT so its scope covers the page (like prod): page isolation
    // headers and the editor's preview realm. (serveStatic handles a single file fine: rel
    // resolves to the root.)
    serveStatic('/service_worker.js', '../deploy/web/service_worker.js'),
    // importScripts'd by the service worker (the editor's preview realm), so it sits beside it.
    serveStatic('/preview_realm.js', '../deploy/web/preview_realm.js'),
    ...editorPackage()
  ],
  build: {
    // The app IS the production page: build straight into the npm-published deploy/web tree,
    // beside engine/ + bridge-scene/ (emptyOutDir would wipe them).
    outDir: '../deploy/web',
    emptyOutDir: false,
    // The only chunk over the default 500KB is the isolated emoji dataset (a cached data blob,
    // not executable HUD code). Raise the limit so the build stays clean; revisit if a CODE chunk
    // approaches it.
    chunkSizeWarningLimit: 600,
    rollupOptions: {
      // The design modules declare components, helpers and module state, with no effect when imported (the
      // Showcase seeds the profile store, so it is left out). Saying so lets a chunk that holds the design
      // entry skip a module none of whose exports it uses; without it, the React import at the top of each
      // module counts as an effect, and the entry's chunk would load the Showcase's chunk below to run it.
      treeshake: { moduleSideEffects: designSideEffects },
      // index.html is the web shell that embeds app.html; native (CEF) loads app.html directly.
      input: {
        app: fileURLToPath(new URL('./app.html', import.meta.url)),
        ...(mode === 'native' ? {} : { index: fileURLToPath(new URL('./index.html', import.meta.url)) })
      },
      output: {
        // Split the single ~880KB bundle so chunks download in parallel and cache
        // independently (vendor + design system rarely change). The heavy full-screen
        // menu pages are grouped together and kept out of the core HUD chunk.
        codeSplitting: {
          groups: [
            // The shell (index.html): its own code, and what it shares with the HUD. Ahead of the
            // HUD's groups, which would otherwise take these along with the modules that import them.
            { name: 'crypto', test: /node_modules\/@noble\//, priority: 1 },
            { name: 'shell', test: /\/(src|apps\/hud|explorer-core)\/(lib\/(shell|prefs)|features\/auth\/(sso|guest|thirdweb))\.ts/, priority: 1 },
            // The host module the shared HUD reads (`@hud-host`, src/host.ts) and what it reads, and the
            // signer the shell and the editor share: the shell page needs them, so they go with it rather
            // than with the first HUD chunk that imports them.
            { name: 'shell', test: /\/src\/(host|lib\/(baseDomain|bootMode|entryParams|loopbackHost|publicUrl))\.ts|\/(apps\/hud|explorer-core)\/(engine\/generated\/(serviceTable|webParamTable)|shell\/sign)\.ts/, priority: 1 },
            // A design module only the dev-only Showcase uses goes with it, out of the prod HUD path. The design
            // entry (design/index.ts) re-exports every primitive and the groups below take their modules'
            // imports along, so such a primitive would otherwise ship in an eager chunk. Only those modules:
            // what they import stays where it is.
            {
              name(id, ctx) {
                let test = showcaseOnlyByGraph.get(ctx)
                if (test == null) showcaseOnlyByGraph.set(ctx, (test = showcaseOnly(ctx)))
                return test(id) ? 'Showcase' : null
              },
              priority: 1,
              includeDependenciesRecursively: false
            },
            {
              name(id) {
                if (id.includes('node_modules')) return 'vendor'
                // The emoji dataset is ~716KB (78KB gz) — over half the JS. Pin it to its own chunk so
                // it caches independently and never bloats/busts the core HUD chunk. (Deferring it fully
                // behind the chat picker/autocomplete is a follow-up — see emojiData.ts.)
                if (id.includes('emojis_complete.json') || id.includes('/chat/emojiData')) return 'emoji'
                // Showcase is dev-only (?showcase=1) and lazy-loaded — leave it out of the design
                // chunk so its lazy boundary survives and it never ships in the prod HUD path.
                if (isDesign(id) && !isShowcase(id)) return 'design'
                if (isMenu(id)) return 'menus'
                return null
              }
            }
          ]
        }
      }
    }
  },
  server: {
    // Allow Cloudflare quick-tunnel hosts (random *.trycloudflare.com per run) so the dev server
    // can be reached through a tunnel. The leading dot matches any subdomain; scoping to this
    // domain keeps Vite's DNS-rebinding protection on for everything else.
    allowedHosts: ['.trycloudflare.com'],
    // The shared sources live outside this app (vite.shared.ts).
    fs: { allow: [searchForWorkspaceRoot(process.cwd()), ...SHARED_TREES, INTER_FILES] },
    // Proxy the auth dapp so it is served same-origin on localhost — sign in locally against
    // zone and the signed AuthIdentity lands in this origin's localStorage (the marketplace
    // does the same). Because it's same-origin, the auth site also accepts our localhost
    // `redirectTo`. Switch the target to decentraland.org/.today for other envs.
    proxy: {
      // Keep this env in sync with EngineHost REALM (currently mainnet/.org) so the account
      // you sign in as matches the realm the engine loads your profile/friends from. Switch
      // both to decentraland.zone together when testing against zone.
      '/auth': {
        target: 'https://decentraland.org',
        changeOrigin: true,
        secure: false,
        followRedirects: true,
        ws: true
      }
    }
  },
  preview: { headers: crossOriginIsolation }
}))
